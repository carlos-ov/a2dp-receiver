//! Rotating diagnostic file sink.
//!
//! This is a Rust port of `BluetoothAudioReceiver.App.DiagnosticFileSink`.
//! Entries are written by a dedicated thread so a logging burst never delays
//! the Bluetooth worker, and I/O failures are swallowed so logging can never
//! interrupt recovery.
//!
//! The sink subscribes to a [`DiagnosticsReport`]. Dropping the sink removes the
//! subscription and joins the writer, which drains every queued entry first.
//! The queue itself is bounded by [`DiagnosticsReport`], so a stuck disk cannot
//! grow memory without limit.

use crate::diagnostics::{DiagnosticsReport, DiagnosticsSubscription};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

/// The upstream rotation threshold: 2 MiB.
pub const MAXIMUM_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// The active log file name.
pub const CURRENT_LOG_FILE: &str = "receiver.log";

/// The rotated log file name.
pub const PREVIOUS_LOG_FILE: &str = "receiver.previous.log";

/// Writes diagnostics to a rotating file on a dedicated thread.
pub struct DiagnosticFileSink {
    subscription: Option<DiagnosticsSubscription>,
    writer: Option<JoinHandle<()>>,
    current_path: PathBuf,
    previous_path: PathBuf,
}

impl DiagnosticFileSink {
    /// Creates the directory and starts the writer.
    ///
    /// The directory is created if it does not exist. A failure to create it or
    /// to start the writer is returned to the caller; after that, every I/O
    /// failure is swallowed by the writer.
    pub fn new(report: &DiagnosticsReport, directory: impl AsRef<Path>) -> io::Result<Self> {
        let directory = directory.as_ref();
        fs::create_dir_all(directory)?;

        let current_path = directory.join(CURRENT_LOG_FILE);
        let previous_path = directory.join(PREVIOUS_LOG_FILE);
        let (subscription, receiver) = report.subscribe();

        let writer_current = current_path.clone();
        let writer_previous = previous_path.clone();
        let writer = thread::Builder::new()
            .name("a2dp-diagnostic-file".to_owned())
            .spawn(move || {
                while let Ok(entry) = receiver.recv() {
                    // Logging must never interrupt Bluetooth recovery, and
                    // reporting this failure back into the report would
                    // recurse. The entry is simply lost.
                    let _ = write_entry(&writer_current, &writer_previous, &entry);
                }
            })?;

        Ok(Self {
            subscription: Some(subscription),
            writer: Some(writer),
            current_path,
            previous_path,
        })
    }

    /// The active log path.
    pub fn current_path(&self) -> &Path {
        &self.current_path
    }

    /// The rotated log path.
    pub fn previous_path(&self) -> &Path {
        &self.previous_path
    }
}

impl Drop for DiagnosticFileSink {
    fn drop(&mut self) {
        // Removing the sender lets the receiver drain its queue and then
        // return `Disconnected`, which ends the writer loop.
        drop(self.subscription.take());
        if let Some(writer) = self.writer.take() {
            // The writer already swallows I/O failures; a panic in it is not
            // worth propagating from a destructor.
            let _ = writer.join();
        }
    }
}

fn write_entry(current: &Path, previous: &Path, entry: &str) -> io::Result<()> {
    rotate_if_needed(current, previous)?;

    let mut file = OpenOptions::new().create(true).append(true).open(current)?;
    file.write_all(entry.as_bytes())?;
    file.write_all(b"\r\n")?;
    Ok(())
}

fn rotate_if_needed(current: &Path, previous: &Path) -> io::Result<()> {
    let length = match fs::metadata(current) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    if length < MAXIMUM_LOG_BYTES {
        return Ok(());
    }

    // `File.Move(source, destination, overwrite: true)` replaces the previous
    // log. `fs::rename` does not overwrite on Windows, so remove it first.
    match fs::remove_file(previous) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    fs::rename(current, previous)
}

#[cfg(test)]
mod tests {
    use super::{CURRENT_LOG_FILE, DiagnosticFileSink, MAXIMUM_LOG_BYTES, PREVIOUS_LOG_FILE};
    use crate::diagnostics::{DiagnosticsClock, DiagnosticsReport};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct FixedClock;

    impl DiagnosticsClock for FixedClock {
        fn timestamp(&self) -> String {
            "TS".to_owned()
        }
    }

    fn report(capacity: usize) -> DiagnosticsReport {
        DiagnosticsReport::with_clock(capacity, Arc::new(FixedClock)).expect("valid capacity")
    }

    struct TestDirectory {
        path: PathBuf,
    }

    impl TestDirectory {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);

            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("a2dp-receiver-log-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");

            Self { path }
        }

        fn logs(&self) -> PathBuf {
            self.path.join("logs")
        }

        fn current(&self) -> PathBuf {
            self.logs().join(CURRENT_LOG_FILE)
        }

        fn previous(&self) -> PathBuf {
            self.logs().join(PREVIOUS_LOG_FILE)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("read log")
    }

    #[test]
    fn creates_the_directory_and_writes_entries_in_order() {
        let directory = TestDirectory::new();
        let report = report(10);

        {
            let sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            assert_eq!(sink.current_path(), directory.current());
            assert_eq!(sink.previous_path(), directory.previous());
            report.add("one");
            report.add("two");
        }

        assert_eq!(read(&directory.current()), "TS  one\r\nTS  two\r\n");
        assert!(!directory.previous().exists());
    }

    #[test]
    fn queued_entries_are_flushed_on_drop() {
        let directory = TestDirectory::new();
        let report = report(200);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            for index in 0..100 {
                report.add(index.to_string());
            }
        }

        let text = read(&directory.current());
        let lines: Vec<&str> = text.split("\r\n").filter(|line| !line.is_empty()).collect();
        assert_eq!(lines.len(), 100);
        for (index, line) in lines.iter().enumerate() {
            assert_eq!(*line, format!("TS  {index}"));
        }
    }

    #[test]
    fn rotates_at_the_limit_and_replaces_the_previous_file() {
        let directory = TestDirectory::new();
        fs::create_dir_all(directory.logs()).expect("create logs directory");
        fs::write(directory.current(), vec![b'x'; MAXIMUM_LOG_BYTES as usize])
            .expect("seed current log");
        fs::write(directory.previous(), b"old").expect("seed previous log");
        let report = report(10);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add("new");
        }

        assert_eq!(
            fs::metadata(directory.previous())
                .expect("previous log")
                .len(),
            MAXIMUM_LOG_BYTES
        );
        assert_eq!(
            fs::read(directory.previous()).expect("read previous"),
            vec![b'x'; MAXIMUM_LOG_BYTES as usize]
        );
        assert_eq!(read(&directory.current()), "TS  new\r\n");
    }

    #[test]
    fn does_not_rotate_below_the_limit() {
        let directory = TestDirectory::new();
        fs::create_dir_all(directory.logs()).expect("create logs directory");
        fs::write(
            directory.current(),
            vec![b'x'; MAXIMUM_LOG_BYTES as usize - 1],
        )
        .expect("seed current log");
        let report = report(10);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add("new");
        }

        assert!(!directory.previous().exists());
        let current = fs::read(directory.current()).expect("read current");
        assert_eq!(
            current.len() as u64,
            MAXIMUM_LOG_BYTES - 1 + "TS  new\r\n".len() as u64
        );
        assert_eq!(
            &current[current.len() - "TS  new\r\n".len()..],
            b"TS  new\r\n"
        );
    }

    #[test]
    fn an_entry_that_crosses_the_limit_is_written_before_the_next_rotation() {
        let directory = TestDirectory::new();
        fs::create_dir_all(directory.logs()).expect("create logs directory");
        fs::write(
            directory.current(),
            vec![b'x'; MAXIMUM_LOG_BYTES as usize - 1],
        )
        .expect("seed current log");
        let report = report(10);
        let big = "y".repeat(20);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add(&big);
            report.add("next");
        }

        let big_entry = format!("TS  {big}\r\n");
        assert_eq!(
            fs::metadata(directory.previous())
                .expect("previous log")
                .len(),
            MAXIMUM_LOG_BYTES - 1 + big_entry.len() as u64
        );
        assert_eq!(read(&directory.current()), "TS  next\r\n");
    }

    #[test]
    fn an_io_failure_is_swallowed() {
        let directory = TestDirectory::new();
        fs::create_dir_all(directory.logs()).expect("create logs directory");
        // A directory at the log path makes every append fail.
        fs::create_dir(directory.current()).expect("create directory at the log path");
        let report = report(10);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add("entry");
        }

        assert!(directory.current().is_dir());
        assert!(!directory.previous().exists());
    }

    #[test]
    fn dropping_the_sink_stops_writing() {
        let directory = TestDirectory::new();
        let report = report(10);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add("before");
        }

        let before = read(&directory.current());
        report.add("after");
        let after = read(&directory.current());

        assert_eq!(before, "TS  before\r\n");
        assert_eq!(after, before);
    }

    #[test]
    fn dropping_the_report_before_the_sink_is_safe() {
        let directory = TestDirectory::new();
        let report = report(10);
        let sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
        report.add("entry");

        drop(report);
        drop(sink);

        assert_eq!(read(&directory.current()), "TS  entry\r\n");
    }

    #[test]
    fn a_failed_directory_creation_returns_an_error() {
        let directory = TestDirectory::new();
        fs::write(directory.logs(), b"not a directory").expect("create file at logs path");
        let report = report(10);

        assert!(DiagnosticFileSink::new(&report, directory.logs()).is_err());
    }

    #[test]
    fn multiple_sinks_each_receive_every_entry() {
        let first = TestDirectory::new();
        let second = TestDirectory::new();
        let report = report(10);

        {
            let _first_sink =
                DiagnosticFileSink::new(&report, first.logs()).expect("create first sink");
            let _second_sink =
                DiagnosticFileSink::new(&report, second.logs()).expect("create second sink");
            report.add("one");
            report.add("two");
        }

        assert_eq!(read(&first.current()), "TS  one\r\nTS  two\r\n");
        assert_eq!(read(&second.current()), "TS  one\r\nTS  two\r\n");
    }

    #[test]
    fn unicode_entries_are_written_as_utf8() {
        let directory = TestDirectory::new();
        let report = report(10);

        {
            let _sink = DiagnosticFileSink::new(&report, directory.logs()).expect("create sink");
            report.add("Teléfono 📱");
        }

        assert_eq!(read(&directory.current()), "TS  Teléfono 📱\r\n");
    }

    #[test]
    fn the_rotation_threshold_is_two_mebibytes() {
        assert_eq!(MAXIMUM_LOG_BYTES, 2 * 1024 * 1024);
    }
}
