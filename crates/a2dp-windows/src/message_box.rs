//! Native message box for fatal startup errors.
//!
//! The release binary uses the Windows subsystem, so it has no console. A
//! startup failure that happens before the UI exists is reported with a modal
//! message box instead of being silently lost.

use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::PCWSTR;

/// Shows a modal error message box.
pub fn show_error(title: &str, message: &str) {
    let title = wide(title);
    let message = wide(message);

    // SAFETY: both strings are valid null-terminated UTF-16 buffers and the
    // owner window is intentionally null.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
