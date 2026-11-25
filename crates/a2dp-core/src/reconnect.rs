//! Reconnect backoff policy.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.ReconnectPolicy`. The
//! default delays and the cap are identical: 1, 2, 5, 10, 20, and 30 seconds,
//! with the last delay repeating for every later attempt.
//!
//! Rust's [`Duration`] cannot be negative, so the upstream rejection of a
//! negative delay is enforced by the type system. A zero delay is still
//! rejected, as upstream rejects every non-positive delay.

use std::time::Duration;
use thiserror::Error;

/// The upstream reconnect delays, in order.
pub const DEFAULT_DELAYS: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
];

/// A failure while configuring or using a [`ReconnectPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ReconnectError {
    /// The policy was created without any delay.
    #[error("at least one reconnect delay is required")]
    NoDelays,

    /// The policy contains a zero delay.
    #[error("reconnect delays must be positive")]
    ZeroDelay,

    /// The caller asked for the delay of attempt zero or a negative attempt.
    /// Negative attempts are not representable in Rust.
    #[error("the retry attempt must be at least 1")]
    AttemptMustBePositive,
}

/// Maps a retry attempt to the delay before that attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    delays: Vec<Duration>,
}

impl ReconnectPolicy {
    /// Creates a policy with the upstream defaults.
    pub fn new_default() -> Self {
        Self {
            delays: DEFAULT_DELAYS.to_vec(),
        }
    }

    /// Creates a policy with a custom delay list.
    ///
    /// At least one delay is required, and every delay must be positive. The
    /// last delay repeats for every later attempt.
    pub fn new(delays: impl IntoIterator<Item = Duration>) -> Result<Self, ReconnectError> {
        let delays: Vec<Duration> = delays.into_iter().collect();

        if delays.is_empty() {
            return Err(ReconnectError::NoDelays);
        }

        if delays.iter().any(Duration::is_zero) {
            return Err(ReconnectError::ZeroDelay);
        }

        Ok(Self { delays })
    }

    /// The configured delays, in order.
    pub fn delays(&self) -> &[Duration] {
        &self.delays
    }

    /// The delay before `attempt`, where the first attempt is `1`.
    ///
    /// Attempts beyond the configured list use the last delay.
    pub fn delay(&self, attempt: u32) -> Result<Duration, ReconnectError> {
        if attempt == 0 {
            return Err(ReconnectError::AttemptMustBePositive);
        }

        // `attempt - 1` cannot overflow because attempt is non-zero. On every
        // supported target usize is at least 32 bits, so the conversion cannot
        // fail; saturating at usize::MAX only matters on hypothetical targets.
        let index = usize::try_from(attempt - 1)
            .unwrap_or(usize::MAX)
            .min(self.delays.len() - 1);

        Ok(self.delays[index])
    }
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::new_default()
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_DELAYS, ReconnectError, ReconnectPolicy};
    use std::time::Duration;

    #[test]
    fn delay_increases_and_then_caps() {
        let policy = ReconnectPolicy::default();

        assert_eq!(policy.delay(1), Ok(Duration::from_secs(1)));
        assert_eq!(policy.delay(3), Ok(Duration::from_secs(5)));
        assert_eq!(policy.delay(6), Ok(Duration::from_secs(30)));
        assert_eq!(policy.delay(100), Ok(Duration::from_secs(30)));
    }

    #[test]
    fn attempt_must_be_positive() {
        let policy = ReconnectPolicy::default();

        assert_eq!(policy.delay(0), Err(ReconnectError::AttemptMustBePositive));
    }

    #[test]
    fn an_empty_delay_list_is_rejected() {
        assert_eq!(
            ReconnectPolicy::new(Vec::<Duration>::new()),
            Err(ReconnectError::NoDelays)
        );
    }

    #[test]
    fn a_zero_delay_is_rejected() {
        // Rust's Duration cannot represent a negative delay, so zero is the
        // only non-positive value the constructor can receive.
        assert_eq!(
            ReconnectPolicy::new([Duration::ZERO]),
            Err(ReconnectError::ZeroDelay)
        );
        assert_eq!(
            ReconnectPolicy::new([Duration::from_secs(1), Duration::ZERO]),
            Err(ReconnectError::ZeroDelay)
        );
    }

    #[test]
    fn the_defaults_match_the_upstream_list() {
        let policy = ReconnectPolicy::default();

        assert_eq!(policy.delays(), DEFAULT_DELAYS);
        assert_eq!(policy.delays().len(), 6);
    }

    #[test]
    fn a_custom_list_is_used_and_the_last_delay_caps() {
        let policy = ReconnectPolicy::new([Duration::from_millis(100), Duration::from_millis(250)])
            .expect("the custom delays are valid");

        assert_eq!(policy.delay(1), Ok(Duration::from_millis(100)));
        assert_eq!(policy.delay(2), Ok(Duration::from_millis(250)));
        assert_eq!(policy.delay(3), Ok(Duration::from_millis(250)));
        assert_eq!(policy.delay(1_000), Ok(Duration::from_millis(250)));
    }

    #[test]
    fn a_single_delay_caps_immediately() {
        let policy = ReconnectPolicy::new([Duration::from_secs(7)]).expect("the delay is valid");

        assert_eq!(policy.delay(1), Ok(Duration::from_secs(7)));
        assert_eq!(policy.delay(2), Ok(Duration::from_secs(7)));
    }

    #[test]
    fn the_largest_attempt_uses_the_last_delay() {
        let policy = ReconnectPolicy::default();

        assert_eq!(policy.delay(u32::MAX), Ok(Duration::from_secs(30)));
    }

    #[test]
    fn the_errors_are_displayable() {
        assert_eq!(
            ReconnectError::NoDelays.to_string(),
            "at least one reconnect delay is required"
        );
        assert_eq!(
            ReconnectError::ZeroDelay.to_string(),
            "reconnect delays must be positive"
        );
        assert_eq!(
            ReconnectError::AttemptMustBePositive.to_string(),
            "the retry attempt must be at least 1"
        );
    }
}
