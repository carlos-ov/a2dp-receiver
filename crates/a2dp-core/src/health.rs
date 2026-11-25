//! Connection health policy.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.ConnectionHealthPolicy`.
//! Windows occasionally drops an `AudioPlaybackConnection` state change, which
//! leaves the application reporting [`ConnectionState::Connected`] over a
//! session that carries no audio. The policy requests a reconnection only after
//! consecutive unhealthy observations, so a session that is still settling is
//! not torn down.
//!
//! The upstream class guards its strike counter with a lock because the UI and
//! the worker can both call it. In this port the worker owns the policy, so the
//! counter is plain state and the methods take `&mut self`. That follows
//! ADR-0007: no lock around worker state.

use crate::state::ConnectionState;
use thiserror::Error;

/// The default number of consecutive unhealthy observations before a reconnect.
pub const DEFAULT_STRIKES_REQUIRED: u32 = 2;

/// A failure while configuring a [`ConnectionHealthPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HealthError {
    /// The policy was created with zero strikes required, which would either
    /// reconnect on every observation or never reconnect.
    #[error("at least one health strike is required")]
    ZeroStrikesRequired,
}

/// Decides whether a periodic health check must force a reconnection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionHealthPolicy {
    strikes_required: u32,
    strikes: u32,
}

impl ConnectionHealthPolicy {
    /// Creates a policy that reconnects after `strikes_required` consecutive
    /// unhealthy observations.
    pub fn new(strikes_required: u32) -> Result<Self, HealthError> {
        if strikes_required == 0 {
            return Err(HealthError::ZeroStrikesRequired);
        }

        Ok(Self {
            strikes_required,
            strikes: 0,
        })
    }

    /// The configured number of strikes required.
    pub fn strikes_required(&self) -> u32 {
        self.strikes_required
    }

    /// The number of consecutive unhealthy observations recorded so far.
    pub fn strikes(&self) -> u32 {
        self.strikes
    }

    /// Records one observation and reports whether a reconnect is required.
    ///
    /// A reconnect is only requested when a source is selected, the reported
    /// state is [`ConnectionState::Connected`], and Windows does not report the
    /// underlying session as open. `session_is_open` is `None` when no session
    /// object exists, which is also unhealthy.
    ///
    /// Any other observation clears the pending strikes and returns `false`.
    /// When the threshold is reached the strikes are cleared, so the next
    /// reconnect needs a fresh run of unhealthy observations.
    pub fn requires_reconnect(
        &mut self,
        state: ConnectionState,
        session_is_open: Option<bool>,
        has_target: bool,
    ) -> bool {
        // Every other state either already has a retry pending or is not
        // supposed to carry audio.
        let unhealthy =
            has_target && state == ConnectionState::Connected && session_is_open != Some(true);

        if !unhealthy {
            self.strikes = 0;
            return false;
        }

        // The counter never exceeds `strikes_required`, so this cannot
        // overflow; `saturating_add` keeps that true if the invariant changes.
        self.strikes = self.strikes.saturating_add(1);

        if self.strikes < self.strikes_required {
            return false;
        }

        self.strikes = 0;
        true
    }

    /// Clears any pending strikes without changing the configuration.
    pub fn reset(&mut self) {
        self.strikes = 0;
    }
}

impl Default for ConnectionHealthPolicy {
    fn default() -> Self {
        Self {
            strikes_required: DEFAULT_STRIKES_REQUIRED,
            strikes: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionHealthPolicy, DEFAULT_STRIKES_REQUIRED, HealthError};
    use crate::state::ConnectionState;

    fn connected() -> ConnectionState {
        ConnectionState::Connected
    }

    #[test]
    fn connected_over_a_closed_session_reconnects_after_the_required_strikes() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn connected_without_a_session_object_is_also_unhealthy() {
        let mut policy = ConnectionHealthPolicy::new(1).expect("valid policy");

        assert!(policy.requires_reconnect(connected(), None, true));
    }

    #[test]
    fn a_healthy_observation_clears_the_strikes() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(!policy.requires_reconnect(connected(), Some(true), true));
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn only_the_connected_state_is_policed() {
        for state in [
            ConnectionState::Recovering,
            ConnectionState::Connecting,
            ConnectionState::Enabling,
            ConnectionState::WaitingForDevice,
            ConnectionState::Disabled,
        ] {
            let mut policy = ConnectionHealthPolicy::new(1).expect("valid policy");

            assert!(
                !policy.requires_reconnect(state, Some(false), true),
                "{state:?}"
            );
        }
    }

    #[test]
    fn nothing_happens_without_a_selected_source() {
        let mut policy = ConnectionHealthPolicy::new(1).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), false));
    }

    #[test]
    fn reset_clears_the_pending_strikes() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        policy.reset();
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn strikes_required_must_be_positive() {
        assert_eq!(
            ConnectionHealthPolicy::new(0),
            Err(HealthError::ZeroStrikesRequired)
        );
    }

    #[test]
    fn the_default_requires_two_strikes() {
        let mut policy = ConnectionHealthPolicy::default();

        assert_eq!(policy.strikes_required(), DEFAULT_STRIKES_REQUIRED);
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn the_counter_is_cleared_after_a_trigger() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
        assert_eq!(policy.strikes(), 0);
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn an_unpoliced_state_resets_a_pending_strike() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(!policy.requires_reconnect(ConnectionState::WaitingForDevice, Some(false), true));
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn a_missing_target_resets_a_pending_strike() {
        let mut policy = ConnectionHealthPolicy::new(2).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(!policy.requires_reconnect(connected(), Some(false), false));
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn every_session_value_is_handled() {
        let mut policy = ConnectionHealthPolicy::new(1).expect("valid policy");

        assert!(policy.requires_reconnect(connected(), Some(false), true));
        assert!(!policy.requires_reconnect(connected(), Some(true), true));
        assert!(policy.requires_reconnect(connected(), None, true));
    }

    #[test]
    fn a_large_threshold_does_not_trigger_early() {
        let mut policy = ConnectionHealthPolicy::new(3).expect("valid policy");

        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert!(!policy.requires_reconnect(connected(), Some(false), true));
        assert_eq!(policy.strikes(), 2);
        assert!(policy.requires_reconnect(connected(), Some(false), true));
    }

    #[test]
    fn the_error_is_displayable() {
        assert_eq!(
            HealthError::ZeroStrikesRequired.to_string(),
            "at least one health strike is required"
        );
    }
}
