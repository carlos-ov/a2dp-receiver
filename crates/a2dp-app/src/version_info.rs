//! Build-time application version and commit.
//!
//! `build.rs` emits `A2DP_VERSION` and `A2DP_COMMIT`; the release script can
//! override both. `A2DP_VERSION` is the semver used in the UI and diagnostics,
//! while `A2DP_COMMIT` identifies the local build.

/// The build version.
pub const VERSION: &str = env!("A2DP_VERSION");

/// The short commit SHA, or `unknown` when git was unavailable.
pub const COMMIT: &str = env!("A2DP_COMMIT");

/// The version shown to the user, without build metadata.
pub fn display_version() -> String {
    let version = VERSION.split('+').next().unwrap_or(VERSION);
    format!("v{version}")
}

/// The upstream-style startup description for diagnostics.
pub fn startup_description() -> String {
    let windows = a2dp_windows::windows_version().map_or_else(
        |error| format!("unknown ({error})"),
        |version| version.to_string(),
    );

    format!(
        "Application started: version={VERSION}; commit={COMMIT}; architecture={}; Windows={windows}.",
        std::env::consts::ARCH
    )
}

#[cfg(test)]
mod tests {
    use super::{COMMIT, VERSION, display_version, startup_description};

    #[test]
    fn the_version_is_not_empty() {
        assert!(!VERSION.trim().is_empty());
        assert!(!COMMIT.trim().is_empty());
    }

    #[test]
    fn the_display_version_has_a_v_prefix() {
        assert!(display_version().starts_with('v'));
        assert!(!display_version().contains('+'));
    }

    #[test]
    fn the_startup_description_has_context() {
        let description = startup_description();

        assert!(description.contains("version="));
        assert!(description.contains("commit="));
        assert!(description.contains("architecture="));
        assert!(description.contains("Windows="));
    }
}
