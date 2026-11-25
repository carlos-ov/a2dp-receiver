//! Application directories and file paths.
//!
//! Port of the path construction in `SettingsStore` and `DiagnosticFileSink`,
//! using the ADR-0004 identity:
//!
//! - `%LOCALAPPDATA%\A2DPReceiver\settings.json`
//! - `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.log`
//! - `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.previous.log`
//!
//! `%LOCALAPPDATA%` is resolved with `SHGetKnownFolderPath` instead of reading
//! the environment, so a redirected or non-default known folder still works.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use thiserror::Error;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use super::com::Hresult;

/// The per-user application directory name.
pub const APP_DIRECTORY: &str = "A2DPReceiver";

/// The settings file name.
pub const SETTINGS_FILE: &str = "settings.json";

/// The log directory name under the application directory.
pub const LOG_DIRECTORY: &str = "logs";

/// The current log file name.
pub const LOG_FILE: &str = "receiver.log";

/// The previous log file name after rotation.
pub const PREVIOUS_LOG_FILE: &str = "receiver.previous.log";

/// The resolved application paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// `%LOCALAPPDATA%\A2DPReceiver`.
    pub root: PathBuf,
    /// `%LOCALAPPDATA%\A2DPReceiver\settings.json`.
    pub settings: PathBuf,
    /// `%LOCALAPPDATA%\A2DPReceiver\logs`.
    pub log_directory: PathBuf,
    /// `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.log`.
    pub log: PathBuf,
    /// `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.previous.log`.
    pub previous_log: PathBuf,
}

impl AppPaths {
    /// Resolves `%LOCALAPPDATA%` and builds the application paths.
    pub fn resolve() -> Result<Self, PathError> {
        let local = known_local_app_data()?;
        Ok(Self::from_root(local.join(APP_DIRECTORY)))
    }

    /// Creates the application and log directories.
    pub fn ensure_directories(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.log_directory)
    }

    /// Creates the path layout under an explicit root.
    ///
    /// [`Self::resolve`] uses this for `%LOCALAPPDATA%`; tests and a future
    /// portable layout can supply their own root.
    pub fn from_root(root: PathBuf) -> Self {
        let log_directory = root.join(LOG_DIRECTORY);
        Self {
            settings: root.join(SETTINGS_FILE),
            log: log_directory.join(LOG_FILE),
            previous_log: log_directory.join(PREVIOUS_LOG_FILE),
            log_directory,
            root,
        }
    }
}

/// A failure while resolving the application paths.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PathError {
    /// `SHGetKnownFolderPath` failed.
    #[error("could not resolve the local app data folder: {0}")]
    KnownFolder(Hresult),

    /// Windows returned an empty path.
    #[error("the local app data folder path is empty")]
    Empty,
}

fn known_local_app_data() -> Result<PathBuf, PathError> {
    // SAFETY: the known-folder ID and flags are valid. The returned string is
    // owned by the caller and freed with CoTaskMemFree below.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None) }
        .map_err(|error| PathError::KnownFolder(error.into()))?;

    let pointer = path.0;
    if pointer.is_null() {
        return Err(PathError::Empty);
    }

    // SAFETY: SHGetKnownFolderPath returns a null-terminated UTF-16 string.
    let length = unsafe {
        let mut length = 0usize;
        while *pointer.add(length) != 0 {
            length += 1;
        }
        length
    };
    if length == 0 {
        // SAFETY: the pointer came from SHGetKnownFolderPath and is freed once.
        unsafe { CoTaskMemFree(Some(pointer.cast())) };
        return Err(PathError::Empty);
    }

    // SAFETY: the slice covers the string before the null terminator.
    let wide = unsafe { std::slice::from_raw_parts(pointer, length) };
    let path = PathBuf::from(OsString::from_wide(wide));

    // SAFETY: the buffer was allocated by SHGetKnownFolderPath for the caller.
    unsafe { CoTaskMemFree(Some(pointer.cast())) };

    if path.as_os_str().is_empty() {
        Err(PathError::Empty)
    } else {
        Ok(path)
    }
}

/// Whether `path` names the settings file.
pub fn is_settings_path(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == OsStr::new(SETTINGS_FILE))
}

#[cfg(test)]
mod tests {
    use super::{
        APP_DIRECTORY, AppPaths, LOG_DIRECTORY, LOG_FILE, PREVIOUS_LOG_FILE, SETTINGS_FILE,
        is_settings_path,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    fn sample_root() -> PathBuf {
        PathBuf::from(r"C:\Users\tester\AppData\Local").join(APP_DIRECTORY)
    }

    #[test]
    fn the_layout_matches_adr_0004() {
        let root = sample_root();
        let paths = AppPaths::from_root(root.clone());

        assert_eq!(paths.root, root);
        assert_eq!(paths.settings, root.join(SETTINGS_FILE),);
        assert_eq!(paths.log_directory, root.join(LOG_DIRECTORY));
        assert_eq!(paths.log, root.join(LOG_DIRECTORY).join(LOG_FILE),);
        assert_eq!(
            paths.previous_log,
            root.join(LOG_DIRECTORY).join(PREVIOUS_LOG_FILE),
        );
    }

    #[test]
    fn only_the_settings_file_name_is_recognized() {
        assert!(is_settings_path(&PathBuf::from("settings.json")));
        assert!(is_settings_path(&PathBuf::from(
            r"C:\Anywhere\settings.json"
        )));
        assert!(!is_settings_path(&PathBuf::from("receiver.log")));
        assert!(!is_settings_path(&PathBuf::from("settings.json.tmp")));
    }

    #[test]
    fn ensure_directories_creates_the_log_directory() {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("a2dp-paths-test-{}-{id}", std::process::id()));
        let paths = AppPaths::from_root(root.clone());

        paths.ensure_directories().expect("create directories");
        assert!(paths.root.is_dir());
        assert!(paths.log_directory.is_dir());

        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{AppPaths, LOG_DIRECTORY, LOG_FILE, SETTINGS_FILE};

    #[test]
    #[ignore = "requires an interactive Windows session"]
    fn the_real_local_app_data_path_resolves() {
        let paths = AppPaths::resolve().expect("resolve paths");

        assert!(paths.settings.ends_with(SETTINGS_FILE));
        assert!(paths.log.ends_with(LOG_FILE));
        assert!(paths.log_directory.ends_with(LOG_DIRECTORY));
        eprintln!("application root: {}", paths.root.display());
        eprintln!("settings: {}", paths.settings.display());
        eprintln!("log: {}", paths.log.display());
    }
}
