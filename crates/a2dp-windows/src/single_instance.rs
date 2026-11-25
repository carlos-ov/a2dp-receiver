//! Single-instance mutex and the show-window event.
//!
//! Port of the single-instance part of `BluetoothAudioReceiver.App.App`:
//!
//! - `Local\A2DPReceiver` is a named mutex. The first instance owns it; a second
//!   launch fails `WaitOne(0)`, grants foreground rights, signals the show
//!   event, and exits.
//! - `Local\A2DPReceiver.Show` is an auto-reset event. The first instance waits
//!   on it in a dedicated thread and asks the UI to show the window.
//!
//! The upstream code uses a .NET `Mutex` and `EventWaitHandle`; this port uses
//! `CreateMutexW`, `CreateEventW`, and `WaitForSingleObject`. The mutex is
//! thread-owned, so [`SingleInstance`] is deliberately not `Send`: acquire and
//! release it on the same thread. Windows releases the mutex on process exit
//! even if the guard is not dropped.

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use thiserror::Error;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_ALL_ACCESS, OpenEventW, ReleaseMutex, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::PCWSTR;

use super::com::Hresult;

/// The named mutex that identifies the running instance.
pub const MUTEX_NAME: &str = r"Local\A2DPReceiver";

/// The auto-reset event a second launch uses to raise the first window.
pub const SHOW_EVENT_NAME: &str = r"Local\A2DPReceiver.Show";

const WAIT_SLICE: Duration = Duration::from_millis(250);

/// The result of trying to become the single instance.
pub enum SingleInstanceOutcome {
    /// This process owns the mutex.
    Acquired(SingleInstance),
    /// Another process owns the mutex and has been asked to show its window.
    AlreadyRunning,
    /// The guard could not be created. The caller should log the error and
    /// continue, matching the upstream fail-open behavior.
    Degraded(SingleInstanceError),
}

/// The owned single-instance handles.
///
/// This guard is thread-affine because a mutex is released by its owner thread.
#[derive(Debug)]
pub struct SingleInstance {
    mutex: OwnedHandle,
    event: OwnedHandle,
    abandoned: bool,
    _thread_bound: PhantomData<*const ()>,
}

impl SingleInstance {
    /// Tries to become the single instance.
    ///
    /// A second caller signals the show event and receives
    /// [`SingleInstanceOutcome::AlreadyRunning`].
    pub fn acquire() -> SingleInstanceOutcome {
        acquire_named(MUTEX_NAME, SHOW_EVENT_NAME)
    }

    /// Whether the previous owner died without releasing the mutex.
    ///
    /// The mutex is still acquired successfully in this case; Windows reports
    /// `WAIT_ABANDONED` instead of `WAIT_OBJECT_0`.
    pub fn was_abandoned(&self) -> bool {
        self.abandoned
    }

    /// Signals the show event. Useful for a tray action or a test.
    pub fn signal_show(&self) {
        // SAFETY: the event handle is valid for the lifetime of the guard.
        let _ = unsafe { SetEvent(self.event.0) };
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: both handles are valid. Releasing the mutex from a thread that
        // does not own it fails harmlessly; the kernel releases it at exit.
        let _ = unsafe { ReleaseMutex(self.mutex.0) };
        let _ = unsafe { CloseHandle(self.mutex.0) };
        let _ = unsafe { CloseHandle(self.event.0) };
    }
}

/// A running waiter for the show event.
#[derive(Debug)]
pub struct ShowWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ShowWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts a thread that sends `()` when another launch asks to show the window.
pub fn watch_show(sender: Sender<()>) -> Result<ShowWatcher, SingleInstanceError> {
    watch_named(SHOW_EVENT_NAME, sender)
}

/// A failure while creating or watching the single-instance objects.
#[derive(Debug, Error)]
pub enum SingleInstanceError {
    /// The mutex could not be created.
    #[error("could not create the single-instance mutex: {0}")]
    Mutex(Hresult),

    /// The show event could not be created.
    #[error("could not create the show event: {0}")]
    Event(Hresult),

    /// The show event could not be opened for waiting.
    #[error("could not open the show event: {0}")]
    OpenEvent(Hresult),

    /// Waiting for the mutex failed with an unexpected wait code.
    #[error("could not wait for the single-instance mutex (wait code {0})")]
    Wait(u32),

    /// The watcher thread could not be started.
    #[error("could not start the show watcher: {0}")]
    Thread(#[source] std::io::Error),
}

fn acquire_named(mutex_name: &str, event_name: &str) -> SingleInstanceOutcome {
    let event = match create_event(event_name) {
        Ok(event) => event,
        Err(error) => return SingleInstanceOutcome::Degraded(error),
    };
    let mutex = match create_mutex(mutex_name) {
        Ok(mutex) => mutex,
        Err(error) => return SingleInstanceOutcome::Degraded(error),
    };

    // SAFETY: the mutex handle is valid. Zero milliseconds asks whether this
    // thread can take ownership without waiting.
    let wait = unsafe { WaitForSingleObject(mutex.0, 0) };
    match wait {
        WAIT_OBJECT_0 | WAIT_ABANDONED => SingleInstanceOutcome::Acquired(SingleInstance {
            mutex,
            event,
            abandoned: wait == WAIT_ABANDONED,
            _thread_bound: PhantomData,
        }),
        WAIT_TIMEOUT => {
            // The upstream grants foreground rights to any process and signals
            // the first instance before exiting.
            // SAFETY: `AllowSetForegroundWindow` has no pointer arguments.
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            // SAFETY: the event handle is valid.
            let _ = unsafe { SetEvent(event.0) };
            SingleInstanceOutcome::AlreadyRunning
        }
        other => SingleInstanceOutcome::Degraded(SingleInstanceError::Wait(other.0)),
    }
}

fn create_mutex(name: &str) -> Result<OwnedHandle, SingleInstanceError> {
    let name = wide(name);
    // SAFETY: the name is a valid null-terminated UTF-16 buffer.
    unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map(OwnedHandle)
        .map_err(|error| SingleInstanceError::Mutex(error.into()))
}

fn create_event(name: &str) -> Result<OwnedHandle, SingleInstanceError> {
    let name = wide(name);
    // SAFETY: the name is a valid null-terminated UTF-16 buffer. The event is
    // auto-reset, like the upstream `EventWaitHandle`.
    unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) }
        .map(OwnedHandle)
        .map_err(|error| SingleInstanceError::Event(error.into()))
}

fn watch_named(event_name: &str, sender: Sender<()>) -> Result<ShowWatcher, SingleInstanceError> {
    let name = wide(event_name);
    // SAFETY: the name is a valid null-terminated UTF-16 buffer.
    let event = unsafe { OpenEventW(EVENT_ALL_ACCESS, false, PCWSTR(name.as_ptr())) }
        .map(OwnedHandle)
        .map_err(|error| SingleInstanceError::OpenEvent(error.into()))?;

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread = std::thread::Builder::new()
        .name("a2dp-show".to_owned())
        .spawn(move || watch_loop(event, &thread_stop, &sender))
        .map_err(SingleInstanceError::Thread)?;

    Ok(ShowWatcher {
        stop,
        thread: Some(thread),
    })
}

fn watch_loop(event: OwnedHandle, stop: &AtomicBool, sender: &Sender<()>) {
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }

        // SAFETY: the event handle is valid and owned by this thread.
        let wait = unsafe { WaitForSingleObject(event.0, WAIT_SLICE.as_millis() as u32) };
        match wait {
            WAIT_OBJECT_0 => {
                // The event is auto-reset, so the wait already cleared it.
                let _ = sender.send(());
            }
            WAIT_TIMEOUT => {}
            _ => return,
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Debug)]
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is closed once by its owner.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// SAFETY: Windows kernel handles are not tied to a thread. Only the show-event
// handle is moved into the watcher thread; the mutex guard stays thread-bound.
unsafe impl Send for OwnedHandle {}

#[cfg(test)]
mod tests {
    use super::{MUTEX_NAME, SHOW_EVENT_NAME, SingleInstanceOutcome, acquire_named, watch_named};
    use crossbeam_channel::unbounded;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    static NEXT_NAME: AtomicU32 = AtomicU32::new(0);

    fn unique_names() -> (String, String) {
        let id = NEXT_NAME.fetch_add(1, Ordering::SeqCst);
        let process = std::process::id();
        (
            format!(r"Local\A2DPReceiver.Test.{process}.{id}"),
            format!(r"Local\A2DPReceiver.Test.{process}.{id}.Show"),
        )
    }

    #[test]
    fn the_identity_matches_adr_0004() {
        assert_eq!(MUTEX_NAME, r"Local\A2DPReceiver");
        assert_eq!(SHOW_EVENT_NAME, r"Local\A2DPReceiver.Show");
    }

    #[test]
    fn a_second_instance_signals_the_first_and_the_guard_releases() {
        let (mutex_name, event_name) = unique_names();

        let instance = match acquire_named(&mutex_name, &event_name) {
            SingleInstanceOutcome::Acquired(instance) => instance,
            SingleInstanceOutcome::AlreadyRunning => panic!("first acquire saw another owner"),
            SingleInstanceOutcome::Degraded(error) => panic!("first acquire failed: {error}"),
        };
        assert!(!instance.was_abandoned());

        let (sender, receiver) = unbounded();
        let watcher = watch_named(&event_name, sender).expect("show watcher");

        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        let second_mutex = mutex_name.clone();
        let second_event = event_name.clone();
        std::thread::spawn(move || {
            let already_running = matches!(
                acquire_named(&second_mutex, &second_event),
                SingleInstanceOutcome::AlreadyRunning
            );
            let _ = result_sender.send(already_running);
        });

        assert!(
            result_receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("second acquire result")
        );
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Ok(()),
            "the first instance must receive the show request"
        );

        drop(watcher);
        drop(instance);

        // After the guard is released the name is free again.
        let again = acquire_named(&mutex_name, &event_name);
        assert!(matches!(again, SingleInstanceOutcome::Acquired(_)));
    }
}
