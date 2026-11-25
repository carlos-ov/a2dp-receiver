//! Power resume notification.
//!
//! Port of the `SystemEvents.PowerModeChanged` handler in
//! `BluetoothAudioReceiver.App.App`: after the machine resumes, the app asks the
//! worker to reconnect once instead of waiting for the next backoff tick.
//!
//! This module uses `PowerRegisterSuspendResumeNotification` with a callback.
//! Unlike a hidden window, it needs no message loop and does not depend on the
//! tray implementation. The callback runs on a system thread and only sends a
//! channel message.

use std::ffi::c_void;
use std::ptr;

use crossbeam_channel::Sender;
use thiserror::Error;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
    PowerUnregisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESTANDBY,
    PBT_APMRESUMESUSPEND,
};

/// A failure while registering the resume notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PowerError {
    /// Windows rejected the registration.
    #[error("could not register the power resume notification (Win32 error {0})")]
    Register(u32),
}

/// Registers a callback that sends `()` when Windows resumes from sleep.
///
/// The returned guard must stay alive for as long as resume events are wanted.
/// Dropping it unregisters the callback before freeing its context.
pub fn watch_power_resume(sender: Sender<()>) -> Result<PowerWatcher, PowerError> {
    let mut state = Box::new(CallbackState {
        parameters: DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_callback),
            Context: ptr::null_mut(),
        },
        sender,
    });

    // The box keeps the sender at a stable address. The callback receives this
    // pointer and never owns it.
    state.parameters.Context = ptr::addr_of!(state.sender).cast_mut().cast::<c_void>();

    let parameters = ptr::addr_of_mut!(state.parameters).cast::<c_void>();
    let mut registration: *mut c_void = ptr::null_mut();

    // SAFETY: `parameters` points to a live `DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS`
    // and `registration` receives the handle. The box is not moved until after
    // unregistration.
    let status = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(parameters),
            &mut registration,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(PowerError::Register(status.0));
    }

    Ok(PowerWatcher {
        handle: HPOWERNOTIFY(registration as isize),
        _state: state,
    })
}

/// The registered power notification. Dropping it unregisters the callback.
pub struct PowerWatcher {
    handle: HPOWERNOTIFY,
    // Kept alive and stable until after `PowerUnregisterSuspendResumeNotification`.
    _state: Box<CallbackState>,
}

impl Drop for PowerWatcher {
    fn drop(&mut self) {
        // SAFETY: the handle came from the matching registration call and is
        // unregistered once. The callback is no longer invoked after this
        // returns, so the context can be freed with `_state`.
        let _ = unsafe { PowerUnregisterSuspendResumeNotification(self.handle) };
    }
}

#[repr(C)]
struct CallbackState {
    parameters: DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
    sender: Sender<()>,
}

unsafe extern "system" fn power_callback(
    context: *const c_void,
    event_type: u32,
    _setting: *const c_void,
) -> u32 {
    if context.is_null() {
        return ERROR_SUCCESS.0;
    }
    if is_resume(event_type) {
        // SAFETY: `context` points to the `sender` field of a `CallbackState`
        // that lives until the registration is removed.
        let sender = unsafe { &*context.cast::<Sender<()>>() };
        let _ = sender.send(());
    }
    ERROR_SUCCESS.0
}

fn is_resume(event_type: u32) -> bool {
    matches!(
        event_type,
        PBT_APMRESUMEAUTOMATIC
            | PBT_APMRESUMESUSPEND
            | PBT_APMRESUMECRITICAL
            | PBT_APMRESUMESTANDBY
    )
}

#[cfg(test)]
mod tests {
    use super::is_resume;
    use windows::Win32::UI::WindowsAndMessaging::{
        PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESTANDBY, PBT_APMRESUMESUSPEND,
        PBT_APMSTANDBY, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE,
    };

    #[test]
    fn every_resume_event_is_recognized() {
        assert!(is_resume(PBT_APMRESUMEAUTOMATIC));
        assert!(is_resume(PBT_APMRESUMESUSPEND));
        assert!(is_resume(PBT_APMRESUMECRITICAL));
        assert!(is_resume(PBT_APMRESUMESTANDBY));
    }

    #[test]
    fn suspend_and_other_events_are_ignored() {
        assert!(!is_resume(PBT_APMSUSPEND));
        assert!(!is_resume(PBT_APMSTANDBY));
        assert!(!is_resume(PBT_POWERSETTINGCHANGE));
        assert!(!is_resume(0));
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::watch_power_resume;
    use crossbeam_channel::unbounded;

    #[test]
    #[ignore = "requires an interactive Windows session"]
    fn the_resume_notification_registers_and_unregisters() {
        let (sender, _receiver) = unbounded();
        let watcher = watch_power_resume(sender).expect("power registration");
        drop(watcher);
    }
}
