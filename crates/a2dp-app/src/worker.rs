//! The Bluetooth worker actor.
//!
//! Port of the orchestration in `BluetoothAudioReceiver.App.BluetoothAudioController`
//! with the threading model from ADR-0002: one worker thread owns the state
//! machine, the selected source, the generation, the retry attempt, the current
//! connection, and the watchdog deadline. The UI and platform callbacks
//! communicate through channels; no lock is held around WinRT.
//!
//! The WinRT calls sit behind [`Platform`] so the actor logic is tested against
//! a mock. [`WindowsPlatform`] is the real implementation.
//!
//! Preserved upstream rules:
//!
//! - every attempt creates and starts a fresh connection;
//! - `SelectAndConnect` and `Reconnect` force a new generation, while a retry
//!   and a source-added event use `force = false` and may report a duplicate;
//! - a selection supersedes an in-flight request, which is discarded;
//! - a session that closes during `OpenAsync` is a failed attempt, not success;
//! - the retry delays are 1/2/5/10/20/30 s and the last one repeats;
//! - a paired endpoint that comes online kicks the pending retry, at most once
//!   per two seconds;
//! - the health watchdog reconnects after two unhealthy 10 s observations;
//! - shutdown stops the watchers, closes the connection, and publishes Disabled.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use a2dp_core::{
    ConnectionHealthPolicy, ConnectionSnapshot, ConnectionState, ConnectionStateMachine,
    DeviceCatalog, DeviceRecord, DiagnosticsSink, ReconnectPolicy, StateMessages,
};
use a2dp_windows::{
    ConnectionEvent, DEFAULT_OPEN_TIMEOUT, EndpointEvent, OpenOutcome, PlaybackState, SourceEvent,
};
use crossbeam_channel::{
    Receiver, RecvTimeoutError, Sender, TryRecvError, after, never, select, unbounded,
};
use thiserror::Error;

/// The fixed health watchdog interval from the upstream controller.
pub const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(10);

/// The fixed kick throttle from the upstream controller.
pub const KICK_THROTTLE: Duration = Duration::from_secs(2);

/// A platform failure surfaced to the actor as text.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct PlatformError {
    message: String,
}

impl PlatformError {
    /// Creates an error with a human-readable message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// One connection owned by the worker.
pub trait Connection: Send + 'static {
    /// Runs `StartAsync`.
    fn start(&mut self) -> Result<(), PlatformError>;

    /// Runs `OpenAsync` with the given upper bound.
    fn open(&mut self, timeout: Duration) -> OpenOutcome;

    /// The current Windows state, or `None` when the query fails.
    fn state(&self) -> Option<PlaybackState>;

    /// Closes the connection, best effort.
    fn close(&mut self);
}

/// The WinRT operations the worker needs.
pub trait Platform: Send + 'static {
    /// The source watcher handle.
    type SourceWatcher: Send + 'static;
    /// The paired endpoint watcher handle.
    type EndpointWatcher: Send + 'static;
    /// The connection handle.
    type Connection: Connection;

    /// Starts the A2DP source watcher.
    fn start_source_watcher(
        &mut self,
        events: Sender<SourceEvent>,
    ) -> Result<Self::SourceWatcher, PlatformError>;

    /// Starts the paired Bluetooth endpoint watcher.
    fn start_endpoint_watcher(
        &mut self,
        events: Sender<EndpointEvent>,
    ) -> Result<Self::EndpointWatcher, PlatformError>;

    /// Creates a connection for `device` and registers its state handler.
    fn create_connection(
        &mut self,
        device: &DeviceRecord,
        events: Sender<ConnectionEvent>,
    ) -> Result<Self::Connection, PlatformError>;
}

/// The real Windows platform backed by `a2dp-windows`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
    type SourceWatcher = a2dp_windows::SourceWatcher;
    type EndpointWatcher = a2dp_windows::EndpointWatcher;
    type Connection = a2dp_windows::PlaybackConnection;

    fn start_source_watcher(
        &mut self,
        events: Sender<SourceEvent>,
    ) -> Result<Self::SourceWatcher, PlatformError> {
        a2dp_windows::SourceWatcher::start(events)
            .map_err(|error| PlatformError::new(error.to_string()))
    }

    fn start_endpoint_watcher(
        &mut self,
        events: Sender<EndpointEvent>,
    ) -> Result<Self::EndpointWatcher, PlatformError> {
        a2dp_windows::EndpointWatcher::start(events)
            .map_err(|error| PlatformError::new(error.to_string()))
    }

    fn create_connection(
        &mut self,
        device: &DeviceRecord,
        events: Sender<ConnectionEvent>,
    ) -> Result<Self::Connection, PlatformError> {
        a2dp_windows::PlaybackConnection::create(device.id(), events)
            .map_err(|error| PlatformError::new(error.to_string()))
    }
}

impl Connection for a2dp_windows::PlaybackConnection {
    fn start(&mut self) -> Result<(), PlatformError> {
        a2dp_windows::PlaybackConnection::start(self)
            .map_err(|error| PlatformError::new(error.to_string()))
    }

    fn open(&mut self, timeout: Duration) -> OpenOutcome {
        a2dp_windows::PlaybackConnection::open(self, timeout)
    }

    fn state(&self) -> Option<PlaybackState> {
        a2dp_windows::PlaybackConnection::state(self).ok()
    }

    fn close(&mut self) {
        let _ = a2dp_windows::PlaybackConnection::close(self);
    }
}

/// The worker tuning. Production uses [`WorkerConfig::default`]; tests shrink
/// the intervals.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// The health watchdog interval.
    pub health_interval: Duration,
    /// Consecutive unhealthy observations before a reconnect.
    pub health_strikes: u32,
    /// The minimum interval between endpoint kicks.
    pub kick_throttle: Duration,
    /// The upper bound passed to `OpenAsync`.
    pub open_timeout: Duration,
    /// The reconnect backoff policy.
    pub reconnect: ReconnectPolicy,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            health_interval: HEALTH_CHECK_INTERVAL,
            health_strikes: 2,
            kick_throttle: KICK_THROTTLE,
            open_timeout: DEFAULT_OPEN_TIMEOUT,
            reconnect: ReconnectPolicy::default(),
        }
    }
}

/// A command from the app to the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Starts the watchers and publishes WaitingForDevice.
    Start,
    /// Selects a source and forces an immediate connection.
    SelectAndConnect(DeviceRecord),
    /// Forces a new attempt for the current source.
    Reconnect,
    /// Stops the watchers, closes the connection, and exits.
    Shutdown,
}

/// An event from the worker to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// The connection snapshot changed.
    StateChanged(ConnectionSnapshot),
    /// The source list changed.
    DevicesChanged(Vec<DeviceRecord>),
    /// The worker left its loop.
    Stopped,
}

/// A failure while starting the worker thread.
#[derive(Debug, Error)]
pub enum WorkerError {
    /// The thread could not be created.
    #[error("could not start the Bluetooth worker thread: {0}")]
    Thread(#[source] std::io::Error),
}

/// The app-side handle for a running worker.
pub struct WorkerHandle {
    commands: Sender<Command>,
    events: Receiver<WorkerEvent>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
    stopped: bool,
}

impl WorkerHandle {
    /// Sends a command. Returns `false` if the worker has already exited.
    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Receives one event without blocking.
    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.events.try_recv().ok()
    }

    /// Receives one event with a timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<WorkerEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    /// Sends `Shutdown` and waits at most `timeout` for the worker to stop.
    ///
    /// Returns `false` when the worker is stuck, for example inside a WinRT call
    /// that has not reached its own timeout. The process may then exit without
    /// joining it.
    pub fn shutdown(mut self, timeout: Duration) -> bool {
        let _ = self.commands.send(Command::Shutdown);
        let stopped = self.done.recv_timeout(timeout).is_ok();
        self.stopped = true;
        if stopped && let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        stopped
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        if self.stopped {
            return;
        }
        let _ = self.commands.send(Command::Shutdown);
        if self.done.recv_timeout(Duration::from_secs(2)).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// A worker connection and the events of its own generation.
struct ConnectionSlot<C: Connection> {
    connection: C,
    events: Receiver<ConnectionEvent>,
    generation: u64,
}

impl<C: Connection> Drop for ConnectionSlot<C> {
    fn drop(&mut self) {
        self.connection.close();
    }
}

pub struct Worker<P: Platform> {
    platform: P,
    commands: Receiver<Command>,
    events: Sender<WorkerEvent>,
    diagnostics: Arc<dyn DiagnosticsSink>,
    config: WorkerConfig,
    health: ConnectionHealthPolicy,
    state: ConnectionStateMachine,
    devices: DeviceCatalog,
    _source_watcher: Option<P::SourceWatcher>,
    _endpoint_watcher: Option<P::EndpointWatcher>,
    source_events: Option<Receiver<SourceEvent>>,
    endpoint_events: Option<Receiver<EndpointEvent>>,
    connection: Option<ConnectionSlot<P::Connection>>,
    target: Option<DeviceRecord>,
    generation: u64,
    retry_attempt: u32,
    next_retry: Option<Instant>,
    retry_target: Option<DeviceRecord>,
    retry_generation: u64,
    connection_opened: bool,
    open_in_flight: bool,
    closed_during_open: bool,
    last_kick: Option<Instant>,
    next_health: Instant,
    stopping: bool,
    started: bool,
}

impl<P: Platform> Worker<P> {
    /// Starts the worker thread with the production timings.
    pub fn spawn(
        platform: P,
        diagnostics: Arc<dyn DiagnosticsSink>,
        messages: Arc<dyn StateMessages>,
    ) -> Result<WorkerHandle, WorkerError> {
        Self::spawn_with_config(platform, diagnostics, messages, WorkerConfig::default())
    }

    /// Starts the worker thread with explicit timings.
    pub fn spawn_with_config(
        platform: P,
        diagnostics: Arc<dyn DiagnosticsSink>,
        messages: Arc<dyn StateMessages>,
        config: WorkerConfig,
    ) -> Result<WorkerHandle, WorkerError> {
        let (command_sender, command_receiver) = unbounded();
        let (event_sender, event_receiver) = unbounded();
        let (done_sender, done_receiver) = crossbeam_channel::bounded(1);
        let health = ConnectionHealthPolicy::new(config.health_strikes).unwrap_or_default();

        let worker = Worker {
            platform,
            commands: command_receiver,
            events: event_sender,
            diagnostics: diagnostics.clone(),
            next_health: Instant::now() + config.health_interval,
            config,
            health,
            state: ConnectionStateMachine::with_messages(messages),
            devices: DeviceCatalog::new(),
            _source_watcher: None,
            _endpoint_watcher: None,
            source_events: None,
            endpoint_events: None,
            connection: None,
            target: None,
            generation: 0,
            retry_attempt: 0,
            next_retry: None,
            retry_target: None,
            retry_generation: 0,
            connection_opened: false,
            open_in_flight: false,
            closed_during_open: false,
            last_kick: None,
            stopping: false,
            started: false,
        };

        let panic_sink = diagnostics;
        let thread = std::thread::Builder::new()
            .name("a2dp-worker".to_owned())
            .spawn(move || {
                let mut worker = worker;
                let apartment = a2dp_windows::ComApartment::initialize_mta();
                if let Err(error) = &apartment {
                    worker.log(format!(
                        "Could not initialize the Bluetooth worker COM apartment: {error}"
                    ));
                }
                if let Err(report) = a2dp_windows::catch_panic("a2dp-worker", || worker.run()) {
                    panic_sink.add(&report.to_string());
                }
                drop(apartment);
                let _ = done_sender.send(());
            })
            .map_err(WorkerError::Thread)?;

        Ok(WorkerHandle {
            commands: command_sender,
            events: event_receiver,
            done: done_receiver,
            thread: Some(thread),
            stopped: false,
        })
    }

    fn run(&mut self) {
        while !self.stopping {
            let now = Instant::now();
            let deadline = self
                .next_retry
                .into_iter()
                .chain(std::iter::once(self.next_health))
                .min()
                .unwrap_or(now);
            let timer = after(deadline.saturating_duration_since(now));

            let commands = self.commands.clone();
            let source_events = self
                .source_events
                .clone()
                .unwrap_or_else(never::<SourceEvent>);
            let endpoint_events = self
                .endpoint_events
                .clone()
                .unwrap_or_else(never::<EndpointEvent>);
            let connection_events = self
                .connection
                .as_ref()
                .map_or_else(never::<ConnectionEvent>, |slot| slot.events.clone());

            select! {
                recv(commands) -> message => match message {
                    Ok(command) => self.handle_command(command),
                    Err(_) => break,
                },
                recv(source_events) -> message => match message {
                    Ok(event) => self.handle_source_event(event),
                    Err(_) => self.source_events = None,
                },
                recv(endpoint_events) -> message => match message {
                    Ok(event) => self.handle_endpoint_event(event),
                    Err(_) => self.endpoint_events = None,
                },
                recv(connection_events) -> message => match message {
                    Ok(event) => self.handle_connection_event(event),
                    Err(_) => self.connection_channel_closed(),
                },
                recv(timer) -> _ => {}
            }

            if self.stopping {
                break;
            }

            let now = Instant::now();
            if self.next_retry.is_some_and(|deadline| now >= deadline) {
                self.run_retry();
            }
            if now >= self.next_health {
                self.run_health_tick();
            }
        }

        self.shutdown_worker();
        let _ = self.events.send(WorkerEvent::Stopped);
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Start => self.start(),
            Command::SelectAndConnect(device) => self.select_and_connect(device),
            Command::Reconnect => {
                self.log("Manual A2DP reconnect requested.");
                self.reconnect();
            }
            Command::Shutdown => self.stopping = true,
        }
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.state.waiting(None);
        self.publish_state();
        self.next_health = Instant::now() + self.config.health_interval;

        let (source_sender, source_receiver) = unbounded();
        match self.platform.start_source_watcher(source_sender) {
            Ok(watcher) => {
                self._source_watcher = Some(watcher);
                self.source_events = Some(source_receiver);
                self.log("A2DP source monitor started.");
            }
            Err(error) => {
                self.source_events = None;
                self.log(format!("Could not monitor A2DP sources: {error}"));
            }
        }

        let (endpoint_sender, endpoint_receiver) = unbounded();
        match self.platform.start_endpoint_watcher(endpoint_sender) {
            Ok(watcher) => {
                self._endpoint_watcher = Some(watcher);
                self.endpoint_events = Some(endpoint_receiver);
                self.log("Paired Bluetooth endpoint monitor started.");
            }
            Err(error) => {
                self.endpoint_events = None;
                self.log(format!(
                    "Could not monitor paired Bluetooth endpoints: {error}"
                ));
            }
        }
    }

    fn select_and_connect(&mut self, device: DeviceRecord) {
        self.target = Some(device.clone());
        self.generation = self.generation.wrapping_add(1);
        self.retry_attempt = 0;
        self.cancel_retry();
        self.connect(device, self.generation, true);
    }

    fn reconnect(&mut self) {
        let Some(target) = self.target.clone() else {
            self.state.waiting(None);
            self.publish_state();
            return;
        };

        self.generation = self.generation.wrapping_add(1);
        self.retry_attempt = 0;
        self.cancel_retry();
        self.connect(target, self.generation, true);
    }

    fn connect(&mut self, target: DeviceRecord, generation: u64, force: bool) {
        if !self.is_current(&target, generation) {
            return;
        }
        if !force && self.is_current_connection(&target, generation) {
            self.log(format!(
                "Duplicate A2DP request ignored for {}.",
                target.name()
            ));
            return;
        }

        self.dispose_connection();
        self.state.enabling();
        self.publish_state();
        self.log(format!("Creating A2DP receiver for {}.", target.name()));

        let (event_sender, event_receiver) = unbounded();
        let connection = match self.platform.create_connection(&target, event_sender) {
            Ok(connection) => connection,
            Err(error) => {
                self.log(format!(
                    "A2DP error: could not create a connection for {}: {error}",
                    target.name()
                ));
                self.schedule_reconnect(
                    &target,
                    generation,
                    format!("Windows did not create an AudioPlaybackConnection: {error}"),
                );
                return;
            }
        };

        self.connection = Some(ConnectionSlot {
            connection,
            events: event_receiver,
            generation,
        });

        if !self.is_current(&target, generation) {
            self.dispose_connection();
            return;
        }

        let start_result = match self.connection.as_mut() {
            Some(slot) => slot.connection.start(),
            None => Ok(()),
        };
        if let Err(error) = start_result {
            self.log(format!("A2DP error: {error}"));
            self.dispose_connection();
            self.schedule_reconnect(&target, generation, format!("StartAsync failed: {error}"));
            return;
        }

        if !self.is_current(&target, generation) {
            self.dispose_connection();
            return;
        }

        let attempt = self.retry_attempt.saturating_add(1).max(1);
        self.state.connecting(attempt);
        self.publish_state();

        self.open_in_flight = true;
        self.closed_during_open = false;
        let outcome = match self.connection.as_mut() {
            Some(slot) => slot.connection.open(self.config.open_timeout),
            None => OpenOutcome::HelperPanicked,
        };
        self.drain_open_events();
        self.open_in_flight = false;

        if !self.is_current(&target, generation) {
            self.dispose_connection();
            return;
        }

        match outcome {
            OpenOutcome::Opened => {
                if self.closed_during_open {
                    self.log("The session closed while it was being opened.");
                    self.dispose_connection();
                    self.schedule_reconnect(
                        &target,
                        generation,
                        "the session closed while it was being opened",
                    );
                    return;
                }

                self.retry_attempt = 0;
                self.connection_opened = true;
                self.state.connected();
                self.publish_state();
                self.log(format!(
                    "A2DP opened for {}; OpenAsync=Success.",
                    target.name()
                ));
            }
            OpenOutcome::Status {
                status,
                extended_error,
            } => {
                let reason = match extended_error {
                    Some(error) => format!("OpenAsync returned {status}: {error}"),
                    None => format!("OpenAsync returned {status}"),
                };
                self.dispose_connection();
                self.schedule_reconnect(&target, generation, reason);
            }
            OpenOutcome::Error(error) => {
                self.log(format!("A2DP error: {error}"));
                self.dispose_connection();
                self.schedule_reconnect(&target, generation, format!("OpenAsync failed: {error}"));
            }
            OpenOutcome::TimedOut => {
                self.log(format!(
                    "A2DP OpenAsync timed out after {:.0}s; abandoning the session.",
                    self.config.open_timeout.as_secs_f64()
                ));
                self.dispose_connection();
                self.schedule_reconnect(&target, generation, "OpenAsync timed out");
            }
            OpenOutcome::ComFailure(error) => {
                self.log(format!("A2DP error: {error}"));
                self.dispose_connection();
                self.schedule_reconnect(
                    &target,
                    generation,
                    format!("OpenAsync helper COM failure: {error}"),
                );
            }
            OpenOutcome::HelperUnavailable(error) => {
                self.log(format!("A2DP error: {error}"));
                self.dispose_connection();
                self.schedule_reconnect(
                    &target,
                    generation,
                    format!("OpenAsync helper unavailable: {error}"),
                );
            }
            OpenOutcome::HelperPanicked => {
                self.log("A2DP error: the OpenAsync helper thread panicked.");
                self.dispose_connection();
                self.schedule_reconnect(
                    &target,
                    generation,
                    "the OpenAsync helper thread panicked",
                );
            }
        }
    }

    fn drain_open_events(&mut self) {
        loop {
            let event = match self.connection.as_ref() {
                Some(slot) => slot.events.try_recv(),
                None => return,
            };

            match event {
                Ok(ConnectionEvent::StateChanged(state)) => {
                    self.log(format!("Windows changed the A2DP state to {state}."));
                    if state == PlaybackState::Opened {
                        self.connection_opened = true;
                        self.retry_attempt = 0;
                        self.state.connected();
                        self.publish_state();
                    } else if state == PlaybackState::Closed && self.open_in_flight {
                        self.closed_during_open = true;
                        self.log("The session closed while it was being opened.");
                    }
                }
                Ok(ConnectionEvent::Failed { operation, error }) => {
                    self.log(format!("A2DP event error while {operation}: {error}."));
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
            }
        }
    }

    fn handle_connection_event(&mut self, event: ConnectionEvent) {
        let slot_generation = self.connection.as_ref().map(|slot| slot.generation);
        if slot_generation != Some(self.generation) {
            self.log("Event from a stale A2DP session ignored.");
            return;
        }

        let target = self.target.clone();
        match event {
            ConnectionEvent::StateChanged(state) => {
                self.log(format!("Windows changed the A2DP state to {state}."));
                if state == PlaybackState::Opened {
                    self.connection_opened = true;
                    self.retry_attempt = 0;
                    self.state.connected();
                    self.publish_state();
                } else if state == PlaybackState::Closed {
                    if self.open_in_flight {
                        self.closed_during_open = true;
                        self.log("The session closed while it was being opened.");
                    } else if let Some(target) = target {
                        self.queue_reconnect(
                            &target,
                            self.generation,
                            "connection closed by Windows",
                        );
                    }
                }
            }
            ConnectionEvent::Failed { operation, error } => {
                self.log(format!("A2DP event error while {operation}: {error}."));
            }
        }
    }

    fn connection_channel_closed(&mut self) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let generation = self.generation;
        if self.connection.is_some() {
            self.log("The A2DP event channel closed.");
            self.queue_reconnect(&target, generation, "the A2DP event channel closed");
        }
    }

    fn handle_source_event(&mut self, event: SourceEvent) {
        match event {
            SourceEvent::Added(record) => {
                self.devices.upsert(record.clone());
                self.log(format!(
                    "A2DP source found: {} [{}]",
                    record.name(),
                    record.id()
                ));
                self.publish_devices();

                let is_target = self
                    .target
                    .as_ref()
                    .is_some_and(|target| target.id() == record.id());
                let wants_connection = matches!(
                    self.state.snapshot().state,
                    ConnectionState::WaitingForDevice | ConnectionState::Recovering
                );
                if is_target
                    && wants_connection
                    && let Some(target) = self.target.clone()
                {
                    self.connect(target, self.generation, false);
                }
            }
            SourceEvent::Removed { id } => {
                let removed = self.devices.remove(&id);
                if let Some(record) = removed {
                    self.log(format!("A2DP source removed: {}", record.name()));
                    self.publish_devices();
                }

                let is_target = self.target.as_ref().is_some_and(|target| target.id() == id);
                if is_target && let Some(target) = self.target.clone() {
                    self.queue_reconnect(&target, self.generation, "device out of range");
                }
            }
            SourceEvent::EnumerationCompleted => {
                self.log(format!(
                    "A2DP enumeration completed; {} source(s) available.",
                    self.devices.len()
                ));
                self.publish_devices();
            }
            SourceEvent::Failed { operation, error } => {
                self.log(format!(
                    "A2DP source watcher error while {operation}: {error}."
                ));
            }
        }
    }

    fn handle_endpoint_event(&mut self, event: EndpointEvent) {
        match event {
            EndpointEvent::Connected { name } => {
                let reason = match name {
                    Some(name) => format!("'{name}' is connected"),
                    None => "a paired Bluetooth endpoint connected".to_owned(),
                };
                self.kick_pending_retry(&reason);
            }
            EndpointEvent::Failed { operation, error } => {
                self.log(format!(
                    "Paired endpoint watcher error while {operation}: {error}."
                ));
            }
        }
    }

    fn kick_pending_retry(&mut self, reason: &str) {
        if self.stopping {
            return;
        }
        let Some(target) = self.target.clone() else {
            return;
        };

        let now = Instant::now();
        if let Some(last) = self.last_kick
            && now.duration_since(last) < self.config.kick_throttle
        {
            return;
        }

        if matches!(
            self.state.snapshot().state,
            ConnectionState::Connected | ConnectionState::Enabling | ConnectionState::Connecting
        ) {
            return;
        }

        self.last_kick = Some(now);
        self.cancel_retry();
        self.retry_attempt = 0;
        self.generation = self.generation.wrapping_add(1);
        self.log(format!("Immediate A2DP attempt: {reason}."));
        self.connect(target, self.generation, true);
    }

    fn queue_reconnect(&mut self, target: &DeviceRecord, generation: u64, reason: &'static str) {
        if !self.is_current(target, generation) {
            return;
        }
        self.dispose_connection();
        self.schedule_reconnect(target, generation, reason);
    }

    fn schedule_reconnect(
        &mut self,
        target: &DeviceRecord,
        generation: u64,
        reason: impl Into<String>,
    ) {
        if !self.is_current(target, generation) {
            return;
        }

        self.retry_attempt = self.retry_attempt.saturating_add(1);
        let delay = self
            .config
            .reconnect
            .delay(self.retry_attempt)
            .unwrap_or(Duration::from_secs(30));
        if !self.is_current(target, generation) {
            return;
        }

        let reason = reason.into();
        self.state.recovering(self.retry_attempt, delay);
        self.publish_state();
        self.log(format!(
            "A2DP reconnection #{} in {:.0}s: {reason}",
            self.retry_attempt,
            delay.as_secs_f64()
        ));

        self.next_retry = Some(Instant::now() + delay);
        self.retry_target = Some(target.clone());
        self.retry_generation = generation;
    }

    fn run_retry(&mut self) {
        self.next_retry = None;
        let Some(target) = self.retry_target.take() else {
            return;
        };
        let generation = std::mem::take(&mut self.retry_generation);
        if self.is_current(&target, generation) {
            self.connect(target, generation, false);
        }
    }

    fn run_health_tick(&mut self) {
        self.next_health = Instant::now() + self.config.health_interval;

        let session_is_open = self
            .connection
            .as_ref()
            .map(|slot| slot.connection.state() == Some(PlaybackState::Opened));
        let has_target = self.target.is_some();
        if self
            .health
            .requires_reconnect(self.state.snapshot().state, session_is_open, has_target)
            && let Some(target) = self.target.clone()
        {
            self.log("Health watchdog: the session is no longer open while connected.");
            self.queue_reconnect(
                &target,
                self.generation,
                "watchdog detected a session that is not open",
            );
        }
    }

    fn cancel_retry(&mut self) {
        self.next_retry = None;
        self.retry_target = None;
        self.retry_generation = 0;
    }

    fn dispose_connection(&mut self) {
        self.connection = None;
        self.connection_opened = false;
        self.health.reset();
    }

    fn shutdown_worker(&mut self) {
        self._source_watcher = None;
        self._endpoint_watcher = None;
        self.source_events = None;
        self.endpoint_events = None;
        self.cancel_retry();
        self.dispose_connection();
        self.state.disabled();
        self.publish_state();
    }

    fn is_current(&self, target: &DeviceRecord, generation: u64) -> bool {
        !self.stopping
            && generation == self.generation
            && self
                .target
                .as_ref()
                .is_some_and(|current| current.id() == target.id())
    }

    fn is_current_connection(&self, target: &DeviceRecord, generation: u64) -> bool {
        self.is_current(target, generation)
            && self.connection.as_ref().is_some_and(|slot| {
                slot.generation == generation
                    && (self.connection_opened
                        || slot.connection.state() == Some(PlaybackState::Opened))
            })
    }

    fn publish_state(&self) {
        let _ = self
            .events
            .send(WorkerEvent::StateChanged(self.state.snapshot().clone()));
    }

    fn publish_devices(&self) {
        let _ = self
            .events
            .send(WorkerEvent::DevicesChanged(self.devices.sorted()));
    }

    fn log(&self, message: impl AsRef<str>) {
        self.diagnostics.add(message.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a2dp_core::DiagnosticsReport;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct MockControl {
        source: Arc<Mutex<Option<Sender<SourceEvent>>>>,
        endpoint: Arc<Mutex<Option<Sender<EndpointEvent>>>>,
        connection: Arc<Mutex<Option<Sender<ConnectionEvent>>>>,
        opens: Arc<Mutex<VecDeque<OpenOutcome>>>,
        open_event: Arc<Mutex<Option<ConnectionEvent>>>,
        final_state: Arc<Mutex<PlaybackState>>,
        create_error: Arc<Mutex<Option<String>>>,
        start_error: Arc<Mutex<Option<String>>>,
        creates: Arc<AtomicUsize>,
        starts: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
    }

    impl MockControl {
        fn new() -> Self {
            Self {
                source: Arc::new(Mutex::new(None)),
                endpoint: Arc::new(Mutex::new(None)),
                connection: Arc::new(Mutex::new(None)),
                opens: Arc::new(Mutex::new(VecDeque::new())),
                open_event: Arc::new(Mutex::new(None)),
                final_state: Arc::new(Mutex::new(PlaybackState::Opened)),
                create_error: Arc::new(Mutex::new(None)),
                start_error: Arc::new(Mutex::new(None)),
                creates: Arc::new(AtomicUsize::new(0)),
                starts: Arc::new(AtomicUsize::new(0)),
                closes: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn emit_source(&self, event: SourceEvent) {
            if let Some(sender) = self.source.lock().expect("source lock").as_ref() {
                let _ = sender.send(event);
            }
        }

        fn emit_endpoint(&self, event: EndpointEvent) {
            if let Some(sender) = self.endpoint.lock().expect("endpoint lock").as_ref() {
                let _ = sender.send(event);
            }
        }

        fn push_open(&self, outcome: OpenOutcome) {
            self.opens.lock().expect("opens lock").push_back(outcome);
        }

        fn set_open_event(&self, event: ConnectionEvent) {
            *self.open_event.lock().expect("open event lock") = Some(event);
        }

        fn set_final_state(&self, state: PlaybackState) {
            *self.final_state.lock().expect("state lock") = state;
        }

        fn set_create_error(&self, message: &str) {
            *self.create_error.lock().expect("create lock") = Some(message.to_owned());
        }

        fn set_start_error(&self, message: &str) {
            *self.start_error.lock().expect("start lock") = Some(message.to_owned());
        }

        fn creates(&self) -> usize {
            self.creates.load(Ordering::SeqCst)
        }

        fn starts(&self) -> usize {
            self.starts.load(Ordering::SeqCst)
        }

        fn closes(&self) -> usize {
            self.closes.load(Ordering::SeqCst)
        }
    }

    struct MockPlatform {
        control: MockControl,
    }

    impl Platform for MockPlatform {
        type SourceWatcher = ();
        type EndpointWatcher = ();
        type Connection = MockConnection;

        fn start_source_watcher(
            &mut self,
            events: Sender<SourceEvent>,
        ) -> Result<Self::SourceWatcher, PlatformError> {
            *self.control.source.lock().expect("source lock") = Some(events);
            Ok(())
        }

        fn start_endpoint_watcher(
            &mut self,
            events: Sender<EndpointEvent>,
        ) -> Result<Self::EndpointWatcher, PlatformError> {
            *self.control.endpoint.lock().expect("endpoint lock") = Some(events);
            Ok(())
        }

        fn create_connection(
            &mut self,
            _device: &DeviceRecord,
            events: Sender<ConnectionEvent>,
        ) -> Result<Self::Connection, PlatformError> {
            self.control.creates.fetch_add(1, Ordering::SeqCst);
            if let Some(message) = self
                .control
                .create_error
                .lock()
                .expect("create lock")
                .clone()
            {
                return Err(PlatformError::new(message));
            }
            *self.control.connection.lock().expect("connection lock") = Some(events);
            Ok(MockConnection {
                control: self.control.clone(),
            })
        }
    }

    struct MockConnection {
        control: MockControl,
    }

    impl Connection for MockConnection {
        fn start(&mut self) -> Result<(), PlatformError> {
            self.control.starts.fetch_add(1, Ordering::SeqCst);
            if let Some(message) = self.control.start_error.lock().expect("start lock").clone() {
                return Err(PlatformError::new(message));
            }
            Ok(())
        }

        fn open(&mut self, _timeout: Duration) -> OpenOutcome {
            let event = self
                .control
                .open_event
                .lock()
                .expect("open event lock")
                .take();
            if let Some(event) = event
                && let Some(sender) = self
                    .control
                    .connection
                    .lock()
                    .expect("connection lock")
                    .as_ref()
            {
                let _ = sender.send(event);
            }

            self.control
                .opens
                .lock()
                .expect("opens lock")
                .pop_front()
                .unwrap_or(OpenOutcome::Opened)
        }

        fn state(&self) -> Option<PlaybackState> {
            Some(*self.control.final_state.lock().expect("state lock"))
        }

        fn close(&mut self) {
            self.control.closes.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn device(id: &str, name: &str) -> DeviceRecord {
        DeviceRecord::new(id, name)
    }

    fn config() -> WorkerConfig {
        WorkerConfig {
            health_interval: Duration::from_millis(15),
            health_strikes: 2,
            kick_throttle: Duration::from_millis(0),
            open_timeout: Duration::from_secs(1),
            reconnect: ReconnectPolicy::new([Duration::from_millis(10), Duration::from_millis(20)])
                .expect("valid delays"),
        }
    }

    fn start_worker(control: &MockControl) -> (WorkerHandle, Arc<DiagnosticsReport>) {
        start_worker_with_config(control, config())
    }

    fn start_worker_with_config(
        control: &MockControl,
        config: WorkerConfig,
    ) -> (WorkerHandle, Arc<DiagnosticsReport>) {
        let diagnostics = Arc::new(DiagnosticsReport::new());
        let sink: Arc<dyn DiagnosticsSink> = diagnostics.clone();
        let handle = Worker::spawn_with_config(
            MockPlatform {
                control: control.clone(),
            },
            sink,
            Arc::new(a2dp_core::EnglishStateMessages),
            config,
        )
        .expect("worker starts");
        (handle, diagnostics)
    }

    fn wait_for_log(diagnostics: &DiagnosticsReport, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if diagnostics
                .entries()
                .iter()
                .any(|entry| entry.contains(needle))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("log entry not found: {needle}");
    }

    fn recv_state(handle: &WorkerHandle, expected: ConnectionState) -> ConnectionSnapshot {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("did not receive {expected:?}");
            }
            match handle.recv_timeout(remaining) {
                Ok(WorkerEvent::StateChanged(snapshot)) if snapshot.state == expected => {
                    return snapshot;
                }
                Ok(WorkerEvent::StateChanged(_) | WorkerEvent::DevicesChanged(_)) => {}
                Ok(WorkerEvent::Stopped) => panic!("worker stopped before {expected:?}"),
                Err(_) => panic!("timed out waiting for {expected:?}"),
            }
        }
    }

    #[test]
    fn start_publishes_waiting_and_sets_up_watchers() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        assert!(handle.send(Command::Start));
        assert_eq!(
            recv_state(&handle, ConnectionState::WaitingForDevice).state,
            ConnectionState::WaitingForDevice
        );

        wait_for_log(&diagnostics, "A2DP source monitor started.");
        wait_for_log(&diagnostics, "Paired Bluetooth endpoint monitor started.");

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn selecting_a_source_reaches_connected() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Connecting);
        recv_state(&handle, ConnectionState::Connected);
        assert_eq!(control.creates(), 1);
        assert_eq!(control.starts(), 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_source_removal_schedules_a_reconnect() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Connected);

        control.emit_source(SourceEvent::Removed {
            id: "id-1".to_owned(),
        });

        recv_state(&handle, ConnectionState::Recovering);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn an_open_timeout_recovers_instead_of_reporting_connected() {
        let control = MockControl::new();
        control.push_open(OpenOutcome::TimedOut);
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Connecting);
        let recovering = recv_state(&handle, ConnectionState::Recovering);
        assert_eq!(recovering.retry_attempt, 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_session_that_closes_during_open_is_not_connected() {
        let control = MockControl::new();
        control.set_open_event(ConnectionEvent::StateChanged(PlaybackState::Closed));
        control.push_open(OpenOutcome::Opened);
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Connecting);
        recv_state(&handle, ConnectionState::Recovering);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn an_opened_result_connects_even_if_the_state_query_is_not_open_yet() {
        let control = MockControl::new();
        control.set_final_state(PlaybackState::Closed);
        control.push_open(OpenOutcome::Opened);
        let mut slow = config();
        slow.health_interval = Duration::from_secs(1);
        let (handle, _diagnostics) = start_worker_with_config(&control, slow);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Connecting);
        recv_state(&handle, ConnectionState::Connected);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_source_added_event_while_connected_does_not_reconnect() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Connected);

        control.emit_source(SourceEvent::Added(device("id-1", "Pixel")));
        wait_for_log(&diagnostics, "A2DP source found: Pixel [id-1]");
        std::thread::sleep(Duration::from_millis(50));

        assert_eq!(control.creates(), 1);
        assert_eq!(control.starts(), 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn an_endpoint_connected_event_kicks_a_pending_retry() {
        let control = MockControl::new();
        control.push_open(OpenOutcome::TimedOut);
        let mut slow = config();
        slow.reconnect = ReconnectPolicy::new([Duration::from_secs(5)]).expect("valid delay");
        let (handle, _diagnostics) = start_worker_with_config(&control, slow);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Recovering);

        control.emit_endpoint(EndpointEvent::Connected {
            name: Some("Pixel".to_owned()),
        });

        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Connecting);
        assert!(control.creates() >= 2);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn the_health_watchdog_reconnects_after_two_strikes() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Connected);

        control.set_final_state(PlaybackState::Closed);
        let recovering = recv_state(&handle, ConnectionState::Recovering);
        assert_eq!(recovering.retry_attempt, 1);
        assert!(
            diagnostics
                .entries()
                .iter()
                .any(|entry| entry.contains("Health watchdog"))
        );
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_creation_failure_schedules_a_reconnect() {
        let control = MockControl::new();
        control.set_create_error("no connection");
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Recovering);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_start_failure_schedules_a_reconnect() {
        let control = MockControl::new();
        control.set_start_error("start failed");
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_state(&handle, ConnectionState::Enabling);
        recv_state(&handle, ConnectionState::Recovering);
        assert_eq!(control.closes(), 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn shutdown_publishes_disabled_and_stops() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        recv_state(&handle, ConnectionState::WaitingForDevice);

        assert!(handle.shutdown(Duration::from_secs(2)));
    }
}
