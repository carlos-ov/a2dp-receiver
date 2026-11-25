//! The egui application window.
//!
//! APP-03 shell: status, source selection, connect/reconnect, default output,
//! Start with Windows, and the diagnostics expander. The tray, close-to-hide,
//! and balloon wiring arrive in APP-05; the palette and locale selection arrive
//! in APP-06.
//!
//! The UI never blocks on WinRT. It polls [`AppHost`] each frame and sends
//! commands; the worker performs the long operations.

use std::sync::Arc;
use std::time::Duration;

use a2dp_core::{ConnectionState, ConnectionTone, UiKey, UiStrings};
use eframe::egui;
use eframe::egui::{Color32, RichText};

use crate::app_host::{AppHost, HostEvent};

/// The initial window size from AGENTS.md.
pub const INITIAL_SIZE: [f32; 2] = [720.0, 640.0];

/// The minimum window size.
///
/// The upstream XAML says 560x420 while its test matrix says 600x480; the port
/// uses the test-matrix value, which is the larger, safer minimum.
pub const MINIMUM_SIZE: [f32; 2] = [600.0, 480.0];

/// The application window.
pub struct ReceiverApp {
    host: Option<AppHost>,
    strings: Arc<UiStrings>,
    selected_id: Option<String>,
    message: Option<(String, bool)>,
}

impl ReceiverApp {
    /// Creates the window state.
    pub fn new(_cc: &eframe::CreationContext<'_>, host: AppHost, strings: Arc<UiStrings>) -> Self {
        let selected_id = host.settings().target_device_id.clone();
        Self {
            host: Some(host),
            strings,
            selected_id,
            message: None,
        }
    }
}

impl eframe::App for ReceiverApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Poll worker events at a bounded rate so the UI stays responsive without
        // a busy loop. The worker itself is event-driven.
        ui.ctx().request_repaint_after(Duration::from_millis(100));

        let mut message = self.message.clone();
        if let Some(host) = self.host.as_mut() {
            for event in host.poll() {
                if matches!(event, HostEvent::WorkerStopped) {
                    message = Some(("The Bluetooth worker stopped.".to_owned(), true));
                }
            }
        }

        let Some(host) = self.host.as_mut() else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label("Shutting down...");
            });
            return;
        };

        let strings = self.strings.clone();
        let mut selected_id = self.selected_id.clone();
        let mut next_message = message.clone();

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some((text, warning)) = next_message.clone() {
                let mut dismiss = false;
                ui.horizontal(|ui| {
                    ui.colored_label(
                        if warning {
                            warning_color()
                        } else {
                            copied_color()
                        },
                        &text,
                    );
                    if ui.button("×").clicked() {
                        dismiss = true;
                    }
                });
                if dismiss {
                    next_message = None;
                }
                ui.separator();
            }

            ui.heading("A2DP Receiver");
            ui.label(strings.get(UiKey::Subtitle));
            ui.add_space(8.0);

            let snapshot = host.state();
            let color = tone_color(snapshot.state.tone());
            ui.label(RichText::new(&snapshot.message).size(20.0).color(color));
            ui.add_space(4.0);

            ui.separator();
            ui.heading(strings.get(UiKey::SourceTitle));

            let devices = host.devices().to_vec();
            let selected_device = selected_id
                .as_ref()
                .and_then(|id| devices.iter().find(|device| device.id() == id).cloned());
            let selected_text = selected_device.as_ref().map_or_else(
                || strings.get(UiKey::SelectSource).to_owned(),
                |device| device.name().to_owned(),
            );

            egui::ComboBox::from_id_salt("source")
                .selected_text(selected_text)
                .width(360.0)
                .show_ui(ui, |ui| {
                    if devices.is_empty() {
                        ui.label(strings.get(UiKey::SelectSource));
                    }
                    for device in &devices {
                        let selected = selected_id.as_deref() == Some(device.id());
                        if ui.selectable_label(selected, device.name()).clicked() {
                            selected_id = Some(device.id().to_owned());
                        }
                    }
                });

            ui.horizontal(|ui| {
                let connect = ui.add_enabled(
                    selected_device.is_some(),
                    egui::Button::new(strings.get(UiKey::Connect)),
                );
                if connect.clicked()
                    && let Some(device) = &selected_device
                {
                    match host.select_device(device) {
                        Ok(()) => next_message = None,
                        Err(error) => next_message = Some((error.to_string(), true)),
                    }
                }

                if ui.button(strings.get(UiKey::Reconnect)).clicked()
                    && let Err(error) = host.reconnect()
                {
                    next_message = Some((error.to_string(), true));
                }
            });

            ui.separator();
            ui.heading(strings.get(UiKey::OutputLabel));
            let endpoint_name = host.endpoint().name().to_owned();
            let endpoint_error = host.endpoint().error().map(ToString::to_string);
            ui.horizontal(|ui| {
                ui.label(endpoint_name);
                if ui.button(strings.get(UiKey::Refresh)).clicked() {
                    let _ = host.refresh_endpoint();
                }
            });
            if let Some(error) = endpoint_error {
                ui.colored_label(warning_color(), error);
            }

            ui.separator();
            ui.heading(strings.get(UiKey::PreferencesTitle));
            let mut startup = host.startup_enabled();
            if ui
                .checkbox(&mut startup, strings.get(UiKey::StartWithWindows))
                .changed()
            {
                let change = host.set_start_with_windows(startup);
                if change.enabled != startup {
                    next_message = Some((change.message, true));
                }
            }

            ui.separator();
            egui::CollapsingHeader::new(strings.get(UiKey::Diagnostics))
                .default_open(false)
                .show(ui, |ui| {
                    if ui.button(strings.get(UiKey::CopyDiagnostics)).clicked() {
                        let report = host.diagnostics_report();
                        ui.ctx().copy_text(report);
                        next_message = Some((strings.get(UiKey::Copied).to_owned(), false));
                    }
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for entry in host.diagnostics().entries() {
                                ui.monospace(entry);
                            }
                        });
                });
        });

        self.selected_id = selected_id;
        self.message = next_message;
    }
}

impl Drop for ReceiverApp {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            let _ = host.shutdown(Duration::from_secs(5));
        }
    }
}

fn tone_color(tone: ConnectionTone) -> Color32 {
    match tone {
        ConnectionTone::Ok => Color32::from_rgb(52, 168, 83),
        ConnectionTone::Warning => Color32::from_rgb(230, 150, 40),
        ConnectionTone::Progress => Color32::from_rgb(66, 133, 244),
        ConnectionTone::Neutral => Color32::GRAY,
    }
}

fn warning_color() -> Color32 {
    Color32::from_rgb(230, 150, 40)
}

fn copied_color() -> Color32 {
    Color32::from_rgb(52, 168, 83)
}

/// The state label for the tray and window status. Kept here so APP-05 can
/// reuse the same mapping without duplicating the match.
pub fn state_label(strings: &UiStrings, state: ConnectionState) -> String {
    let key = match state {
        ConnectionState::Connected => UiKey::Connected,
        ConnectionState::Recovering => UiKey::Reconnecting,
        ConnectionState::Disabled => UiKey::Disabled,
        ConnectionState::Enabling | ConnectionState::Connecting => UiKey::PreparingConnection,
        ConnectionState::WaitingForDevice => UiKey::WaitingForDevice,
    };
    strings.get(key).to_owned()
}

#[cfg(test)]
mod tests {
    use super::{INITIAL_SIZE, MINIMUM_SIZE, state_label};
    use a2dp_core::{ConnectionState, UiStrings};

    #[test]
    fn the_window_sizes_match_the_decisions() {
        assert_eq!(INITIAL_SIZE, [720.0, 640.0]);
        assert_eq!(MINIMUM_SIZE, [600.0, 480.0]);
    }

    #[test]
    fn every_state_has_a_label() {
        let strings = UiStrings::english().expect("embedded English catalog");
        for state in ConnectionState::ALL {
            assert!(!state_label(&strings, state).is_empty(), "{state:?}");
        }
    }
}
