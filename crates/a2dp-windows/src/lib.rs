//! Windows platform layer for A2DP Receiver.
//!
//! This is the only crate allowed to contain `unsafe` code, WinRT calls, and
//! raw Win32 calls. The WinRT connection objects will be owned by a single
//! worker thread; see `AGENTS.md` for the threading contract.
//!
//! M0 only establishes the crate boundary. COM initialization and the
//! `AudioPlaybackConnection` lifecycle arrive in WIN-01 and WIN-03.

#![deny(unsafe_op_in_unsafe_fn)]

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
