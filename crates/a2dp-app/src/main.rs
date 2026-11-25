//! A2DP Receiver application entry point.
//!
//! The binary performs the Windows 11 gate, claims the single-instance mutex,
//! resolves the application folders, creates the [`AppHost`], and runs the egui
//! window. The tray, show-event handling, and close-to-hide behavior arrive in
//! APP-05; the locale selection and palette arrive in APP-06.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use a2dp_app::app_host::AppHost;
use a2dp_app::ui::{INITIAL_SIZE, MINIMUM_SIZE, ReceiverApp};
use a2dp_core::UiStrings;
use a2dp_windows::{
    AppPaths, SingleInstance, SingleInstanceOutcome, is_supported_windows, show_error,
};

fn main() {
    if !is_supported_windows() {
        show_error(
            "A2DP Receiver",
            "A2DP Receiver requires Windows 11 build 22000 or later.",
        );
        return;
    }

    let instance = match SingleInstance::acquire() {
        SingleInstanceOutcome::Acquired(instance) => Some(instance),
        SingleInstanceOutcome::AlreadyRunning => return,
        // The upstream continues without the guard; losing it only permits a
        // second copy, which is less harmful than refusing to start.
        SingleInstanceOutcome::Degraded(_) => None,
    };

    let paths = match AppPaths::resolve() {
        Ok(paths) => paths,
        Err(error) => {
            show_error(
                "A2DP Receiver",
                &format!("Could not resolve the application folders: {error}"),
            );
            return;
        }
    };

    // The user locale selects the catalog; unsupported tags fall back to
    // English, and every pt* tag shares the neutral Portuguese catalog.
    let locale_tag = a2dp_windows::user_locale_name();
    let strings = match UiStrings::for_tag(&locale_tag) {
        Ok(strings) => Arc::new(strings),
        Err(error) => {
            show_error(
                "A2DP Receiver",
                &format!("Could not load the user interface strings: {error}"),
            );
            return;
        }
    };

    let host = match AppHost::start(paths, strings.clone()) {
        Ok(host) => host,
        Err(error) => {
            show_error(
                "A2DP Receiver",
                &format!("The receiver could not start: {error}"),
            );
            return;
        }
    };
    host.diagnostics().add(format!("UI locale: {locale_tag}"));

    let (show_sender, show_receiver) = crossbeam_channel::unbounded();
    let show_watcher = match a2dp_windows::watch_show(show_sender) {
        Ok(watcher) => Some(watcher),
        Err(error) => {
            host.diagnostics()
                .add(format!("Could not watch the show event: {error}"));
            None
        }
    };
    let start_hidden = std::env::args().any(|arg| arg.eq_ignore_ascii_case("--background"));

    let title = format!(
        "A2DP Receiver {}",
        a2dp_app::version_info::display_version()
    );
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(title.clone())
            .with_inner_size(INITIAL_SIZE)
            .with_min_inner_size(MINIMUM_SIZE),
        ..Default::default()
    };

    let result = eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(ReceiverApp::new(
                cc,
                host,
                strings,
                show_receiver,
                start_hidden,
            )))
        }),
    );

    drop(show_watcher);

    if let Err(error) = result {
        show_error(
            "A2DP Receiver",
            &format!("Could not start the window: {error}"),
        );
    }

    // Release the single-instance mutex on the thread that acquired it.
    drop(instance);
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
