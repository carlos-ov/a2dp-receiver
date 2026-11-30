//! The egui application window and tray integration.
//!
//! The window shows status, source selection, connect/reconnect, the default
//! output, Start with Windows, and the diagnostics expander. Closing the window
//! hides it to the tray; the tray Open item, a balloon click, and the
//! single-instance show event raise it again. The tray Exit item terminates the
//! application. When the tray cannot be created, the window stays visible and
//! closing it exits normally.
//!
//! The window never blocks on WinRT. `logic` polls the host and tray even while
//! the window is hidden, so balloons and the show event still work.

pub mod theme;

use std::sync::Arc;
use std::time::Duration;

use a2dp_core::{
    ConnectionSnapshot, ConnectionState, DeviceRecord, FormatArg, NotificationPolicy,
    TrayNotification, UiKey, UiStrings,
};
use a2dp_windows::{
    BalloonKind, Theme, ThemeReading, ThemeWatcher, Tray, TrayEvent, TrayLabels, TrayStatus,
    current_theme, watch_themes,
};
use crossbeam_channel::Receiver;
use eframe::egui;
use eframe::egui::RichText;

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
    tray: Option<Tray>,
    tray_events: Receiver<TrayEvent>,
    show_events: Receiver<()>,
    notification_policy: NotificationPolicy,
    last_tray_status: Option<TrayStatus>,
    theme: Theme,
    palette: theme::Palette,
    theme_events: Receiver<ThemeReading>,
    _theme_watcher: Option<ThemeWatcher>,
    hidden: bool,
    exiting: bool,
}

impl ReceiverApp {
    /// Creates the window state, the tray, and the initial visibility.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        host: AppHost,
        strings: Arc<UiStrings>,
        show_events: Receiver<()>,
        start_hidden: bool,
    ) -> Self {
        let reference = current_theme();
        let theme = reference.theme();
        if let Some(error) = reference.error() {
            host.diagnostics().add(format!(
                "Could not read the Windows theme preference: {error}"
            ));
        }
        let palette = theme::palette(theme);
        cc.egui_ctx.set_visuals(theme::visuals(theme));

        let (theme_sender, theme_events) = crossbeam_channel::unbounded();
        let theme_watcher = match watch_themes(theme_sender) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                host.diagnostics()
                    .add(format!("Could not watch the Windows theme: {error}"));
                None
            }
        };

        let labels = tray_labels(strings.as_ref());
        let status = tray_status(&host, strings.as_ref());

        // Bridges wake egui when a tray or show event arrives, including while
        // the window is hidden and no regular frame is running.
        let (tray_sender, raw_tray_events) = crossbeam_channel::unbounded();
        let (tray_event_sender, tray_events) = crossbeam_channel::unbounded();
        let tray_ctx = cc.egui_ctx.clone();
        let _ = std::thread::Builder::new()
            .name("a2dp-tray-bridge".to_owned())
            .spawn(move || {
                while let Ok(event) = raw_tray_events.recv() {
                    if tray_event_sender.send(event).is_err() {
                        break;
                    }
                    tray_ctx.request_repaint();
                }
            });

        let (show_event_sender, forwarded_show_events) = crossbeam_channel::unbounded();
        let show_ctx = cc.egui_ctx.clone();
        let _ = std::thread::Builder::new()
            .name("a2dp-show-bridge".to_owned())
            .spawn(move || {
                while show_events.recv().is_ok() {
                    if show_event_sender.send(()).is_err() {
                        break;
                    }
                    show_ctx.request_repaint();
                }
            });

        let (tray, message, hidden) = match Tray::start(labels, status.clone(), tray_sender) {
            Ok(tray) => {
                host.diagnostics()
                    .add("Tray window created; adding the icon.");
                (Some(tray), None, start_hidden)
            }
            Err(error) => {
                host.diagnostics()
                    .add(format!("Could not create the tray icon: {error}"));
                (
                    None,
                    Some((
                        "The tray icon is unavailable; closing the window will exit.".to_owned(),
                        true,
                    )),
                    false,
                )
            }
        };

        if hidden {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
            cc.egui_ctx
                .request_repaint_after(Duration::from_millis(100));
        }

        let selected_id = host.settings().target_device_id.clone();
        Self {
            host: Some(host),
            strings,
            selected_id,
            message,
            tray,
            tray_events,
            show_events: forwarded_show_events,
            notification_policy: NotificationPolicy::new(),
            last_tray_status: Some(status),
            theme,
            palette,
            theme_events,
            _theme_watcher: theme_watcher,
            hidden,
            exiting: false,
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        let mut next_theme = None;
        while let Ok(reading) = self.theme_events.try_recv() {
            if let Some(error) = reading.error()
                && let Some(host) = self.host.as_ref()
            {
                host.diagnostics().add(format!(
                    "Could not read the Windows theme preference: {error}"
                ));
            }
            next_theme = Some(reading.theme());
        }
        if let Some(theme) = next_theme
            && theme != self.theme
        {
            self.theme = theme;
            self.palette = theme::palette(theme);
            ctx.set_visuals(theme::visuals(theme));
        }

        let mut notifications = Vec::new();
        if let Some(host) = self.host.as_mut() {
            for event in host.poll() {
                match event {
                    HostEvent::StateChanged(snapshot) => {
                        let notification = self.notification_policy.evaluate(snapshot.state);
                        notifications.push((snapshot, notification));
                    }
                    HostEvent::DevicesChanged(_) => {}
                    HostEvent::WorkerStopped => {
                        self.message = Some(("The Bluetooth worker stopped.".to_owned(), true));
                    }
                }
            }
        }

        for (snapshot, notification) in notifications {
            match notification {
                TrayNotification::Connected => {
                    self.show_balloon(&snapshot, UiKey::NotifyConnected, BalloonKind::Info);
                }
                TrayNotification::ConnectionLost => {
                    self.show_balloon(&snapshot, UiKey::NotifyConnectionLost, BalloonKind::Warning);
                }
                TrayNotification::None => {}
            }
        }

        self.process_tray_events(ctx);
        self.process_show_events(ctx);
        self.sync_tray_status();
    }

    fn process_tray_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.tray_events.try_recv() {
            match event {
                TrayEvent::Open => self.show_window(ctx),
                TrayEvent::Reconnect => {
                    let error = self.host.as_mut().and_then(|host| host.reconnect().err());
                    if let Some(error) = error {
                        let message = error.to_string();
                        self.show_tray_warning(UiKey::Reconnect, &message);
                        self.message = Some((message, true));
                    }
                }
                TrayEvent::ToggleStartup => {
                    let change = self.host.as_mut().map(|host| {
                        let requested = !host.startup_enabled();
                        (requested, host.set_start_with_windows(requested))
                    });
                    if let Some((requested, change)) = change
                        && change.enabled != requested
                    {
                        let message = change.message;
                        self.show_tray_warning(UiKey::StartupTitle, &message);
                        self.message = Some((message, true));
                    }
                }
                TrayEvent::Exit => {
                    self.exiting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                TrayEvent::CreationFailed(error) => {
                    self.tray = None;
                    if let Some(host) = self.host.as_ref() {
                        host.diagnostics()
                            .add(format!("Tray icon creation failed: {error}"));
                    }
                    self.message = Some((
                        "The tray icon could not be created; closing the window will exit."
                            .to_owned(),
                        true,
                    ));
                    self.show_window(ctx);
                }
            }
        }
    }

    fn process_show_events(&mut self, ctx: &egui::Context) {
        while self.show_events.try_recv().is_ok() {
            self.show_window(ctx);
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if self.exiting || self.tray.is_none() {
            return;
        }

        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.hidden = true;
        ctx.request_repaint();
    }

    fn show_balloon(&self, snapshot: &ConnectionSnapshot, key: UiKey, kind: BalloonKind) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let name = self
            .host
            .as_ref()
            .and_then(|host| host.settings().target_device_name.as_deref())
            .unwrap_or_default();
        let text = self
            .strings
            .format(key, &[FormatArg::Text(name)])
            .unwrap_or_else(|_| self.strings.get(key).to_owned());
        let title = state_label(self.strings.as_ref(), snapshot.state);
        tray.show_balloon(title, text, kind);
    }

    fn show_tray_warning(&self, title_key: UiKey, text: &str) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let title = self.strings.get(title_key).to_owned();
        tray.show_balloon(title, text, BalloonKind::Warning);
    }

    fn sync_tray_status(&mut self) {
        let (Some(host), Some(tray)) = (self.host.as_ref(), self.tray.as_ref()) else {
            return;
        };
        let status = tray_status(host, self.strings.as_ref());
        if self.last_tray_status.as_ref() != Some(&status) {
            tray.set_status(status.clone());
            self.last_tray_status = Some(status);
        }
    }
}

impl eframe::App for ReceiverApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        self.handle_close_request(ctx);
        // Keep polling while hidden so tray and show events still work.
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let Some(host) = self.host.as_mut() else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label("Shutting down...");
            });
            return;
        };

        let strings = self.strings.clone();
        let palette = self.palette;
        let mut selected_id = self.selected_id.clone();
        let mut next_message = self.message.clone();

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some((text, warning)) = next_message.clone() {
                let mut dismiss = false;
                ui.horizontal(|ui| {
                    ui.colored_label(
                        if warning {
                            theme::warning_color(&palette)
                        } else {
                            theme::success_color(&palette)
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

            ui.horizontal(|ui| {
                ui.heading("A2DP Receiver");
                ui.label(
                    RichText::new(crate::version_info::display_version())
                        .size(12.0)
                        .color(palette.text_secondary),
                );
            });
            ui.label(strings.get(UiKey::Subtitle));
            ui.add_space(8.0);

            let snapshot = host.state().clone();
            let state = snapshot.state;
            let target_id = host.settings().target_device_id.clone();
            let target_name = host.settings().target_device_name.clone();
            let has_target = target_id.as_deref().is_some_and(|id| !id.trim().is_empty());
            let devices = host.devices().to_vec();
            let selected_device = selected_id
                .as_ref()
                .and_then(|id| devices.iter().find(|device| device.id() == id).cloned());
            let selected_text = source_text(
                strings.as_ref(),
                &devices,
                selected_id.as_deref(),
                target_name.as_deref(),
            );
            let automatic = automatic_status(strings.as_ref(), target_name.as_deref(), state);
            let action = connect_button(state, has_target, selected_device.is_some());
            let tray_available = self.tray.is_some();
            let mut hide_to_tray = false;

            egui::Frame::group(ui.style())
                .fill(palette.card_background)
                .stroke(egui::Stroke::new(1.0, palette.card_border))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let color = theme::tone_color(state.tone(), &palette);
                    ui.label(RichText::new(&snapshot.message).size(20.0).color(color));
                    ui.add_space(8.0);
                    ui.heading(strings.get(UiKey::SourceTitle));

                    let mut chosen = None;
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
                                    chosen = Some(device.clone());
                                }
                            }
                        });

                    let automatic_color = if state == ConnectionState::Connected {
                        theme::success_color(&palette)
                    } else {
                        palette.text_secondary
                    };
                    ui.label(RichText::new(automatic).size(12.0).color(automatic_color));
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        let (label, enabled, tooltip) = match action {
                            ConnectButton::SelectSource => (
                                strings.get(UiKey::Connect),
                                false,
                                Some(strings.get(UiKey::SelectSource)),
                            ),
                            ConnectButton::WaitingForDetection => (
                                strings.get(UiKey::ConnectNow),
                                false,
                                Some(strings.get(UiKey::SourceNotDetected)),
                            ),
                            ConnectButton::ConnectNow => {
                                (strings.get(UiKey::ConnectNow), true, None)
                            }
                            ConnectButton::Busy => {
                                (strings.get(UiKey::ConnectingButton), false, None)
                            }
                            ConnectButton::Connected => {
                                (strings.get(UiKey::Connected), false, None)
                            }
                        };
                        let connect = ui.add_enabled(enabled, egui::Button::new(label));
                        let connect = match tooltip {
                            Some(tooltip) => connect.on_disabled_hover_text(tooltip),
                            None => connect,
                        };
                        if connect.clicked()
                            && let Some(device) = &selected_device
                        {
                            match host.select_device(device) {
                                Ok(()) => next_message = None,
                                Err(error) => next_message = Some((error.to_string(), true)),
                            }
                        }

                        let can_reconnect = has_target
                            && !matches!(
                                state,
                                ConnectionState::Enabling | ConnectionState::Connecting
                            );
                        if ui
                            .add_enabled(
                                can_reconnect,
                                egui::Button::new(strings.get(UiKey::Reconnect)),
                            )
                            .clicked()
                            && let Err(error) = host.reconnect()
                        {
                            next_message = Some((error.to_string(), true));
                        }

                        if ui.button(strings.get(UiKey::HideToTray)).clicked() && tray_available {
                            hide_to_tray = true;
                        }
                    });

                    if let Some(device) = chosen {
                        let already_active = target_id.as_deref() == Some(device.id())
                            && matches!(
                                state,
                                ConnectionState::Connected
                                    | ConnectionState::Enabling
                                    | ConnectionState::Connecting
                            );
                        if already_active {
                            selected_id = Some(device.id().to_owned());
                        } else {
                            match host.select_device(&device) {
                                Ok(()) => {
                                    selected_id = Some(device.id().to_owned());
                                    next_message = None;
                                }
                                Err(error) => {
                                    next_message = Some((error.to_string(), true));
                                }
                            }
                        }
                    }
                });

            if hide_to_tray {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.hidden = true;
            }

            ui.add_space(8.0);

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
                ui.colored_label(theme::warning_color(&palette), error);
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

/// The primary connection action shown in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectButton {
    /// No source is saved or detected.
    SelectSource,
    /// A source is saved but Windows has not enumerated it.
    WaitingForDetection,
    /// A source is available and the user can force an attempt.
    ConnectNow,
    /// A connection attempt is in progress.
    Busy,
    /// The session is already open.
    Connected,
}

fn connect_button(
    state: ConnectionState,
    has_target: bool,
    has_selected_device: bool,
) -> ConnectButton {
    match state {
        ConnectionState::Connected => ConnectButton::Connected,
        ConnectionState::Enabling | ConnectionState::Connecting => ConnectButton::Busy,
        _ if has_selected_device => ConnectButton::ConnectNow,
        _ if has_target => ConnectButton::WaitingForDetection,
        _ => ConnectButton::SelectSource,
    }
}

fn source_text(
    strings: &UiStrings,
    devices: &[DeviceRecord],
    selected_id: Option<&str>,
    saved_name: Option<&str>,
) -> String {
    if let Some(id) = selected_id
        && let Some(device) = devices.iter().find(|device| device.id() == id)
    {
        return device.name().to_owned();
    }

    saved_name
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| strings.get(UiKey::SelectSource).to_owned())
}

fn automatic_status(
    strings: &UiStrings,
    target_name: Option<&str>,
    state: ConnectionState,
) -> String {
    let Some(name) = target_name.filter(|name| !name.trim().is_empty()) else {
        return strings.get(UiKey::AutoConnectHint).to_owned();
    };

    let key = if state == ConnectionState::Connected {
        UiKey::AutoConnectConnected
    } else {
        UiKey::AutoConnectOn
    };
    strings
        .format(key, &[FormatArg::Text(name)])
        .unwrap_or_else(|_| strings.get(key).to_owned())
}

/// The state label for the tray and window status.
fn state_label(strings: &UiStrings, state: ConnectionState) -> String {
    let key = match state {
        ConnectionState::Connected => UiKey::Connected,
        ConnectionState::Recovering => UiKey::Reconnecting,
        ConnectionState::Disabled => UiKey::Disabled,
        ConnectionState::Enabling | ConnectionState::Connecting => UiKey::PreparingConnection,
        ConnectionState::WaitingForDevice => UiKey::WaitingForDevice,
    };
    strings.get(key).to_owned()
}

fn tray_labels(strings: &UiStrings) -> TrayLabels {
    TrayLabels {
        open: strings.get(UiKey::Open).to_owned(),
        reconnect: strings.get(UiKey::Reconnect).to_owned(),
        start_with_windows: strings.get(UiKey::StartWithWindows).to_owned(),
        exit: strings.get(UiKey::Exit).to_owned(),
    }
}

fn tray_status(host: &AppHost, strings: &UiStrings) -> TrayStatus {
    TrayStatus {
        tooltip: tooltip_for(strings, host.state().state),
        device_header: device_header_for(strings, host.settings().target_device_name.as_deref()),
        startup_enabled: host.startup_enabled(),
    }
}

fn tooltip_for(strings: &UiStrings, state: ConnectionState) -> String {
    let label = state_label(strings, state);
    strings
        .format(UiKey::TrayTooltipFormat, &[FormatArg::Text(&label)])
        .unwrap_or_else(|_| format!("A2DP Receiver - {label}"))
}

fn device_header_for(strings: &UiStrings, name: Option<&str>) -> String {
    name.filter(|name| !name.trim().is_empty())
        .and_then(|name| {
            strings
                .format(UiKey::TrayDeviceHeader, &[FormatArg::Text(name)])
                .ok()
        })
        .unwrap_or_else(|| strings.get(UiKey::TrayNoDevice).to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        ConnectButton, INITIAL_SIZE, MINIMUM_SIZE, automatic_status, connect_button,
        device_header_for, source_text, state_label, tooltip_for, tray_labels,
    };
    use a2dp_core::{ConnectionState, DeviceRecord, Locale, UiKey, UiStrings};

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

    #[test]
    fn the_tray_tooltip_uses_the_product_name_and_state() {
        let strings = UiStrings::english().expect("embedded English catalog");

        assert_eq!(
            tooltip_for(&strings, ConnectionState::Connected),
            "A2DP Receiver - Connected"
        );
        assert_eq!(
            tooltip_for(&strings, ConnectionState::WaitingForDevice),
            "A2DP Receiver - Waiting for the device"
        );
    }

    #[test]
    fn the_tray_header_uses_the_saved_name_or_the_no_device_text() {
        let strings = UiStrings::english().expect("embedded English catalog");

        assert_eq!(
            device_header_for(&strings, Some("Pixel 9")),
            "Source: Pixel 9"
        );
        assert_eq!(device_header_for(&strings, None), "No source selected");
        assert_eq!(
            device_header_for(&strings, Some("   ")),
            "No source selected"
        );
    }

    #[test]
    fn the_tray_labels_are_localized() {
        let strings = UiStrings::english().expect("embedded English catalog");
        let labels = tray_labels(&strings);

        assert_eq!(labels.open, "Open");
        assert_eq!(labels.reconnect, "Reconnect");
        assert_eq!(labels.exit, "Exit");
        assert!(!labels.start_with_windows.is_empty());
    }

    #[test]
    fn the_tray_text_is_localized_in_portuguese() {
        let strings = UiStrings::load(Locale::Portuguese).expect("embedded Portuguese catalog");

        assert_eq!(
            tooltip_for(&strings, ConnectionState::Connected),
            "A2DP Receiver - Conectado"
        );
        assert_eq!(device_header_for(&strings, Some("Pixel")), "Origem: Pixel");
        assert_eq!(
            device_header_for(&strings, None),
            "Nenhuma origem selecionada"
        );
        assert_eq!(tray_labels(&strings).open, "Abrir");
    }

    #[test]
    fn the_source_text_prefers_the_detected_name_then_the_saved_name() {
        let strings = UiStrings::english().expect("embedded English catalog");
        let devices = vec![DeviceRecord::new("id-1", "Pixel 9")];

        assert_eq!(
            source_text(&strings, &devices, Some("id-1"), Some("Old name")),
            "Pixel 9"
        );
        assert_eq!(
            source_text(&strings, &devices, Some("id-2"), Some("Saved phone")),
            "Saved phone"
        );
        assert_eq!(
            source_text(&strings, &devices, Some("id-2"), None),
            strings.get(UiKey::SelectSource)
        );
        assert_eq!(
            source_text(&strings, &[], None, Some("   ")),
            strings.get(UiKey::SelectSource)
        );
    }

    #[test]
    fn the_connect_button_reflects_the_connection_state() {
        assert_eq!(
            connect_button(ConnectionState::Connected, true, true),
            ConnectButton::Connected
        );
        assert_eq!(
            connect_button(ConnectionState::Enabling, true, true),
            ConnectButton::Busy
        );
        assert_eq!(
            connect_button(ConnectionState::Connecting, true, true),
            ConnectButton::Busy
        );
        assert_eq!(
            connect_button(ConnectionState::WaitingForDevice, true, true),
            ConnectButton::ConnectNow
        );
        assert_eq!(
            connect_button(ConnectionState::Recovering, true, true),
            ConnectButton::ConnectNow
        );
        assert_eq!(
            connect_button(ConnectionState::WaitingForDevice, true, false),
            ConnectButton::WaitingForDetection
        );
        assert_eq!(
            connect_button(ConnectionState::Disabled, false, false),
            ConnectButton::SelectSource
        );
    }

    #[test]
    fn the_automatic_status_is_localized_and_state_aware() {
        let english = UiStrings::english().expect("embedded English catalog");
        assert_eq!(
            automatic_status(&english, Some("Pixel"), ConnectionState::Connected),
            "Connected to Pixel. Automatic connection is on."
        );
        assert_eq!(
            automatic_status(&english, Some("Pixel"), ConnectionState::Recovering),
            "A2DP Receiver will connect Pixel automatically."
        );
        assert_eq!(
            automatic_status(&english, None, ConnectionState::Disabled),
            "Select a source once; A2DP Receiver connects it automatically from then on."
        );

        let portuguese = UiStrings::load(Locale::Portuguese).expect("embedded Portuguese catalog");
        assert_eq!(
            automatic_status(&portuguese, Some("Pixel"), ConnectionState::Connected),
            "Conectado a Pixel. A conexão automática está ativada."
        );
        assert_eq!(
            automatic_status(
                &portuguese,
                Some("Pixel"),
                ConnectionState::WaitingForDevice
            ),
            "O A2DP Receiver conectará Pixel automaticamente."
        );
    }
}
