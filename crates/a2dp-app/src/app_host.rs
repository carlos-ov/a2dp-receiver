//! Application composition root.
//!
//! Port of `BluetoothAudioReceiver.App.AppHost` without the update checker
//! (ADR-0005), extended for multiple simultaneous sources by ADR-0010. The host
//! owns the worker handle, the settings store, the diagnostic file sink, the
//! current endpoint, and the startup state. It loads settings, starts the
//! worker, and auto-connects only the last source the user used.
//!
//! Settings mutations are serialized by a gate, as upstream, and persisted
//! before the corresponding worker command. The auto-connect guard prevents a
//! storm of `SelectAndConnect` commands while one attempt is in progress.
//!
//! # COM
//!
//! The host does not require the caller to initialize COM. The endpoint query
//! uses a short-lived MTA thread and the worker initializes its own apartment.
//! The WinRT objects remain owned by the worker thread.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use a2dp_core::{
    AppSettings, ConnectionSnapshot, ConnectionState, DeviceConnectionSnapshot, DeviceRecord,
    DiagnosticFileSink, DiagnosticsReport, DiagnosticsSink, FormatArg, SettingsError,
    SettingsStore, StateMessages, UiKey, UiStrings,
};
use a2dp_windows::{AppPaths, RenderEndpoint, StartupStatus, default_render_endpoint_threaded};
use thiserror::Error;

use crate::worker::{
    Command, Platform, WindowsPlatform, Worker, WorkerError, WorkerEvent, WorkerHandle,
};

/// A failure while composing or controlling the application.
#[derive(Debug, Error)]
pub enum HostError {
    /// The worker thread could not be started.
    #[error("could not start the Bluetooth worker: {0}")]
    Worker(#[from] WorkerError),

    /// The settings file could not be saved.
    #[error("could not save settings: {0}")]
    Settings(#[from] SettingsError),

    /// The worker has already exited.
    #[error("the Bluetooth worker is not running")]
    WorkerStopped,
}

/// The result of a Start with Windows toggle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupChange {
    /// The resulting startup state.
    pub enabled: bool,
    /// The localized message to show.
    pub message: String,
}

/// An event the UI or tray should react to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// The per-source connection list changed.
    ConnectionsChanged(Vec<DeviceConnectionSnapshot>),
    /// The source list changed.
    DevicesChanged(Vec<DeviceRecord>),
    /// The worker stopped.
    WorkerStopped,
}

/// Where the host resolves the audio endpoint and the startup state.
enum HostEnvironment {
    /// Query Windows: the real audio stack and the startup registry.
    Real,
    /// Use values resolved by the caller; used by the unit tests.
    Fixed {
        endpoint: RenderEndpoint,
        startup_enabled: bool,
    },
}

/// The composed application state and services.
pub struct AppHost {
    worker: WorkerHandle,
    settings_store: SettingsStore,
    settings: AppSettings,
    settings_gate: Mutex<()>,
    diagnostics: Arc<DiagnosticsReport>,
    strings: Arc<UiStrings>,
    file_sink: Option<DiagnosticFileSink>,
    endpoint: RenderEndpoint,
    startup_enabled: bool,
    devices: Vec<DeviceRecord>,
    connections: Vec<DeviceConnectionSnapshot>,
    state: ConnectionSnapshot,
    recent_transitions: VecDeque<String>,
    auto_connect_running: bool,
    auto_connect_handled: bool,
}

impl AppHost {
    /// Starts the host with the real Windows platform.
    pub fn start(paths: AppPaths, strings: Arc<UiStrings>) -> Result<Self, HostError> {
        Self::start_with_environment(WindowsPlatform, paths, strings, HostEnvironment::Real)
    }

    /// Starts the host with an explicit platform and a fixed environment.
    ///
    /// Tests use a mock platform and a synthetic audio endpoint, so a unit test
    /// never touches WinRT, the audio stack, or the startup registry.
    pub fn start_with_platform<P: Platform>(
        platform: P,
        paths: AppPaths,
        strings: Arc<UiStrings>,
    ) -> Result<Self, HostError> {
        let endpoint = RenderEndpoint::fallback(strings.get(UiKey::NoDefaultOutput));
        Self::start_with_environment(
            platform,
            paths,
            strings,
            HostEnvironment::Fixed {
                endpoint,
                startup_enabled: false,
            },
        )
    }

    fn start_with_environment<P: Platform>(
        platform: P,
        paths: AppPaths,
        strings: Arc<UiStrings>,
        environment: HostEnvironment,
    ) -> Result<Self, HostError> {
        let diagnostics = Arc::new(DiagnosticsReport::new());
        let file_sink = match DiagnosticFileSink::new(&diagnostics, &paths.log_directory) {
            Ok(sink) => Some(sink),
            Err(error) => {
                diagnostics.add(format!("Could not start the diagnostic file sink: {error}"));
                None
            }
        };
        diagnostics.add(crate::version_info::startup_description());

        let settings_store = SettingsStore::new(paths.settings.clone(), diagnostics.clone());
        let settings = settings_store.load();

        let (endpoint, startup_enabled) = match environment {
            HostEnvironment::Real => {
                let fallback = strings.get(UiKey::NoDefaultOutput);
                let endpoint = default_render_endpoint_threaded(fallback);
                log_endpoint(diagnostics.as_ref(), &endpoint);
                let startup_enabled = read_startup_status(diagnostics.as_ref());
                (endpoint, startup_enabled)
            }
            HostEnvironment::Fixed {
                endpoint,
                startup_enabled,
            } => {
                log_endpoint(diagnostics.as_ref(), &endpoint);
                (endpoint, startup_enabled)
            }
        };

        let messages: Arc<dyn StateMessages> = strings.clone();
        let worker = Worker::<P>::spawn(platform, diagnostics.clone(), messages)?;
        if !worker.send(Command::Start) {
            return Err(HostError::WorkerStopped);
        }

        let state = ConnectionSnapshot::new(
            ConnectionState::WaitingForDevice,
            strings.get(UiKey::WaitingForSource).to_owned(),
            0,
        );

        Ok(Self {
            worker,
            settings_store,
            settings,
            settings_gate: Mutex::new(()),
            diagnostics,
            strings,
            file_sink,
            endpoint,
            startup_enabled,
            devices: Vec::new(),
            connections: Vec::new(),
            state,
            recent_transitions: VecDeque::new(),
            auto_connect_running: false,
            auto_connect_handled: false,
        })
    }

    /// Drains worker events and runs the auto-connect guard.
    ///
    /// Call this from the UI loop. The returned events are for logging,
    /// notifications, and tray rendering; the accessors already reflect the
    /// latest state.
    pub fn poll(&mut self) -> Vec<HostEvent> {
        let mut events = Vec::new();

        while let Some(event) = self.worker.try_recv() {
            match event {
                WorkerEvent::ConnectionsChanged(connections) => {
                    self.auto_connect_running = connections.iter().any(|connection| {
                        matches!(
                            connection.snapshot.state,
                            ConnectionState::Enabling | ConnectionState::Connecting
                        )
                    });
                    for connection in &connections {
                        self.recent_transitions.push_back(format!(
                            "{}: {:?} (retry {})",
                            connection.device.name(),
                            connection.snapshot.state,
                            connection.snapshot.retry_attempt
                        ));
                    }
                    while self.recent_transitions.len() > 20 {
                        self.recent_transitions.pop_front();
                    }
                    self.connections = connections.clone();
                    self.state = aggregate_state(&self.settings, &self.connections, &self.strings);
                    events.push(HostEvent::ConnectionsChanged(connections));
                }
                WorkerEvent::DevicesChanged(devices) => {
                    self.devices = devices.clone();
                    events.push(HostEvent::DevicesChanged(devices));
                    self.maybe_auto_connect();
                }
                WorkerEvent::Stopped => {
                    self.auto_connect_running = false;
                    self.state = ConnectionSnapshot::new(
                        ConnectionState::Disabled,
                        self.strings.get(UiKey::ReceiverDisabled).to_owned(),
                        0,
                    );
                    events.push(HostEvent::WorkerStopped);
                }
            }
        }

        events
    }

    /// Selects a source, remembers it as the automatic source, and asks the
    /// worker to connect it.
    pub fn select_device(&mut self, device: &DeviceRecord) -> Result<(), HostError> {
        self.mutate_settings(|current| {
            let mut next = current.clone();
            next.remember_device(device);
            next
        })?;

        self.auto_connect_running = true;
        self.auto_connect_handled = true;
        self.diagnostics.add(format!(
            "A2DP source selected by the user: {}.",
            device.name()
        ));
        if !self.worker.send(Command::SelectAndConnect(device.clone())) {
            self.auto_connect_running = false;
            return Err(HostError::WorkerStopped);
        }
        Ok(())
    }

    /// Closes one source and stops its retries.
    ///
    /// The source stays in the saved list, but it is no longer the automatic
    /// source when it was the last one used.
    pub fn disconnect_device(&mut self, id: &str) -> Result<(), HostError> {
        self.mutate_settings(|current| {
            let mut next = current.clone();
            next.clear_last_device(id);
            next
        })?;

        self.diagnostics
            .add(format!("A2DP source disconnect requested: {id}."));
        if self.worker.send(Command::Disconnect(id.to_owned())) {
            Ok(())
        } else {
            Err(HostError::WorkerStopped)
        }
    }

    /// Asks the worker to reconnect every source it knows.
    pub fn reconnect(&mut self) -> Result<(), HostError> {
        if self.worker.send(Command::Reconnect) {
            Ok(())
        } else {
            Err(HostError::WorkerStopped)
        }
    }

    /// Re-queries the default Windows output and logs the upstream messages.
    pub fn refresh_endpoint(&mut self) -> &RenderEndpoint {
        let fallback = self.strings.get(UiKey::NoDefaultOutput);
        self.endpoint = default_render_endpoint_threaded(fallback);
        log_endpoint(self.diagnostics.as_ref(), &self.endpoint);
        &self.endpoint
    }

    /// Enables or disables the startup value.
    ///
    /// A failure is logged, the current state is re-read, and the returned
    /// message is the localized `StartupConfigurationFailed` string.
    pub fn set_start_with_windows(&mut self, enabled: bool) -> StartupChange {
        match a2dp_windows::set_enabled(enabled) {
            Ok(()) => {
                self.startup_enabled = enabled;
                let key = if enabled {
                    UiKey::StartupEnabled
                } else {
                    UiKey::StartupDisabled
                };
                StartupChange {
                    enabled,
                    message: self.strings.get(key).to_owned(),
                }
            }
            Err(error) => {
                self.diagnostics
                    .add(format!("Startup configuration failed: {error}"));
                self.startup_enabled = read_startup_status(self.diagnostics.as_ref());
                StartupChange {
                    enabled: self.startup_enabled,
                    message: self
                        .strings
                        .get(UiKey::StartupConfigurationFailed)
                        .to_owned(),
                }
            }
        }
    }

    /// The aggregate connection snapshot used by the tray and diagnostics.
    pub fn state(&self) -> &ConnectionSnapshot {
        &self.state
    }

    /// The latest per-source connection list, sorted by name.
    pub fn connections(&self) -> &[DeviceConnectionSnapshot] {
        &self.connections
    }

    /// The latest source list, sorted by name.
    pub fn devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    /// The persisted settings.
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// The latest default render endpoint.
    pub fn endpoint(&self) -> &RenderEndpoint {
        &self.endpoint
    }

    /// Whether Start with Windows is currently enabled.
    pub fn startup_enabled(&self) -> bool {
        self.startup_enabled
    }

    /// The shared diagnostics report.
    pub fn diagnostics(&self) -> &Arc<DiagnosticsReport> {
        &self.diagnostics
    }

    /// The selected localized strings.
    pub fn strings(&self) -> &Arc<UiStrings> {
        &self.strings
    }

    /// The active log file, when the file sink started.
    pub fn log_path(&self) -> Option<&Path> {
        self.file_sink
            .as_ref()
            .map(DiagnosticFileSink::current_path)
    }

    /// Builds the redacted report for the diagnostics copy button.
    ///
    /// The report includes the app and Windows versions, the aggregate state,
    /// every source state, the recent transitions, and the redacted log. Full
    /// device IDs and user-profile names are hidden; the raw log on disk is
    /// unchanged.
    pub fn diagnostics_report(&self) -> String {
        let windows = a2dp_windows::windows_version().map_or_else(
            |error| format!("unknown ({error})"),
            |version| version.to_string(),
        );

        let mut report = String::new();
        report.push_str("A2DP Receiver diagnostics\r\n");
        report.push_str(&format!("Version: {}\r\n", crate::version_info::VERSION));
        report.push_str(&format!("Commit: {}\r\n", crate::version_info::COMMIT));
        report.push_str(&format!("Windows: {windows}\r\n"));
        report.push_str(&format!(
            "State: {:?} (retry {})\r\n",
            self.state.state, self.state.retry_attempt
        ));
        report.push_str(&format!("Sources: {}\r\n", self.connections.len()));
        for connection in &self.connections {
            report.push_str(&format!(
                "  {}: {:?} (retry {})\r\n",
                connection.device.name(),
                connection.snapshot.state,
                connection.snapshot.retry_attempt
            ));
        }
        report.push_str("Recent transitions:\r\n");
        if self.recent_transitions.is_empty() {
            report.push_str("  (none)\r\n");
        } else {
            for transition in &self.recent_transitions {
                report.push_str(&format!("  {transition}\r\n"));
            }
        }
        report.push_str("\r\nLog:\r\n");
        report.push_str(&self.diagnostics.to_string());
        a2dp_core::redact(&report)
    }

    /// Stops the worker and flushes the log. Returns `false` on timeout.
    pub fn shutdown(self, timeout: Duration) -> bool {
        self.worker.shutdown(timeout)
    }

    fn mutate_settings<F>(&mut self, mutate: F) -> Result<(), HostError>
    where
        F: FnOnce(&AppSettings) -> AppSettings,
    {
        let _guard = match self.settings_gate.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let result = persist_settings(&self.settings_store, &mut self.settings, mutate);
        if let Err(error) = &result {
            self.diagnostics
                .add(format!("Could not save settings: {error}"));
        }
        result.map_err(HostError::Settings)
    }

    fn maybe_auto_connect(&mut self) {
        if self.auto_connect_handled {
            return;
        }

        let Some(target) = auto_connect_target(
            &self.settings,
            &self.devices,
            &self.connections,
            self.auto_connect_running,
        ) else {
            return;
        };

        self.auto_connect_running = true;
        self.auto_connect_handled = true;
        self.diagnostics
            .add(format!("Automatic A2DP connection for {}.", target.name()));
        if !self.worker.send(Command::SelectAndConnect(target)) {
            self.auto_connect_running = false;
            self.diagnostics
                .add("Automatic connection failed: the Bluetooth worker is not running.");
        }
    }
}

fn persist_settings(
    store: &SettingsStore,
    settings: &mut AppSettings,
    mutate: impl FnOnce(&AppSettings) -> AppSettings,
) -> Result<(), SettingsError> {
    *settings = mutate(settings);
    store.save(settings)
}

fn auto_connect_target(
    settings: &AppSettings,
    devices: &[DeviceRecord],
    connections: &[DeviceConnectionSnapshot],
    running: bool,
) -> Option<DeviceRecord> {
    if running {
        return None;
    }

    let id = settings
        .last_device_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())?;

    if connections.iter().any(|connection| {
        connection.device.id() == id
            && matches!(
                connection.snapshot.state,
                ConnectionState::Enabling
                    | ConnectionState::Connecting
                    | ConnectionState::Connected
            )
    }) {
        return None;
    }

    devices.iter().find(|device| device.id() == id).cloned()
}

fn aggregate_state(
    settings: &AppSettings,
    connections: &[DeviceConnectionSnapshot],
    strings: &UiStrings,
) -> ConnectionSnapshot {
    if connections.is_empty() {
        return ConnectionSnapshot::new(
            ConnectionState::WaitingForDevice,
            strings.get(UiKey::WaitingForSource).to_owned(),
            0,
        );
    }

    let connected: Vec<&DeviceConnectionSnapshot> = connections
        .iter()
        .filter(|connection| connection.snapshot.state == ConnectionState::Connected)
        .collect();
    if !connected.is_empty() {
        let count = connected.len();
        let message = if count == 1 {
            strings.get(UiKey::BluetoothConnected).to_owned()
        } else {
            let count = count.to_string();
            strings
                .format(
                    UiKey::BluetoothConnectedMultiple,
                    &[FormatArg::Text(&count)],
                )
                .unwrap_or_else(|_| strings.get(UiKey::BluetoothConnected).to_owned())
        };
        return ConnectionSnapshot::new(ConnectionState::Connected, message, 0);
    }

    if let Some(recovering) = connections
        .iter()
        .filter(|connection| connection.snapshot.state == ConnectionState::Recovering)
        .max_by_key(|connection| connection.snapshot.retry_attempt)
    {
        return recovering.snapshot.clone();
    }

    if let Some(busy) = connections.iter().find(|connection| {
        matches!(
            connection.snapshot.state,
            ConnectionState::Enabling | ConnectionState::Connecting
        )
    }) {
        return busy.snapshot.clone();
    }

    if let Some(id) = settings.last_device_id.as_deref()
        && let Some(last) = connections
            .iter()
            .find(|connection| connection.device.id() == id)
    {
        return last.snapshot.clone();
    }

    connections[0].snapshot.clone()
}

fn log_endpoint(sink: &dyn DiagnosticsSink, endpoint: &RenderEndpoint) {
    match endpoint.error() {
        Some(error) => sink.add(&format!(
            "Could not query the default Windows output: {error}"
        )),
        None => sink.add(&format!("Default Windows output: '{}'.", endpoint.name())),
    }
}

fn read_startup_status(sink: &dyn DiagnosticsSink) -> bool {
    match a2dp_windows::status() {
        StartupStatus::Enabled => true,
        StartupStatus::Disabled => false,
        StartupStatus::PointsElsewhere {
            registered,
            expected,
        } => {
            sink.add(&format!(
                "Startup entry points to a different executable; registered='{registered}', expected='{expected}'."
            ));
            false
        }
        StartupStatus::Error(error) => {
            sink.add(&format!("Could not query startup status: {error}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::{Connection, PlatformError};
    use a2dp_core::SavedDevice;
    use a2dp_windows::{ConnectionEvent, EndpointEvent, OpenOutcome, PlaybackState, SourceEvent};
    use crossbeam_channel::Sender;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

    fn temp_root() -> std::path::PathBuf {
        let id = NEXT_ROOT.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("a2dp-host-test-{}-{id}", std::process::id()))
    }

    fn english() -> Arc<UiStrings> {
        Arc::new(UiStrings::english().expect("embedded English catalog"))
    }

    fn saved(id: &str, name: &str) -> SavedDevice {
        SavedDevice::new(id, name)
    }

    #[test]
    fn auto_connect_uses_only_the_last_source_that_is_present() {
        let settings = AppSettings {
            saved_devices: vec![saved("id-1", "Pixel"), saved("id-2", "iPhone")],
            last_device_id: Some("id-2".to_owned()),
        };
        let devices = vec![
            DeviceRecord::new("id-1", "Pixel"),
            DeviceRecord::new("id-2", "iPhone"),
        ];

        assert_eq!(
            auto_connect_target(&settings, &devices, &[], false),
            Some(DeviceRecord::new("id-2", "iPhone"))
        );
        assert_eq!(auto_connect_target(&settings, &devices, &[], true), None);
        assert_eq!(
            auto_connect_target(&settings, &[DeviceRecord::new("id-1", "Pixel")], &[], false),
            None
        );
    }

    #[test]
    fn a_connected_or_busy_last_source_does_not_auto_connect_again() {
        let settings = AppSettings {
            saved_devices: vec![saved("id-1", "Pixel")],
            last_device_id: Some("id-1".to_owned()),
        };
        let devices = vec![DeviceRecord::new("id-1", "Pixel")];

        for state in [
            ConnectionState::Enabling,
            ConnectionState::Connecting,
            ConnectionState::Connected,
        ] {
            let connections = vec![DeviceConnectionSnapshot::new(
                DeviceRecord::new("id-1", "Pixel"),
                ConnectionSnapshot::new(state, "message", 0),
            )];

            assert_eq!(
                auto_connect_target(&settings, &devices, &connections, false),
                None,
                "{state:?}"
            );
        }
    }

    #[test]
    fn an_absent_or_blank_last_source_does_not_auto_connect() {
        let devices = vec![DeviceRecord::new("id-1", "Pixel")];

        let absent = AppSettings::default();
        assert_eq!(auto_connect_target(&absent, &devices, &[], false), None);

        let blank = AppSettings {
            saved_devices: vec![saved("id-1", "Pixel")],
            last_device_id: Some("  ".to_owned()),
        };
        assert_eq!(auto_connect_target(&blank, &devices, &[], false), None);
    }

    #[test]
    fn the_aggregate_state_prefers_a_connected_source() {
        let strings = english();
        let settings = AppSettings {
            saved_devices: vec![saved("id-1", "Pixel"), saved("id-2", "iPhone")],
            last_device_id: Some("id-2".to_owned()),
        };
        let connections = vec![
            DeviceConnectionSnapshot::new(
                DeviceRecord::new("id-1", "Pixel"),
                ConnectionSnapshot::new(ConnectionState::Connected, "connected", 0),
            ),
            DeviceConnectionSnapshot::new(
                DeviceRecord::new("id-2", "iPhone"),
                ConnectionSnapshot::new(ConnectionState::Recovering, "lost", 2),
            ),
        ];

        let state = aggregate_state(&settings, &connections, &strings);

        assert_eq!(state.state, ConnectionState::Connected);
        assert_eq!(state.message, strings.get(UiKey::BluetoothConnected));
    }

    #[test]
    fn the_aggregate_state_reports_multiple_connected_sources() {
        let strings = english();
        let connections = vec![
            DeviceConnectionSnapshot::new(
                DeviceRecord::new("id-1", "Pixel"),
                ConnectionSnapshot::new(ConnectionState::Connected, "connected", 0),
            ),
            DeviceConnectionSnapshot::new(
                DeviceRecord::new("id-2", "iPhone"),
                ConnectionSnapshot::new(ConnectionState::Connected, "connected", 0),
            ),
        ];

        let state = aggregate_state(&AppSettings::default(), &connections, &strings);

        assert_eq!(state.state, ConnectionState::Connected);
        assert_eq!(
            state.message,
            "Bluetooth audio is connected from 2 sources."
        );
    }

    #[test]
    fn the_aggregate_state_is_waiting_without_sources() {
        let strings = english();

        let state = aggregate_state(&AppSettings::default(), &[], &strings);

        assert_eq!(state.state, ConnectionState::WaitingForDevice);
        assert_eq!(state.message, strings.get(UiKey::WaitingForSource));
    }

    #[test]
    fn settings_mutations_persist_atomically() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let report = Arc::new(DiagnosticsReport::new());
        let store = SettingsStore::new(root.join("settings.json"), report);
        let mut settings = AppSettings::default();

        persist_settings(&store, &mut settings, |_| {
            let mut next = AppSettings::default();
            next.remember_device(&DeviceRecord::new("id-1", "Pixel"));
            next
        })
        .expect("save");

        let loaded = store.load();
        assert_eq!(loaded.last_device_id.as_deref(), Some("id-1"));
        assert_eq!(loaded.saved_devices, vec![saved("id-1", "Pixel")]);

        let _ = std::fs::remove_dir_all(root);
    }

    #[derive(Clone)]
    struct TestControl {
        source: Arc<Mutex<Option<Sender<SourceEvent>>>>,
        creates: Arc<AtomicUsize>,
        created_ids: Arc<Mutex<Vec<String>>>,
    }

    impl TestControl {
        fn new() -> Self {
            Self {
                source: Arc::new(Mutex::new(None)),
                creates: Arc::new(AtomicUsize::new(0)),
                created_ids: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn emit_source(&self, event: SourceEvent) {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(sender) = self.source.lock().expect("source lock").as_ref() {
                    let _ = sender.send(event);
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "the worker did not start the source watcher"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn created_ids(&self) -> Vec<String> {
            self.created_ids.lock().expect("created ids lock").clone()
        }
    }

    struct TestPlatform {
        control: TestControl,
    }

    impl Platform for TestPlatform {
        type SourceWatcher = ();
        type EndpointWatcher = ();
        type Connection = TestConnection;

        fn start_source_watcher(
            &mut self,
            events: Sender<SourceEvent>,
        ) -> Result<Self::SourceWatcher, PlatformError> {
            *self.control.source.lock().expect("source lock") = Some(events);
            Ok(())
        }

        fn start_endpoint_watcher(
            &mut self,
            _events: Sender<EndpointEvent>,
        ) -> Result<Self::EndpointWatcher, PlatformError> {
            Ok(())
        }

        fn create_connection(
            &mut self,
            device: &DeviceRecord,
            events: Sender<ConnectionEvent>,
        ) -> Result<Self::Connection, PlatformError> {
            self.control.creates.fetch_add(1, Ordering::SeqCst);
            self.control
                .created_ids
                .lock()
                .expect("created ids lock")
                .push(device.id().to_owned());
            Ok(TestConnection { _events: events })
        }
    }

    struct TestConnection {
        // Keeps the per-connection channel alive, like the real WinRT handler.
        _events: Sender<ConnectionEvent>,
    }

    impl Connection for TestConnection {
        fn start(&mut self, _timeout: Duration) -> Result<(), PlatformError> {
            Ok(())
        }

        fn open(&mut self, _timeout: Duration) -> OpenOutcome {
            OpenOutcome::Opened
        }

        fn state(&self) -> Option<PlaybackState> {
            Some(PlaybackState::Opened)
        }

        fn close(&mut self) {}
    }

    fn wait_for_state(host: &mut AppHost, expected: ConnectionState) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && host.state().state != expected {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(host.state().state, expected);
    }

    #[test]
    fn the_host_starts_and_auto_connects_the_saved_source() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let paths = AppPaths::from_root(root.clone());
        std::fs::write(
            &paths.settings,
            r#"{"TargetDeviceId":"id-1","TargetDeviceName":"Pixel"}"#,
        )
        .expect("settings file");

        let control = TestControl::new();
        let mut host = AppHost::start_with_platform(
            TestPlatform {
                control: control.clone(),
            },
            paths,
            english(),
        )
        .expect("host starts");

        wait_for_state(&mut host, ConnectionState::WaitingForDevice);
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));
        wait_for_state(&mut host, ConnectionState::Connected);

        assert_eq!(control.creates.load(Ordering::SeqCst), 1);
        assert_eq!(host.settings().last_device_id.as_deref(), Some("id-1"));
        assert_eq!(host.settings().saved_devices, vec![saved("id-1", "Pixel")]);

        // A later device-list change must not reset the worker's backoff with a
        // second host auto-connect.
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));
        std::thread::sleep(Duration::from_millis(50));
        let _ = host.poll();
        assert_eq!(control.creates.load(Ordering::SeqCst), 1);

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_the_last_saved_source_auto_connects() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let paths = AppPaths::from_root(root.clone());
        std::fs::write(
            &paths.settings,
            r#"{
  "SavedDevices": [
    { "Id": "id-1", "Name": "Pixel" },
    { "Id": "id-2", "Name": "iPhone" }
  ],
  "LastDeviceId": "id-2"
}"#,
        )
        .expect("settings file");

        let control = TestControl::new();
        let mut host = AppHost::start_with_platform(
            TestPlatform {
                control: control.clone(),
            },
            paths,
            english(),
        )
        .expect("host starts");

        wait_for_state(&mut host, ConnectionState::WaitingForDevice);
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-2", "iPhone")));
        wait_for_state(&mut host, ConnectionState::Connected);

        assert_eq!(control.created_ids(), vec!["id-2".to_owned()]);
        assert_eq!(host.connections().len(), 1);
        assert_eq!(host.connections()[0].device.id(), "id-2");

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn selecting_a_second_source_remembers_both() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let paths = AppPaths::from_root(root.clone());
        let control = TestControl::new();
        let mut host = AppHost::start_with_platform(
            TestPlatform {
                control: control.clone(),
            },
            paths,
            english(),
        )
        .expect("host starts");

        wait_for_state(&mut host, ConnectionState::WaitingForDevice);
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-2", "iPhone")));
        std::thread::sleep(Duration::from_millis(50));
        let _ = host.poll();

        host.select_device(&DeviceRecord::new("id-1", "Pixel"))
            .expect("select first");
        wait_for_state(&mut host, ConnectionState::Connected);
        host.select_device(&DeviceRecord::new("id-2", "iPhone"))
            .expect("select second");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && host.connections().len() < 2 {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(host.settings().saved_devices.len(), 2);
        assert_eq!(host.settings().last_device_id.as_deref(), Some("id-2"));
        assert_eq!(host.connections().len(), 2);

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn disconnecting_clears_the_automatic_source_but_keeps_it_saved() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let paths = AppPaths::from_root(root.clone());
        std::fs::write(
            &paths.settings,
            r#"{"TargetDeviceId":"id-1","TargetDeviceName":"Pixel"}"#,
        )
        .expect("settings file");

        let control = TestControl::new();
        let mut host = AppHost::start_with_platform(
            TestPlatform {
                control: control.clone(),
            },
            paths,
            english(),
        )
        .expect("host starts");

        wait_for_state(&mut host, ConnectionState::WaitingForDevice);
        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));
        wait_for_state(&mut host, ConnectionState::Connected);

        host.disconnect_device("id-1").expect("disconnect");

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !host.connections().is_empty() {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(host.connections().is_empty());
        assert_eq!(host.settings().last_device_id, None);
        assert_eq!(host.settings().saved_devices, vec![saved("id-1", "Pixel")]);

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_diagnostics_report_includes_context_and_redacts_device_ids() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let paths = AppPaths::from_root(root.clone());
        let control = TestControl::new();
        let mut host = AppHost::start_with_platform(
            TestPlatform {
                control: control.clone(),
            },
            paths,
            english(),
        )
        .expect("host starts");

        wait_for_state(&mut host, ConnectionState::WaitingForDevice);

        let device = DeviceRecord::new(
            r"\\?\BTHENUM#{0000110a-0000-1000-8000-00805f9b34fb}\SNK",
            "Pixel",
        );
        control.emit_source(SourceEvent::Added(device.clone()));

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && !host.devices().iter().any(|known| known.id() == device.id())
        {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        host.select_device(&device).expect("select device");
        wait_for_state(&mut host, ConnectionState::Connected);

        let report = host.diagnostics_report();
        assert!(report.contains("A2DP Receiver diagnostics"));
        assert!(report.contains("Version: "));
        assert!(report.contains("Windows: "));
        assert!(report.contains("State: Connected"));
        assert!(report.contains("Sources: 1"));
        assert!(report.contains("Recent transitions:"));
        assert!(report.contains("Log:"));
        assert!(report.contains("<device:"));
        assert!(!report.contains("BTHENUM"));
        assert!(!report.contains("0000110a"));

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }
}
