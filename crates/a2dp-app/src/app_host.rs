//! Application composition root.
//!
//! Port of `BluetoothAudioReceiver.App.AppHost` without the update checker
//! (ADR-0005). The host owns the worker handle, the settings store, the
//! diagnostic file sink, the current endpoint, and the startup state. It loads
//! settings, starts the worker, and coordinates auto-connect from the saved
//! source.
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
    AppSettings, ConnectionSnapshot, ConnectionState, ConnectionStateMachine, DeviceRecord,
    DiagnosticFileSink, DiagnosticsReport, DiagnosticsSink, SettingsError, SettingsStore,
    StateMessages, UiKey, UiStrings,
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
    /// The connection snapshot changed.
    StateChanged(ConnectionSnapshot),
    /// The source list changed.
    DevicesChanged(Vec<DeviceRecord>),
    /// The worker stopped.
    WorkerStopped,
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
    state: ConnectionSnapshot,
    recent_transitions: VecDeque<String>,
    auto_connect_running: bool,
    auto_connect_handled: bool,
}

impl AppHost {
    /// Starts the host with the real Windows platform.
    pub fn start(paths: AppPaths, strings: Arc<UiStrings>) -> Result<Self, HostError> {
        Self::start_with_platform(WindowsPlatform, paths, strings)
    }

    /// Starts the host with an explicit platform. Tests use a mock.
    pub fn start_with_platform<P: Platform>(
        platform: P,
        paths: AppPaths,
        strings: Arc<UiStrings>,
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

        let fallback = strings.get(UiKey::NoDefaultOutput);
        let endpoint = default_render_endpoint_threaded(fallback);
        log_endpoint(diagnostics.as_ref(), &endpoint);

        let startup_enabled = read_startup_status(diagnostics.as_ref());
        let messages: Arc<dyn StateMessages> = strings.clone();
        let worker = Worker::<P>::spawn(platform, diagnostics.clone(), messages)?;
        if !worker.send(Command::Start) {
            return Err(HostError::WorkerStopped);
        }

        let machine = ConnectionStateMachine::with_messages(strings.clone());
        let state = machine.snapshot().clone();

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
                WorkerEvent::StateChanged(snapshot) => {
                    if !matches!(
                        snapshot.state,
                        ConnectionState::Enabling | ConnectionState::Connecting
                    ) {
                        self.auto_connect_running = false;
                    }
                    self.recent_transitions.push_back(format!(
                        "{:?} (retry {})",
                        snapshot.state, snapshot.retry_attempt
                    ));
                    if self.recent_transitions.len() > 10 {
                        self.recent_transitions.pop_front();
                    }
                    self.state = snapshot.clone();
                    events.push(HostEvent::StateChanged(snapshot));
                }
                WorkerEvent::DevicesChanged(devices) => {
                    self.devices = devices.clone();
                    events.push(HostEvent::DevicesChanged(devices));
                    self.maybe_auto_connect();
                }
                WorkerEvent::Stopped => {
                    self.auto_connect_running = false;
                    events.push(HostEvent::WorkerStopped);
                }
            }
        }

        events
    }

    /// Selects a source, persists it, and asks the worker to connect.
    pub fn select_device(&mut self, device: &DeviceRecord) -> Result<(), HostError> {
        let id = device.id().to_owned();
        let name = device.name().to_owned();
        self.mutate_settings(|current| {
            let mut next = current.clone();
            next.target_device_id = Some(id);
            next.target_device_name = Some(name);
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

    /// Asks the worker to reconnect the current source.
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

    /// The latest connection snapshot.
    pub fn state(&self) -> &ConnectionSnapshot {
        &self.state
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
    /// The report includes the app and Windows versions, the current state and
    /// retry attempt, the recent transitions, and the redacted log. Full device
    /// IDs and user-profile names are hidden; the raw log on disk is unchanged.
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
            self.state.state,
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
    state: ConnectionState,
    running: bool,
) -> Option<DeviceRecord> {
    if running || state == ConnectionState::Connected {
        return None;
    }

    let id = settings
        .target_device_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())?;

    devices.iter().find(|device| device.id() == id).cloned()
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

    #[test]
    fn auto_connect_requires_a_saved_target_that_is_present() {
        let settings = AppSettings {
            target_device_id: Some("id-1".to_owned()),
            target_device_name: Some("Pixel".to_owned()),
        };
        let devices = vec![DeviceRecord::new("id-1", "Pixel")];

        assert_eq!(
            auto_connect_target(
                &settings,
                &devices,
                ConnectionState::WaitingForDevice,
                false
            ),
            Some(DeviceRecord::new("id-1", "Pixel"))
        );
        assert_eq!(
            auto_connect_target(&settings, &devices, ConnectionState::Connected, false),
            None
        );
        assert_eq!(
            auto_connect_target(&settings, &devices, ConnectionState::WaitingForDevice, true),
            None
        );
        assert_eq!(
            auto_connect_target(&settings, &[], ConnectionState::WaitingForDevice, false),
            None
        );
    }

    #[test]
    fn an_absent_or_blank_target_does_not_auto_connect() {
        let devices = vec![DeviceRecord::new("id-1", "Pixel")];

        let absent = AppSettings::default();
        assert_eq!(
            auto_connect_target(&absent, &devices, ConnectionState::WaitingForDevice, false),
            None
        );

        let blank = AppSettings {
            target_device_id: Some("  ".to_owned()),
            target_device_name: None,
        };
        assert_eq!(
            auto_connect_target(&blank, &devices, ConnectionState::WaitingForDevice, false),
            None
        );
    }

    #[test]
    fn settings_mutations_persist_atomically() {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("temp root");
        let report = Arc::new(DiagnosticsReport::new());
        let store = SettingsStore::new(root.join("settings.json"), report);
        let mut settings = AppSettings::default();

        persist_settings(&store, &mut settings, |_| AppSettings {
            target_device_id: Some("id-1".to_owned()),
            target_device_name: Some("Pixel".to_owned()),
        })
        .expect("save");

        let loaded = store.load();
        assert_eq!(loaded.target_device_id.as_deref(), Some("id-1"));
        assert_eq!(loaded.target_device_name.as_deref(), Some("Pixel"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[derive(Clone)]
    struct TestControl {
        source: Arc<Mutex<Option<Sender<SourceEvent>>>>,
        creates: Arc<AtomicUsize>,
    }

    impl TestControl {
        fn new() -> Self {
            Self {
                source: Arc::new(Mutex::new(None)),
                creates: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn emit_source(&self, event: SourceEvent) {
            if let Some(sender) = self.source.lock().expect("source lock").as_ref() {
                let _ = sender.send(event);
            }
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
            _device: &DeviceRecord,
            events: Sender<ConnectionEvent>,
        ) -> Result<Self::Connection, PlatformError> {
            self.control.creates.fetch_add(1, Ordering::SeqCst);
            Ok(TestConnection { _events: events })
        }
    }

    struct TestConnection {
        // Keeps the per-connection channel alive, like the real WinRT handler.
        _events: Sender<ConnectionEvent>,
    }

    impl Connection for TestConnection {
        fn start(&mut self) -> Result<(), PlatformError> {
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

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && host.state().state != ConnectionState::WaitingForDevice {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        control.emit_source(SourceEvent::Added(DeviceRecord::new("id-1", "Pixel")));

        while Instant::now() < deadline && host.state().state != ConnectionState::Connected {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(host.state().state, ConnectionState::Connected);
        assert_eq!(control.creates.load(Ordering::SeqCst), 1);
        assert_eq!(host.settings().target_device_id.as_deref(), Some("id-1"));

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

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && host.state().state != ConnectionState::WaitingForDevice {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        let device = DeviceRecord::new(
            r"\\?\BTHENUM#{0000110a-0000-1000-8000-00805f9b34fb}\SNK",
            "Pixel",
        );
        control.emit_source(SourceEvent::Added(device.clone()));

        while Instant::now() < deadline
            && !host.devices().iter().any(|known| known.id() == device.id())
        {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        host.select_device(&device).expect("select device");
        while Instant::now() < deadline && host.state().state != ConnectionState::Connected {
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(10));
        }

        let report = host.diagnostics_report();
        assert!(report.contains("A2DP Receiver diagnostics"));
        assert!(report.contains("Version: "));
        assert!(report.contains("Windows: "));
        assert!(report.contains("State: Connected"));
        assert!(report.contains("Recent transitions:"));
        assert!(report.contains("Log:"));
        assert!(report.contains("<device:"));
        assert!(!report.contains("BTHENUM"));
        assert!(!report.contains("0000110a"));

        assert!(host.shutdown(Duration::from_secs(2)));
        let _ = std::fs::remove_dir_all(root);
    }
}
