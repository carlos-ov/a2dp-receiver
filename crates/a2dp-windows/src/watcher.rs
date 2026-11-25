//! A2DP source and paired-endpoint device watchers.
//!
//! This is a Rust port of the watcher setup in
//! `BluetoothAudioReceiver.App.BluetoothAudioController`:
//!
//! - The **source watcher** filters on
//!   `AudioPlaybackConnection.GetDeviceSelector()` and reports added and removed
//!   sources plus the end of the initial enumeration. The upstream controller
//!   uses this list to show the sources the user can connect to.
//! - The **paired-endpoint watcher** filters on
//!   `BluetoothDevice.GetDeviceSelectorFromPairingState(true)` with the
//!   `System.Devices.Aep.IsConnected` property and the
//!   `AssociationEndpoint` kind. A paired endpoint that comes online calls the
//!   upstream "kick" path, which cancels the pending backoff and retries at
//!   once instead of waiting for the next tick.
//!
//! Events are sent over bounded or unbounded crossbeam channels, so the Windows
//! event thread never blocks on the worker. A closed channel simply drops the
//! event; the watcher is being torn down at that point.
//!
//! # Threading
//!
//! Create and drop the watchers on the worker thread after
//! [`crate::ComApartment::initialize_mta`]. The WinRT callbacks run on Windows
//! event threads; they only read the event payload and send a channel message.

use a2dp_core::DeviceRecord;
use crossbeam_channel::Sender;
use thiserror::Error;
use windows::Devices::Bluetooth::BluetoothDevice;
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher,
    DeviceWatcherStatus,
};
use windows::Foundation::{IPropertyValue, PropertyType, TypedEventHandler};
use windows::Media::Audio::AudioPlaybackConnection;
use windows::core::{Error as WindowsError, HSTRING, IInspectable, Interface};
use windows_collections::{IIterable, IMapView};

use super::com::Hresult;

/// The property the paired-endpoint watcher reads to detect a connection.
pub const IS_CONNECTED_PROPERTY: &str = "System.Devices.Aep.IsConnected";

/// The upstream display name for a source whose name is blank.
pub const UNNAMED_DEVICE: &str = "Unnamed device";

/// One event from the A2DP source watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceEvent {
    /// A source was found or updated. The ID is the catalog key.
    Added(DeviceRecord),
    /// A source disappeared. The ID is the catalog key.
    Removed {
        /// The Windows device ID.
        id: String,
    },
    /// The initial enumeration finished.
    EnumerationCompleted,
    /// A WinRT property could not be read while handling a callback.
    Failed {
        /// What the watcher was doing.
        operation: &'static str,
        /// The WinRT error.
        error: Hresult,
    },
}

/// One event from the paired Bluetooth endpoint watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointEvent {
    /// A paired endpoint reports that it is connected.
    Connected {
        /// The endpoint name when the event carries one; `None` for update
        /// events, which only report the property change.
        name: Option<String>,
    },
    /// A WinRT property could not be read while handling a callback.
    Failed {
        /// What the watcher was doing.
        operation: &'static str,
        /// The WinRT error.
        error: Hresult,
    },
}

/// Which watcher a failure belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherKind {
    /// The A2DP source watcher.
    Source,
    /// The paired Bluetooth endpoint watcher.
    PairedEndpoint,
}

impl std::fmt::Display for WatcherKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source => formatter.write_str("A2DP source"),
            Self::PairedEndpoint => formatter.write_str("paired Bluetooth endpoint"),
        }
    }
}

/// A failure while creating or starting a watcher.
#[derive(Debug, Error)]
pub enum WatcherError {
    /// The device selector could not be built.
    #[error("could not build the {kind} device selector: {source}")]
    Selector {
        /// The watcher that failed.
        kind: WatcherKind,
        /// The WinRT error.
        source: Hresult,
    },

    /// The watcher object could not be created.
    #[error("could not create the {kind} device watcher: {source}")]
    Create {
        /// The watcher that failed.
        kind: WatcherKind,
        /// The WinRT error.
        source: Hresult,
    },

    /// An event handler could not be registered.
    #[error("could not register the {kind} {event} handler: {source}")]
    Register {
        /// The watcher that failed.
        kind: WatcherKind,
        /// The event name.
        event: &'static str,
        /// The WinRT error.
        source: Hresult,
    },

    /// The watcher could not be started.
    #[error("could not start the {kind} device watcher: {source}")]
    Start {
        /// The watcher that failed.
        kind: WatcherKind,
        /// The WinRT error.
        source: Hresult,
    },
}

/// The running A2DP source watcher.
///
/// Dropping the watcher removes its handlers and stops it best-effort, matching
/// the upstream teardown order.
#[derive(Debug)]
pub struct SourceWatcher {
    watcher: DeviceWatcher,
    added: i64,
    removed: i64,
    enumeration_completed: i64,
}

impl SourceWatcher {
    /// Creates and starts the A2DP source watcher.
    ///
    /// Call this on the worker thread after initializing the MTA.
    pub fn start(sender: Sender<SourceEvent>) -> Result<Self, WatcherError> {
        let kind = WatcherKind::Source;
        let selector = AudioPlaybackConnection::GetDeviceSelector().map_err(|error| {
            WatcherError::Selector {
                kind,
                source: error.into(),
            }
        })?;
        let watcher = DeviceInformation::CreateWatcherAqsFilter(&selector).map_err(|error| {
            WatcherError::Create {
                kind,
                source: error.into(),
            }
        })?;

        let added = watcher
            .Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(
                {
                    let sender = sender.clone();
                    move |_watcher, device| {
                        on_source_added(&sender, &device);
                        Ok(())
                    }
                },
            ))
            .map_err(|error| register_error(kind, "Added", error))?;

        let removed = watcher
            .Removed(
                &TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new({
                    let sender = sender.clone();
                    move |_watcher, update| {
                        on_source_removed(&sender, &update);
                        Ok(())
                    }
                }),
            )
            .map_err(|error| register_error(kind, "Removed", error))?;

        let enumeration_completed = watcher
            .EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new({
                let sender = sender.clone();
                move |_watcher, _args| {
                    let _ = sender.send(SourceEvent::EnumerationCompleted);
                    Ok(())
                }
            }))
            .map_err(|error| register_error(kind, "EnumerationCompleted", error))?;

        watcher.Start().map_err(|error| WatcherError::Start {
            kind,
            source: error.into(),
        })?;

        Ok(Self {
            watcher,
            added,
            removed,
            enumeration_completed,
        })
    }
}

impl Drop for SourceWatcher {
    fn drop(&mut self) {
        // Match the upstream order: detach the handlers before stopping so no
        // new callback can observe a half-torn-down watcher.
        let _ = self.watcher.RemoveAdded(self.added);
        let _ = self.watcher.RemoveRemoved(self.removed);
        let _ = self
            .watcher
            .RemoveEnumerationCompleted(self.enumeration_completed);
        stop_if_running(&self.watcher);
    }
}

/// The running paired Bluetooth endpoint watcher.
#[derive(Debug)]
pub struct EndpointWatcher {
    watcher: DeviceWatcher,
    added: i64,
    updated: i64,
}

impl EndpointWatcher {
    /// Creates and starts the paired endpoint watcher.
    ///
    /// Call this on the worker thread after initializing the MTA. Losing this
    /// watcher only costs reconnection latency, so the caller may log the error
    /// and continue without it.
    pub fn start(sender: Sender<EndpointEvent>) -> Result<Self, WatcherError> {
        let kind = WatcherKind::PairedEndpoint;
        let selector =
            BluetoothDevice::GetDeviceSelectorFromPairingState(true).map_err(|error| {
                WatcherError::Selector {
                    kind,
                    source: error.into(),
                }
            })?;
        let properties = IIterable::<HSTRING>::from(vec![HSTRING::from(IS_CONNECTED_PROPERTY)]);
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            &selector,
            &properties,
            DeviceInformationKind::AssociationEndpoint,
        )
        .map_err(|error| WatcherError::Create {
            kind,
            source: error.into(),
        })?;

        let added = watcher
            .Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(
                {
                    let sender = sender.clone();
                    move |_watcher, device| {
                        on_endpoint_added(&sender, &device);
                        Ok(())
                    }
                },
            ))
            .map_err(|error| register_error(kind, "Added", error))?;

        let updated = watcher
            .Updated(
                &TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new({
                    let sender = sender.clone();
                    move |_watcher, update| {
                        on_endpoint_updated(&sender, &update);
                        Ok(())
                    }
                }),
            )
            .map_err(|error| register_error(kind, "Updated", error))?;

        watcher.Start().map_err(|error| WatcherError::Start {
            kind,
            source: error.into(),
        })?;

        Ok(Self {
            watcher,
            added,
            updated,
        })
    }
}

impl Drop for EndpointWatcher {
    fn drop(&mut self) {
        let _ = self.watcher.RemoveAdded(self.added);
        let _ = self.watcher.RemoveUpdated(self.updated);
        stop_if_running(&self.watcher);
    }
}

/// Returns the upstream display name, replacing a blank name with the fallback.
pub fn display_name(name: &str) -> String {
    if name.trim().is_empty() {
        UNNAMED_DEVICE.to_owned()
    } else {
        name.to_owned()
    }
}

fn on_source_added(
    sender: &Sender<SourceEvent>,
    device: &windows::core::Ref<'_, DeviceInformation>,
) {
    let Some(device) = device.as_ref() else {
        return;
    };

    let id = match device.Id() {
        Ok(id) => id.to_string(),
        Err(error) => {
            let _ = sender.send(SourceEvent::Failed {
                operation: "read the id of an added source",
                error: error.into(),
            });
            return;
        }
    };

    let name = match device.Name() {
        Ok(name) => display_name(&name.to_string()),
        Err(error) => {
            let _ = sender.send(SourceEvent::Failed {
                operation: "read the name of an added source",
                error: error.into(),
            });
            UNNAMED_DEVICE.to_owned()
        }
    };

    let _ = sender.send(SourceEvent::Added(DeviceRecord::new(id, name)));
}

fn on_source_removed(
    sender: &Sender<SourceEvent>,
    update: &windows::core::Ref<'_, DeviceInformationUpdate>,
) {
    let Some(update) = update.as_ref() else {
        return;
    };

    match update.Id() {
        Ok(id) => {
            let _ = sender.send(SourceEvent::Removed { id: id.to_string() });
        }
        Err(error) => {
            let _ = sender.send(SourceEvent::Failed {
                operation: "read the id of a removed source",
                error: error.into(),
            });
        }
    }
}

fn on_endpoint_added(
    sender: &Sender<EndpointEvent>,
    device: &windows::core::Ref<'_, DeviceInformation>,
) {
    let Some(device) = device.as_ref() else {
        return;
    };

    match device.Properties() {
        Ok(properties) => {
            if reports_connected(&properties) {
                let name = device
                    .Name()
                    .ok()
                    .map(|name| name.to_string())
                    .filter(|name| !name.trim().is_empty());
                let _ = sender.send(EndpointEvent::Connected { name });
            }
        }
        Err(error) => {
            let _ = sender.send(EndpointEvent::Failed {
                operation: "read the properties of an added paired endpoint",
                error: error.into(),
            });
        }
    }
}

fn on_endpoint_updated(
    sender: &Sender<EndpointEvent>,
    update: &windows::core::Ref<'_, DeviceInformationUpdate>,
) {
    let Some(update) = update.as_ref() else {
        return;
    };

    match update.Properties() {
        Ok(properties) => {
            if reports_connected(&properties) {
                let _ = sender.send(EndpointEvent::Connected { name: None });
            }
        }
        Err(error) => {
            let _ = sender.send(EndpointEvent::Failed {
                operation: "read the properties of an updated paired endpoint",
                error: error.into(),
            });
        }
    }
}

/// The upstream `IsReportedConnected`: only a Boolean `true` counts.
fn reports_connected(properties: &IMapView<HSTRING, IInspectable>) -> bool {
    let key = HSTRING::from(IS_CONNECTED_PROPERTY);
    let Ok(value) = properties.Lookup(&key) else {
        return false;
    };
    let Ok(value) = value.cast::<IPropertyValue>() else {
        return false;
    };
    if !matches!(value.Type(), Ok(PropertyType::Boolean)) {
        return false;
    }
    matches!(value.GetBoolean(), Ok(true))
}

fn register_error(kind: WatcherKind, event: &'static str, error: WindowsError) -> WatcherError {
    WatcherError::Register {
        kind,
        event,
        source: error.into(),
    }
}

fn stop_if_running(watcher: &DeviceWatcher) {
    let Ok(status) = watcher.Status() else {
        return;
    };
    if status == DeviceWatcherStatus::Started || status == DeviceWatcherStatus::EnumerationCompleted
    {
        let _ = watcher.Stop();
    }
}

#[cfg(test)]
mod tests {
    use super::{UNNAMED_DEVICE, display_name};

    #[test]
    fn a_normal_name_is_preserved() {
        assert_eq!(display_name("Pixel 9"), "Pixel 9");
    }

    #[test]
    fn surrounding_spaces_do_not_make_a_name_blank() {
        assert_eq!(display_name("  Pixel 9  "), "  Pixel 9  ");
    }

    #[test]
    fn an_empty_name_uses_the_upstream_fallback() {
        assert_eq!(display_name(""), UNNAMED_DEVICE);
    }

    #[test]
    fn a_whitespace_only_name_uses_the_upstream_fallback() {
        assert_eq!(display_name(" \t\r\n"), UNNAMED_DEVICE);
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{EndpointEvent, EndpointWatcher, SourceEvent, SourceWatcher};
    use crate::ComApartment;
    use crossbeam_channel::unbounded;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires a Bluetooth radio and an interactive Windows session"]
    fn both_watchers_start_and_enumerate() {
        let _apartment = ComApartment::initialize_mta().expect("MTA");

        let (source_sender, source_receiver) = unbounded();
        let _source = SourceWatcher::start(source_sender).expect("source watcher");

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut enumerated = false;
        while Instant::now() < deadline {
            match source_receiver.recv_timeout(Duration::from_millis(250)) {
                Ok(SourceEvent::EnumerationCompleted) => {
                    enumerated = true;
                    break;
                }
                Ok(SourceEvent::Failed { operation, error }) => {
                    panic!("source callback failed while {operation}: {error}");
                }
                Ok(_) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(error) => panic!("source channel closed: {error}"),
            }
        }
        assert!(enumerated, "the source watcher did not finish enumerating");

        let (endpoint_sender, endpoint_receiver) = unbounded();
        let _endpoint = EndpointWatcher::start(endpoint_sender).expect("endpoint watcher");

        let deadline = Instant::now() + Duration::from_secs(2);
        while let Ok(event) =
            endpoint_receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if let EndpointEvent::Failed { operation, error } = event {
                panic!("endpoint callback failed while {operation}: {error}");
            }
        }
    }
}
