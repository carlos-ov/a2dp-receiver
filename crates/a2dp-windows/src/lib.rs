//! Windows platform layer for A2DP Receiver.
//!
//! This is the only crate allowed to contain `unsafe` code, WinRT calls, and
//! raw Win32 calls. The WinRT connection objects will be owned by a single
//! worker thread; see `AGENTS.md` for the threading contract.
//!
//! [`com::ComApartment`] initializes the multithreaded apartment every WinRT
//! thread needs, and [`panic::install_panic_hook`] keeps worker and UI panics in
//! the diagnostics log.

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
pub mod a2dp;
#[cfg(windows)]
pub mod audio_endpoint;
#[cfg(windows)]
pub mod com;
#[cfg(windows)]
pub mod locale;
#[cfg(windows)]
pub mod message_box;
#[cfg(windows)]
pub mod os_version;
#[cfg(windows)]
pub mod panic;
#[cfg(windows)]
pub mod paths;
#[cfg(windows)]
pub mod power;
#[cfg(windows)]
pub mod single_instance;
#[cfg(windows)]
pub mod startup;
#[cfg(windows)]
pub mod theme;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod watcher;

#[cfg(windows)]
pub use a2dp::{
    ConnectionError, ConnectionEvent, DEFAULT_OPEN_TIMEOUT, DEFAULT_START_TIMEOUT, OpenOutcome,
    OpenStatus, PlaybackConnection, PlaybackState, create_for,
};
#[cfg(windows)]
pub use audio_endpoint::{
    RenderEndpoint, default_render_endpoint, default_render_endpoint_threaded,
    try_default_render_name,
};
#[cfg(windows)]
pub use com::{ComApartment, ComError, Hresult};
#[cfg(windows)]
pub use locale::{DEFAULT_LOCALE, user_locale_name};
#[cfg(windows)]
pub use message_box::show_error;
#[cfg(windows)]
pub use os_version::{
    MINIMUM_BUILD, VersionError, WindowsVersion, is_supported_windows, windows_version,
};
pub use panic::{PanicReport, catch_panic, install_panic_hook};
#[cfg(windows)]
pub use paths::{
    APP_DIRECTORY, AppPaths, LOG_DIRECTORY, LOG_FILE, PREVIOUS_LOG_FILE, PathError, SETTINGS_FILE,
    is_settings_path,
};
#[cfg(windows)]
pub use power::{PowerError, PowerWatcher, watch_power_resume};
#[cfg(windows)]
pub use single_instance::{
    MUTEX_NAME, SHOW_EVENT_NAME, ShowWatcher, SingleInstance, SingleInstanceError,
    SingleInstanceOutcome, watch_show,
};
#[cfg(windows)]
pub use startup::{
    BACKGROUND_ARGUMENT, RUN_KEY_PATH, StartupError, StartupStatus, VALUE_NAME, command_for,
    is_enabled, set_enabled, startup_command, status,
};
#[cfg(windows)]
pub use theme::{
    LIGHT_THEME_VALUE_NAME, PERSONALIZE_KEY_PATH, Theme, ThemeError, ThemeReading, ThemeWatcher,
    current_theme, watch_themes,
};
#[cfg(windows)]
pub use tray::{BalloonKind, Tray, TrayDevice, TrayError, TrayEvent, TrayLabels, TrayStatus};
#[cfg(windows)]
pub use watcher::{
    EndpointEvent, EndpointWatcher, IS_CONNECTED_PROPERTY, SourceEvent, SourceWatcher,
    UNNAMED_DEVICE, WatcherError, WatcherKind, display_name,
};

/// Whether the crate was compiled for Windows.
#[must_use]
pub const fn is_windows() -> bool {
    cfg!(windows)
}

#[cfg(test)]
mod tests {
    use super::is_windows;

    #[test]
    fn target_matches_expected_platform() {
        assert_eq!(is_windows(), cfg!(windows));
    }
}
