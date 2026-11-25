//! Panic capture and reporting.
//!
//! The upstream .NET application used `async void` event handlers; an unobserved
//! exception there could terminate the process without a useful log. The Rust
//! port keeps panics on worker and UI threads visible:
//!
//! - [`install_panic_hook`] installs a process-wide hook that writes the panic
//!   message and source location to the diagnostics sink, then delegates to the
//!   previous hook.
//! - [`catch_panic`] wraps a thread entry point or a callback so the panic is
//!   converted into a [`PanicReport`] instead of unwinding across a WinRT or
//!   Win32 boundary.
//!
//! The hook itself is wrapped in `catch_unwind`: a panic inside a panic hook
//! aborts the process, and the diagnostics sink is not allowed to cause that.

use std::any::Any;
use std::fmt;
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use a2dp_core::DiagnosticsSink;

/// A captured panic with enough context to identify the failed boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanicReport {
    boundary: String,
    message: String,
    location: Option<String>,
    thread: Option<String>,
}

impl PanicReport {
    /// Builds a report from a panic hook payload.
    pub fn from_hook(info: &PanicHookInfo<'_>) -> Self {
        Self {
            boundary: "panic hook".to_owned(),
            message: payload_message(info.payload()),
            location: info.location().map(ToString::to_string),
            thread: current_thread_name(),
        }
    }

    /// Builds a report for a panic caught by [`catch_panic`].
    ///
    /// The source location is not available from a caught payload; the panic
    /// hook, when installed, records it separately.
    pub fn from_payload(boundary: &str, payload: &(dyn Any + Send)) -> Self {
        Self {
            boundary: boundary.to_owned(),
            message: payload_message(payload),
            location: None,
            thread: current_thread_name(),
        }
    }

    /// The name of the thread or boundary that panicked.
    pub fn boundary(&self) -> &str {
        &self.boundary
    }

    /// The panic payload rendered as text.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The source location, when the panic hook captured it.
    pub fn location(&self) -> Option<&str> {
        self.location.as_deref()
    }

    /// The name of the panicking thread, when it has one.
    pub fn thread(&self) -> Option<&str> {
        self.thread.as_deref()
    }
}

impl fmt::Display for PanicReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "panic in {}", self.boundary)?;
        if let Some(thread) = &self.thread {
            write!(formatter, " on thread {thread}")?;
        }
        if let Some(location) = &self.location {
            write!(formatter, " at {location}")?;
        }
        write!(formatter, ": {}", self.message)
    }
}

/// Runs `body`, converting an unwind into a [`PanicReport`].
///
/// Use this around worker and UI thread entry points and around callbacks that
/// cross a WinRT or Win32 boundary. `AssertUnwindSafe` is appropriate here
/// because the caller treats a panic as fatal for that boundary and does not
/// reuse the captured state.
pub fn catch_panic<T>(boundary: &str, body: impl FnOnce() -> T) -> Result<T, PanicReport> {
    match panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => Ok(value),
        Err(payload) => Err(PanicReport::from_payload(boundary, payload.as_ref())),
    }
}

/// Installs the process-wide panic hook once.
///
/// The hook appends a diagnostic entry and then calls the previously installed
/// hook, so the default stderr output and any test harness hook are preserved.
/// Calling this more than once is a no-op after the first successful install.
pub fn install_panic_hook(sink: Arc<dyn DiagnosticsSink>) {
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }

    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let report = PanicReport::from_hook(info);
        // A panic inside a panic hook aborts the process. The diagnostics sink
        // is bounded and non-blocking, but a bug there must not take the
        // process down while it is already handling a panic.
        let _ = panic::catch_unwind(AssertUnwindSafe(|| sink.add(&report.to_string())));
        previous(info);
    }));
}

fn payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

fn current_thread_name() -> Option<String> {
    std::thread::current().name().map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{PanicReport, catch_panic, install_panic_hook};
    use a2dp_core::DiagnosticsSink;
    use std::any::Any;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<String>>);

    impl RecordingSink {
        fn entries(&self) -> Vec<String> {
            self.0.lock().expect("sink lock").clone()
        }
    }

    impl DiagnosticsSink for RecordingSink {
        fn add(&self, message: &str) {
            self.0.lock().expect("sink lock").push(message.to_owned());
        }
    }

    #[test]
    fn a_successful_boundary_returns_the_value() {
        let result = catch_panic("test", || 42);

        assert_eq!(result, Ok(42));
    }

    #[test]
    fn a_string_panic_is_reported() {
        let report = catch_panic("worker", || panic!("boom")).expect_err("panic");

        assert_eq!(report.boundary(), "worker");
        assert_eq!(report.message(), "boom");
        assert!(report.to_string().contains("panic in worker"));
        assert!(report.to_string().contains(": boom"));
    }

    #[test]
    fn a_formatted_panic_keeps_the_formatted_message() {
        let report = catch_panic("ui", || panic!("code {}", 7)).expect_err("panic");

        assert_eq!(report.message(), "code 7");
    }

    #[test]
    fn a_non_string_payload_is_described() {
        let payload: Box<dyn Any + Send> = Box::new(7u32);
        let report = PanicReport::from_payload("callback", payload.as_ref());

        assert_eq!(report.message(), "non-string panic payload");
        assert_eq!(report.location(), None);
    }

    #[test]
    fn the_report_display_includes_optional_context() {
        let report = PanicReport {
            boundary: "worker".to_owned(),
            message: "boom".to_owned(),
            location: Some("src/main.rs:10:5".to_owned()),
            thread: Some("bt-worker".to_owned()),
        };

        assert_eq!(
            report.to_string(),
            "panic in worker on thread bt-worker at src/main.rs:10:5: boom"
        );
    }

    #[test]
    fn a_report_without_a_thread_or_location_still_formats() {
        let report = PanicReport {
            boundary: "callback".to_owned(),
            message: "boom".to_owned(),
            location: None,
            thread: None,
        };

        assert_eq!(report.to_string(), "panic in callback: boom");
    }

    #[test]
    fn the_hook_writes_a_diagnostic_entry() {
        let sink = Arc::new(RecordingSink::default());
        install_panic_hook(sink.clone());

        std::thread::Builder::new()
            .name("hook-test".to_owned())
            .spawn(|| {
                let _ = catch_panic("hook-test", || panic!("hook boom"));
            })
            .expect("spawn")
            .join()
            .expect("join");

        let entries = sink.entries();
        let entry = entries
            .iter()
            .find(|entry| entry.contains("hook boom"))
            .expect("hook entry");
        assert!(entry.contains("panic hook"));
        assert!(entry.contains("on thread hook-test"));
        assert!(entry.contains("panic.rs:"));
    }
}
