//! Diagnostics ring buffer and report.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.DiagnosticsReport`. It
//! keeps the upstream 500-entry default capacity and the
//! `yyyy-MM-dd HH:mm:ss.fff zzz  message` entry format, but replaces the
//! upstream `Changed` and `EntryAdded` events with bounded subscriptions.
//!
//! Subscriptions are deliberately non-blocking: [`DiagnosticsReport::add`]
//! uses `try_send`, so a slow file writer or UI can never stall the Bluetooth
//! worker. A full subscription queue drops that entry for that subscriber; the
//! ring buffer still holds it for [`DiagnosticsReport::entries`] and
//! [`DiagnosticsReport::to_string`]. This follows ADR-0006's bounded-writer
//! rule and ADR-0007's no-callback-under-a-lock rule.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use thiserror::Error;

/// A destination for human-readable diagnostic messages.
///
/// Implementations must be safe to call from any thread and must not block the
/// caller for long. The settings store calls this while it holds its internal
/// gate, so an implementation that re-enters the store would deadlock.
pub trait DiagnosticsSink: Send + Sync {
    /// Records one diagnostic message.
    fn add(&self, message: &str);
}

/// The upstream default number of entries kept in memory.
pub const DEFAULT_CAPACITY: usize = 500;

/// The default bound for one subscription queue.
///
/// The queue only exists to decouple the producer from the file writer and the
/// UI. The ring buffer is the durable in-memory copy, so dropping entries under
/// extreme pressure is preferable to blocking the Bluetooth worker.
pub const DEFAULT_SUBSCRIPTION_CAPACITY: usize = 1024;

/// A failure while configuring the diagnostics report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DiagnosticsError {
    /// The report was created with zero capacity.
    #[error("the diagnostics capacity must be at least 1")]
    ZeroCapacity,

    /// A subscription was created with a zero-length queue.
    #[error("the subscription capacity must be at least 1")]
    ZeroSubscriptionCapacity,
}

/// Supplies the timestamp prefix for each entry.
///
/// Tests inject a fixed clock; the application uses [`SystemClock`]. The
/// implementation must be safe to call from any thread.
pub trait DiagnosticsClock: Send + Sync {
    /// Returns the current local time formatted as `yyyy-MM-dd HH:mm:ss.fff zzz`.
    fn timestamp(&self) -> String;
}

/// The local-time clock used by the application.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl DiagnosticsClock for SystemClock {
    fn timestamp(&self) -> String {
        // `now_local` can be indeterminate on non-Windows platforms when the
        // process is multi-threaded; UTC keeps the entry well-formed there.
        // Windows, the only supported runtime, always resolves the local zone.
        let now =
            time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
        format_timestamp(now)
    }
}

/// Formats an instant exactly as the upstream report does:
/// `yyyy-MM-dd HH:mm:ss.fff zzz`.
///
/// The function is public so the format can be verified against .NET with
/// fixed dates and offsets.
pub fn format_timestamp(now: time::OffsetDateTime) -> String {
    let offset = now.offset();
    let sign = if offset.is_negative() { '-' } else { '+' };

    // Manual formatting avoids a formatting dependency and cannot fail.
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {}{:02}:{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond(),
        sign,
        offset.whole_hours().abs(),
        offset.minutes_past_hour().abs()
    )
}

struct Inner {
    capacity: usize,
    clock: Arc<dyn DiagnosticsClock>,
    entries: Mutex<VecDeque<String>>,
    subscribers: Mutex<HashMap<u64, SyncSender<String>>>,
    next_subscriber_id: AtomicU64,
    // Serializes `add` so entries enter the ring buffer and every subscriber
    // queue in the same order. It is never held while a subscriber runs code.
    emit: Mutex<()>,
}

/// A cloneable, thread-safe ring buffer of timestamped diagnostic entries.
#[derive(Clone)]
pub struct DiagnosticsReport {
    inner: Arc<Inner>,
}

impl DiagnosticsReport {
    /// Creates a report with the upstream default capacity and the system clock.
    pub fn new() -> Self {
        Self::with_clock(DEFAULT_CAPACITY, Arc::new(SystemClock))
            .expect("the default capacity is non-zero")
    }

    /// Creates a report with a custom capacity and the system clock.
    pub fn with_capacity(capacity: usize) -> Result<Self, DiagnosticsError> {
        Self::with_clock(capacity, Arc::new(SystemClock))
    }

    /// Creates a report with a custom capacity and clock.
    ///
    /// The clock seam keeps timestamp formatting testable without depending on
    /// the wall clock.
    pub fn with_clock(
        capacity: usize,
        clock: Arc<dyn DiagnosticsClock>,
    ) -> Result<Self, DiagnosticsError> {
        if capacity == 0 {
            return Err(DiagnosticsError::ZeroCapacity);
        }

        Ok(Self {
            inner: Arc::new(Inner {
                capacity,
                clock,
                entries: Mutex::new(VecDeque::with_capacity(capacity)),
                subscribers: Mutex::new(HashMap::new()),
                next_subscriber_id: AtomicU64::new(0),
                emit: Mutex::new(()),
            }),
        })
    }

    /// The configured number of entries kept in memory.
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// The number of entries currently held.
    pub fn len(&self) -> usize {
        lock(&self.inner.entries).len()
    }

    /// Whether the report currently holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Records one entry, dropping the oldest entry when the ring is full.
    ///
    /// A subscriber whose queue is full or disconnected does not receive this
    /// entry; the call never blocks on a subscriber.
    pub fn add(&self, message: impl AsRef<str>) {
        let _emit = lock(&self.inner.emit);
        let entry = format!("{}  {}", self.inner.clock.timestamp(), message.as_ref());

        {
            let mut entries = lock(&self.inner.entries);
            entries.push_back(entry.clone());
            while entries.len() > self.inner.capacity {
                entries.pop_front();
            }
        }

        let mut subscribers = lock(&self.inner.subscribers);
        let mut disconnected = Vec::new();
        for (id, sender) in subscribers.iter() {
            if let Err(TrySendError::Disconnected(_)) = sender.try_send(entry.clone()) {
                disconnected.push(*id);
            }
        }

        for id in disconnected {
            subscribers.remove(&id);
        }
    }

    /// Returns a snapshot of the entries, oldest first.
    pub fn entries(&self) -> Vec<String> {
        lock(&self.inner.entries).iter().cloned().collect()
    }

    /// Subscribes with the default queue bound.
    ///
    /// The subscription must be kept alive for as long as the receiver is used;
    /// dropping it removes the sender and disconnects the receiver after any
    /// queued entries are drained.
    pub fn subscribe(&self) -> (DiagnosticsSubscription, Receiver<String>) {
        self.subscribe_with_capacity(DEFAULT_SUBSCRIPTION_CAPACITY)
            .expect("the default subscription capacity is non-zero")
    }

    /// Subscribes with a custom queue bound.
    ///
    /// `try_send` drops entries when the queue is full, so the bound controls
    /// memory use rather than producer latency.
    pub fn subscribe_with_capacity(
        &self,
        capacity: usize,
    ) -> Result<(DiagnosticsSubscription, Receiver<String>), DiagnosticsError> {
        if capacity == 0 {
            return Err(DiagnosticsError::ZeroSubscriptionCapacity);
        }

        let (sender, receiver) = sync_channel(capacity);
        let id = self
            .inner
            .next_subscriber_id
            .fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.subscribers).insert(id, sender);

        Ok((
            DiagnosticsSubscription {
                inner: Arc::downgrade(&self.inner),
                id,
            },
            receiver,
        ))
    }
}

impl Default for DiagnosticsReport {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsSink for DiagnosticsReport {
    fn add(&self, message: &str) {
        DiagnosticsReport::add(self, message);
    }
}

impl fmt::Display for DiagnosticsReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `Environment.NewLine` is CRLF on the only supported platform, and the
        // report is copied into Windows applications.
        for entry in lock(&self.inner.entries).iter() {
            formatter.write_str(entry)?;
            formatter.write_str("\r\n")?;
        }

        Ok(())
    }
}

impl fmt::Debug for DiagnosticsReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiagnosticsReport")
            .field("capacity", &self.capacity())
            .field("len", &self.len())
            .finish()
    }
}

/// Keeps one subscriber registered until it is dropped.
pub struct DiagnosticsSubscription {
    inner: Weak<Inner>,
    id: u64,
}

impl Drop for DiagnosticsSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            lock(&inner.subscribers).remove(&self.id);
        }
    }
}

impl fmt::Debug for DiagnosticsSubscription {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiagnosticsSubscription")
            .field("id", &self.id)
            .finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Diagnostics are best-effort: a panic elsewhere must not disable logging.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_CAPACITY, DiagnosticsClock, DiagnosticsError, DiagnosticsReport, DiagnosticsSink,
        SystemClock,
    };
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::mpsc::TryRecvError;
    use std::thread;

    struct FixedClock {
        timestamp: String,
    }

    impl FixedClock {
        fn new(timestamp: &str) -> Self {
            Self {
                timestamp: timestamp.to_owned(),
            }
        }
    }

    impl DiagnosticsClock for FixedClock {
        fn timestamp(&self) -> String {
            self.timestamp.clone()
        }
    }

    fn report(capacity: usize) -> DiagnosticsReport {
        DiagnosticsReport::with_clock(capacity, Arc::new(FixedClock::new("TS")))
            .expect("valid capacity")
    }

    fn message(entry: &str) -> &str {
        entry.strip_prefix("TS  ").expect("fixed timestamp prefix")
    }

    #[test]
    fn keeps_only_the_configured_capacity() {
        let report = report(2);

        report.add("one");
        report.add("two");
        report.add("three");

        let entries = report.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(message(&entries[0]), "two");
        assert_eq!(message(&entries[1]), "three");
        assert!(!report.to_string().contains("one"));
    }

    #[test]
    fn the_default_capacity_is_500() {
        let report =
            DiagnosticsReport::with_clock(DEFAULT_CAPACITY, Arc::new(FixedClock::new("TS")))
                .expect("valid capacity");

        for index in 0..=DEFAULT_CAPACITY {
            report.add(index.to_string());
        }

        let entries = report.entries();
        assert_eq!(entries.len(), DEFAULT_CAPACITY);
        assert_eq!(message(&entries[0]), "1");
        assert_eq!(message(&entries[DEFAULT_CAPACITY - 1]), "500");
    }

    #[test]
    fn capacity_one_keeps_only_the_latest_entry() {
        let report = report(1);

        report.add("one");
        report.add("two");

        let entries = report.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(message(&entries[0]), "two");
    }

    #[test]
    fn zero_capacity_is_rejected() {
        assert!(matches!(
            DiagnosticsReport::with_capacity(0),
            Err(DiagnosticsError::ZeroCapacity)
        ));
    }

    #[test]
    fn zero_subscription_capacity_is_rejected() {
        let report = report(10);

        assert_eq!(
            report.subscribe_with_capacity(0).map(|_| ()),
            Err(DiagnosticsError::ZeroSubscriptionCapacity)
        );
    }

    #[test]
    fn an_entry_uses_the_timestamp_and_two_spaces() {
        let report = DiagnosticsReport::with_clock(
            10,
            Arc::new(FixedClock::new("2026-11-25 10:00:00.123 -03:00")),
        )
        .expect("valid capacity");

        report.add("hello");

        assert_eq!(
            report.entries(),
            vec!["2026-11-25 10:00:00.123 -03:00  hello".to_owned()]
        );
    }

    #[test]
    fn adding_an_entry_reaches_each_subscriber() {
        let report = report(10);
        let (first_subscription, first) = report.subscribe();
        let (second_subscription, second) = report.subscribe();

        report.add("hello");

        assert_eq!(first.recv().expect("first entry"), "TS  hello");
        assert_eq!(second.recv().expect("second entry"), "TS  hello");
        drop(first_subscription);
        drop(second_subscription);
    }

    #[test]
    fn each_add_produces_one_message_per_subscriber() {
        let report = report(10);
        let (subscription, receiver) = report.subscribe();

        report.add("one");
        report.add("two");

        assert_eq!(receiver.recv().expect("first entry"), "TS  one");
        assert_eq!(receiver.recv().expect("second entry"), "TS  two");
        drop(subscription);
    }

    #[test]
    fn a_dropped_subscription_stops_receiving() {
        let report = report(10);
        let (subscription, receiver) = report.subscribe();
        report.add("before");
        assert_eq!(receiver.recv().expect("queued entry"), "TS  before");

        drop(subscription);
        report.add("after");

        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn a_full_subscription_drops_entries_without_blocking() {
        let report = report(10);
        let (subscription, receiver) = report.subscribe_with_capacity(1).expect("valid capacity");

        report.add("one");
        report.add("two");

        assert_eq!(receiver.recv().expect("queued entry"), "TS  one");
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        // The ring buffer still holds both entries.
        assert_eq!(report.len(), 2);
        drop(subscription);
    }

    #[test]
    fn a_subscription_only_receives_entries_added_after_it() {
        let report = report(10);
        report.add("before");
        let (subscription, receiver) = report.subscribe();

        report.add("after");

        assert_eq!(receiver.recv().expect("new entry"), "TS  after");
        assert_eq!(report.len(), 2);
        drop(subscription);
    }

    #[test]
    fn dropping_the_report_disconnects_subscribers() {
        let (subscription, receiver) = {
            let report = report(10);
            let (subscription, receiver) = report.subscribe();
            report.add("entry");
            (subscription, receiver)
        };

        assert_eq!(receiver.recv().expect("queued entry"), "TS  entry");
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        drop(subscription);
    }

    #[test]
    fn the_report_formats_with_crlf_and_a_trailing_newline() {
        let report = report(10);

        report.add("one");
        report.add("two");

        assert_eq!(report.to_string(), "TS  one\r\nTS  two\r\n");
    }

    #[test]
    fn an_empty_report_formats_as_an_empty_string() {
        let report = report(10);

        assert!(report.is_empty());
        assert_eq!(report.to_string(), "");
    }

    #[test]
    fn display_matches_to_string() {
        let report = report(10);
        report.add("entry");

        assert_eq!(format!("{report}"), report.to_string());
    }

    #[test]
    fn entries_returns_a_snapshot() {
        let report = report(10);
        report.add("one");

        let mut entries = report.entries();
        entries.clear();

        assert_eq!(report.len(), 1);
    }

    #[test]
    fn the_trait_implementation_and_inherent_add_agree() {
        let report = report(10);
        let sink: Arc<dyn DiagnosticsSink> = Arc::new(report.clone());

        sink.add("through the trait");

        assert_eq!(report.entries(), vec!["TS  through the trait".to_owned()]);
    }

    #[test]
    fn concurrent_adds_keep_every_message() {
        let report = report(10_000);
        let mut handles = Vec::new();

        for thread_index in 0..8 {
            let report = report.clone();
            handles.push(thread::spawn(move || {
                for message_index in 0..100 {
                    report.add(format!("{thread_index}-{message_index}"));
                }
            }));
        }

        for handle in handles {
            handle.join().expect("producer thread");
        }

        let entries = report.entries();
        assert_eq!(entries.len(), 800);
        let unique: HashSet<&str> = entries.iter().map(|entry| message(entry)).collect();
        assert_eq!(unique.len(), 800);
    }

    #[test]
    fn concurrent_adds_respect_the_capacity() {
        let report = report(100);
        let mut handles = Vec::new();

        for thread_index in 0..8 {
            let report = report.clone();
            handles.push(thread::spawn(move || {
                for message_index in 0..100 {
                    report.add(format!("{thread_index}-{message_index}"));
                }
            }));
        }

        for handle in handles {
            handle.join().expect("producer thread");
        }

        assert_eq!(report.len(), 100);
    }

    #[test]
    fn the_system_clock_formats_like_dotnet() {
        let timestamp = SystemClock.timestamp();

        assert_eq!(timestamp.len(), 30, "{timestamp}");
        assert_eq!(&timestamp[4..5], "-");
        assert_eq!(&timestamp[7..8], "-");
        assert_eq!(&timestamp[10..11], " ");
        assert_eq!(&timestamp[13..14], ":");
        assert_eq!(&timestamp[16..17], ":");
        assert_eq!(&timestamp[19..20], ".");
        assert_eq!(&timestamp[23..24], " ");
        assert_eq!(&timestamp[27..28], ":");
        assert!(
            timestamp
                .chars()
                .enumerate()
                .all(|(index, character)| match index {
                    4 | 7 | 10 | 13 | 16 | 19 | 23 | 27 => {
                        character == '-' || character == ' ' || character == ':' || character == '.'
                    }
                    24 => character == '+' || character == '-',
                    _ => character.is_ascii_digit(),
                })
        );

        let hour: u32 = timestamp[11..13].parse().expect("hour");
        let minute: u32 = timestamp[14..16].parse().expect("minute");
        let second: u32 = timestamp[17..19].parse().expect("second");
        let offset_hour: u32 = timestamp[25..27].parse().expect("offset hour");
        let offset_minute: u32 = timestamp[28..30].parse().expect("offset minute");

        assert!(hour < 24, "{timestamp}");
        assert!(minute < 60, "{timestamp}");
        assert!(second < 60, "{timestamp}");
        assert!(offset_hour < 24, "{timestamp}");
        assert!(offset_minute < 60, "{timestamp}");
    }
}
