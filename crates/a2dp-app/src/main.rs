//! A2DP Receiver application entry point.
//!
//! M0 is a scaffold. The egui shell, tray integration, and worker composition
//! root arrive in APP-01 through APP-03.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Keep the binary runnable without pulling in the UI stack yet. APP-02 will
    // call `a2dp_windows::is_supported_windows` and report a localized error
    // before starting the worker and UI.
    let _windows_layer_available = a2dp_windows::is_windows();
    let _version = a2dp_core::VERSION;
}

#[cfg(test)]
mod tests {
    const MANIFEST: &str = include_str!("../assets/app.manifest");

    #[test]
    fn the_manifest_declares_windows_compatibility_and_dpi() {
        assert!(MANIFEST.contains("8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a"));
        assert!(MANIFEST.contains("PerMonitorV2"));
        assert!(MANIFEST.contains("longPathAware"));
        assert!(MANIFEST.contains("asInvoker"));
    }

    #[test]
    fn the_manifest_identity_matches_the_product() {
        assert!(MANIFEST.contains("name=\"A2DPReceiver\""));
        assert!(MANIFEST.contains("processorArchitecture=\"amd64\""));
    }
}
