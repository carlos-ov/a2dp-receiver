//! COM apartment initialization and `HRESULT` mapping.
//!
//! Every thread that touches WinRT must initialize a multithreaded apartment
//! (MTA) before the first WinRT call. The upstream .NET application relied on
//! the runtime to initialize COM for the UI thread and on `Task` threads for
//! background work; this port makes the requirement explicit with an RAII
//! guard.
//!
//! [`ComApartment`] is deliberately not `Send` or `Sync`: an apartment belongs
//! to the thread that initialized it, and moving the guard to another thread
//! would uninitialize the wrong apartment.

use std::fmt;
use std::marker::PhantomData;

use thiserror::Error;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::Error as WindowsError;

/// A Windows error code and its system-provided message.
///
/// The upstream .NET diagnostics log `exception.Message`; the Rust port keeps
/// both the numeric `HRESULT` and the message so a log reader can distinguish
/// two failures that happen to share text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hresult {
    code: i32,
    message: String,
}

impl Hresult {
    /// Creates a value from a raw code and a message.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The signed 32-bit `HRESULT`.
    pub fn code(&self) -> i32 {
        self.code
    }

    /// The system-provided message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<WindowsError> for Hresult {
    fn from(error: WindowsError) -> Self {
        Self {
            code: error.code().0,
            message: error.message(),
        }
    }
}

impl fmt::Display for Hresult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "0x{:08X}: {}", self.code as u32, self.message)
    }
}

impl std::error::Error for Hresult {}

/// A failure while initializing a COM apartment.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ComError {
    /// The thread is already in a single-threaded apartment. The worker must
    /// not continue: WinRT calls would be marshalled incorrectly.
    #[error("the thread is already in a single-threaded apartment (RPC_E_CHANGED_MODE): {hresult}")]
    WrongThreadMode {
        /// The original `RPC_E_CHANGED_MODE` error.
        hresult: Hresult,
    },

    /// Any other `RoInitialize` failure.
    #[error("COM apartment initialization failed: {0}")]
    Hresult(Hresult),
}

impl From<WindowsError> for ComError {
    fn from(error: WindowsError) -> Self {
        if error.code() == RPC_E_CHANGED_MODE {
            Self::WrongThreadMode {
                hresult: error.into(),
            }
        } else {
            Self::Hresult(error.into())
        }
    }
}

/// An initialized multithreaded apartment for the current thread.
///
/// The guard must be dropped on the thread that created it. Dropping it
/// balances the successful `RoInitialize` call, including the `S_FALSE` case
/// where the thread was already in an MTA.
#[derive(Debug)]
pub struct ComApartment {
    // `*const ()` is neither `Send` nor `Sync`, which makes the guard
    // thread-affine without adding a runtime check.
    _thread_bound: PhantomData<*const ()>,
}

impl ComApartment {
    /// Initializes the current thread as a multithreaded apartment.
    ///
    /// Returns [`ComError::WrongThreadMode`] when the thread is already in a
    /// single-threaded apartment. Other failures are returned as
    /// [`ComError::Hresult`].
    pub fn initialize_mta() -> Result<Self, ComError> {
        // SAFETY: `RoInitialize` has no pointer arguments and is safe to call
        // from any thread. The guard balances the successful call on drop.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self {
                _thread_bound: PhantomData,
            }),
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: every `ComApartment` is created only after a successful
        // `RoInitialize` call on this thread, and the guard is thread-affine.
        unsafe { RoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::{ComApartment, ComError, Hresult};
    use windows::Win32::Foundation::{E_FAIL, RPC_E_CHANGED_MODE};
    use windows::core::{Error as WindowsError, HRESULT};

    #[test]
    fn a_new_thread_can_enter_the_mta() {
        let apartment = ComApartment::initialize_mta();

        assert!(apartment.is_ok(), "RoInitialize failed: {apartment:?}");
    }

    #[test]
    fn the_guard_can_be_dropped_and_recreated_on_the_same_thread() {
        {
            let _apartment = ComApartment::initialize_mta().expect("first apartment");
        }
        let _apartment = ComApartment::initialize_mta().expect("second apartment");
    }

    #[test]
    fn changed_mode_is_reported_explicitly() {
        let error = WindowsError::from_hresult(RPC_E_CHANGED_MODE);

        assert!(matches!(
            ComError::from(error),
            ComError::WrongThreadMode { .. }
        ));
    }

    #[test]
    fn other_failures_preserve_the_hresult() {
        let error = WindowsError::from_hresult(E_FAIL);
        let converted = ComError::from(error);

        match converted {
            ComError::Hresult(hresult) => assert_eq!(hresult.code(), E_FAIL.0),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn hresult_formats_the_code_and_message() {
        let hresult = Hresult::new(0x8000_4005u32 as i32, "Unspecified error");

        assert_eq!(hresult.to_string(), "0x80004005: Unspecified error");
        assert_eq!(hresult.code(), 0x8000_4005u32 as i32);
        assert_eq!(hresult.message(), "Unspecified error");
    }

    #[test]
    fn hresult_can_be_built_from_a_windows_error() {
        let hresult = Hresult::from(WindowsError::from_hresult(HRESULT(0x8007_0005u32 as i32)));

        assert_eq!(hresult.code(), 0x8007_0005u32 as i32);
        assert!(!hresult.message().is_empty());
    }

    #[test]
    fn errors_are_displayable() {
        let wrong_mode = ComError::from(WindowsError::from_hresult(RPC_E_CHANGED_MODE));
        let generic = ComError::from(WindowsError::from_hresult(E_FAIL));

        assert!(wrong_mode.to_string().contains("single-threaded apartment"));
        assert!(generic.to_string().contains("COM apartment initialization"));
    }
}
