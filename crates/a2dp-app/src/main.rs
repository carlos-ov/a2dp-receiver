//! A2DP Receiver application entry point.
//!
//! APP-01 provides the worker actor in the library. The composition root, UI,
//! tray, and diagnostics panel arrive in APP-02 through APP-06.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Keep the binary runnable without pulling in the UI stack yet. APP-03 will
    // initialize the main-thread MTA with `ComApartment`, call
    // `a2dp_windows::is_supported_windows`, report a localized error if needed,
    // and start `AppHost`.
    let _windows_layer_available = a2dp_windows::is_windows();
    let _version = a2dp_core::VERSION;
    let _worker_config = a2dp_app::worker::WorkerConfig::default();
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
