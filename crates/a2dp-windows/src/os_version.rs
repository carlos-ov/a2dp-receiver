//! Windows version detection for the Windows 11 gate.
//!
//! `GetVersionExW` is filtered by the application manifest and reports the
//! declared compatibility version, so this port uses `RtlGetVersion`, which
//! returns the real build. The application requires Windows 11 build 22000 or
//! later; the app reports the error at startup.

use thiserror::Error;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

/// The first Windows 11 build.
pub const MINIMUM_BUILD: u32 = 22_000;

/// The reported Windows version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsVersion {
    /// The major version.
    pub major: u32,
    /// The minor version.
    pub minor: u32,
    /// The build number.
    pub build: u32,
}

impl WindowsVersion {
    /// Whether this version is Windows 11 or later.
    pub fn is_supported(&self) -> bool {
        self.major > 10 || (self.major == 10 && self.build >= MINIMUM_BUILD)
    }
}

impl std::fmt::Display for WindowsVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.build)
    }
}

/// A failure while reading the Windows version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum VersionError {
    /// `RtlGetVersion` returned a failure status.
    #[error("RtlGetVersion failed with status 0x{0:08X}")]
    Call(u32),
}

/// Reads the real Windows version through `RtlGetVersion`.
pub fn windows_version() -> Result<WindowsVersion, VersionError> {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };

    // SAFETY: `info` is a valid, correctly sized OSVERSIONINFOW.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status.0 < 0 {
        return Err(VersionError::Call(status.0 as u32));
    }

    Ok(WindowsVersion {
        major: info.dwMajorVersion,
        minor: info.dwMinorVersion,
        build: info.dwBuildNumber,
    })
}

/// Whether the current machine satisfies the Windows 11 requirement.
///
/// A version query failure is treated as unsupported so the app refuses to
/// start on an unknown platform.
pub fn is_supported_windows() -> bool {
    windows_version()
        .map(|version| version.is_supported())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{MINIMUM_BUILD, WindowsVersion, windows_version};

    fn version(major: u32, minor: u32, build: u32) -> WindowsVersion {
        WindowsVersion {
            major,
            minor,
            build,
        }
    }

    #[test]
    fn the_minimum_build_is_windows_11() {
        assert_eq!(MINIMUM_BUILD, 22_000);
    }

    #[test]
    fn windows_11_and_later_are_supported() {
        assert!(version(10, 0, 22_000).is_supported());
        assert!(version(10, 0, 26_100).is_supported());
        assert!(version(11, 0, 22_000).is_supported());
    }

    #[test]
    fn older_and_unknown_versions_are_rejected() {
        assert!(!version(10, 0, 21_999).is_supported());
        assert!(!version(6, 3, 9_600).is_supported());
        assert!(!version(10, 0, 19_045).is_supported());
    }

    #[test]
    fn the_version_formats_as_major_minor_build() {
        assert_eq!(version(10, 0, 26_100).to_string(), "10.0.26100");
    }

    #[test]
    fn the_current_version_can_be_read() {
        let version = windows_version().expect("RtlGetVersion");

        assert!(version.major >= 6);
        assert!(version.build > 0);
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{is_supported_windows, windows_version};

    #[test]
    #[ignore = "requires a Windows 11 machine for a positive result"]
    fn the_real_version_meets_the_windows_11_gate() {
        let version = windows_version().expect("RtlGetVersion");

        eprintln!("Windows version: {version}");
        assert!(
            is_supported_windows(),
            "this machine is below Windows 11 build 22000"
        );
    }
}
