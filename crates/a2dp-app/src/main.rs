//! A2DP Receiver application entry point.
//!
//! M0 is a scaffold. The egui shell, tray integration, and worker composition
//! root arrive in APP-01 through APP-03.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Keep the binary runnable without pulling in the UI stack yet. This also
    // proves the composition-root dependency direction in CI.
    let _windows_layer_available = a2dp_windows::is_windows();
    let _version = a2dp_core::VERSION;
}
