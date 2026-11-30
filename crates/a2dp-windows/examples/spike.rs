//! M2 hardware smoke harness.
//!
//! Lists the paired A2DP sources, opens the selected one, prints Windows state
//! changes, and closes cleanly. Run it from a console:
//!
//! ```text
//! cargo run -p a2dp-windows --example spike -- 1800
//! ```
//!
//! The optional argument is the observation window in seconds (default 1800,
//! the 30-minute M2 gate). This is a diagnostic harness, not the application.

use std::error::Error;
use std::io;
use std::time::{Duration, Instant};

use a2dp_core::DeviceCatalog;
use a2dp_windows::{
    ComApartment, ConnectionEvent, DEFAULT_OPEN_TIMEOUT, DEFAULT_START_TIMEOUT, OpenOutcome,
    PlaybackConnection, SourceEvent, SourceWatcher,
};
use crossbeam_channel::{RecvTimeoutError, unbounded};

fn main() -> Result<(), Box<dyn Error>> {
    let _apartment = ComApartment::initialize_mta()?;
    let seconds = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(1800u64);

    let (source_sender, source_receiver) = unbounded();
    let _source_watcher = SourceWatcher::start(source_sender)?;

    let mut catalog = DeviceCatalog::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match source_receiver.recv_timeout(remaining) {
            Ok(SourceEvent::Added(record)) => {
                println!("found: {} [{}]", record.name(), record.id());
                catalog.upsert(record);
            }
            Ok(SourceEvent::Removed { id }) => {
                let _ = catalog.remove(&id);
            }
            Ok(SourceEvent::EnumerationCompleted) => break,
            Ok(SourceEvent::Failed { operation, error }) => {
                eprintln!("source watcher error while {operation}: {error}");
            }
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let devices = catalog.sorted();
    if devices.is_empty() {
        println!("No paired A2DP sources were found.");
        return Ok(());
    }

    println!();
    for (index, device) in devices.iter().enumerate() {
        println!("{}. {} [{}]", index + 1, device.name(), device.id());
    }
    print!("Select a source [1]: ");
    let selection = read_line()?.trim().parse::<usize>().unwrap_or(1);
    let device = devices
        .get(selection.saturating_sub(1))
        .ok_or("invalid source selection")?;

    let (event_sender, event_receiver) = unbounded();
    let connection = PlaybackConnection::create(device.id(), event_sender)?;
    connection.start(DEFAULT_START_TIMEOUT)?;
    println!("Opening {} ...", device.name());

    match connection.open(DEFAULT_OPEN_TIMEOUT) {
        OpenOutcome::Opened => println!("Opened. Streaming for up to {seconds} s."),
        other => {
            println!("Open failed: {other:?}");
            let _ = connection.close();
            return Ok(());
        }
    }

    let deadline = Instant::now() + Duration::from_secs(seconds);
    let started = Instant::now();
    while Instant::now() < deadline {
        match event_receiver.recv_timeout(Duration::from_millis(500)) {
            Ok(ConnectionEvent::StateChanged(state)) => {
                println!("[{:>7.2}s] state: {state}", started.elapsed().as_secs_f64());
            }
            Ok(ConnectionEvent::Failed { operation, error }) => {
                eprintln!("connection error while {operation}: {error}");
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    connection.close()?;
    println!("Closed.");
    Ok(())
}

fn read_line() -> Result<String, io::Error> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}
