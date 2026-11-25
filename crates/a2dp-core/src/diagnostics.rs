//! Diagnostics contracts shared by core components.
//!
//! The ring buffer, report, and rotating file sink arrive in CORE-07. This trait
//! lets earlier components report recoverable failures without depending on the
//! concrete report type.

/// A destination for human-readable diagnostic messages.
///
/// Implementations must be safe to call from any thread and must not block the
/// caller for long. The settings store calls this while it holds its internal
/// gate, so an implementation that re-enters the store would deadlock.
pub trait DiagnosticsSink: Send + Sync {
    /// Records one diagnostic message.
    fn add(&self, message: &str);
}
