# AGENTS.md — A2DP Receiver (Rust)

> **Status:** M0 (foundations) and M1 (core domain) are complete on 2026-11-25.
> The M2 (WinRT platform) layer is implemented but its human hardware smoke test
> is still pending. The workspace, CI, licensing, ADRs, parity matrix, and
> hardware-test contract exist. The version parser, settings store, connection
> state machine, tone map, reconnect/health/notification policies, diagnostics
> ring buffer, rotating file sink, i18n catalogs, and device catalog are ported.
> The Windows layer now has COM/MTA initialization, HRESULT and panic boundaries,
> A2DP and paired-endpoint watchers, the connection lifecycle with an open
> timeout, the default render endpoint, startup and theme registry values, single
> instance and show event, power resume, the tray, known folders, the Windows 11
> gate, and the application manifest. The worker actor, app host, and egui window
> are implemented; the app host loads settings, owns the diagnostic file sink,
> coordinates auto-connect, and the window provides status, source selection,
> output refresh, startup, and diagnostics. The diagnostics report is copyable
> and redacts device IDs and user-profile paths. The tray shows the status and
> balloons, closing hides to the tray, and a second launch raises the window.
> The Windows locale selects English or Portuguese, and the light/dark palette
> follows the Windows theme including live switches. The application code is
> feature-complete; hardware validation, release engineering, and hardening are
> not done yet.
>
> This repository is the Rust implementation. The upstream .NET repository at
> `../bluetooth-audio-receiver` is the behavioral oracle. Do not modify it from
> this repository. Read the relevant upstream file before porting a behavior.
>
> **Language:** write code, comments, commits, ADRs, and repository docs in
> English. The maintainer speaks Spanish; chat replies may be in Spanish.

---

## 0. Repository contract

- The working copy lives at `F:\dev\a2dp-receiver`.
- The public repository is `https://github.com/carlos-ov/a2dp-receiver`.
- Commit every milestone or significant stage. Pushing to `main` and publishing
  a GitHub release are owner-approved actions: an agent may prepare commits,
  tags, artifacts, and release notes, but must not push, publish, or deploy
  unless the owner explicitly asks for that step in the current task.
- The upstream .NET repository at `../bluetooth-audio-receiver` is read-only. Do
  not modify it, its remotes, or its history.
- Every change must compile, test, and run locally on Windows 11. CI runs on
  GitHub Actions, but the local gate is still required before a commit.
- `scripts/check.ps1` is the local gate: fmt, clippy, tests, release build, and
  `cargo deny`.

---

## 1. Decision summary

| Question | Answer |
| --- | --- |
| Target platform | Windows 11 x64 only, build 10.0.22000 or later. |
| Language | Rust, MSVC target `x86_64-pc-windows-msvc`. |
| UI | `eframe`/`egui`; visual parity with WPF is not required. |
| Tray | Direct Win32 `Shell_NotifyIconW` for icon, menu, tooltip, and balloons. |
| Updates | No in-app update checker and no network access (ADR-0005). Releases are built locally and published manually through GitHub Releases. |
| Code signing | None. Document the SmartScreen warning. |
| Product identity | `a2dp-receiver.exe`, new settings path, mutex, event, and startup value (ADR-0004). |
| License | MIT, with upstream attribution in `NOTICE` (`LICENSE`, `NOTICE`). |
| Where the code lives | Workspace at this repository root: `crates/a2dp-core`, `crates/a2dp-windows`, `crates/a2dp-app`. |

**Chosen stack:** Rust 1.100.0, `windows` crate 0.62.x for WinRT/Win32,
`eframe`/`egui`, `serde` + `serde_json`, `crossbeam-channel`, `thiserror`, and a
small logging stack. Add a dependency only after a license review.

**Rejected:** C for the platform layer (no official C WinRT projection; it would
need hand-written COM vtables or a C++/WinRT shim); Slint (GPL-3.0-only or a
custom commercial/royalty-free license); Tauri/WebView2 (browser runtime in a
native tray utility); any kernel-mode Bluetooth driver.

---

## 2. Feasibility evidence

A throwaway probe compiled with `windows = "0.62"` outside this repository and
verified the APIs this application needs:

- `Windows.Media.Audio.AudioPlaybackConnection`: `GetDeviceSelector`,
  `TryCreateFromId`, `StartAsync`, `OpenAsync`, `State`, `StateChanged`, `Close`.
- `Windows.Devices.Enumeration.DeviceInformation`:
  `CreateWatcherAqsFilter`,
  `CreateWatcherWithKindAqsFilterAndAdditionalProperties`.
- `Windows.Devices.Bluetooth.BluetoothDevice`:
  `GetDeviceSelectorFromPairingState`.
- `Windows.Media.Devices.MediaDevice`: `GetDefaultAudioRenderId`.
- `Windows.Foundation.TypedEventHandler`: subscriptions compile, and
  `AudioPlaybackConnection` is `Send + Sync`.

Rust API names that differ from C# and matter to agents:

| C# | Rust (`windows` 0.62) |
| --- | --- |
| `DeviceInformation.CreateWatcher(selector)` | `DeviceInformation::CreateWatcherAqsFilter(&selector)` |
| `CreateWatcher(selector, props, kind)` | `CreateWatcherWithKindAqsFilterAndAdditionalProperties(&selector, props, kind)` |
| `IReadOnlyList<string>` properties | `windows_collections::IIterable<HSTRING>` (add `windows-collections = "0.3"`) |
| `connection.StateChanged += handler` | `let token = conn.StateChanged(&handler)?;` then `conn.RemoveStateChanged(token)?` |

`AudioPlaybackConnection` is `MarshalingType.Agile`, `ThreadingModel.Both`, and
requires Windows 10 version 2004 (10.0.19041.0). This project deliberately
targets Windows 11 only, so the runtime gate is 10.0.22000.0.

**The hard part is not the language.** It is preserving the workarounds for real
Windows behavior: `OpenAsync` has no cancellation, Windows can report success for
a session it already closed, and state events arrive on arbitrary threads. The
Rust port must keep those workarounds and validate them on hardware.

---

## 3. Product spec and hard constraints

The product turns a Windows PC into an A2DP sink. A paired phone streams audio;
Windows routes it to the default render endpoint. The application only
orchestrates the connection.

### Must keep (feature parity)

- Tray utility; closing the window hides it; the tray menu reopens, reconnects,
  toggles startup, and exits.
- Single instance; a second launch raises the running window.
- Remembers every source the user connects, keeps simultaneous independent
  sessions, and auto-connects only the last used source when it appears
  (ADR-0010).
- Start with Windows (`HKCU\...\Run`, `--background`).
- Retry with 1, 2, 5, 10, 20, and 30 s backoff; reconnect on device return,
  power resume, and silent-session detection.
- Tray notifications on connect and on the first loss of an established
  connection.
- Diagnostics ring buffer, copyable report, and rotating log file.
- Light and dark themes following Windows, with live switching.
- English, pt-BR, and pt-PT, with English fallback.
- Windows 11 x64, build 10.0.22000 or later.

### Must not do

- Do not write a kernel-mode Bluetooth/A2DP driver. Windows does not expose an
  A2DP sink in user mode outside `AudioPlaybackConnection`; a driver is out of
  scope, needs signing, and can BSOD.
- Do not implement SBC/AAC/aptX or capture/encode audio. Windows owns the codec
  and the audio path.
- Do not promise microphone, HFP/HSP calls, codec selection, or bitrate control.
- Do not add an update checker, telemetry, analytics, or any network request.
- Do not download or execute updates automatically.
- Do not use GPL/AGPL/SSPL dependencies. The project is MIT.

---

## 4. Why the upstream .NET version feels unclean (and what to fix)

The upstream code is careful and well-commented, but these are real
architectural costs. Fix them; do not translate them.

| .NET issue | Where | Rust fix |
| --- | --- | --- |
| WPF **and** WinForms in one app, only for `NotifyIcon`/`SystemIcons`/`SystemEvents` | `App.xaml.cs`, `.csproj` | One UI toolkit (`egui`); tray via Win32 `Shell_NotifyIconW`; no second UI stack. |
| `async void` startup and power-resume handlers; unobserved exceptions can kill the process | `App.xaml.cs` | Synchronous `main`, worker thread, typed errors, panic hook, no `async void`. |
| 762-line controller with `lock`, `SemaphoreSlim`, `Interlocked`, `Volatile`, generation counters, retry CTS, dispose timeout | `BluetoothAudioController.cs` | Actor thread owns all WinRT state; commands/events over channels; no locks around COM. |
| `OpenAsync` cannot be cancelled; a stuck session can hold the connection lock forever | `BluetoothAudioController.cs` | Helper thread + `recv_timeout`; abandon the session, never block the worker forever. |
| Events fired inside locks (`ConnectionStateMachine`, `DiagnosticsReport`) | `Core/*.cs` | Plain data + channel sends; no callbacks under a lock. |
| Synchronous `_gate.Wait()` in `SettingsStore.Dispose` can block the UI thread | `SettingsStore.cs` | Writer thread + `Join` with timeout; atomic file replace. |
| Duplicated `UiStrings` resource managers (Core and App) | `Core/UiStrings.cs`, `App/UiStrings.cs` | One `i18n` module, one locale file set. |
| Reflection-based version info; trimming disabled because of it | `AppVersionInfo.cs`, `.csproj` | Build-time version/commit constants; no reflection. |
| Hardcoded upstream GitHub URL and update poller | `GitHubReleaseClient.cs`, `UpdateService.cs` | Removed. No network calls at all (ADR-0005). |
| 22 KB of hand-written XAML control templates | `Themes/Controls.xaml` | egui styling code; much less surface. |
| Tests cover only Core; the Bluetooth controller has no automated tests | `tests/` | Core tests 1:1; platform actor tested against a mock trait; hardware checklist for the rest. |
| Self-contained single-file .NET publish is large and slow to start | `.csproj`, release scripts | Static-CRT Rust binary, LTO, strip; target < 15 MB and < 300 ms cold start. |

**Fairness note:** the upstream code contains non-obvious workarounds (session
closed during open, stale events, health watchdog). Those are requirements, not
accidents. Preserve their behavior and cite the upstream file in the Rust test.

---

## 5. Target architecture

```text
Cargo.toml                    # workspace, pinned toolchain, shared lints
rust-toolchain.toml
crates/
  a2dp-core/                  # pure domain logic, no Windows deps, forbid(unsafe_code)
    src/state.rs              # ConnectionState, snapshot, state machine
    src/reconnect.rs
    src/health.rs
    src/notifications.rs
    src/diagnostics.rs        # ring buffer + file sink
    src/settings.rs           # AppSettings + atomic store
    src/version.rs            # AppVersion parser/ordering
    src/i18n.rs               # locale loading + formatting
    src/device.rs
    locales/en.json
    locales/pt.json
  a2dp-windows/               # the only crate with unsafe/WinRT/Win32
    src/com.rs                # RoInitialize/CoInitializeEx MTA, HRESULT -> Error
    src/a2dp.rs               # AudioPlaybackConnection lifecycle
    src/watcher.rs            # A2DP + paired-endpoint DeviceWatchers
    src/audio_endpoint.rs     # default render endpoint name
    src/startup.rs            # HKCU Run key
    src/theme.rs              # AppsUseLightTheme
    src/single_instance.rs    # named mutex + show event
    src/power.rs              # resume notification
    src/tray.rs               # Shell_NotifyIconW, menu, balloons, tooltip
    src/paths.rs              # %LOCALAPPDATA% via SHGetKnownFolderPath
    src/os_version.rs         # Windows 11 runtime gate
  a2dp-app/                   # composition root + UI, no unsafe
    src/main.rs
    src/app_host.rs
    src/worker.rs             # actor loop
    src/ui/mod.rs             # egui window
    src/ui/theme.rs           # palette tokens from Light.xaml/Dark.xaml
    src/version_info.rs       # build-time version/commit
    build.rs                  # manifest, version metadata
    assets/                   # application manifest
docs/
  PARITY.md
  HARDWARE-TESTS.md
  adr/
  plan/TASKS.md
```

Dependency direction: `a2dp-app -> a2dp-windows -> a2dp-core`; `a2dp-core` has no
Windows dependency and is tested on Linux CI too.

### Threading model

```text
UI thread (winit/egui) ── Command ──► Bluetooth worker thread (owns all WinRT objects)
        ▲                                      │
        └──────────── Event ───────────────────┘
                                               │
WinRT event callbacks ── WorkerInput::A2dpState ─┘   (Sender is Send + Sync)

Tray thread (Win32 message loop) ── Command/Event ──► UI/worker
```

- One worker thread owns `AudioPlaybackConnection`, `DeviceWatcher`s, the
  selected device, generation, retry attempt, and the health/watchdog deadlines.
  No `Mutex` around COM state.
- The worker loop uses `crossbeam_channel::select!` with a deadline: next retry,
  10 s health tick, or command. This replaces the .NET
  `Task.Delay`/`PeriodicTimer`/`CancellationTokenSource` web.
- `OpenAsync` runs on a short-lived helper thread with a cloned connection
  handle; the worker waits with `recv_timeout`. On timeout, the session is marked
  abandoned, never reused, and the worker continues. The helper must call
  `RoInitialize(RO_INIT_MULTITHREADED)` before touching WinRT.
- Every thread that touches WinRT initializes an MTA. Handle
  `RPC_E_CHANGED_MODE` explicitly and log it.
- Shutdown: stop watchers, remove event handlers, close the connection, join the
  worker with a timeout, then exit best-effort. Never let a stuck WinRT call hang
  the process forever.
- The UI never blocks: it drains events each frame; long actions are commands to
  the worker.

### Error model

- `thiserror` enums per layer; no `anyhow` in library crates.
- `windows::core::Error` is converted at the boundary, preserving `HRESULT` and
  message.
- No `unwrap`/`expect` in production paths. A panic hook logs the message and
  location; worker/UI threads are wrapped so a panic is reported, not silently
  swallowed.
- Every recovered error is logged once. Logging must never recurse or block the
  Bluetooth path.

---

## 6. Port map (the upstream .NET files are the oracle)

Upstream root for all paths below: `../bluetooth-audio-receiver`.

### Core logic (port first, no Windows)

| Upstream source | Rust target | Tests to port |
| --- | --- | --- |
| `src/BluetoothAudioReceiver.Core/AppVersion.cs` | `a2dp-core/src/version.rs` | `AppVersionTests.cs` (all 9 methods, 33 cases) |
| `src/BluetoothAudioReceiver.Core/AppSettings.cs` | `a2dp-core/src/settings.rs` | round-trip and legacy JSON |
| `src/BluetoothAudioReceiver.Core/SettingsStore.cs` | `a2dp-core/src/settings.rs` | Applicable 6 of 8 tests; the two update-field cases are removed by ADR-0005. Preserve temp-file write, flush, and atomic replace. |
| `src/BluetoothAudioReceiver.Core/ConnectionState.cs`, `ConnectionSnapshot.cs`, `ConnectionStateMachine.cs` | `a2dp-core/src/state.rs` | `ConnectionStateMachineTests.cs` |
| `src/BluetoothAudioReceiver.Core/ConnectionHealthPolicy.cs` | `a2dp-core/src/health.rs` | `ConnectionHealthPolicyTests.cs` |
| `src/BluetoothAudioReceiver.Core/ConnectionTone.cs` | `a2dp-core/src/state.rs` (`Tone`) | `ConnectionToneMapTests.cs` |
| `src/BluetoothAudioReceiver.Core/NotificationPolicy.cs` | `a2dp-core/src/notifications.rs` | `NotificationPolicyTests.cs` |
| `src/BluetoothAudioReceiver.Core/ReconnectPolicy.cs` | `a2dp-core/src/reconnect.rs` | `ReconnectPolicyTests.cs` |
| `src/BluetoothAudioReceiver.Core/DiagnosticsReport.cs` | `a2dp-core/src/diagnostics.rs` | `DiagnosticsReportTests.cs` |
| `src/BluetoothAudioReceiver.Core/UiStrings.cs`, `Resources/*.resx` | `a2dp-core/src/i18n.rs`, `locales/*.json` | culture and fallback cases |
| `src/BluetoothAudioReceiver.App/DeviceRecord.cs` | `a2dp-core/src/device.rs` | sorting and equality |

`UpdatePolicy.cs`, `GitHubReleaseClient.cs`, and `UpdateService.cs` are
intentionally not ported (ADR-0005).

### Windows platform

| Upstream source | Rust target | Notes |
| --- | --- | --- |
| `src/BluetoothAudioReceiver.App/BluetoothAudioController.cs` | `a2dp-windows/src/a2dp.rs`, `watcher.rs`; `a2dp-app/src/worker.rs` | Preserve generation/force/duplicate/stale-event/open-in-flight/closed-during-open logic. |
| `src/BluetoothAudioReceiver.App/AudioEndpointService.cs` | `a2dp-windows/src/audio_endpoint.rs` | `MediaDevice::GetDefaultAudioRenderId`, resolve via `DeviceInformation::CreateFromIdAsync`. |
| `src/BluetoothAudioReceiver.App/StartupService.cs` | `a2dp-windows/src/startup.rs` | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. |
| `src/BluetoothAudioReceiver.App/ThemeService.cs` | `a2dp-windows/src/theme.rs`, `a2dp-app/src/ui/theme.rs` | `AppsUseLightTheme`; default light. |
| `src/BluetoothAudioReceiver.App/App.xaml.cs` | `a2dp-app/src/app_host.rs`, `a2dp-windows/src/single_instance.rs`, `power.rs`, `tray.rs` | Split tray/single-instance/power; no `async void`. Preserve abandoned-mutex handling, `AllowSetForegroundWindow(ASFW_ANY)` on second launch, tray creation retries with window fallback, balloon click behavior, and startup-failure reporting. |
| `src/BluetoothAudioReceiver.App/AppHost.cs` | `a2dp-app/src/app_host.rs` | Serialized settings mutations; auto-connect guard. |
| `src/BluetoothAudioReceiver.App/DiagnosticFileSink.cs` | `a2dp-core/src/diagnostics.rs` | Bounded writer queue; 2 MiB rotation; no recursion. |
| `src/BluetoothAudioReceiver.App/AppVersionInfo.cs` | `a2dp-app/build.rs`, `src/version_info.rs` | Build-time `A2DP_VERSION`, `A2DP_COMMIT`; no reflection. |
| `src/BluetoothAudioReceiver.App/MainWindow.xaml`, `MainWindow.xaml.cs` | `a2dp-app/src/ui/mod.rs` | Status, source combo, connect/reconnect, output refresh, preferences, diagnostics, hide. Preserve the message bar instead of dialogs, disabled actions with tooltips, diagnostics expander (+300 px, scroll to end), and closing-hides behavior. Remove the update banner, update checkbox, and GitHub link. |
| `src/BluetoothAudioReceiver.App/Themes/Light.xaml`, `Dark.xaml` | `a2dp-app/src/ui/theme.rs` | Port palette tokens exactly; keep WCAG AA pairs. |
| `src/BluetoothAudioReceiver.App/Resources/UiStrings.resx`, `pt.resx` | `a2dp-core/locales/en.json`, `pt.json` | Merge Core + App strings; one namespace. |
| `src/BluetoothAudioReceiver.App/app.manifest` | `a2dp-app/build.rs`, `assets/app.manifest` | `supportedOS`, long path, PerMonitorV2 DPI. |
| `Assets/AppIcon.ico`, `IconMaster.png` | none | Not copied; the v1 executable and tray use the Windows default icon. A branded icon is deferred. |

### Build, tests, docs

| Upstream | Here |
| --- | --- |
| `BluetoothAudioReceiver.sln`, `Directory.Build.props` | root `Cargo.toml`, `rust-toolchain.toml`, workspace lints |
| `tests/*.csproj` (xunit) | `#[cfg(test)]` + `tests/` per crate; `tempfile`, `proptest` where useful |
| `scripts/Build-ReleaseArtifacts.ps1` | `scripts/build-release.ps1` + `.sh`; `cargo build --release --locked` |
| `.github/workflows/ci-cd.yml` | `.github/workflows/rust-ci.yml`; keep the upstream workflow untouched |
| `docs/TEST-MATRIX.md` | `docs/HARDWARE-TESTS.md`; expand as Rust-specific rows appear |

---

## 7. Behavioral constants (must match unless an ADR says otherwise)

| Behavior | Value |
| --- | --- |
| Health watchdog interval | 10 s |
| Health strikes before reconnect | 2 consecutive unhealthy observations |
| Kick throttle | 2 s |
| Reconnect delays | 1, 2, 5, 10, 20, 30 s; cap at 30 s |
| Dispose lock timeout | 5 s (best-effort teardown) |
| Diagnostics capacity | 500 entries |
| Log rotation | 2 MiB; `receiver.log` -> `receiver.previous.log` |
| Tray tooltip limit | 63 chars |
| Tray creation retries | 5 attempts, 1 s apart |
| Balloon duration | 5 s |
| Single instance | mutex `Local\A2DPReceiver`; event `Local\A2DPReceiver.Show` |
| Startup key | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `A2DPReceiver` |
| Theme key | `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`, `AppsUseLightTheme` |
| Settings path | `%LOCALAPPDATA%\A2DPReceiver\settings.json` |
| Window default | 720 x 640 |
| Window minimum | 600 x 480 (chosen in APP-03; upstream XAML says 560 x 420 and the test matrix says 600 x 480) |
| Diagnostics extra height | 300 px |
| Minimum OS | Windows 11, 10.0.22000.0 |

**Settings JSON compatibility:** the current schema stores `SavedDevices` (an
ordered list of `{ "Id", "Name" }`) and `LastDeviceId`, the only source that
auto-connects. The legacy upstream fields `TargetDeviceId` and `TargetDeviceName`
are still read and migrated into the list with the target as the last used
source; see ADR-0010. Update-related fields are removed by ADR-0005. Unknown
fields must be ignored; invalid JSON falls back to defaults and logs a
diagnostic.

**Version compatibility:** three numeric parts; optional prerelease; build
metadata ignored; leading zeros in numeric prerelease identifiers rejected;
numeric identifiers rank below alphanumeric; nonnumeric identifiers compare by
UTF-16 ordinal order, like `string.CompareOrdinal`; a prerelease ranks below the
same stable core. Port `AppVersionTests.cs` before writing the parser.

**Controller state compatibility:** the Rust actor must reproduce the
generation/force logic, the "duplicate request ignored" rule, the stale-event
rule, the `open_in_flight`/`closed_during_open` guard, the health watchdog, and
the kick-on-paired-endpoint behavior. Cite the upstream file in the test.

---

## 8. Milestones and gates

Each milestone ends with a local commit and a gate review. Do not start the next
milestone until its gate is signed off. Nothing is pushed or published.

| ID | Milestone | Definition of done | Gate |
| --- | --- | --- | --- |
| M0 | Foundations | Workspace, toolchain pin, CI, LICENSE/NOTICE, ADRs, README, parity and hardware docs; `fmt`, `clippy -D warnings`, `test`, release build green | Done 2026-11-25 |
| M1 | Core domain | All applicable Core classes ported 1:1 with tests; `cargo test` green on Windows and Linux; no Windows deps in `a2dp-core` | Parity review against upstream Core tests |
| M2 | WinRT spike | Console harness enumerates sources, creates/starts/opens a connection, prints state changes, closes cleanly | **Human hardware test:** real phone plays audio for 30 min |
| M3 | Actor/worker | Command/event loop, generation, retry, watchdog, kick, open timeout, shutdown; mock-platform unit tests | Hardware: connect, disconnect, range, 10 Bluetooth toggles; no duplicate sessions |
| M4 | Platform services | Single instance, startup registry, power resume, endpoint, theme, paths, file log, settings persistence | Manual registry/startup/power checks; log rotates at 2 MiB |
| M5 | UI, tray, i18n | Window, tray menu, balloons, tooltip, diagnostics, light/dark, en/pt-BR/pt-PT, minimum size | Visual review; RDP/no-GPU fallback; no blocking UI |
| M6 | Release engineering | Build metadata, manifest, icon, version gate, release script, SHA256, local distribution notes | Human builds from a clean checkout and verifies the artifact locally (no upload) |
| M7 | Hardening and 1.0 | Full hardware contract, 8 h soak, clean Windows 11 VM, no P1/P2 bugs, memory/CPU targets | Human sign-off |

There is no cutover milestone: this is a separate repository, not a branch of the
upstream .NET application.

### Performance targets (M7)

- Idle CPU < 1% of one core; connected idle < 2%.
- Working set < 60 MB (target < 40 MB).
- Cold start to tray < 500 ms (target < 300 ms).
- Binary < 20 MB (target < 15 MB), single `.exe`, no installer required.
- No handle growth over 8 h; no duplicate `AudioPlaybackConnection` objects.

---

## 9. Task board

The canonical board is `docs/plan/TASKS.md`. Agents claim a task, set the owner,
and update the checkbox only with evidence (test output, log, screenshot, or
hardware note).

| Area | IDs |
| --- | --- |
| Foundations | FND-01..05, DOC-03 |
| Core | CORE-01..09 |
| Windows | WIN-01..11 |
| Application | APP-01..06 |
| Release | REL-01..04 |
| Quality/docs | QA-01..04, DOC-01..02 |

**Parallelization rules**

- `CORE-*` can run in parallel with `WIN-*`; both depend only on FND.
- Only **one agent at a time** may edit `a2dp-windows/` (WinRT lifetime bugs are
  hard to merge).
- `APP-03` can start against a mock `Platform` trait before WIN-03 is done.
- Hardware gates are serialized and human-owned. Agents must not mark a
  `needs-hw` task done.
- Docs/CI can run in parallel with everything.

---

## 10. Agent workflow

### Before coding

1. Read this file, the task row, and the upstream oracle file listed in §6.
2. Read `docs/PARITY.md` and the relevant ADR.
3. If the behavior is ambiguous, stop and ask. Do not guess at WinRT behavior.
4. If the task needs `unsafe`, hardware, or a new dependency, stop and ask first.

### Branch / commit

- Work on `main`; use a local `<task-id>-<short-slug>` branch only when a task is
  large enough to need isolation. Never configure a remote.
- Commit: Conventional Commits (`feat(core): port AppVersion`,
  `fix(win): revoke state handler`). One task or a small cohesive group per
  commit; include the task ID, test evidence, and hardware notes in the message.
- Do not force-push `main`. Do not modify the upstream repository. Do not delete
  files you did not create.
- Keep `Cargo.lock` committed and build with `--locked`.

### Required commands before a commit

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release --locked
cargo deny check
```

`cargo deny` is installed in CI. If it is missing locally, install it with
`cargo install cargo-deny --locked` or state in the PR that the CI deny job is
the evidence.

### Definition of done (every task)

- Code + tests + docs updated.
- Behavior matches the upstream oracle, or an ADR explains the intentional
  difference.
- Error paths are typed and logged; no `unwrap`/`expect` in production.
- No new `unsafe` outside `a2dp-windows`; no new dependency without license
  review.
- No hardcoded UI strings; en/pt keys added together.
- The commit message states what was tested and what still needs hardware.
- A second agent (or the human) reviewed the diff.

### Review checklist

- Does the change preserve a known Windows workaround? If it removes one, is
  there hardware evidence?
- Are WinRT objects confined to the worker? Are event tokens revoked before
  drop?
- Is there any path that blocks the UI thread or the worker indefinitely?
- Are shutdown and error paths covered by a test or a manual checklist?
- Are logs free of secrets and full device IDs in the copyable report? (See
  ADR-0006.)
- Is the license header/NOTICE present if code or assets were copied?

### Never do

- No kernel driver, no codec implementation, no audio capture.
- No update checker, no auto-update, no silent downloads, no telemetry, no
  network calls.
- No GPL/AGPL/SSPL dependency.
- No `unsafe` in `a2dp-core` or `a2dp-app`.
- No blocking call on the UI thread.
- No `panic = "abort"`; panics must be logged and contained where possible.
- No removal of the original copyright notice.
- No reuse of the upstream update URL: there is no update checker.

---

## 11. Testing strategy

### Automated

- **Unit:** every Core policy/parser/store; 1:1 with the xUnit tests, plus
  property tests for version parsing and settings round-trip.
- **Actor:** `Platform` trait with a mock implementation; test
  generation/force/duplicate/stale/open-in-flight/closed-during-open/watchdog/
  kick/shutdown.
- **Windows integration:** `#[cfg(windows)]` tests behind a
  `windows-integration` feature; skipped by default; no hardware in CI.
- **UI logic:** pure view-model tests; no pixel tests required.
- **i18n:** every key exists in en and pt; fallback to en; formatting
  placeholders match.
- **No HTTP tests:** the application makes no network requests.

### Manual / hardware (human-owned)

Use `docs/HARDWARE-TESTS.md` as the contract. Add Rust-specific rows as the
implementation grows:

- 8 h hidden-window soak; 10 Bluetooth off/on cycles; sleep/resume; range
  1/3/5/8 m; phone restart; PC restart.
- Single instance with startup enabled; second launch raises the window.
- Tray: one balloon per outage, not per retry; tooltip follows state; menu
  header shows source.
- Theme switch while open; cold start in both themes; minimum-size decision.
- en, pt-BR, pt-PT, unsupported language fallback.
- Clean Windows 11 VM without .NET or a VC++ redistributable (static CRT).
- Unsigned binary shows the documented SmartScreen warning.
- No network traffic from the application.

### Diagnostics to capture for every hardware bug

Windows build (`winver`), adapter model/driver, phone model/OS, headset
model/firmware, Rust commit, log excerpt, whether the window was hidden, and the
exact retry timings.

---

## 12. Build and release

- Toolchain: pinned in `rust-toolchain.toml`; MSVC target
  `x86_64-pc-windows-msvc`.
- Profile: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`,
  `panic = "unwind"`, `opt-level = 3`.
- Static CRT: `-C target-feature=+crt-static` (verify WinRT/COM and egui still
  work; if not, document the VC++ redistributable requirement).
- Manifest: `supportedOS` Windows 10/11, long-path aware, PerMonitorV2 DPI, plus
  a runtime Windows 11 build check.
- Version: `A2DP_VERSION` (semver) and `A2DP_COMMIT` from the local release
  script or environment; `build.rs` emits `cargo:rustc-env`; fallback to
  `git describe` locally.
- Release artifact: `a2dp-receiver.exe` + `SHA256SUMS.txt`; no installer
  required. The ZIP also contains LICENSE/NOTICE/README.
- CI: `.github/workflows/rust-ci.yml` runs on GitHub Actions. The authoritative
  pre-commit gate is `scripts/check.ps1`, which runs fmt, clippy, tests, a
  locked release build, and `cargo deny`.
- Releases: build with `scripts/build-release.ps1`, verify the hashes and the
  version resource, then attach the ZIP and `SHA256SUMS.txt` to a GitHub
  release (manually or with `.github/workflows/release.yml`). Release notes live
  in `docs/releases/`. The application has no in-app updater and no release API
  client.
- Signing: no certificate. Ship unsigned, document the SmartScreen warning in
  `docs/RELEASE.md`, and keep the SHA256 file for verification.

---

## 13. Repository and fork policy

- This is a separate repository and a derivative work of
  `vicromao/bluetooth-audio-receiver`.
- Keep `LICENSE` with both copyright lines and `NOTICE` with attribution,
  upstream URL, changes, and the non-affiliation statement.
- The README must say the project is not affiliated with or endorsed by the
  original author.
- Do not use the original author's name or avatar to endorse this project.
- Do not copy code from other projects without a compatible license and notice.
- Use a distinct name, binary, settings path, mutex, event, and startup value
  (ADR-0004). The v1 icon remains the system default and no image asset is
  copied.
- No upstream release URL exists in the application because there is no update
  checker.

---

## 14. Legal and licensing (engineering summary, not legal advice)

The upstream repository is MIT, `Copyright (c) 2026 Victor Romão`. MIT permits
forking, copying, modifying, publishing, distributing, sublicensing, selling,
and private or commercial use, provided the copyright and permission notice are
included in copies or substantial portions.

- Keep the upstream MIT notice verbatim and add the new copyright line.
- Add `NOTICE` with attribution, upstream URL, changes, and non-affiliation.
- Upstream-derived code remains MIT. New code may be MIT; this project uses MIT
  for simplicity.
- A clean-room rewrite could use another license, but copied tests, UI strings,
  docs, or screenshots remain MIT and require the notice. No upstream image
  asset is copied; the v1 executable uses the system icon.
- MIT grants copyright permissions, not trademark rights. "Bluetooth" and the
  Bluetooth logo are trademarks of Bluetooth SIG. Use the word descriptively and
  do not use the logo without permission. The upstream icon is a generic phone
  and speaker, not the Bluetooth logo, and it is not copied into this project.
- MIT has no express patent grant. This application does not implement A2DP or
  codecs; Windows does. Review patents separately if codec code is ever added.
- Dependencies must be permissive (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode).
  `cargo deny` enforces the allowlist. No GPL/AGPL/SSPL.
- Calling public WinRT APIs from Rust is permitted; do not redistribute Windows
  SDK binaries.
- This is not legal advice. Consult counsel before commercial distribution.

### Fork checklist

- [x] Keep `LICENSE` with the original copyright line.
- [x] Add `NOTICE` with attribution and the non-affiliation statement.
- [x] Add the fork statement to the README.
- [x] No update checker and no upstream release URL.
- [x] Distinct product name, binary, and identity paths.
- [x] Keep the MIT notice on copied tests, strings, and docs.
- [ ] Finalize the third-party license inventory after dependencies are added
  (DOC-03).
- [ ] Review branding and scope before any distribution is authorized by the
  project owner.

---

## 15. Decisions and open items

Resolved by the project owner on 2026-11-25:

| Item | Decision |
| --- | --- |
| Language | Rust. |
| Repository | New repository at `F:\dev\a2dp-receiver`. |
| UI fidelity | egui is acceptable; pixel parity is not required. |
| OS target | Windows 11 x64 only. |
| Updates | Removed; manual releases only. |
| Code signing | None; document SmartScreen. |
| License | MIT with upstream attribution. |
| Product identity | A2DP Receiver, new paths, no drop-in replacement. |

Assumptions to confirm if they become a problem:

- Languages remain English, pt-BR, and pt-PT with English fallback.
- The project is a personal/public fork, not a commercial product.
- The minimum window size is 600x480, the larger upstream test-matrix value;
  the discrepancy is documented in `docs/PARITY.md`.
- The executable and tray use the Windows default application icon in v1. A
  distinct branded icon is deferred; no upstream image asset is copied.

---

## 16. References

- Upstream: https://github.com/vicromao/bluetooth-audio-receiver (MIT).
- `AudioPlaybackConnection`:
  https://learn.microsoft.com/uwp/api/windows.media.audio.audioplaybackconnection
- `windows` crate docs: https://microsoft.github.io/windows-docs-rs/
- `AudioPlaybackConnection` in `windows` 0.62:
  https://microsoft.github.io/windows-docs-rs/doc/windows/Media/Audio/struct.AudioPlaybackConnection.html
- `eframe`/`egui`: https://docs.rs/eframe / https://docs.rs/egui
- `cargo-deny`: https://embarkstudios.github.io/cargo-deny/
- Hardware contract: `docs/HARDWARE-TESTS.md`
- Architecture index: `docs/ARCHITECTURE.md`
- Local release notes: `docs/RELEASE.md`
- Migration/coexistence: `docs/MIGRATION.md`
- Third-party inventory: `docs/THIRD-PARTY.md`

---

**Final rule for agents:** if a change would make the Rust port diverge from the
upstream behavior, stop and write an ADR. If a change would make the application
depend on a kernel driver, a codec, a network call, or a GPL dependency, reject
it. If a task needs a real Bluetooth radio, hand it to the human.
