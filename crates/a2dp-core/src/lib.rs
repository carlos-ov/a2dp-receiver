//! Pure domain logic for A2DP Receiver.
//!
//! This crate must not depend on Windows APIs. It is built and tested on Linux
//! CI as well as on Windows. All platform interaction belongs in
//! `a2dp-windows`.
//!
//! The modules listed in `AGENTS.md` are added milestone by milestone. This
//! scaffold only establishes the crate boundary and the lint contract.

#![forbid(unsafe_code)]

pub mod device;
pub mod diagnostics;
pub mod health;
pub mod i18n;
pub mod log_file;
pub mod notification;
pub mod reconnect;
pub mod redact;
pub mod settings;
pub mod state;
pub mod version;

pub use device::{DeviceCatalog, DeviceRecord};
pub use diagnostics::{
    DEFAULT_CAPACITY, DEFAULT_SUBSCRIPTION_CAPACITY, DiagnosticsClock, DiagnosticsError,
    DiagnosticsReport, DiagnosticsSink, DiagnosticsSubscription, SystemClock, format_timestamp,
};
pub use health::{ConnectionHealthPolicy, DEFAULT_STRIKES_REQUIRED, HealthError};
pub use i18n::{FormatArg, FormatError, I18nError, Locale, UiKey, UiStrings};
pub use log_file::{CURRENT_LOG_FILE, DiagnosticFileSink, MAXIMUM_LOG_BYTES, PREVIOUS_LOG_FILE};
pub use notification::{NotificationPolicy, TrayNotification};
pub use reconnect::{DEFAULT_DELAYS, ReconnectError, ReconnectPolicy};
pub use redact::redact;
pub use settings::{AppSettings, SavedDevice, SettingsError, SettingsStore};
pub use state::{
    ConnectionSnapshot, ConnectionState, ConnectionStateMachine, ConnectionTone,
    DeviceConnectionSnapshot, EnglishStateMessages, StateMessages,
};
pub use version::{AppVersion, VersionError};

/// Version reported by diagnostics and the about panel.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
