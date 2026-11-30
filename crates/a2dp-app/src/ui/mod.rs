//! The egui application window and tray integration.
//!
//! The window shows the aggregate status, one row per source, the default
//! output, Start with Windows, and the diagnostics expander. Each source row
//! shows its own state and offers Connect, Reconnect, or Disconnect, so several
//! phones can be managed independently (ADR-0010). Closing the window hides it
//! to the tray; the tray Open item, a balloon click, and the single-instance
//! show event raise it again. The tray Exit item terminates the application.
//! When the tray cannot be created, the window stays visible and closing it
//! exits normally.
//!
//! The window never blocks on WinRT. `logic` polls the host and tray even while
//! the window is hidden, so balloons and the show event still work.

pub mod theme;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use a2dp_core::{
    ConnectionSnapshot, ConnectionState, DeviceCatalog, DeviceConnectionSnapshot, DeviceRecord,
    FormatArg, NotificationPolicy, SavedDevice, TrayNotification, UiKey, UiStrings,
};
use a2dp_windows::{
    BalloonKind, Theme, ThemeReading, ThemeWatcher, Tray, TrayDevice, TrayEvent, TrayLabels,
    TrayStatus, current_theme, watch_themes,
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
    message: Option<(String, bool)>,
    tray: Option<Tray>,
    tray_events: Receiver<TrayEvent>,
    show_events: Receiver<()>,
    notifications: HashMap<String, NotificationPolicy>,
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

        Self {
            host: Some(host),
            strings,
            message,
            tray,
            tray_events,
            show_events: forwarded_show_events,
            notifications: HashMap::new(),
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
                    HostEvent::ConnectionsChanged(connections) => {
                        for connection in &connections {
                            let policy = self
                                .notifications
                                .entry(connection.device.id().to_owned())
                                .or_default();
                            let notification = policy.evaluate(connection.snapshot.state);
                            if notification != TrayNotification::None {
                                notifications.push((
                                    connection.device.clone(),
                                    connection.snapshot.clone(),
                                    notification,
                                ));
                            }
                        }

                        // A source without a session starts from scratch next
                        // time, so a later connection raises its own balloon.
                        let active: HashSet<&str> =
                            connections.iter().map(|item| item.device.id()).collect();
                        self.notifications
                            .retain(|id, _| active.contains(id.as_str()));
                    }
                    HostEvent::DevicesChanged(_) => {}
                    HostEvent::WorkerStopped => {
                        self.message = Some(("The Bluetooth worker stopped.".to_owned(), true));
                    }
                }
            }
        }

        for (device, snapshot, notification) in notifications {
            match notification {
                TrayNotification::Connected => {
                    self.show_balloon(
                        &device,
                        &snapshot,
                        UiKey::NotifyConnected,
                        BalloonKind::Info,
                    );
                }
                TrayNotification::ConnectionLost => {
                    self.show_balloon(
                        &device,
                        &snapshot,
                        UiKey::NotifyConnectionLost,
                        BalloonKind::Warning,
                    );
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
                TrayEvent::DeviceAction { id, connect } => {
                    let error = self.device_action(&id, connect).err();
                    if let Some(error) = error {
                        let message = error.to_string();
                        let key = if connect {
                            UiKey::Connect
                        } else {
                            UiKey::Disconnect
                        };
                        self.show_tray_warning(key, &message);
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

    fn device_action(&mut self, id: &str, connect: bool) -> Result<(), crate::app_host::HostError> {
        let Some(host) = self.host.as_mut() else {
            return Ok(());
        };

        if connect {
            match device_record(host, id) {
                Some(device) => host.select_device(&device),
                None => Ok(()),
            }
        } else {
            host.disconnect_device(id)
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

    fn show_balloon(
        &self,
        device: &DeviceRecord,
        snapshot: &ConnectionSnapshot,
        key: UiKey,
        kind: BalloonKind,
    ) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let text = self
            .strings
            .format(key, &[FormatArg::Text(device.name())])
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
            let rows = device_rows(
                host.devices(),
                &host.settings().saved_devices,
                host.connections(),
                host.settings().last_device_id.as_deref(),
            );
            let automatic = rows.iter().find(|row| row.automatic);
            let automatic_status = automatic_status(
                strings.as_ref(),
                automatic.map(|row| row.device.name()),
                automatic.and_then(|row| row.state),
            );
            let has_sessions = !host.connections().is_empty();
            let tray_available = self.tray.is_some();
            let mut hide_to_tray = false;

            egui::Frame::group(ui.style())
                .fill(palette.card_background)
                .stroke(egui::Stroke::new(1.0, palette.card_border))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let color = theme::tone_color(snapshot.state.tone(), &palette);
                    ui.label(RichText::new(&snapshot.message).size(20.0).color(color));
                    ui.add_space(8.0);
                    ui.heading(strings.get(UiKey::SourcesTitle));

                    if rows.is_empty() {
                        ui.label(strings.get(UiKey::SelectSource));
                    }

                    for row in &rows {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(row.device.name()).strong());
                                    if row.automatic {
                                        ui.label(
                                            RichText::new(strings.get(UiKey::AutomaticSource))
                                                .size(11.0)
                                                .color(palette.text_secondary),
                                        );
                                    }
                                });
                                let state_text = row_state_text(strings.as_ref(), row);
                                let state_color =
                                    row.state.map_or(palette.text_secondary, |state| {
                                        theme::tone_color(state.tone(), &palette)
                                    });
                                ui.label(RichText::new(state_text).size(12.0).color(state_color));
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if row.state.is_some() {
                                        if ui.button(strings.get(UiKey::Disconnect)).clicked() {
                                            match host.disconnect_device(row.device.id()) {
                                                Ok(()) => next_message = None,
                                                Err(error) => {
                                                    next_message = Some((error.to_string(), true));
                                                }
                                            }
                                        }

                                        let busy = matches!(
                                            row.state,
                                            Some(
                                                ConnectionState::Enabling
                                                    | ConnectionState::Connecting
                                            )
                                        );
                                        if ui
                                            .add_enabled(
                                                !busy,
                                                egui::Button::new(strings.get(UiKey::Reconnect)),
                                            )
                                            .clicked()
                                        {
                                            match host.select_device(&row.device) {
                                                Ok(()) => next_message = None,
                                                Err(error) => {
                                                    next_message = Some((error.to_string(), true));
                                                }
                                            }
                                        }
                                    } else {
                                        let response = ui.add_enabled(
                                            row.detected,
                                            egui::Button::new(strings.get(UiKey::Connect)),
                                        );
                                        let response = if row.detected {
                                            response
                                        } else {
                                            response.on_disabled_hover_text(
                                                strings.get(UiKey::SourceNotDetected),
                                            )
                                        };
                                        if response.clicked() {
                                            match host.select_device(&row.device) {
                                                Ok(()) => next_message = None,
                                                Err(error) => {
                                                    next_message = Some((error.to_string(), true));
                                                }
                                            }
                                        }
                                    }
                                },
                            );
                        });
                        ui.separator();
                    }

                    let automatic_color = if automatic.and_then(|row| row.state)
                        == Some(ConnectionState::Connected)
                    {
                        theme::success_color(&palette)
                    } else {
                        palette.text_secondary
                    };
                    ui.label(
                        RichText::new(automatic_status)
                            .size(12.0)
                            .color(automatic_color),
                    );
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                has_sessions,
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

/// One source as shown in the window and the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceRow {
    device: DeviceRecord,
    state: Option<ConnectionState>,
    message: Option<String>,
    detected: bool,
    saved: bool,
    automatic: bool,
}

/// Merges the detected, saved, and active sources into one sorted list.
///
/// A saved source stays visible when Windows has not detected it, and a source
/// with an active session stays visible even if the watcher has just removed
/// it. Duplicate IDs collapse into one row; the detected name wins over the
/// saved name because [`DeviceCatalog`] upserts by ID.
fn device_rows(
    devices: &[DeviceRecord],
    saved: &[SavedDevice],
    connections: &[DeviceConnectionSnapshot],
    last_device_id: Option<&str>,
) -> Vec<DeviceRow> {
    let mut catalog = DeviceCatalog::new();
    for device in devices {
        catalog.upsert(device.clone());
    }
    for device in saved {
        catalog.upsert(device.record());
    }
    for connection in connections {
        catalog.upsert(connection.device.clone());
    }

    catalog
        .sorted()
        .into_iter()
        .map(|device| {
            let connection = connections
                .iter()
                .find(|connection| connection.device.id() == device.id());
            DeviceRow {
                detected: devices.iter().any(|known| known.id() == device.id()),
                saved: saved.iter().any(|known| known.id == device.id()),
                automatic: last_device_id == Some(device.id()),
                state: connection.map(|connection| connection.snapshot.state),
                message: connection.map(|connection| connection.snapshot.message.clone()),
                device,
            }
        })
        .collect()
}

/// Finds a detected or saved source by ID.
fn device_record(host: &AppHost, id: &str) -> Option<DeviceRecord> {
    host.devices()
        .iter()
        .find(|device| device.id() == id)
        .cloned()
        .or_else(|| host.settings().saved_device(id).map(SavedDevice::record))
}

/// The short state text for one source row.
fn row_state_text(strings: &UiStrings, row: &DeviceRow) -> String {
    match row.state {
        Some(ConnectionState::Recovering) => row
            .message
            .clone()
            .unwrap_or_else(|| state_label(strings, ConnectionState::Recovering)),
        Some(state) => state_label(strings, state),
        None if row.saved && !row.detected => strings.get(UiKey::WaitingForDevice).to_owned(),
        None => strings.get(UiKey::NotConnected).to_owned(),
    }
}

fn automatic_status(
    strings: &UiStrings,
    target_name: Option<&str>,
    target_state: Option<ConnectionState>,
) -> String {
    let Some(name) = target_name.filter(|name| !name.trim().is_empty()) else {
        return strings.get(UiKey::AutoConnectHint).to_owned();
    };

    let key = if target_state == Some(ConnectionState::Connected) {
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
    let rows = device_rows(
        host.devices(),
        &host.settings().saved_devices,
        host.connections(),
        host.settings().last_device_id.as_deref(),
    );
    let names: Vec<&str> = rows.iter().map(|row| row.device.name()).collect();
    let devices = rows
        .iter()
        .map(|row| TrayDevice {
            id: row.device.id().to_owned(),
            label: tray_device_label(strings, row),
            connected: row.state == Some(ConnectionState::Connected),
        })
        .collect();

    TrayStatus {
        tooltip: tooltip_for(strings, host.state().state),
        device_header: device_header_for(strings, &names),
        startup_enabled: host.startup_enabled(),
        devices,
    }
}

fn tray_device_label(strings: &UiStrings, row: &DeviceRow) -> String {
    let state = row_state_text(strings, row);
    strings
        .format(
            UiKey::TrayDeviceFormat,
            &[FormatArg::Text(row.device.name()), FormatArg::Text(&state)],
        )
        .unwrap_or_else(|_| format!("{} ({state})", row.device.name()))
}

fn tooltip_for(strings: &UiStrings, state: ConnectionState) -> String {
    let label = state_label(strings, state);
    strings
        .format(UiKey::TrayTooltipFormat, &[FormatArg::Text(&label)])
        .unwrap_or_else(|_| format!("A2DP Receiver - {label}"))
}

fn device_header_for(strings: &UiStrings, names: &[&str]) -> String {
    match names {
        [] => strings.get(UiKey::TrayNoDevice).to_owned(),
        [name] => strings
            .format(UiKey::TrayDeviceHeader, &[FormatArg::Text(name)])
            .unwrap_or_else(|_| (*name).to_owned()),
        names => {
            let joined = names.join(", ");
            strings
                .format(UiKey::TraySourcesHeader, &[FormatArg::Text(&joined)])
                .unwrap_or(joined)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceRow, INITIAL_SIZE, MINIMUM_SIZE, automatic_status, device_header_for, device_rows,
        row_state_text, state_label, tooltip_for, tray_device_label, tray_labels,
    };
    use a2dp_core::{
        ConnectionSnapshot, ConnectionState, DeviceConnectionSnapshot, DeviceRecord, Locale,
        SavedDevice, UiKey, UiStrings,
    };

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
    fn the_tray_header_uses_the_names_or_the_no_device_text() {
        let strings = UiStrings::english().expect("embedded English catalog");

        assert_eq!(device_header_for(&strings, &["Pixel 9"]), "Source: Pixel 9");
        assert_eq!(
            device_header_for(&strings, &["Pixel 9", "iPhone"]),
            "Sources: Pixel 9, iPhone"
        );
        assert_eq!(device_header_for(&strings, &[]), "No source selected");
        assert_eq!(device_header_for(&strings, &["   "]), "Source:    ");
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
        assert_eq!(device_header_for(&strings, &["Pixel"]), "Origem: Pixel");
        assert_eq!(
            device_header_for(&strings, &["Pixel", "iPhone"]),
            "Origens: Pixel, iPhone"
        );
        assert_eq!(
            device_header_for(&strings, &[]),
            "Nenhuma origem selecionada"
        );
        assert_eq!(tray_labels(&strings).open, "Abrir");
    }

    #[test]
    fn device_rows_merge_detected_saved_and_active_sources() {
        let devices = vec![DeviceRecord::new("id-1", "Pixel 9")];
        let saved = vec![
            SavedDevice::new("id-1", "Old name"),
            SavedDevice::new("id-2", "iPhone"),
        ];
        let connections = vec![DeviceConnectionSnapshot::new(
            DeviceRecord::new("id-1", "Pixel 9"),
            ConnectionSnapshot::new(ConnectionState::Connected, "connected", 0),
        )];

        let rows = device_rows(&devices, &saved, &connections, Some("id-2"));

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].device.name(), "iPhone");
        assert!(rows[0].saved);
        assert!(!rows[0].detected);
        assert!(rows[0].automatic);
        assert_eq!(rows[0].state, None);
        assert_eq!(rows[1].device.name(), "Pixel 9");
        assert!(rows[1].detected);
        assert!(rows[1].saved);
        assert!(!rows[1].automatic);
        assert_eq!(rows[1].state, Some(ConnectionState::Connected));
    }

    #[test]
    fn a_source_with_only_a_session_is_still_listed() {
        let connections = vec![DeviceConnectionSnapshot::new(
            DeviceRecord::new("id-9", "Tablet"),
            ConnectionSnapshot::new(ConnectionState::Recovering, "lost", 2),
        )];

        let rows = device_rows(&[], &[], &connections, None);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].device.id(), "id-9");
        assert!(!rows[0].detected);
        assert!(!rows[0].saved);
        assert_eq!(rows[0].state, Some(ConnectionState::Recovering));
    }

    #[test]
    fn row_state_text_distinguishes_absent_saved_and_idle_sources() {
        let strings = UiStrings::english().expect("embedded English catalog");
        let connected = row(
            "Pixel",
            Some(ConnectionState::Connected),
            Some("connected"),
            true,
            true,
        );
        let recovering = row(
            "Pixel",
            Some(ConnectionState::Recovering),
            Some("Connection lost. Retrying in 5s."),
            true,
            true,
        );
        let absent = row("Pixel", None, None, false, true);
        let idle = row("Pixel", None, None, true, true);

        assert_eq!(row_state_text(&strings, &connected), "Connected");
        assert_eq!(
            row_state_text(&strings, &recovering),
            "Connection lost. Retrying in 5s."
        );
        assert_eq!(
            row_state_text(&strings, &absent),
            strings.get(UiKey::WaitingForDevice)
        );
        assert_eq!(
            row_state_text(&strings, &idle),
            strings.get(UiKey::NotConnected)
        );
    }

    #[test]
    fn the_tray_device_label_includes_the_state() {
        let strings = UiStrings::english().expect("embedded English catalog");
        let connected = row(
            "Pixel",
            Some(ConnectionState::Connected),
            Some("connected"),
            true,
            true,
        );

        assert_eq!(tray_device_label(&strings, &connected), "Pixel (Connected)");
    }

    #[test]
    fn the_automatic_status_is_localized_and_state_aware() {
        let english = UiStrings::english().expect("embedded English catalog");
        assert_eq!(
            automatic_status(&english, Some("Pixel"), Some(ConnectionState::Connected)),
            "Connected to Pixel. Automatic connection is on."
        );
        assert_eq!(
            automatic_status(&english, Some("Pixel"), Some(ConnectionState::Recovering)),
            "A2DP Receiver will connect Pixel automatically."
        );
        assert_eq!(
            automatic_status(&english, None, None),
            "Select a source once; A2DP Receiver connects it automatically from then on."
        );

        let portuguese = UiStrings::load(Locale::Portuguese).expect("embedded Portuguese catalog");
        assert_eq!(
            automatic_status(&portuguese, Some("Pixel"), Some(ConnectionState::Connected)),
            "Conectado a Pixel. A conexão automática está ativada."
        );
        assert_eq!(
            automatic_status(
                &portuguese,
                Some("Pixel"),
                Some(ConnectionState::WaitingForDevice)
            ),
            "O A2DP Receiver conectará Pixel automaticamente."
        );
    }

    fn row(
        name: &str,
        state: Option<ConnectionState>,
        message: Option<&str>,
        detected: bool,
        saved: bool,
    ) -> DeviceRow {
        DeviceRow {
            device: DeviceRecord::new("id-1", name),
            state,
            message: message.map(str::to_owned),
            detected,
            saved,
            automatic: false,
        }
    }
}
