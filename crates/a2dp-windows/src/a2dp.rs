//! `AudioPlaybackConnection` lifecycle.
//!
//! This is the WinRT side of `BluetoothAudioReceiver.App.BluetoothAudioController`.
//! The worker actor owns retries, generations, and the state machine; this module
//! only performs the four WinRT steps the upstream code needs and reports their
//! results:
//!
//! 1. `TryCreateFromId` creates the connection for a selected source.
//! 2. `StartAsync` makes the connection reachable.
//! 3. `OpenAsync` waits for the phone to start streaming.
//! 4. `Close` releases the session.
//!
//! `OpenAsync` accepts no cancellation token and Windows has been observed to
//! leave it pending. The worker therefore runs it on a short-lived helper thread
//! and waits with a timeout. A timed-out session is abandoned: the state handler
//! is detached and the helper closes the connection when (and if) the call
//! returns. The handle is never reused.
//!
//! # Threading
//!
//! Create, start, and close on the worker thread after initializing the MTA. The
//! helper initializes its own MTA. The state handler runs on a Windows event
//! thread and only sends a channel message.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use a2dp_core::DeviceRecord;
use crossbeam_channel::{RecvTimeoutError, Sender, bounded};
use thiserror::Error;
use windows::Foundation::TypedEventHandler;
use windows::Media::Audio::{
    AudioPlaybackConnection, AudioPlaybackConnectionOpenResult,
    AudioPlaybackConnectionOpenResultStatus, AudioPlaybackConnectionState,
};
use windows::core::{Error as WindowsError, HSTRING, IInspectable};
use windows_future::{IAsyncAction, IAsyncOperation};

use super::com::{ComApartment, ComError, Hresult};

/// The default upper bound for `OpenAsync`.
///
/// The upstream code waits forever. A slow phone normally opens in a few
/// seconds; 30 s avoids abandoning a legitimate attempt while still freeing the
/// worker from a stuck WinRT call.
pub const DEFAULT_OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// The default upper bound for `StartAsync`.
///
/// `StartAsync` normally completes immediately. The bound exists so one source
/// with a stuck WinRT call cannot stop the worker from serving the others.
pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(30);

/// The connection state Windows reports through `StateChanged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    /// The session is not open.
    Closed,
    /// The session is open.
    Opened,
    /// A value this port does not know. Windows does not define one today.
    Unknown(i32),
}

impl From<AudioPlaybackConnectionState> for PlaybackState {
    fn from(state: AudioPlaybackConnectionState) -> Self {
        if state == AudioPlaybackConnectionState::Closed {
            Self::Closed
        } else if state == AudioPlaybackConnectionState::Opened {
            Self::Opened
        } else {
            Self::Unknown(state.0)
        }
    }
}

impl std::fmt::Display for PlaybackState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => formatter.write_str("Closed"),
            Self::Opened => formatter.write_str("Opened"),
            Self::Unknown(value) => write!(formatter, "{value}"),
        }
    }
}

/// The status inside `AudioPlaybackConnectionOpenResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStatus {
    /// Windows opened the session.
    Success,
    /// Windows timed out the request.
    RequestTimedOut,
    /// The system denied the request.
    DeniedBySystem,
    /// Windows reported an unspecified failure.
    UnknownFailure,
    /// A value this port does not know.
    Unknown(i32),
}

impl From<AudioPlaybackConnectionOpenResultStatus> for OpenStatus {
    fn from(status: AudioPlaybackConnectionOpenResultStatus) -> Self {
        if status == AudioPlaybackConnectionOpenResultStatus::Success {
            Self::Success
        } else if status == AudioPlaybackConnectionOpenResultStatus::RequestTimedOut {
            Self::RequestTimedOut
        } else if status == AudioPlaybackConnectionOpenResultStatus::DeniedBySystem {
            Self::DeniedBySystem
        } else if status == AudioPlaybackConnectionOpenResultStatus::UnknownFailure {
            Self::UnknownFailure
        } else {
            Self::Unknown(status.0)
        }
    }
}

impl std::fmt::Display for OpenStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Success => formatter.write_str("Success"),
            Self::RequestTimedOut => formatter.write_str("RequestTimedOut"),
            Self::DeniedBySystem => formatter.write_str("DeniedBySystem"),
            Self::UnknownFailure => formatter.write_str("UnknownFailure"),
            Self::Unknown(value) => write!(formatter, "{value}"),
        }
    }
}

/// One event from the connection's `StateChanged` handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionEvent {
    /// Windows changed the state.
    StateChanged(PlaybackState),
    /// The state could not be read while handling a callback.
    Failed {
        /// What the handler was doing.
        operation: &'static str,
        /// The WinRT error.
        error: Hresult,
    },
}

/// A failure while creating, starting, or closing the connection.
#[derive(Debug, Error)]
pub enum ConnectionError {
    /// `TryCreateFromId` did not return a connection.
    #[error("Windows did not create an AudioPlaybackConnection for {device_id}: {source}")]
    Create {
        /// The selected device ID.
        device_id: String,
        /// The WinRT error.
        source: Hresult,
    },

    /// The `StateChanged` handler could not be registered.
    #[error("could not register the A2DP state handler: {source}")]
    Register {
        /// The WinRT error.
        source: Hresult,
    },

    /// `StartAsync` failed.
    #[error("could not start the A2DP connection: {source}")]
    Start {
        /// The WinRT error.
        source: Hresult,
    },

    /// `StartAsync` did not finish within the timeout.
    #[error("could not start the A2DP connection within {timeout:?}; the session was abandoned")]
    StartTimeout {
        /// The upper bound that expired.
        timeout: Duration,
    },

    /// The `StartAsync` helper thread could not initialize COM.
    #[error("the A2DP start helper could not initialize COM: {0}")]
    StartCom(#[source] ComError),

    /// The `StartAsync` helper thread could not be created.
    #[error("could not start the A2DP start helper thread: {0}")]
    StartHelper(#[source] std::io::Error),

    /// The `StartAsync` helper thread panicked.
    #[error("the A2DP start helper thread panicked")]
    StartPanicked,

    /// The `StateChanged` handler could not be removed.
    #[error("could not detach the A2DP state handler: {source}")]
    Unregister {
        /// The WinRT error.
        source: Hresult,
    },

    /// `Close` failed.
    #[error("could not close the A2DP connection: {source}")]
    Close {
        /// The WinRT error.
        source: Hresult,
    },
}

/// The result of one `OpenAsync` attempt.
#[derive(Debug)]
pub enum OpenOutcome {
    /// The session is open.
    Opened,
    /// Windows returned a non-success status, with the extended error when one
    /// was reported.
    Status {
        /// The status enum from Windows.
        status: OpenStatus,
        /// The `ExtendedError` HRESULT, if it was non-zero.
        extended_error: Option<Hresult>,
    },
    /// `OpenAsync` failed before returning a result.
    Error(Hresult),
    /// The call exceeded the timeout; the session is abandoned and the helper
    /// closes it when the call returns.
    TimedOut,
    /// The helper thread could not initialize its COM apartment.
    ComFailure(ComError),
    /// The helper thread could not be spawned.
    HelperUnavailable(std::io::Error),
    /// The helper thread panicked while opening the connection.
    HelperPanicked,
}

/// A created `AudioPlaybackConnection` and its state handler.
#[derive(Debug)]
pub struct PlaybackConnection {
    connection: AudioPlaybackConnection,
    token: i64,
    detached: AtomicBool,
    abandoned: AtomicBool,
    closed: AtomicBool,
}

impl PlaybackConnection {
    /// Creates the connection for `device_id` and registers the state handler.
    ///
    /// This does not start the connection; call [`Self::start`] next.
    pub fn create(
        device_id: &str,
        events: Sender<ConnectionEvent>,
    ) -> Result<Self, ConnectionError> {
        let id = HSTRING::from(device_id);
        let connection = AudioPlaybackConnection::TryCreateFromId(&id).map_err(|source| {
            ConnectionError::Create {
                device_id: device_id.to_owned(),
                source: source.into(),
            }
        })?;

        let token = connection
            .StateChanged(
                &TypedEventHandler::<AudioPlaybackConnection, IInspectable>::new({
                    let events = events.clone();
                    move |sender, _args| {
                        let Some(sender) = sender.as_ref() else {
                            return Ok(());
                        };
                        match sender.State() {
                            Ok(state) => {
                                let _ = events.send(ConnectionEvent::StateChanged(state.into()));
                            }
                            Err(error) => {
                                let _ = events.send(ConnectionEvent::Failed {
                                    operation: "read the A2DP connection state",
                                    error: error.into(),
                                });
                            }
                        }
                        Ok(())
                    }
                }),
            )
            .map_err(|source| ConnectionError::Register {
                source: source.into(),
            })?;

        Ok(Self {
            connection,
            token,
            detached: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        })
    }

    /// Runs `StartAsync` on a helper thread and waits at most `timeout`.
    ///
    /// A timeout abandons the handle: the state handler is detached, the helper
    /// owns the close, and the caller must not reuse the connection.
    pub fn start(&self, timeout: Duration) -> Result<(), ConnectionError> {
        let (result_sender, result_receiver) = bounded(1);
        let (ack_sender, ack_receiver) = bounded(1);
        let connection = self.connection.clone();

        let helper = std::thread::Builder::new()
            .name("a2dp-start".to_owned())
            .spawn(move || {
                let result = match ComApartment::initialize_mta() {
                    Ok(_apartment) => start_on_helper(&connection),
                    Err(error) => Err(ConnectionError::StartCom(error)),
                };

                let acknowledged =
                    result_sender.send(result).is_ok() && ack_receiver.recv().is_ok();
                if !acknowledged {
                    // The worker timed out or went away. Close on this thread so
                    // the abandoned session does not outlive its owner.
                    let _ = connection.Close();
                }
            })
            .map_err(ConnectionError::StartHelper)?;

        match result_receiver.recv_timeout(timeout) {
            Ok(result) => {
                let _ = ack_sender.send(());
                let _ = helper.join();
                result
            }
            Err(RecvTimeoutError::Timeout) => {
                self.abandon();
                // Do not join: the helper may still be inside StartAsync and
                // closes the abandoned connection when it returns.
                drop(helper);
                Err(ConnectionError::StartTimeout { timeout })
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = helper.join();
                Err(ConnectionError::StartPanicked)
            }
        }
    }

    /// Reads the current state.
    pub fn state(&self) -> Result<PlaybackState, Hresult> {
        self.connection.State().map(Into::into).map_err(Into::into)
    }

    /// Runs `OpenAsync` on a helper thread and waits at most `timeout`.
    ///
    /// A timeout abandons the handle: the state handler is detached, the helper
    /// owns the close, and the caller must not reuse the connection. The helper
    /// acknowledges a completed result; without that acknowledgement it closes
    /// the connection itself, which covers the timeout race.
    pub fn open(&self, timeout: Duration) -> OpenOutcome {
        let (result_sender, result_receiver) = bounded(1);
        let (ack_sender, ack_receiver) = bounded(1);
        let connection = self.connection.clone();

        let helper = std::thread::Builder::new()
            .name("a2dp-open".to_owned())
            .spawn(move || {
                let outcome = match ComApartment::initialize_mta() {
                    Ok(_apartment) => open_on_helper(&connection),
                    Err(error) => OpenOutcome::ComFailure(error),
                };

                let acknowledged =
                    result_sender.send(outcome).is_ok() && ack_receiver.recv().is_ok();
                if !acknowledged {
                    // The worker timed out or went away. Close on this thread so
                    // the abandoned session does not outlive its owner.
                    let _ = connection.Close();
                }
            });

        let helper = match helper {
            Ok(helper) => helper,
            Err(error) => return OpenOutcome::HelperUnavailable(error),
        };

        match result_receiver.recv_timeout(timeout) {
            Ok(outcome) => {
                let _ = ack_sender.send(());
                let _ = helper.join();
                outcome
            }
            Err(RecvTimeoutError::Timeout) => {
                self.abandon();
                // Do not join: the helper may still be inside OpenAsync and
                // closes the abandoned connection when it returns.
                drop(helper);
                OpenOutcome::TimedOut
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = helper.join();
                OpenOutcome::HelperPanicked
            }
        }
    }

    /// Detaches the state handler and closes the connection, best effort.
    ///
    /// Repeated calls are safe. After an open timeout the handle is abandoned
    /// and the helper performs the close, so this method only detaches the
    /// handler.
    pub fn close(&self) -> Result<(), ConnectionError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let detach_result = self.detach();
        if self.abandoned.load(Ordering::SeqCst) {
            return detach_result;
        }

        let close_result = self
            .connection
            .Close()
            .map_err(|source| ConnectionError::Close {
                source: source.into(),
            });
        detach_result.and(close_result)
    }

    fn detach(&self) -> Result<(), ConnectionError> {
        if self.detached.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.connection
            .RemoveStateChanged(self.token)
            .map_err(|source| ConnectionError::Unregister {
                source: source.into(),
            })
    }

    fn abandon(&self) {
        self.abandoned.store(true, Ordering::SeqCst);
        let _ = self.detach();
    }
}

impl Drop for PlaybackConnection {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn start_on_helper(connection: &AudioPlaybackConnection) -> Result<(), ConnectionError> {
    let action: IAsyncAction =
        connection
            .StartAsync()
            .map_err(|source| ConnectionError::Start {
                source: source.into(),
            })?;
    action.join().map_err(|source| ConnectionError::Start {
        source: source.into(),
    })
}

fn open_on_helper(connection: &AudioPlaybackConnection) -> OpenOutcome {
    let operation: IAsyncOperation<AudioPlaybackConnectionOpenResult> = match connection.OpenAsync()
    {
        Ok(operation) => operation,
        Err(error) => return OpenOutcome::Error(error.into()),
    };

    let result = match operation.join() {
        Ok(result) => result,
        Err(error) => return OpenOutcome::Error(error.into()),
    };

    match result.Status() {
        Ok(status) => {
            let status: OpenStatus = status.into();
            if status == OpenStatus::Success {
                OpenOutcome::Opened
            } else {
                let extended_error = result
                    .ExtendedError()
                    .ok()
                    .filter(|code| code.0 != 0)
                    .map(|code| WindowsError::from_hresult(code).into());
                OpenOutcome::Status {
                    status,
                    extended_error,
                }
            }
        }
        Err(error) => OpenOutcome::Error(error.into()),
    }
}

/// Creates a connection from a catalog record.
pub fn create_for(
    device: &DeviceRecord,
    events: Sender<ConnectionEvent>,
) -> Result<PlaybackConnection, ConnectionError> {
    PlaybackConnection::create(device.id(), events)
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_OPEN_TIMEOUT, DEFAULT_START_TIMEOUT, OpenStatus, PlaybackState};
    use windows::Media::Audio::{
        AudioPlaybackConnectionOpenResultStatus, AudioPlaybackConnectionState,
    };

    #[test]
    fn known_states_map_to_the_public_enum() {
        assert_eq!(
            PlaybackState::from(AudioPlaybackConnectionState::Closed),
            PlaybackState::Closed
        );
        assert_eq!(
            PlaybackState::from(AudioPlaybackConnectionState::Opened),
            PlaybackState::Opened
        );
    }

    #[test]
    fn unknown_states_are_preserved() {
        assert_eq!(
            PlaybackState::from(AudioPlaybackConnectionState(7)),
            PlaybackState::Unknown(7)
        );
        assert_eq!(PlaybackState::Unknown(7).to_string(), "7");
    }

    #[test]
    fn known_statuses_map_to_the_public_enum() {
        assert_eq!(
            OpenStatus::from(AudioPlaybackConnectionOpenResultStatus::Success),
            OpenStatus::Success
        );
        assert_eq!(
            OpenStatus::from(AudioPlaybackConnectionOpenResultStatus::RequestTimedOut),
            OpenStatus::RequestTimedOut
        );
        assert_eq!(
            OpenStatus::from(AudioPlaybackConnectionOpenResultStatus::DeniedBySystem),
            OpenStatus::DeniedBySystem
        );
        assert_eq!(
            OpenStatus::from(AudioPlaybackConnectionOpenResultStatus::UnknownFailure),
            OpenStatus::UnknownFailure
        );
    }

    #[test]
    fn statuses_format_like_the_winrt_names() {
        assert_eq!(PlaybackState::Closed.to_string(), "Closed");
        assert_eq!(PlaybackState::Opened.to_string(), "Opened");
        assert_eq!(OpenStatus::Success.to_string(), "Success");
        assert_eq!(OpenStatus::RequestTimedOut.to_string(), "RequestTimedOut");
        assert_eq!(OpenStatus::DeniedBySystem.to_string(), "DeniedBySystem");
        assert_eq!(OpenStatus::UnknownFailure.to_string(), "UnknownFailure");
        assert_eq!(OpenStatus::Unknown(9).to_string(), "9");
    }

    #[test]
    fn the_default_open_timeout_is_thirty_seconds() {
        assert_eq!(DEFAULT_OPEN_TIMEOUT.as_secs(), 30);
        assert_eq!(DEFAULT_START_TIMEOUT.as_secs(), 30);
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{
        ConnectionError, DEFAULT_OPEN_TIMEOUT, DEFAULT_START_TIMEOUT, OpenOutcome,
        PlaybackConnection,
    };
    use crate::ComApartment;
    use crossbeam_channel::unbounded;

    #[test]
    #[ignore = "requires WinRT; no Bluetooth radio needed"]
    fn an_unknown_device_id_fails_to_create() {
        let _apartment = ComApartment::initialize_mta().expect("MTA");
        let (events, _receiver) = unbounded();

        let error = PlaybackConnection::create("a2dp-receiver-not-a-real-device", events)
            .expect_err("an unknown device id must not create a connection");

        assert!(
            matches!(error, ConnectionError::Create { .. }),
            "unexpected error: {error}"
        );
    }

    #[test]
    #[ignore = "requires a paired A2DP source; set A2DP_TEST_DEVICE_ID"]
    fn a_real_source_opens_and_closes() {
        let Ok(device_id) = std::env::var("A2DP_TEST_DEVICE_ID") else {
            eprintln!("skipping: A2DP_TEST_DEVICE_ID is not set");
            return;
        };
        let _apartment = ComApartment::initialize_mta().expect("MTA");
        let (events, _receiver) = unbounded();

        let connection = PlaybackConnection::create(&device_id, events).expect("create connection");
        connection
            .start(DEFAULT_START_TIMEOUT)
            .expect("start connection");

        match connection.open(DEFAULT_OPEN_TIMEOUT) {
            OpenOutcome::Opened => {}
            other => panic!("expected Opened, got {other:?}"),
        }

        assert_eq!(
            connection.state().expect("state"),
            super::PlaybackState::Opened
        );
        connection.close().expect("close");
    }
}
