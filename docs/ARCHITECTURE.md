# Architecture

A2DP Receiver is a Windows 11 tray utility written in Rust. It does not implement
A2DP, codecs, or audio routing; it orchestrates the Windows
`AudioPlaybackConnection` API and plays audio through the default output device.

## Crates and dependency direction

```text
a2dp-app -> a2dp-windows -> a2dp-core
```

- `a2dp-core` is platform-independent: version parsing, settings, state machine,
  reconnect/health/notification policies, diagnostics, log rotation, i18n,
  device catalog, and redaction. It is tested on Windows and Linux.
- `a2dp-windows` is the only crate with WinRT, Win32, and `unsafe` code: COM,
  watchers, connection lifecycle, endpoint, startup, theme, single instance,
  power resume, tray, paths, locale, version gate, and message box.
- `a2dp-app` is the composition root: the worker actor, app host, egui window,
  tray integration, diagnostics copy, locale selection, and theme palette.

## Threads and ownership

| Thread | Owns | Notes |
| --- | --- | --- |
| UI (main) | `AppHost`, egui, tray handle | Polls worker/tray/show events; never blocks on WinRT. |
| Worker | Per-source `AudioPlaybackConnection`, watchers, generations, retries, watchdogs | Initializes MTA; the only owner of WinRT connection state. |
| Start helper | Cloned connection | Runs `StartAsync` with a timeout; a stuck session is abandoned and closed by the helper. |
| Open helper | Cloned connection | Runs `OpenAsync`; the worker waits with a timeout and abandons a stuck session. |
| Endpoint helper | Short-lived MTA | Resolves the default render endpoint without requiring the UI thread to initialize COM. |
| Tray | Hidden window, menu, icon, balloons | `Shell_NotifyIconW` message loop; sends typed events. |
| Show watcher | Named event | Signals a second launch to the UI. |
| Theme watcher | Registry notification | Sends light/dark changes; no message loop. |
| Log writer | Rotating file | Bounded subscription; I/O failures are swallowed. |

The worker loop uses `crossbeam_channel::select!` with the next retry or health
deadline. No lock is held around COM. The UI communicates by commands and events;
the platform callbacks send channel messages.

## State and events

- `ConnectionStateMachine` publishes immutable `ConnectionSnapshot` values.
- `DeviceCatalog` keeps ID-keyed records; `sorted()` returns a name-sorted
  snapshot.
- The worker emits `ConnectionsChanged`, `DevicesChanged`, and `Stopped`. Every
  source has its own state machine, generation, retry schedule, and watchdog. The
  host applies settings, last-used auto-connect, endpoints, startup, and redacted
  diagnostics; the UI polls it and forwards user actions.

## Error model

- `thiserror` enums per layer; no `anyhow` in library crates.
- `Hresult` preserves the Windows code and message at the platform boundary.
- The worker catches panics, logs them with location/thread, and keeps the
  process alive where possible.
- WinRT callback errors become events; they never escape the event thread.

## Identity

- Binary `a2dp-receiver.exe`, product `A2DP Receiver`.
- Settings `%LOCALAPPDATA%\A2DPReceiver\settings.json`.
- Logs `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.log` and the previous file.
- Mutex `Local\A2DPReceiver`; show event `Local\A2DPReceiver.Show`.
- Startup value `A2DPReceiver`, command `"<exe>" --background`.
- No network access, no update checker, no telemetry.

## UI and tray

- egui 0.35 with the glow backend (ADR-0009).
- The window shows the aggregate status, one row per source with Connect,
  Reconnect, and Disconnect, the default output, startup, and a redacted
  diagnostics copy. Closing hides to the tray when the tray exists.
- The tray menu supplies Open, Reconnect, Start with Windows, Exit, and one entry
  per source; balloons follow a per-source `NotificationPolicy`.
- Locale and palette come from Windows; unsupported locales fall back to English.

## Release

- `scripts/check.ps1` is the local gate: fmt, clippy, workspace tests, a locked
  release build, and `cargo deny`. CI runs the same checks on GitHub Actions.
- `scripts/build-release.ps1` builds a static-CRT exe with version metadata,
  validates the manifest/version resource/CRT, and stages SHA256 and a ZIP under
  the ignored `dist/`.
- Releases are built locally and published manually through GitHub Releases;
  `.github/workflows/release.yml` can publish the same artifact from a tag. The
  application itself never accesses the network.

## ADR index

- [0001](adr/0001-rust-language.md): Rust for the Windows implementation.
- [0002](adr/0002-actor-worker.md): one worker actor owns WinRT state.
- [0003](adr/0003-ui-and-tray.md): egui and direct Win32 tray.
- [0004](adr/0004-product-identity.md): product identity and paths.
- [0005](adr/0005-no-update-checker.md): no update checker or network access.
- [0006](adr/0006-diagnostics-and-redaction.md): diagnostics and redaction.
- [0007](adr/0007-windows-11-only.md): Windows 11 x64 only.
- [0008](adr/0008-unsigned-releases.md): unsigned local releases.
- [0009](adr/0009-eframe-version.md): pin eframe 0.35.

## Further reading

- [PARITY.md](PARITY.md): behavior-by-behavior status.
- [HARDWARE-TESTS.md](HARDWARE-TESTS.md): human test contract.
- [RELEASE.md](RELEASE.md): local release and distribution notes.
- [MIGRATION.md](MIGRATION.md): coexistence and migration from upstream.
- [THIRD-PARTY.md](THIRD-PARTY.md): dependency license inventory.
