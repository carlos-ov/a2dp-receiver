//! The Windows app theme preference.
//!
//! Port of `BluetoothAudioReceiver.App.ThemeService`. The palette itself belongs
//! to the UI crate; this module only reports whether Windows is using the light
//! or dark app theme and watches for changes.
//!
//! Upstream reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`
//! value `AppsUseLightTheme` as an integer. A missing value, a non-integer value,
//! or an unreadable key all default to light. The watcher replaces
//! `SystemEvents.UserPreferenceChanged` with `RegNotifyChangeKeyValue`: it reacts
//! to the same registry write without requiring a message window.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use thiserror::Error;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE, REG_NOTIFY_CHANGE_LAST_SET,
    RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

/// The upstream personalization key.
pub const PERSONALIZE_KEY_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// The value that contains `1` for the light app theme and `0` for dark.
pub const LIGHT_THEME_VALUE_NAME: &str = "AppsUseLightTheme";

const WAIT_SLICE: Duration = Duration::from_millis(250);
const MISSING_KEY_RETRY: Duration = Duration::from_secs(1);

/// The Windows app theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    /// The light app theme.
    Light,
    /// The dark app theme.
    Dark,
}

impl std::fmt::Display for Theme {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Light => formatter.write_str("light"),
            Self::Dark => formatter.write_str("dark"),
        }
    }
}

/// A theme reading and the optional error that forced the default.
#[derive(Debug)]
pub struct ThemeReading {
    theme: Theme,
    error: Option<ThemeError>,
}

impl ThemeReading {
    /// The theme to apply.
    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// The read or watch error, when the value could not be queried.
    pub fn error(&self) -> Option<&ThemeError> {
        self.error.as_ref()
    }
}

/// A failure while reading or watching the theme preference.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// The registry value could not be read.
    #[error("could not read the Windows theme preference (Win32 error {0})")]
    Read(u32),

    /// The change notification could not be registered or awaited.
    #[error("could not watch the Windows theme preference (Win32 error {0})")]
    Watch(u32),

    /// The watcher thread could not be started.
    #[error("could not start the theme watcher: {0}")]
    Thread(#[source] std::io::Error),
}

/// Reads the current app theme, defaulting to light like the upstream service.
pub fn current_theme() -> ThemeReading {
    match read_theme_value() {
        Ok(Some(value)) => ThemeReading {
            theme: theme_from_dword(value),
            error: None,
        },
        Ok(None) => ThemeReading {
            theme: Theme::Light,
            error: None,
        },
        Err(code) => ThemeReading {
            theme: Theme::Light,
            error: Some(ThemeError::Read(code)),
        },
    }
}

/// Starts a thread that sends the current theme and every later change.
///
/// The first message is sent after the change notification is armed, so a
/// change during startup is not lost. A missing personalization key is treated
/// as light without an error, matching upstream, and retried once per second.
pub fn watch_themes(sender: Sender<ThemeReading>) -> Result<ThemeWatcher, ThemeError> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread = std::thread::Builder::new()
        .name("a2dp-theme".to_owned())
        .spawn(move || watch_loop(&sender, &thread_stop))
        .map_err(ThemeError::Thread)?;

    Ok(ThemeWatcher {
        stop,
        thread: Some(thread),
    })
}

/// The running theme watcher. Dropping it stops and joins the thread.
#[derive(Debug)]
pub struct ThemeWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ThemeWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn theme_from_dword(value: u32) -> Theme {
    if value == 0 {
        Theme::Dark
    } else {
        Theme::Light
    }
}

fn read_theme_value() -> Result<Option<u32>, u32> {
    let subkey = wide(PERSONALIZE_KEY_PATH);
    let value_name = wide(LIGHT_THEME_VALUE_NAME);
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;

    // SAFETY: `value` is a valid `u32` and `size` describes its byte length.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };

    if status == ERROR_FILE_NOT_FOUND || status == ERROR_UNSUPPORTED_TYPE {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    Ok(Some(value))
}

fn watch_loop(sender: &Sender<ThemeReading>, stop: &AtomicBool) {
    let mut last = None;
    let mut sent_initial = false;

    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }

        let key = match open_personalize_key() {
            Ok(key) => key,
            Err(code) if code == ERROR_FILE_NOT_FOUND.0 => {
                if !sent_initial {
                    send_reading(sender, &mut last);
                    sent_initial = true;
                }
                sleep_until_stopped(stop, MISSING_KEY_RETRY);
                continue;
            }
            Err(code) => {
                send_failure(sender, ThemeError::Watch(code));
                return;
            }
        };

        let event = match create_event() {
            Ok(event) => event,
            Err(error) => {
                send_failure(sender, ThemeError::Watch(error));
                return;
            }
        };

        if let Err(code) = register_change(&key, &event) {
            send_failure(sender, ThemeError::Watch(code));
            return;
        }

        send_reading(sender, &mut last);

        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }

            // SAFETY: the event handle is valid and owned by this thread.
            let wait = unsafe { WaitForSingleObject(event.0, WAIT_SLICE.as_millis() as u32) };
            if wait == WAIT_OBJECT_0 {
                // SAFETY: the handle is valid.
                let _ = unsafe { ResetEvent(event.0) };
                send_reading(sender, &mut last);

                if let Err(code) = register_change(&key, &event) {
                    send_failure(sender, ThemeError::Watch(code));
                    return;
                }
            } else if wait != WAIT_TIMEOUT {
                send_failure(sender, ThemeError::Watch(wait.0));
                return;
            }
        }
    }
}

fn send_reading(sender: &Sender<ThemeReading>, last: &mut Option<(Theme, bool)>) {
    let reading = current_theme();
    let signature = (reading.theme, reading.error.is_some());
    if *last != Some(signature) {
        *last = Some(signature);
        let _ = sender.send(reading);
    }
}

fn send_failure(sender: &Sender<ThemeReading>, error: ThemeError) {
    let _ = sender.send(ThemeReading {
        theme: Theme::Light,
        error: Some(error),
    });
}

fn open_personalize_key() -> Result<OwnedKey, u32> {
    let subkey = wide(PERSONALIZE_KEY_PATH);
    let mut key = HKEY::default();

    // SAFETY: the subkey is a valid null-terminated string and `key` receives
    // the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_NOTIFY | KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(OwnedKey(key))
    } else {
        Err(status.0)
    }
}

fn create_event() -> Result<OwnedEvent, u32> {
    // SAFETY: no security attributes or name are needed.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) };
    match event {
        Ok(event) => Ok(OwnedEvent(event)),
        Err(error) => Err(error.code().0 as u32),
    }
}

fn register_change(key: &OwnedKey, event: &OwnedEvent) -> Result<(), u32> {
    // SAFETY: both handles are valid for the duration of the call. The
    // notification is asynchronous and signals `event` on the next write.
    let status = unsafe {
        RegNotifyChangeKeyValue(
            key.0,
            false,
            REG_NOTIFY_CHANGE_LAST_SET,
            Some(event.0),
            true,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

fn sleep_until_stopped(stop: &AtomicBool, duration: Duration) {
    let deadline = std::time::Instant::now() + duration;
    while !stop.load(Ordering::SeqCst) {
        let now = std::time::Instant::now();
        if now >= deadline {
            return;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct OwnedKey(HKEY);

impl Drop for OwnedKey {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by `RegOpenKeyExW` and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

struct OwnedEvent(HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by `CreateEventW` and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::{LIGHT_THEME_VALUE_NAME, PERSONALIZE_KEY_PATH, Theme, theme_from_dword};

    #[test]
    fn zero_is_dark_and_anything_else_is_light() {
        assert_eq!(theme_from_dword(0), Theme::Dark);
        assert_eq!(theme_from_dword(1), Theme::Light);
        assert_eq!(theme_from_dword(2), Theme::Light);
        assert_eq!(theme_from_dword(u32::MAX), Theme::Light);
    }

    #[test]
    fn the_theme_formats_like_the_upstream_diagnostic() {
        assert_eq!(Theme::Light.to_string(), "light");
        assert_eq!(Theme::Dark.to_string(), "dark");
    }

    #[test]
    fn the_registry_names_match_the_upstream_service() {
        assert_eq!(
            PERSONALIZE_KEY_PATH,
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        );
        assert_eq!(LIGHT_THEME_VALUE_NAME, "AppsUseLightTheme");
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{current_theme, watch_themes};
    use crossbeam_channel::unbounded;
    use std::time::Duration;

    #[test]
    #[ignore = "requires an interactive Windows session"]
    fn the_theme_can_be_read_and_watched() {
        let reading = current_theme();
        assert!(
            reading.error().is_none(),
            "theme read failed: {:?}",
            reading.error()
        );

        let (sender, receiver) = unbounded();
        let watcher = watch_themes(sender).expect("theme watcher");
        let first = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("initial theme event");

        assert!(
            first.error().is_none(),
            "theme watch failed: {:?}",
            first.error()
        );
        eprintln!("theme: {}", first.theme());

        drop(watcher);
    }
}
