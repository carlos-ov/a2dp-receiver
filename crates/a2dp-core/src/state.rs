//! Connection state, snapshots, and the state-to-tone mapping.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.ConnectionState`,
//! `ConnectionSnapshot`, `ConnectionStateMachine`, and `ConnectionTone` from the
//! upstream .NET project.
//!
//! The state machine is single-threaded by design. The Bluetooth worker owns it
//! and publishes [`ConnectionSnapshot`] clones through a channel, replacing the
//! upstream lock and `Changed` event. The upstream event fired callbacks while
//! holding a lock; this port has no callback under a lock.
//!
//! Messages are supplied by a [`StateMessages`] implementation so the state
//! machine has no hardcoded UI strings. [`EnglishStateMessages`] is the fallback
//! used by [`ConnectionStateMachine::new`]; CORE-08's locale loader implements
//! the same trait for the selected language.

use std::sync::Arc;
use std::time::Duration;

use crate::device::DeviceRecord;

/// The connection lifecycle, in the same declaration order as upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConnectionState {
    /// The receiver is off or the user has not selected a source.
    Disabled,
    /// A source is selected but not connected yet.
    WaitingForDevice,
    /// The A2DP receiver is being enabled.
    Enabling,
    /// The audio connection is being opened.
    Connecting,
    /// Audio is flowing to the default Windows output.
    Connected,
    /// A previously established connection was lost and a retry is scheduled.
    Recovering,
}

impl ConnectionState {
    /// Every declared state, for exhaustive UI and test coverage.
    pub const ALL: [Self; 6] = [
        Self::Disabled,
        Self::WaitingForDevice,
        Self::Enabling,
        Self::Connecting,
        Self::Connected,
        Self::Recovering,
    ];

    /// How the state should read at a glance.
    pub const fn tone(self) -> ConnectionTone {
        match self {
            Self::Connected => ConnectionTone::Ok,
            Self::Recovering => ConnectionTone::Warning,
            Self::Enabling | Self::Connecting => ConnectionTone::Progress,
            Self::WaitingForDevice | Self::Disabled => ConnectionTone::Neutral,
        }
    }
}

/// How a connection state should read at a glance.
///
/// The interface maps each tone to a colour, which keeps the rule that decides
/// "is this good or bad" out of the drawing code and under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionTone {
    /// Idle or not yet meaningful.
    Neutral,
    /// Work in progress.
    Progress,
    /// Connected and healthy.
    Ok,
    /// A connection was lost and is being recovered.
    Warning,
}

/// The state and user-facing message the application currently reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSnapshot {
    /// The current lifecycle state.
    pub state: ConnectionState,
    /// The message to show in the window and the tray tooltip.
    pub message: String,
    /// The retry attempt this snapshot belongs to; zero outside recovery.
    pub retry_attempt: u32,
}

impl ConnectionSnapshot {
    /// Creates a snapshot.
    pub fn new(state: ConnectionState, message: impl Into<String>, retry_attempt: u32) -> Self {
        Self {
            state,
            message: message.into(),
            retry_attempt,
        }
    }
}

/// The connection state of one source.
///
/// The worker keeps one state machine per source so two phones can connect at
/// the same time without sharing a generation, a retry counter, or a snapshot
/// (ADR-0010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConnectionSnapshot {
    /// The source this snapshot belongs to.
    pub device: DeviceRecord,
    /// The source's lifecycle state and message.
    pub snapshot: ConnectionSnapshot,
}

impl DeviceConnectionSnapshot {
    /// Creates a per-source snapshot.
    pub fn new(device: DeviceRecord, snapshot: ConnectionSnapshot) -> Self {
        Self { device, snapshot }
    }
}

/// The localized messages the state machine needs.
///
/// Implementations must be cheap and must not call back into the state machine.
pub trait StateMessages: Send + Sync {
    /// Message for the disabled state and the initial snapshot.
    fn receiver_disabled(&self) -> String;

    /// Message while a selected source is not connected.
    fn waiting_for_source(&self) -> String;

    /// Message while the A2DP receiver is being enabled.
    fn enabling_receiver(&self) -> String;

    /// Message while the audio connection is being opened.
    fn opening_connection(&self) -> String;

    /// Message once audio is connected.
    fn bluetooth_connected(&self) -> String;

    /// Message for a lost connection, with the retry delay in seconds.
    fn connection_lost(&self, delay_seconds: f64) -> String;
}

/// The upstream English resource values, used as the fallback.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnglishStateMessages;

impl StateMessages for EnglishStateMessages {
    fn receiver_disabled(&self) -> String {
        "Receiver disabled.".to_owned()
    }

    fn waiting_for_source(&self) -> String {
        "Waiting for a paired Bluetooth audio source.".to_owned()
    }

    fn enabling_receiver(&self) -> String {
        "Enabling the A2DP receiver...".to_owned()
    }

    fn opening_connection(&self) -> String {
        "Opening the audio connection...".to_owned()
    }

    fn bluetooth_connected(&self) -> String {
        "Bluetooth audio is connected to the default Windows output.".to_owned()
    }

    fn connection_lost(&self, delay_seconds: f64) -> String {
        // .NET's `{0:0}` format rounds half away from zero; `f64::round` does
        // the same for the positive delays this application produces.
        format!(
            "Connection lost. Retrying in {:.0}s.",
            delay_seconds.round()
        )
    }
}

/// Owns the current [`ConnectionSnapshot`] and applies lifecycle transitions.
///
/// The worker owns one machine and sends snapshot clones to the UI and tray.
/// Transition methods return a clone of the stored snapshot, mirroring the
/// upstream `Changed` event's payload without a callback under a lock.
pub struct ConnectionStateMachine {
    snapshot: ConnectionSnapshot,
    messages: Arc<dyn StateMessages>,
}

impl ConnectionStateMachine {
    /// Creates a machine with the English fallback messages.
    pub fn new() -> Self {
        Self::with_messages(Arc::new(EnglishStateMessages))
    }

    /// Creates a machine with the given localized messages.
    pub fn with_messages(messages: Arc<dyn StateMessages>) -> Self {
        let snapshot =
            ConnectionSnapshot::new(ConnectionState::Disabled, messages.receiver_disabled(), 0);

        Self { snapshot, messages }
    }

    /// The current snapshot.
    pub fn snapshot(&self) -> &ConnectionSnapshot {
        &self.snapshot
    }

    /// Enters the waiting state. `message` overrides the localized default.
    pub fn waiting(&mut self, message: Option<&str>) -> ConnectionSnapshot {
        let message = message.map_or_else(|| self.messages.waiting_for_source(), str::to_owned);
        self.transition(ConnectionState::WaitingForDevice, message, 0)
    }

    /// Enters the enabling state.
    pub fn enabling(&mut self) -> ConnectionSnapshot {
        let message = self.messages.enabling_receiver();
        self.transition(ConnectionState::Enabling, message, 0)
    }

    /// Enters the connecting state for `attempt`.
    pub fn connecting(&mut self, attempt: u32) -> ConnectionSnapshot {
        let message = self.messages.opening_connection();
        self.transition(ConnectionState::Connecting, message, attempt)
    }

    /// Enters the connected state and clears the retry attempt.
    pub fn connected(&mut self) -> ConnectionSnapshot {
        let message = self.messages.bluetooth_connected();
        self.transition(ConnectionState::Connected, message, 0)
    }

    /// Enters the recovering state with the next retry delay.
    pub fn recovering(&mut self, attempt: u32, delay: Duration) -> ConnectionSnapshot {
        let message = self.messages.connection_lost(delay.as_secs_f64());
        self.transition(ConnectionState::Recovering, message, attempt)
    }

    /// Enters the disabled state and clears the retry attempt.
    pub fn disabled(&mut self) -> ConnectionSnapshot {
        let message = self.messages.receiver_disabled();
        self.transition(ConnectionState::Disabled, message, 0)
    }

    fn transition(
        &mut self,
        state: ConnectionState,
        message: String,
        retry_attempt: u32,
    ) -> ConnectionSnapshot {
        self.snapshot = ConnectionSnapshot::new(state, message, retry_attempt);
        self.snapshot.clone()
    }
}

impl Default for ConnectionStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConnectionSnapshot, ConnectionState, ConnectionStateMachine, ConnectionTone,
        EnglishStateMessages, StateMessages,
    };
    use std::sync::Arc;
    use std::time::Duration;

    struct PortugueseStateMessages;

    impl StateMessages for PortugueseStateMessages {
        fn receiver_disabled(&self) -> String {
            "Receptor desativado.".to_owned()
        }

        fn waiting_for_source(&self) -> String {
            "Aguardando uma fonte de áudio Bluetooth pareada.".to_owned()
        }

        fn enabling_receiver(&self) -> String {
            "Habilitando o receptor A2DP...".to_owned()
        }

        fn opening_connection(&self) -> String {
            "Abrindo a conexão de áudio...".to_owned()
        }

        fn bluetooth_connected(&self) -> String {
            "Áudio Bluetooth conectado à saída padrão do Windows.".to_owned()
        }

        fn connection_lost(&self, delay_seconds: f64) -> String {
            format!(
                "Conexão perdida. Nova tentativa em {:.0}s.",
                delay_seconds.round()
            )
        }
    }

    #[test]
    fn starts_disabled_with_the_english_fallback() {
        let machine = ConnectionStateMachine::new();

        assert_eq!(machine.snapshot().state, ConnectionState::Disabled);
        assert_eq!(machine.snapshot().message, "Receiver disabled.");
        assert_eq!(machine.snapshot().retry_attempt, 0);
    }

    #[test]
    fn successful_connection_resets_the_retry_count() {
        let mut machine = ConnectionStateMachine::new();

        machine.waiting(None);
        machine.enabling();
        machine.connecting(3);
        machine.connected();

        assert_eq!(machine.snapshot().state, ConnectionState::Connected);
        assert_eq!(machine.snapshot().retry_attempt, 0);
    }

    #[test]
    fn recovering_preserves_the_attempt_and_the_delay() {
        let mut machine = ConnectionStateMachine::new();

        machine.recovering(2, Duration::from_secs(5));

        assert_eq!(machine.snapshot().state, ConnectionState::Recovering);
        assert_eq!(machine.snapshot().retry_attempt, 2);
        assert!(machine.snapshot().message.contains("5s"));
    }

    #[test]
    fn a_transition_returns_the_published_snapshot() {
        let mut machine = ConnectionStateMachine::new();

        let returned = machine.recovering(1, Duration::from_secs(1));

        assert_eq!(&returned, machine.snapshot());
        assert_eq!(returned.state, ConnectionState::Recovering);
    }

    #[test]
    fn disabled_resets_the_retry_count_and_restores_the_initial_message() {
        let mut machine = ConnectionStateMachine::new();
        let initial_message = machine.snapshot().message.clone();

        machine.connecting(3);
        machine.disabled();

        assert_eq!(machine.snapshot().state, ConnectionState::Disabled);
        assert_eq!(machine.snapshot().retry_attempt, 0);
        assert_eq!(machine.snapshot().message, initial_message);
    }

    #[test]
    fn waiting_resets_the_retry_count() {
        let mut machine = ConnectionStateMachine::new();

        machine.connecting(2);
        machine.waiting(None);

        assert_eq!(machine.snapshot().state, ConnectionState::WaitingForDevice);
        assert_eq!(machine.snapshot().retry_attempt, 0);
        assert!(!machine.snapshot().message.is_empty());
    }

    #[test]
    fn waiting_uses_the_message_it_is_given() {
        let mut machine = ConnectionStateMachine::new();

        machine.waiting(Some("custom message"));

        assert_eq!(machine.snapshot().message, "custom message");
    }

    #[test]
    fn enabling_resets_the_retry_count() {
        let mut machine = ConnectionStateMachine::new();

        machine.connecting(2);
        machine.enabling();

        assert_eq!(machine.snapshot().state, ConnectionState::Enabling);
        assert_eq!(machine.snapshot().retry_attempt, 0);
    }

    #[test]
    fn uses_the_selected_locale() {
        let mut machine = ConnectionStateMachine::with_messages(Arc::new(PortugueseStateMessages));

        assert_eq!(machine.snapshot().message, "Receptor desativado.");

        machine.recovering(1, Duration::from_secs(5));

        assert_eq!(
            machine.snapshot().message,
            "Conexão perdida. Nova tentativa em 5s."
        );
    }

    #[test]
    fn maps_each_state_to_its_tone() {
        let cases = [
            (ConnectionState::Connected, ConnectionTone::Ok),
            (ConnectionState::Recovering, ConnectionTone::Warning),
            (ConnectionState::Enabling, ConnectionTone::Progress),
            (ConnectionState::Connecting, ConnectionTone::Progress),
            (ConnectionState::WaitingForDevice, ConnectionTone::Neutral),
            (ConnectionState::Disabled, ConnectionTone::Neutral),
        ];

        for (state, expected) in cases {
            assert_eq!(state.tone(), expected, "{state:?}");
        }
    }

    #[test]
    fn only_the_connected_state_reads_as_success() {
        let successes: Vec<ConnectionState> = ConnectionState::ALL
            .into_iter()
            .filter(|state| state.tone() == ConnectionTone::Ok)
            .collect();

        assert_eq!(successes, vec![ConnectionState::Connected]);
    }

    #[test]
    fn every_declared_state_is_covered_by_the_tone_test() {
        // A state added later must be given a tone deliberately rather than
        // falling through. `ConnectionState::tone` is exhaustive, so a new
        // variant also fails to compile until it is handled.
        let mut covered = [
            ConnectionState::Connected,
            ConnectionState::Recovering,
            ConnectionState::Enabling,
            ConnectionState::Connecting,
            ConnectionState::WaitingForDevice,
            ConnectionState::Disabled,
        ];
        covered.sort();

        let mut all = ConnectionState::ALL;
        all.sort();

        assert_eq!(all, covered);
    }

    #[test]
    fn the_english_fallback_implements_every_message() {
        let messages = EnglishStateMessages;

        assert_eq!(messages.receiver_disabled(), "Receiver disabled.");
        assert_eq!(
            messages.waiting_for_source(),
            "Waiting for a paired Bluetooth audio source."
        );
        assert_eq!(
            messages.enabling_receiver(),
            "Enabling the A2DP receiver..."
        );
        assert_eq!(
            messages.opening_connection(),
            "Opening the audio connection..."
        );
        assert_eq!(
            messages.bluetooth_connected(),
            "Bluetooth audio is connected to the default Windows output."
        );
        assert_eq!(
            messages.connection_lost(5.0),
            "Connection lost. Retrying in 5s."
        );
    }

    #[test]
    fn snapshots_compare_by_value() {
        let left = ConnectionSnapshot::new(ConnectionState::Connected, "message", 0);
        let right = ConnectionSnapshot::new(ConnectionState::Connected, "message", 0);

        assert_eq!(left, right);
    }

    #[test]
    fn device_snapshots_keep_the_source_and_state_together() {
        use crate::device::DeviceRecord;

        let snapshot = super::DeviceConnectionSnapshot::new(
            DeviceRecord::new("id-1", "Pixel"),
            ConnectionSnapshot::new(ConnectionState::Connected, "message", 0),
        );

        assert_eq!(snapshot.device.id(), "id-1");
        assert_eq!(snapshot.snapshot.state, ConnectionState::Connected);
    }
}
