//! The per-user startup registry value.
//!
//! Port of `BluetoothAudioReceiver.App.StartupService`. The port keeps the
//! upstream key path and command shape but uses the new identity from ADR-0004:
//! value `A2DPReceiver` and command `"<exe>" --background`.
//!
//! The service only reads and writes the value. It returns structured results so
//! the app can log the upstream diagnostics and choose the localized message.

use std::path::Path;

use thiserror::Error;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    ERROR_UNSUPPORTED_TYPE,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::PCWSTR;

/// The upstream startup key.
pub const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// The value name used by this application.
pub const VALUE_NAME: &str = "A2DPReceiver";

/// The argument that starts the application hidden in the tray.
pub const BACKGROUND_ARGUMENT: &str = "--background";

/// The result of reading the startup value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupStatus {
    /// The value exists and points at this executable with `--background`.
    Enabled,
    /// The value does not exist or is not a string.
    Disabled,
    /// The value exists but points somewhere else.
    PointsElsewhere {
        /// The command Windows will run.
        registered: String,
        /// The command this executable expects.
        expected: String,
    },
    /// The value could not be read.
    Error(StartupError),
}

impl StartupStatus {
    /// Whether the startup value is enabled for this executable.
    pub fn is_enabled(&self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// A failure while reading or writing the startup value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StartupError {
    /// `current_exe` did not return a path.
    #[error("the current executable path is unavailable")]
    MissingExecutable,

    /// The registry value could not be read.
    #[error("could not read the startup registry value (Win32 error {0})")]
    Read(u32),

    /// The registry value could not be written or deleted.
    #[error("could not write the startup registry value (Win32 error {0})")]
    Write(u32),
}

/// The command that starts this executable hidden.
pub fn command_for(executable: &Path) -> String {
    format!("\"{}\" {BACKGROUND_ARGUMENT}", executable.display())
}

/// The command for the currently running executable.
pub fn startup_command() -> Result<String, StartupError> {
    let executable = std::env::current_exe().map_err(|_| StartupError::MissingExecutable)?;
    Ok(command_for(&executable))
}

/// Reads the startup value for this application.
pub fn status() -> StartupStatus {
    let expected = match startup_command() {
        Ok(command) => command,
        Err(error) => return StartupStatus::Error(error),
    };
    status_at(RUN_KEY_PATH, VALUE_NAME, &expected)
}

/// Whether the startup value is enabled for this executable.
pub fn is_enabled() -> bool {
    status().is_enabled()
}

/// Enables or disables the startup value for this application.
pub fn set_enabled(enabled: bool) -> Result<(), StartupError> {
    if enabled {
        let command = startup_command()?;
        write_command_at(RUN_KEY_PATH, VALUE_NAME, &command)
    } else {
        delete_value_at(RUN_KEY_PATH, VALUE_NAME)
    }
}

fn status_at(subkey: &str, value_name: &str, expected: &str) -> StartupStatus {
    match read_command_at(subkey, value_name) {
        Ok(Some(registered)) => {
            if eq_ignore_case(&registered, expected) {
                StartupStatus::Enabled
            } else {
                StartupStatus::PointsElsewhere {
                    registered,
                    expected: expected.to_owned(),
                }
            }
        }
        Ok(None) => StartupStatus::Disabled,
        Err(error) => StartupStatus::Error(error),
    }
}

fn read_command_at(subkey: &str, value_name: &str) -> Result<Option<String>, StartupError> {
    let subkey = wide(subkey);
    let value_name = wide(value_name);

    let mut size = 0u32;
    // SAFETY: the pointers are valid for the duration of the call; a null data
    // pointer with a non-null size asks for the required byte count.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };

    if status == ERROR_FILE_NOT_FOUND || status == ERROR_UNSUPPORTED_TYPE {
        return Ok(None);
    }
    if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
        return Err(StartupError::Read(status.0));
    }
    if size == 0 {
        return Ok(Some(String::new()));
    }

    // `size` is a byte count including the terminating null.
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let mut actual = size;
    // SAFETY: the buffer is at least `size / 2` UTF-16 code units, and `actual`
    // receives the number of bytes written.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut actual),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(StartupError::Read(status.0));
    }

    let mut length = (actual as usize / 2).min(buffer.len());
    if length > 0 && buffer[length - 1] == 0 {
        length -= 1;
    }
    Ok(Some(String::from_utf16_lossy(&buffer[..length])))
}

fn write_command_at(subkey: &str, value_name: &str, command: &str) -> Result<(), StartupError> {
    let subkey = wide(subkey);
    let value_name = wide(value_name);
    let command = wide(command);
    let bytes = (command.len() * std::mem::size_of::<u16>()) as u32;

    // SAFETY: the data pointer and length describe the UTF-16 buffer, which
    // includes the terminating null required by REG_SZ.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            REG_SZ.0,
            Some(command.as_ptr().cast()),
            bytes,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(StartupError::Write(status.0))
    }
}

fn delete_value_at(subkey: &str, value_name: &str) -> Result<(), StartupError> {
    let subkey = wide(subkey);
    let value_name = wide(value_name);

    // SAFETY: both strings are valid null-terminated UTF-16 buffers.
    let status = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
        )
    };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        Err(StartupError::Write(status.0))
    }
}

/// The upstream `StringComparison.OrdinalIgnoreCase` approximation.
fn eq_ignore_case(left: &str, right: &str) -> bool {
    left.chars()
        .flat_map(char::to_lowercase)
        .eq(right.chars().flat_map(char::to_lowercase))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
const STARTUP_TEST_VALUE: &str = "TestStartupCommand";

#[cfg(test)]
mod tests {
    use super::{
        BACKGROUND_ARGUMENT, RUN_KEY_PATH, STARTUP_TEST_VALUE, StartupError, StartupStatus,
        command_for, delete_value_at, eq_ignore_case, read_command_at, status_at, wide,
        write_command_at,
    };
    use std::path::Path;

    const TEST_SUBKEY: &str = r"Software\A2DPReceiver\Tests\startup";

    fn cleanup() {
        let _ = delete_value_at(TEST_SUBKEY, STARTUP_TEST_VALUE);
        for key in [TEST_SUBKEY, r"Software\A2DPReceiver\Tests"] {
            let subkey = wide(key);
            // SAFETY: the string is a valid null-terminated UTF-16 buffer.
            // Deleting a missing test key is harmless.
            unsafe {
                let _ = windows::Win32::System::Registry::RegDeleteKeyW(
                    windows::Win32::System::Registry::HKEY_CURRENT_USER,
                    windows::core::PCWSTR(subkey.as_ptr()),
                );
            }
        }
    }

    #[test]
    fn the_command_quotes_the_executable_and_adds_background() {
        let command = command_for(Path::new(
            r"C:\Program Files\A2DP Receiver\a2dp-receiver.exe",
        ));

        assert_eq!(
            command,
            format!(
                "\"C:\\Program Files\\A2DP Receiver\\a2dp-receiver.exe\" {BACKGROUND_ARGUMENT}"
            )
        );
    }

    #[test]
    fn the_command_preserves_a_trailing_backslash_path() {
        let command = command_for(Path::new("C:\\A2DP\\"));

        assert_eq!(command, "\"C:\\A2DP\\\" --background");
    }

    #[test]
    fn case_insensitive_comparison_handles_accents() {
        assert!(eq_ignore_case(
            "C:\\Users\\José\\App.exe",
            "c:\\users\\josé\\app.exe"
        ));
        assert!(!eq_ignore_case("C:\\A.exe", "C:\\B.exe"));
    }

    #[test]
    fn the_run_key_matches_the_upstream_path() {
        assert_eq!(
            RUN_KEY_PATH,
            r"Software\Microsoft\Windows\CurrentVersion\Run"
        );
    }

    #[test]
    fn errors_are_displayable() {
        assert_eq!(
            StartupError::MissingExecutable.to_string(),
            "the current executable path is unavailable"
        );
        assert_eq!(
            StartupError::Read(5).to_string(),
            "could not read the startup registry value (Win32 error 5)"
        );
        assert_eq!(
            StartupError::Write(5).to_string(),
            "could not write the startup registry value (Win32 error 5)"
        );
    }

    #[test]
    fn a_test_value_round_trips_through_the_registry() {
        cleanup();

        let command = "\"C:\\A2DP Receiver\\a2dp-receiver.exe\" --background";
        write_command_at(TEST_SUBKEY, STARTUP_TEST_VALUE, command).expect("write test value");

        assert_eq!(
            read_command_at(TEST_SUBKEY, STARTUP_TEST_VALUE).expect("read"),
            Some(command.to_owned())
        );
        assert_eq!(
            status_at(TEST_SUBKEY, STARTUP_TEST_VALUE, command),
            StartupStatus::Enabled
        );
        assert_eq!(
            status_at(
                TEST_SUBKEY,
                STARTUP_TEST_VALUE,
                "\"C:\\Other\\a2dp-receiver.exe\" --background"
            ),
            StartupStatus::PointsElsewhere {
                registered: command.to_owned(),
                expected: "\"C:\\Other\\a2dp-receiver.exe\" --background".to_owned(),
            }
        );

        delete_value_at(TEST_SUBKEY, STARTUP_TEST_VALUE).expect("delete");
        assert_eq!(
            read_command_at(TEST_SUBKEY, STARTUP_TEST_VALUE).expect("read"),
            None
        );

        cleanup();
    }
}
