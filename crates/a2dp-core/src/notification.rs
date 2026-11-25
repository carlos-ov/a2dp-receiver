//! Tray notification policy.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.NotificationPolicy`.
//! It turns connection state observations into tray balloons. Recovery is
//! announced once per outage so the bounded backoff does not produce one
//! balloon per attempt.
//!
//! The upstream class guards its state with a lock. In this port the worker owns
//! the policy and publishes [`TrayNotification`] values, so the methods take
//! `&mut self` (ADR-0007).

use crate::state::ConnectionState;

/// The balloon a state observation should raise, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayNotification {
    /// No balloon.
    None,
    /// A source connected.
    Connected,
    /// An established connection was lost.
    ConnectionLost,
}

/// Turns connection state observations into tray balloons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPolicy {
    last: ConnectionState,
    was_connected: bool,
    loss_announced: bool,
}

impl NotificationPolicy {
    /// Creates a policy that has not seen any state yet.
    pub fn new() -> Self {
        Self {
            last: ConnectionState::Disabled,
            was_connected: false,
            loss_announced: false,
        }
    }

    /// Records one observation and returns the balloon it warrants.
    ///
    /// `Connected` raises a balloon only on the transition into the state.
    /// `Recovering` raises one only when a connection was established earlier
    /// and this outage has not been announced yet; without a prior connection
    /// it is a failed first attempt, not a loss.
    pub fn evaluate(&mut self, state: ConnectionState) -> TrayNotification {
        let previous = self.last;
        self.last = state;

        match state {
            ConnectionState::Connected if previous != ConnectionState::Connected => {
                self.was_connected = true;
                self.loss_announced = false;
                TrayNotification::Connected
            }
            ConnectionState::Connected => {
                // A repeated Connected observation still ends any outage that
                // was announced, so the next loss is reported again.
                self.loss_announced = false;
                TrayNotification::None
            }
            ConnectionState::Recovering if self.was_connected && !self.loss_announced => {
                self.loss_announced = true;
                TrayNotification::ConnectionLost
            }
            _ => TrayNotification::None,
        }
    }
}

impl Default for NotificationPolicy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{NotificationPolicy, TrayNotification};
    use crate::state::ConnectionState;

    #[test]
    fn reaching_connected_notifies_once() {
        let mut policy = NotificationPolicy::new();

        assert_eq!(
            policy.evaluate(ConnectionState::Connected),
            TrayNotification::Connected
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Connected),
            TrayNotification::None
        );
    }

    #[test]
    fn only_the_first_recovering_attempt_notifies() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);

        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::ConnectionLost
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Connecting),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Connecting),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::None
        );
    }

    #[test]
    fn recovering_notifies_again_after_a_connection() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);
        policy.evaluate(ConnectionState::Recovering);
        policy.evaluate(ConnectionState::Recovering);

        assert_eq!(
            policy.evaluate(ConnectionState::Connected),
            TrayNotification::Connected
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::ConnectionLost
        );
    }

    #[test]
    fn recovering_as_the_first_state_is_silent() {
        let mut policy = NotificationPolicy::new();

        assert_eq!(
            policy.evaluate(ConnectionState::Connecting),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::None
        );
    }

    #[test]
    fn recovering_after_an_established_connection_announces_the_loss() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);

        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::ConnectionLost
        );
    }

    #[test]
    fn intermediate_states_are_silent() {
        for state in [
            ConnectionState::Enabling,
            ConnectionState::Connecting,
            ConnectionState::WaitingForDevice,
            ConnectionState::Disabled,
        ] {
            let mut policy = NotificationPolicy::new();

            assert_eq!(policy.evaluate(state), TrayNotification::None, "{state:?}");
        }
    }

    #[test]
    fn a_new_policy_starts_from_disabled() {
        let mut policy = NotificationPolicy::new();

        assert_eq!(
            policy.evaluate(ConnectionState::Disabled),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Connected),
            TrayNotification::Connected
        );
    }

    #[test]
    fn reconnecting_after_an_intermediate_state_notifies_again() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);
        policy.evaluate(ConnectionState::Recovering);

        assert_eq!(
            policy.evaluate(ConnectionState::WaitingForDevice),
            TrayNotification::None
        );
        assert_eq!(
            policy.evaluate(ConnectionState::Connected),
            TrayNotification::Connected
        );
    }

    #[test]
    fn connected_after_any_other_state_notifies() {
        for state in [
            ConnectionState::Disabled,
            ConnectionState::WaitingForDevice,
            ConnectionState::Enabling,
            ConnectionState::Connecting,
            ConnectionState::Recovering,
        ] {
            let mut policy = NotificationPolicy::new();

            assert_eq!(
                policy.evaluate(state),
                TrayNotification::None,
                "entering {state:?}"
            );
            assert_eq!(
                policy.evaluate(ConnectionState::Connected),
                TrayNotification::Connected,
                "after {state:?}"
            );
        }
    }

    #[test]
    fn each_outage_is_announced_once_even_across_retries() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);

        for _ in 0..3 {
            assert_eq!(
                policy.evaluate(ConnectionState::Recovering),
                TrayNotification::ConnectionLost
            );
            for _ in 0..3 {
                assert_eq!(
                    policy.evaluate(ConnectionState::Connecting),
                    TrayNotification::None
                );
                assert_eq!(
                    policy.evaluate(ConnectionState::Recovering),
                    TrayNotification::None
                );
            }
            assert_eq!(
                policy.evaluate(ConnectionState::Connected),
                TrayNotification::Connected
            );
        }
    }

    #[test]
    fn the_connection_memory_survives_intermediate_states() {
        let mut policy = NotificationPolicy::new();
        policy.evaluate(ConnectionState::Connected);
        policy.evaluate(ConnectionState::WaitingForDevice);
        policy.evaluate(ConnectionState::Enabling);
        policy.evaluate(ConnectionState::Connecting);

        assert_eq!(
            policy.evaluate(ConnectionState::Recovering),
            TrayNotification::ConnectionLost
        );
    }

    #[test]
    fn only_connected_and_recovering_can_emit_a_balloon() {
        // `Connected` from another state is covered separately; here every
        // other state is observed after an established connection.
        for state in ConnectionState::ALL {
            if state == ConnectionState::Connected {
                continue;
            }

            let mut policy = NotificationPolicy::new();
            policy.evaluate(ConnectionState::Connected);
            let expected = if state == ConnectionState::Recovering {
                TrayNotification::ConnectionLost
            } else {
                TrayNotification::None
            };

            assert_eq!(policy.evaluate(state), expected, "{state:?}");
        }
    }
}
