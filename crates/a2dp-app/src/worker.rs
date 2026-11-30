//! The Bluetooth worker actor.
//!
//! Port of the orchestration in `BluetoothAudioReceiver.App.BluetoothAudioController`
//! with the threading model from ADR-0002, extended to multiple simultaneous
//! sources by ADR-0010: one worker thread owns a [`Session`] per source. Each
//! session has its own state machine, generation, retry attempt, connection, and
//! watchdog strikes. The UI and platform callbacks communicate through channels;
//! no lock is held around WinRT.
//!
//! The WinRT calls sit behind [`Platform`] so the actor logic is tested against
//! a mock. [`WindowsPlatform`] is the real implementation.
//!
//! Preserved upstream rules, now applied per source:
//!
//! - every attempt creates and starts a fresh connection;
//! - `SelectAndConnect` and `Reconnect` force a new generation, while a retry
//!   and a source-added event use `force = false` and may report a duplicate;
//! - a selection supersedes an in-flight request for that source, which is
//!   discarded;
//! - a session that closes during `OpenAsync` is a failed attempt, not success;
//! - the retry delays are 1/2/5/10/20/30 s and the last one repeats;
//! - a paired endpoint that comes online kicks every pending retry, at most once
//!   per source per two seconds;
//! - the health watchdog reconnects a source after two unhealthy 10 s
//!   observations;
//! - shutdown stops the watchers, closes every connection, and publishes an
//!   empty source list.
//!
//! Closing or losing one source never disposes another source's connection.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use a2dp_core::{
    ConnectionHealthPolicy, ConnectionSnapshot, ConnectionState, ConnectionStateMachine,
    DeviceCatalog, DeviceConnectionSnapshot, DeviceRecord, DiagnosticsSink, ReconnectPolicy,
    StateMessages,
};
use a2dp_windows::{
    ConnectionEvent, DEFAULT_OPEN_TIMEOUT, EndpointEvent, OpenOutcome, PlaybackState, SourceEvent,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Select, Sender, TryRecvError, unbounded};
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
    /// Runs `StartAsync` with the given upper bound.
    fn start(&mut self, timeout: Duration) -> Result<(), PlatformError>;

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
    fn start(&mut self, timeout: Duration) -> Result<(), PlatformError> {
        a2dp_windows::PlaybackConnection::start(self, timeout)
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
    /// The upper bound passed to `StartAsync`.
    pub start_timeout: Duration,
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
            start_timeout: a2dp_windows::DEFAULT_START_TIMEOUT,
            open_timeout: DEFAULT_OPEN_TIMEOUT,
            reconnect: ReconnectPolicy::default(),
        }
    }
}

/// A command from the app to the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Starts the watchers and publishes an empty source list.
    Start,
    /// Selects a source and forces an immediate connection.
    SelectAndConnect(DeviceRecord),
    /// Forces a new attempt for every source the worker knows.
    Reconnect,
    /// Closes one source and stops its retries.
    Disconnect(String),
    /// Stops the watchers, closes every connection, and exits.
    Shutdown,
}

/// An event from the worker to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// The per-source connection list changed.
    ConnectionsChanged(Vec<DeviceConnectionSnapshot>),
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

/// The state of one source.
struct Session<C: Connection> {
    device: DeviceRecord,
    connection: Option<ConnectionSlot<C>>,
    state: ConnectionStateMachine,
    generation: u64,
    retry_attempt: u32,
    next_retry: Option<Instant>,
    retry_generation: u64,
    connection_opened: bool,
    open_in_flight: bool,
    closed_during_open: bool,
    health: ConnectionHealthPolicy,
    last_kick: Option<Instant>,
}

impl<C: Connection> Session<C> {
    fn new(device: DeviceRecord, messages: Arc<dyn StateMessages>, health_strikes: u32) -> Self {
        let mut state = ConnectionStateMachine::with_messages(messages);
        state.waiting(None);

        Self {
            device,
            connection: None,
            state,
            generation: 0,
            retry_attempt: 0,
            next_retry: None,
            retry_generation: 0,
            connection_opened: false,
            open_in_flight: false,
            closed_during_open: false,
            health: ConnectionHealthPolicy::new(health_strikes).unwrap_or_default(),
            last_kick: None,
        }
    }

    fn snapshot(&self) -> ConnectionSnapshot {
        self.state.snapshot().clone()
    }

    fn is_open(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|slot| slot.connection.state() == Some(PlaybackState::Opened))
    }
}

/// Why the select loop woke up, with the message already consumed from the
/// selected channel.
enum Ready {
    Command(Result<Command, crossbeam_channel::RecvError>),
    Source(Result<SourceEvent, crossbeam_channel::RecvError>),
    Endpoint(Result<EndpointEvent, crossbeam_channel::RecvError>),
    Connection {
        id: String,
        event: Result<ConnectionEvent, crossbeam_channel::RecvError>,
    },
    Timer,
}

pub struct Worker<P: Platform> {
    platform: P,
    commands: Receiver<Command>,
    events: Sender<WorkerEvent>,
    diagnostics: Arc<dyn DiagnosticsSink>,
    config: WorkerConfig,
    messages: Arc<dyn StateMessages>,
    devices: DeviceCatalog,
    sessions: HashMap<String, Session<P::Connection>>,
    _source_watcher: Option<P::SourceWatcher>,
    _endpoint_watcher: Option<P::EndpointWatcher>,
    source_events: Option<Receiver<SourceEvent>>,
    endpoint_events: Option<Receiver<EndpointEvent>>,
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

        let worker = Worker {
            platform,
            commands: command_receiver,
            events: event_sender,
            diagnostics: diagnostics.clone(),
            next_health: Instant::now() + config.health_interval,
            config,
            messages,
            devices: DeviceCatalog::new(),
            sessions: HashMap::new(),
            _source_watcher: None,
            _endpoint_watcher: None,
            source_events: None,
            endpoint_events: None,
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
            let ready = self.wait_for_event(self.next_deadline());
            if self.stopping {
                break;
            }

            match ready {
                Ready::Command(Ok(command)) => self.handle_command(command),
                Ready::Command(Err(_)) => break,
                Ready::Source(Ok(event)) => self.handle_source_event(event),
                Ready::Source(Err(_)) => self.source_events = None,
                Ready::Endpoint(Ok(event)) => self.handle_endpoint_event(event),
                Ready::Endpoint(Err(_)) => self.endpoint_events = None,
                Ready::Connection {
                    id,
                    event: Ok(event),
                } => {
                    self.handle_connection_event(&id, event);
                }
                Ready::Connection { id, event: Err(_) } => {
                    self.connection_channel_closed(&id);
                }
                Ready::Timer => {}
            }

            if self.stopping {
                break;
            }

            self.run_due_work();
        }

        self.shutdown_worker();
        let _ = self.events.send(WorkerEvent::Stopped);
    }

    fn next_deadline(&self) -> Instant {
        self.sessions
            .values()
            .filter_map(|session| session.next_retry)
            .chain(std::iter::once(self.next_health))
            .min()
            .unwrap_or_else(Instant::now)
    }

    fn wait_for_event(&self, deadline: Instant) -> Ready {
        let mut select = Select::new();
        let commands = select.recv(&self.commands);
        let source = self
            .source_events
            .as_ref()
            .map(|events| (events, select.recv(events)));
        let endpoint = self
            .endpoint_events
            .as_ref()
            .map(|events| (events, select.recv(events)));

        let mut connections = Vec::new();
        for (id, session) in &self.sessions {
            if let Some(slot) = &session.connection {
                let operation = select.recv(&slot.events);
                connections.push((id.clone(), &slot.events, operation));
            }
        }

        let operation = match select.select_deadline(deadline) {
            Ok(operation) => operation,
            Err(_) => return Ready::Timer,
        };
        let index = operation.index();

        if index == commands {
            return Ready::Command(operation.recv(&self.commands));
        }
        if let Some((receiver, operation_index)) = source
            && operation_index == index
        {
            return Ready::Source(operation.recv(receiver));
        }
        if let Some((receiver, operation_index)) = endpoint
            && operation_index == index
        {
            return Ready::Endpoint(operation.recv(receiver));
        }
        if let Some((id, receiver, _)) = connections
            .iter()
            .find(|(_, _, operation_index)| *operation_index == index)
        {
            return Ready::Connection {
                id: id.clone(),
                event: operation.recv(receiver),
            };
        }

        Ready::Timer
    }

    fn run_due_work(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.next_retry.is_some_and(|deadline| now >= deadline))
            .map(|(id, _)| id.clone())
            .collect();

        for id in due {
            self.run_retry(&id);
        }

        if Instant::now() >= self.next_health {
            self.run_health_tick();
        }
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Start => self.start(),
            Command::SelectAndConnect(device) => self.select_and_connect(device),
            Command::Reconnect => {
                self.log("Manual A2DP reconnect requested for every source.");
                self.reconnect_all();
            }
            Command::Disconnect(id) => self.disconnect(&id),
            Command::Shutdown => self.stopping = true,
        }
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.publish_connections();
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
        let id = device.id().to_owned();
        if let Some(session) = self.sessions.get_mut(&id) {
            session.device = device.clone();
        } else {
            self.sessions.insert(
                id.clone(),
                Session::new(
                    device.clone(),
                    self.messages.clone(),
                    self.config.health_strikes,
                ),
            );
        }

        let generation = match self.sessions.get_mut(&id) {
            Some(session) => {
                session.generation = session.generation.wrapping_add(1);
                session.retry_attempt = 0;
                session.next_retry = None;
                session.retry_generation = 0;
                session.generation
            }
            None => return,
        };

        self.log(format!("A2DP source selected: {}.", device.name()));
        self.connect(&id, generation, true);
    }

    fn reconnect_all(&mut self) {
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            let generation = match self.sessions.get_mut(&id) {
                Some(session) => {
                    session.generation = session.generation.wrapping_add(1);
                    session.retry_attempt = 0;
                    session.next_retry = None;
                    session.retry_generation = 0;
                    session.generation
                }
                None => continue,
            };
            self.connect(&id, generation, true);
        }
    }

    fn disconnect(&mut self, id: &str) {
        if let Some(session) = self.sessions.remove(id) {
            self.log(format!(
                "A2DP source disconnected: {}.",
                session.device.name()
            ));
            drop(session);
            self.publish_connections();
        }
    }

    fn connect(&mut self, id: &str, generation: u64, force: bool) {
        if !self.is_current(id, generation) {
            return;
        }
        if !force && self.is_current_connection(id, generation) {
            let name = self
                .sessions
                .get(id)
                .map_or_else(String::new, |session| session.device.name().to_owned());
            self.log(format!("Duplicate A2DP request ignored for {name}."));
            return;
        }

        self.dispose_session_connection(id);
        let Some(device) = self.sessions.get(id).map(|session| session.device.clone()) else {
            return;
        };

        if let Some(session) = self.sessions.get_mut(id) {
            session.state.enabling();
        }
        self.publish_connections();
        self.log(format!("Creating A2DP receiver for {}.", device.name()));

        let (event_sender, event_receiver) = unbounded();
        let connection = match self.platform.create_connection(&device, event_sender) {
            Ok(connection) => connection,
            Err(error) => {
                self.log(format!(
                    "A2DP error: could not create a connection for {}: {error}",
                    device.name()
                ));
                self.schedule_reconnect(
                    id,
                    generation,
                    format!("Windows did not create an AudioPlaybackConnection: {error}"),
                );
                return;
            }
        };

        if let Some(session) = self.sessions.get_mut(id) {
            session.connection = Some(ConnectionSlot {
                connection,
                events: event_receiver,
                generation,
            });
        }

        if !self.is_current(id, generation) {
            self.dispose_session_connection(id);
            return;
        }

        let start_result = match self
            .sessions
            .get_mut(id)
            .and_then(|session| session.connection.as_mut())
        {
            Some(slot) => slot.connection.start(self.config.start_timeout),
            None => Ok(()),
        };
        if let Err(error) = start_result {
            self.log(format!("A2DP error for {}: {error}", device.name()));
            self.dispose_session_connection(id);
            self.schedule_reconnect(id, generation, format!("StartAsync failed: {error}"));
            return;
        }

        if !self.is_current(id, generation) {
            self.dispose_session_connection(id);
            return;
        }

        if let Some(session) = self.sessions.get_mut(id) {
            let attempt = session.retry_attempt.saturating_add(1).max(1);
            session.state.connecting(attempt);
        } else {
            return;
        }
        self.publish_connections();

        if let Some(session) = self.sessions.get_mut(id) {
            session.open_in_flight = true;
            session.closed_during_open = false;
        }

        let outcome = match self
            .sessions
            .get_mut(id)
            .and_then(|session| session.connection.as_mut())
        {
            Some(slot) => slot.connection.open(self.config.open_timeout),
            None => OpenOutcome::HelperPanicked,
        };
        self.drain_open_events(id);
        if let Some(session) = self.sessions.get_mut(id) {
            session.open_in_flight = false;
        }

        if !self.is_current(id, generation) {
            self.dispose_session_connection(id);
            return;
        }

        match outcome {
            OpenOutcome::Opened => {
                let closed_during_open = self
                    .sessions
                    .get(id)
                    .is_some_and(|session| session.closed_during_open);
                if closed_during_open {
                    self.log(format!(
                        "The session for {} closed while it was being opened.",
                        device.name()
                    ));
                    self.dispose_session_connection(id);
                    self.schedule_reconnect(
                        id,
                        generation,
                        "the session closed while it was being opened",
                    );
                    return;
                }

                if let Some(session) = self.sessions.get_mut(id) {
                    session.retry_attempt = 0;
                    session.connection_opened = true;
                    session.state.connected();
                }
                self.publish_connections();
                self.log(format!(
                    "A2DP opened for {}; OpenAsync=Success.",
                    device.name()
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
                self.dispose_session_connection(id);
                self.schedule_reconnect(id, generation, reason);
            }
            OpenOutcome::Error(error) => {
                self.log(format!("A2DP error for {}: {error}", device.name()));
                self.dispose_session_connection(id);
                self.schedule_reconnect(id, generation, format!("OpenAsync failed: {error}"));
            }
            OpenOutcome::TimedOut => {
                self.log(format!(
                    "A2DP OpenAsync for {} timed out after {:.0}s; abandoning the session.",
                    device.name(),
                    self.config.open_timeout.as_secs_f64()
                ));
                self.dispose_session_connection(id);
                self.schedule_reconnect(id, generation, "OpenAsync timed out");
            }
            OpenOutcome::ComFailure(error) => {
                self.log(format!("A2DP error for {}: {error}", device.name()));
                self.dispose_session_connection(id);
                self.schedule_reconnect(
                    id,
                    generation,
                    format!("OpenAsync helper COM failure: {error}"),
                );
            }
            OpenOutcome::HelperUnavailable(error) => {
                self.log(format!("A2DP error for {}: {error}", device.name()));
                self.dispose_session_connection(id);
                self.schedule_reconnect(
                    id,
                    generation,
                    format!("OpenAsync helper unavailable: {error}"),
                );
            }
            OpenOutcome::HelperPanicked => {
                self.log(format!(
                    "A2DP error: the OpenAsync helper thread panicked for {}.",
                    device.name()
                ));
                self.dispose_session_connection(id);
                self.schedule_reconnect(id, generation, "the OpenAsync helper thread panicked");
            }
        }
    }

    fn drain_open_events(&mut self, id: &str) {
        loop {
            let event = match self
                .sessions
                .get(id)
                .and_then(|session| session.connection.as_ref())
            {
                Some(slot) => slot.events.try_recv(),
                None => return,
            };

            match event {
                Ok(ConnectionEvent::StateChanged(state)) => {
                    let name = self
                        .sessions
                        .get(id)
                        .map_or_else(String::new, |session| session.device.name().to_owned());
                    self.log(format!(
                        "Windows changed the A2DP state for {name} to {state}."
                    ));
                    if state == PlaybackState::Opened {
                        if let Some(session) = self.sessions.get_mut(id) {
                            session.connection_opened = true;
                            session.retry_attempt = 0;
                            session.state.connected();
                        }
                        self.publish_connections();
                    } else if state == PlaybackState::Closed
                        && self
                            .sessions
                            .get(id)
                            .is_some_and(|session| session.open_in_flight)
                    {
                        if let Some(session) = self.sessions.get_mut(id) {
                            session.closed_during_open = true;
                        }
                        self.log(format!(
                            "The session for {name} closed while it was being opened."
                        ));
                    }
                }
                Ok(ConnectionEvent::Failed { operation, error }) => {
                    self.log(format!(
                        "A2DP event error while {operation} for {}: {error}.",
                        self.sessions
                            .get(id)
                            .map_or_else(String::new, |session| session.device.name().to_owned())
                    ));
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
            }
        }
    }

    fn handle_connection_event(&mut self, id: &str, event: ConnectionEvent) {
        let Some((generation, name)) = self
            .sessions
            .get(id)
            .map(|session| (session.generation, session.device.name().to_owned()))
        else {
            return;
        };

        let current = self
            .sessions
            .get(id)
            .and_then(|session| session.connection.as_ref())
            .is_some_and(|slot| slot.generation == generation);
        if !current {
            self.log(format!(
                "Event from a stale A2DP session ignored for {name}."
            ));
            return;
        }

        match event {
            ConnectionEvent::StateChanged(state) => {
                self.log(format!(
                    "Windows changed the A2DP state for {name} to {state}."
                ));
                if state == PlaybackState::Opened {
                    if let Some(session) = self.sessions.get_mut(id) {
                        session.connection_opened = true;
                        session.retry_attempt = 0;
                        session.state.connected();
                    }
                    self.publish_connections();
                } else if state == PlaybackState::Closed {
                    let open_in_flight = self
                        .sessions
                        .get(id)
                        .is_some_and(|session| session.open_in_flight);
                    if open_in_flight {
                        if let Some(session) = self.sessions.get_mut(id) {
                            session.closed_during_open = true;
                        }
                        self.log(format!(
                            "The session for {name} closed while it was being opened."
                        ));
                    } else {
                        self.queue_reconnect(id, generation, "connection closed by Windows");
                    }
                }
            }
            ConnectionEvent::Failed { operation, error } => {
                self.log(format!(
                    "A2DP event error while {operation} for {name}: {error}."
                ));
            }
        }
    }

    fn connection_channel_closed(&mut self, id: &str) {
        let Some((generation, name, has_connection)) = self.sessions.get(id).map(|session| {
            (
                session.generation,
                session.device.name().to_owned(),
                session.connection.is_some(),
            )
        }) else {
            return;
        };

        if has_connection {
            self.log(format!("The A2DP event channel for {name} closed."));
            self.queue_reconnect(id, generation, "the A2DP event channel closed");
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

                let pending: Vec<String> = self
                    .sessions
                    .iter()
                    .filter(|(id, session)| {
                        id.as_str() == record.id()
                            && matches!(
                                session.state.snapshot().state,
                                ConnectionState::WaitingForDevice | ConnectionState::Recovering
                            )
                    })
                    .map(|(id, _)| id.clone())
                    .collect();

                for id in pending {
                    let generation = match self.sessions.get(&id) {
                        Some(session) => session.generation,
                        None => continue,
                    };
                    self.connect(&id, generation, false);
                }
            }
            SourceEvent::Removed { id } => {
                let removed = self.devices.remove(&id);
                if let Some(record) = removed {
                    self.log(format!("A2DP source removed: {}", record.name()));
                    self.publish_devices();
                }

                if let Some(generation) = self.sessions.get(&id).map(|session| session.generation) {
                    self.queue_reconnect(&id, generation, "device out of range");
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
                self.kick_pending_retries(&reason);
            }
            EndpointEvent::Failed { operation, error } => {
                self.log(format!(
                    "Paired endpoint watcher error while {operation}: {error}."
                ));
            }
        }
    }

    fn kick_pending_retries(&mut self, reason: &str) {
        if self.stopping {
            return;
        }

        let now = Instant::now();
        let pending: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| {
                matches!(
                    session.state.snapshot().state,
                    ConnectionState::WaitingForDevice | ConnectionState::Recovering
                )
            })
            .map(|(id, _)| id.clone())
            .collect();

        for id in pending {
            let Some(session) = self.sessions.get(&id) else {
                continue;
            };
            if session
                .last_kick
                .is_some_and(|last| now.duration_since(last) < self.config.kick_throttle)
            {
                continue;
            }

            let name = session.device.name().to_owned();
            let generation = session.generation.wrapping_add(1);
            if let Some(session) = self.sessions.get_mut(&id) {
                session.last_kick = Some(now);
                session.generation = generation;
                session.retry_attempt = 0;
                session.next_retry = None;
                session.retry_generation = 0;
            }
            self.log(format!("Immediate A2DP attempt for {name}: {reason}."));
            self.connect(&id, generation, true);
        }
    }

    fn queue_reconnect(&mut self, id: &str, generation: u64, reason: &'static str) {
        if !self.is_current(id, generation) {
            return;
        }
        self.dispose_session_connection(id);
        self.schedule_reconnect(id, generation, reason);
    }

    fn schedule_reconnect(&mut self, id: &str, generation: u64, reason: impl Into<String>) {
        if !self.is_current(id, generation) {
            return;
        }

        let attempt = match self.sessions.get_mut(id) {
            Some(session) => {
                session.retry_attempt = session.retry_attempt.saturating_add(1);
                session.retry_attempt
            }
            None => return,
        };
        let delay = self
            .config
            .reconnect
            .delay(attempt)
            .unwrap_or(Duration::from_secs(30));
        if !self.is_current(id, generation) {
            return;
        }

        let reason = reason.into();
        let name = match self.sessions.get_mut(id) {
            Some(session) => {
                session.state.recovering(attempt, delay);
                session.device.name().to_owned()
            }
            None => return,
        };
        self.publish_connections();
        self.log(format!(
            "A2DP reconnection #{attempt} for {name} in {:.0}s: {reason}",
            delay.as_secs_f64()
        ));

        if let Some(session) = self.sessions.get_mut(id) {
            session.next_retry = Some(Instant::now() + delay);
            session.retry_generation = generation;
        }
    }

    fn run_retry(&mut self, id: &str) {
        let generation = match self.sessions.get_mut(id) {
            Some(session) => {
                session.next_retry = None;
                std::mem::take(&mut session.retry_generation)
            }
            None => return,
        };
        if self.is_current(id, generation) {
            self.connect(id, generation, false);
        }
    }

    fn run_health_tick(&mut self) {
        self.next_health = Instant::now() + self.config.health_interval;

        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            let reconnect = match self.sessions.get_mut(&id) {
                Some(session) => {
                    let state = session.state.snapshot().state;
                    let session_is_open = session.connection.as_ref().map(|_| session.is_open());
                    session
                        .health
                        .requires_reconnect(state, session_is_open, true)
                }
                None => false,
            };

            if reconnect {
                let Some((generation, name)) = self
                    .sessions
                    .get(&id)
                    .map(|session| (session.generation, session.device.name().to_owned()))
                else {
                    continue;
                };
                self.log(format!(
                    "Health watchdog: {name} is no longer open while connected."
                ));
                self.queue_reconnect(
                    &id,
                    generation,
                    "watchdog detected a session that is not open",
                );
            }
        }
    }

    fn dispose_session_connection(&mut self, id: &str) {
        if let Some(session) = self.sessions.get_mut(id) {
            session.connection = None;
            session.connection_opened = false;
            session.health.reset();
        }
    }

    fn shutdown_worker(&mut self) {
        self._source_watcher = None;
        self._endpoint_watcher = None;
        self.source_events = None;
        self.endpoint_events = None;
        self.sessions.clear();
        self.publish_connections();
    }

    fn is_current(&self, id: &str, generation: u64) -> bool {
        !self.stopping
            && self
                .sessions
                .get(id)
                .is_some_and(|session| session.generation == generation)
    }

    fn is_current_connection(&self, id: &str, generation: u64) -> bool {
        self.is_current(id, generation)
            && self.sessions.get(id).is_some_and(|session| {
                session.connection.as_ref().is_some_and(|slot| {
                    slot.generation == generation
                        && (session.connection_opened
                            || slot.connection.state() == Some(PlaybackState::Opened))
                })
            })
    }

    fn publish_connections(&self) {
        let catalog: DeviceCatalog = self
            .sessions
            .values()
            .map(|session| session.device.clone())
            .collect();
        let snapshots = catalog
            .sorted()
            .into_iter()
            .filter_map(|device| {
                self.sessions
                    .get(device.id())
                    .map(|session| DeviceConnectionSnapshot::new(device, session.snapshot()))
            })
            .collect();
        let _ = self.events.send(WorkerEvent::ConnectionsChanged(snapshots));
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
        connections: Arc<Mutex<HashMap<String, Sender<ConnectionEvent>>>>,
        opens: Arc<Mutex<VecDeque<OpenOutcome>>>,
        open_event: Arc<Mutex<Option<ConnectionEvent>>>,
        final_states: Arc<Mutex<HashMap<String, PlaybackState>>>,
        default_state: Arc<Mutex<PlaybackState>>,
        create_error: Arc<Mutex<Option<String>>>,
        start_error: Arc<Mutex<Option<String>>>,
        creates: Arc<AtomicUsize>,
        starts: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
        closed_ids: Arc<Mutex<Vec<String>>>,
    }

    impl MockControl {
        fn new() -> Self {
            Self {
                source: Arc::new(Mutex::new(None)),
                endpoint: Arc::new(Mutex::new(None)),
                connections: Arc::new(Mutex::new(HashMap::new())),
                opens: Arc::new(Mutex::new(VecDeque::new())),
                open_event: Arc::new(Mutex::new(None)),
                final_states: Arc::new(Mutex::new(HashMap::new())),
                default_state: Arc::new(Mutex::new(PlaybackState::Opened)),
                create_error: Arc::new(Mutex::new(None)),
                start_error: Arc::new(Mutex::new(None)),
                creates: Arc::new(AtomicUsize::new(0)),
                starts: Arc::new(AtomicUsize::new(0)),
                closes: Arc::new(AtomicUsize::new(0)),
                closed_ids: Arc::new(Mutex::new(Vec::new())),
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

        fn emit_connection(&self, id: &str, event: ConnectionEvent) {
            if let Some(sender) = self.connections.lock().expect("connections lock").get(id) {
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
            *self.default_state.lock().expect("state lock") = state;
        }

        fn set_device_state(&self, id: &str, state: PlaybackState) {
            self.final_states
                .lock()
                .expect("states lock")
                .insert(id.to_owned(), state);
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

        fn closed_ids(&self) -> Vec<String> {
            self.closed_ids.lock().expect("closed ids lock").clone()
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
            device: &DeviceRecord,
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
            self.control
                .connections
                .lock()
                .expect("connections lock")
                .insert(device.id().to_owned(), events);
            Ok(MockConnection {
                id: device.id().to_owned(),
                control: self.control.clone(),
            })
        }
    }

    struct MockConnection {
        id: String,
        control: MockControl,
    }

    impl Connection for MockConnection {
        fn start(&mut self, _timeout: Duration) -> Result<(), PlatformError> {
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
                    .connections
                    .lock()
                    .expect("connections lock")
                    .get(&self.id)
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
            let state = self
                .control
                .final_states
                .lock()
                .expect("states lock")
                .get(&self.id)
                .copied()
                .unwrap_or(*self.control.default_state.lock().expect("state lock"));
            Some(state)
        }

        fn close(&mut self) {
            self.control.closes.fetch_add(1, Ordering::SeqCst);
            self.control
                .closed_ids
                .lock()
                .expect("closed ids lock")
                .push(self.id.clone());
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
            start_timeout: Duration::from_secs(1),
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

    fn wait_for_creates(control: &MockControl, expected: usize) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while control.creates() < expected && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(control.creates(), expected);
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

    fn recv_connections_until(
        handle: &WorkerHandle,
        predicate: impl Fn(&[DeviceConnectionSnapshot]) -> bool,
    ) -> Vec<DeviceConnectionSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("did not receive the expected connection snapshot");
            }
            match handle.recv_timeout(remaining) {
                Ok(WorkerEvent::ConnectionsChanged(connections)) => {
                    if predicate(&connections) {
                        return connections;
                    }
                }
                Ok(WorkerEvent::DevicesChanged(_)) => {}
                Ok(WorkerEvent::Stopped) => panic!("worker stopped before a snapshot"),
                Err(_) => panic!("timed out waiting for a connection snapshot"),
            }
        }
    }

    fn recv_connections(handle: &WorkerHandle) -> Vec<DeviceConnectionSnapshot> {
        recv_connections_until(handle, |_| true)
    }

    fn recv_device_state(
        handle: &WorkerHandle,
        id: &str,
        expected: ConnectionState,
    ) -> ConnectionSnapshot {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("did not receive {expected:?} for {id}");
            }
            match handle.recv_timeout(remaining) {
                Ok(WorkerEvent::ConnectionsChanged(connections)) => {
                    if let Some(connection) = connections
                        .iter()
                        .find(|connection| connection.device.id() == id)
                        && connection.snapshot.state == expected
                    {
                        return connection.snapshot.clone();
                    }
                }
                Ok(WorkerEvent::DevicesChanged(_)) => {}
                Ok(WorkerEvent::Stopped) => panic!("worker stopped before {expected:?} for {id}"),
                Err(_) => panic!("timed out waiting for {expected:?} for {id}"),
            }
        }
    }

    #[test]
    fn start_publishes_an_empty_source_list_and_sets_up_watchers() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        assert!(handle.send(Command::Start));
        assert!(recv_connections(&handle).is_empty());

        wait_for_log(&diagnostics, "A2DP source monitor started.");
        wait_for_log(&diagnostics, "Paired Bluetooth endpoint monitor started.");

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn selecting_a_source_reaches_connected() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Connecting);
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        assert_eq!(control.creates(), 1);
        assert_eq!(control.starts(), 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn two_sources_connect_independently() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);

        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));

        let connections = recv_connections_until(&handle, |connections| {
            connections.len() == 2
                && connections
                    .iter()
                    .all(|connection| connection.snapshot.state == ConnectionState::Connected)
        });
        assert_eq!(connections.len(), 2);
        assert_eq!(control.creates(), 2);
        assert_eq!(control.starts(), 2);

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn losing_one_source_does_not_dispose_the_other() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));
        recv_device_state(&handle, "id-2", ConnectionState::Connected);

        control.emit_source(SourceEvent::Removed {
            id: "id-1".to_owned(),
        });

        recv_device_state(&handle, "id-1", ConnectionState::Recovering);
        recv_device_state(&handle, "id-2", ConnectionState::Connected);
        assert!(!control.closed_ids().iter().any(|id| id == "id-2"));

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn disconnecting_one_source_leaves_the_other_connected() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));
        recv_device_state(&handle, "id-2", ConnectionState::Connected);

        handle.send(Command::Disconnect("id-1".to_owned()));

        let connections = recv_connections(&handle);
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].device.id(), "id-2");
        assert_eq!(connections[0].snapshot.state, ConnectionState::Connected);
        assert!(control.closed_ids().iter().any(|id| id == "id-1"));
        assert!(!control.closed_ids().iter().any(|id| id == "id-2"));

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn an_open_timeout_only_recovers_the_failing_source() {
        let control = MockControl::new();
        control.push_open(OpenOutcome::TimedOut);
        let mut slow = config();
        slow.reconnect = ReconnectPolicy::new([Duration::from_secs(5)]).expect("valid delay");
        let (handle, _diagnostics) = start_worker_with_config(&control, slow);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Recovering);

        control.push_open(OpenOutcome::Opened);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));

        let connections = recv_connections_until(&handle, |connections| {
            connections.len() == 2
                && connections.iter().any(|connection| {
                    connection.device.id() == "id-2"
                        && connection.snapshot.state == ConnectionState::Connected
                })
        });
        let failing = connections
            .iter()
            .find(|connection| connection.device.id() == "id-1")
            .expect("the failing source is listed");
        let healthy = connections
            .iter()
            .find(|connection| connection.device.id() == "id-2")
            .expect("the healthy source is listed");
        assert_eq!(failing.snapshot.state, ConnectionState::Recovering);
        assert_eq!(healthy.snapshot.state, ConnectionState::Connected);

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_session_that_closes_during_open_is_not_connected() {
        let control = MockControl::new();
        control.set_open_event(ConnectionEvent::StateChanged(PlaybackState::Closed));
        control.push_open(OpenOutcome::Opened);
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Connecting);
        recv_device_state(&handle, "id-1", ConnectionState::Recovering);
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
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));

        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Connecting);
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_source_added_event_while_connected_does_not_reconnect() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);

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
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Recovering);

        control.emit_endpoint(EndpointEvent::Connected {
            name: Some("Pixel".to_owned()),
        });

        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Connecting);
        assert!(control.creates() >= 2);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_closed_event_only_recovers_the_affected_source() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));
        recv_device_state(&handle, "id-2", ConnectionState::Connected);

        control.set_device_state("id-1", PlaybackState::Closed);
        control.emit_connection("id-1", ConnectionEvent::StateChanged(PlaybackState::Closed));

        recv_device_state(&handle, "id-1", ConnectionState::Recovering);
        recv_device_state(&handle, "id-2", ConnectionState::Connected);
        assert!(!control.closed_ids().iter().any(|id| id == "id-2"));

        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn the_health_watchdog_reconnects_after_two_strikes() {
        let control = MockControl::new();
        let (handle, diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);

        control.set_device_state("id-1", PlaybackState::Closed);
        let recovering = recv_device_state(&handle, "id-1", ConnectionState::Recovering);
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
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Recovering);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn a_start_failure_schedules_a_reconnect() {
        let control = MockControl::new();
        control.set_start_error("start failed");
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Enabling);
        recv_device_state(&handle, "id-1", ConnectionState::Recovering);
        assert_eq!(control.closes(), 1);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn reconnect_all_forces_every_session() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);
        handle.send(Command::SelectAndConnect(device("id-1", "Pixel")));
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        handle.send(Command::SelectAndConnect(device("id-2", "iPhone")));
        recv_device_state(&handle, "id-2", ConnectionState::Connected);

        handle.send(Command::Reconnect);
        wait_for_creates(&control, 4);
        recv_device_state(&handle, "id-1", ConnectionState::Connected);
        recv_device_state(&handle, "id-2", ConnectionState::Connected);

        assert_eq!(control.creates(), 4);
        assert!(handle.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn shutdown_publishes_an_empty_source_list_and_stops() {
        let control = MockControl::new();
        let (handle, _diagnostics) = start_worker(&control);

        handle.send(Command::Start);
        let _ = recv_connections(&handle);

        assert!(handle.shutdown(Duration::from_secs(2)));
    }
}
