# Task board

This is the working board for the Rust port. Agents claim one task at a time,
record the owner, and only change a status when there is evidence: a command
output, a test name, a log excerpt, a screenshot, or a hardware note signed by
the human.

Status values: `pending`, `in progress`, `blocked`, `needs-hw`, `done`.

## Milestone status

- M0 Foundations: **done** on 2026-11-25.
- M1 Core domain: **done** on 2026-11-25; 156 core tests.
- M2 WinRT spike: **platform layer done; needs-hw**. WIN-01..11 are complete and
  the real integration checks pass on this machine, but the M2 gate requires a
  paired phone to play audio for 30 minutes. See `docs/HARDWARE-TESTS.md`.
- M3 Actor/worker: **code done; needs-hw**. APP-01/APP-02 are complete; the
  connect/disconnect/range/toggle hardware matrix is pending.
- M4 Platform services: **code done; manual checks pending**. WIN-01..11 are
  complete; registry/startup/power/log checks remain.
- M5 UI, tray, i18n: **code done; visual checks pending**. APP-03..APP-07 are
  complete; visual, RDP/no-GPU, and tray-click checks remain.
- M6 Release engineering: **local artifacts and dry run done; human check
  pending**. REL-01..REL-04 are handled; REL-04 is deferred with SmartScreen
  documented in `docs/RELEASE.md`.
- M7 Hardening: **docs/parity/test script done; hardware and VM pending**.
  QA-01, QA-02, DOC-01, DOC-02, and DOC-03 are complete. QA-03 (8 h soak) and
  QA-04 (clean Windows 11 VM) remain human-owned.

## Foundations (M0)

- [x] **FND-01** Workspace, pinned toolchain, lint configuration.
  Owner: agent. Evidence: `cargo fmt`, `cargo clippy`, `cargo test`,
  `cargo build --release --locked`, and `cargo deny check` pass locally.
- [x] **FND-02** Rust CI workflow with fmt, clippy, test, build, and cargo-deny.
  Owner: agent. Evidence: `.github/workflows/rust-ci.yml`, which runs on GitHub
  Actions; `scripts/check.ps1` is the equivalent local gate.
- [x] **FND-03** LICENSE, NOTICE, and upstream attribution.
  Owner: agent. Evidence: `LICENSE`, `NOTICE`, README attribution section.
- [x] **FND-04** Architecture decision records.
  Owner: agent. Evidence: `docs/adr/0001` through `0009`.
- [x] **FND-05** README, parity matrix, and hardware test stubs.
  Owner: agent. Evidence: `README.md`, `docs/PARITY.md`,
  `docs/HARDWARE-TESTS.md`.
- [x] **FND-06** M0 audit against upstream requirements and the M0 contract.
  Owner: agent. Evidence: docs corrected (applicable Core test counts),
  `scripts/check.ps1` added, and the upstream repository left untouched. The
  project was local-only at M0 and is now published at
  `github.com/carlos-ov/a2dp-receiver`.
- [x] **DOC-03** Complete third-party license inventory after dependencies are
  added. Depends on FND-02. Owner: agent. Evidence: `docs/THIRD-PARTY.md`,
  generated from the locked 320-package graph, with the direct-dependency
  table, font/clipboard obligations, and the full package/version/license table.
  `cargo deny check licenses` remains the authoritative gate. Owner: unassigned.

## Core domain (M1)

- [x] **CORE-01** `AppVersion` parser and ordering, 1:1 with
  `AppVersionTests.cs`. Depends on FND-01. Owner: agent. Evidence:
  `crates/a2dp-core/src/version.rs`, 17 passing tests covering all 33 upstream
  cases plus UTF-16 ordering and bounds; a differential harness against the
  upstream `AppVersion.cs` on .NET 10 produced identical parse and ordering
  output for 77 inputs.
- [x] **CORE-02** Settings model, JSON compatibility, atomic store, and tests.
  Depends on CORE-01. Owner: agent. Evidence: `a2dp-core/src/settings.rs`,
  19 passing settings tests. A differential harness against the upstream
  `SettingsStore.cs` matched 32 JSON and I/O cases, including unknown fields,
  `null`, duplicate properties, UTF-8 BOM, arrays, invalid JSON, missing files,
  and directories.
- [x] **CORE-03** Connection state machine, snapshot, tone map, and tests.
  Depends on FND-01. Owner: agent. Evidence: `a2dp-core/src/state.rs`,
  14 passing state tests. A differential harness matched the upstream .NET
  snapshots in en-US, pt-BR, and pt-PT (including 2.5 s rounding) and all six
  tone mappings.
- [x] **CORE-04** Reconnect policy and tests. Depends on CORE-03. Owner: agent.
  Evidence: `a2dp-core/src/reconnect.rs`, 9 passing reconnect tests. A
  differential harness matched the upstream `.NET` policy for all delays, the
  30 s cap, custom lists, sub-millisecond delays, and rejection cases.
  Negative delays and negative attempts are unrepresentable in Rust.
- [x] **CORE-05** Health policy and tests. Depends on CORE-03. Owner: agent.
  Evidence: `a2dp-core/src/health.rs`, 14 passing health tests. A differential
  harness matched 189 upstream `.NET` observations across all states, session
  values, target flags, four strike thresholds, repeated triggers, and reset.
  The policy is worker-owned and takes `&mut self` instead of a lock.
- [x] **CORE-06** Notification policy and tests. Depends on CORE-03. Owner:
  agent. Evidence: `a2dp-core/src/notification.rs`, 12 passing notification
  tests. An exhaustive differential harness compared all 46,656 six-observation
  sequences over the six states against upstream `.NET` and produced identical
  balloons.
- [x] **CORE-07** Diagnostics ring buffer, report, and file sink. Depends on
  FND-01. Owner: agent. Evidence: `a2dp-core/src/diagnostics.rs` and
  `a2dp-core/src/log_file.rs`, 32 passing diagnostics tests. A differential
  harness matched the upstream `.NET` timestamp format for ten dates and
  offsets, the ring capacity and CRLF report format, and the per-add event
  behavior. The file sink covers 2 MiB rotation, previous-file replacement,
  flush-on-drop, bounded non-blocking subscriptions, and swallowed I/O errors.
- [x] **CORE-08** i18n loader, locale files, and fallback tests. Depends on
  FND-01. Owner: agent. Evidence: `a2dp-core/src/i18n.rs`,
  `a2dp-core/locales/en.json`, and `a2dp-core/locales/pt.json`, 22 passing i18n
  tests. The catalogs are embedded, share the upstream neutral `pt` resource for
  `pt-BR` and `pt-PT`, and fall back from the selected catalog to English and
  then to the key name. `UiStrings` implements `StateMessages`, so the state
  machine uses the selected language without a global culture. A differential
  harness compared all 39 keys in `en-US`, `pt-BR`, `pt-PT`, and `fr-FR` plus
  `ConnectionLost` formatting for 14 delays against the upstream `.NET`
  `ResourceManager` and produced 212 identical lines. The only intentional value
  change is the `TrayTooltipFormat` brand. Update-checker strings are omitted by
  ADR-0005.
- [x] **CORE-09** Device record and sorting. Depends on FND-01. Owner: agent.
  Evidence: `a2dp-core/src/device.rs`, 17 passing device tests. The catalog keeps
  the upstream ordinal-ID dictionary semantics: upsert replaces by exact ID,
  remove returns the previous record, and iteration is deterministic. `sorted()`
  returns a snapshot ordered by a Unicode case- and diacritic-insensitive key
  with deterministic name and ID tie-breaks. A differential harness compared 28
  ASCII, accented, and ligature names in `en-US` and `pt-BR` against .NET
  `StringComparer.CurrentCultureIgnoreCase` and produced 56 identical lines.
  Full ICU collation is intentionally replaced by the documented approximation;
  `unicode-normalization` was added and passed the license gate.

All CORE tasks require `cargo test -p a2dp-core` to pass locally on Windows,
and `a2dp-core` must remain free of Windows dependencies so the retained CI
workflow can also test it on Linux.

## Windows platform (M2/M3/M4)

- [x] **WIN-01** COM/MTA initialization, HRESULT mapping, panic/log boundary.
  Owner: agent. Evidence: `a2dp-windows/src/com.rs` and
  `a2dp-windows/src/panic.rs`, 15 passing tests. `ComApartment` is a
  thread-affine RAII guard around `RoInitialize(RO_INIT_MULTITHREADED)` and
  `RoUninitialize`; `RPC_E_CHANGED_MODE` is a distinct `ComError` variant.
  `Hresult` preserves the signed code and system message. `install_panic_hook`
  writes the message, source location, and thread name to the diagnostics sink
  before delegating to the previous hook, and a test verifies the complete
  path. `catch_panic` converts worker/UI unwinds into a `PanicReport`.
- [x] **WIN-02** A2DP source selector and device watchers. Owner: agent.
  Evidence: `a2dp-windows/src/watcher.rs`, 4 unit tests plus a real
  `windows-integration` test. `SourceWatcher` filters on
  `AudioPlaybackConnection.GetDeviceSelector()` and reports added sources,
  removals, and enumeration completion. `EndpointWatcher` filters on
  `BluetoothDevice.GetDeviceSelectorFromPairingState(true)` with
  `System.Devices.Aep.IsConnected` and `AssociationEndpoint`, and reports
  connected endpoints for the actor's kick path. Events travel over crossbeam
  channels, callback property errors become `Failed` events instead of crashing
  the Windows event thread, the upstream "Unnamed device" fallback is preserved,
  and teardown detaches handlers before stopping. The ignored integration test
  started both watchers, received `EnumerationCompleted`, and observed no
  callback failure on this machine.
- [x] **WIN-03** Connection lifecycle: create, start, open, close, events. Owner:
  agent. Evidence: `a2dp-windows/src/a2dp.rs`, 6 unit tests plus two
  `windows-integration` tests. `PlaybackConnection` maps `TryCreateFromId`,
  `StartAsync`, `StateChanged`, and `Close`; `PlaybackState` and `OpenStatus`
  preserve known and unknown WinRT values with the upstream `ToString` text.
  `OpenAsync` runs on a short-lived MTA helper thread and the worker waits at
  most 30 s. A timeout detaches the handler, marks the handle abandoned, and the
  helper closes the connection when the call returns; an acknowledgement channel
  removes the timeout/close race. The unknown-device integration test passes on
  this machine. The real open/close test is ignored until a paired phone is
  available, so M2 audio playback still requires the human hardware pass.
- [x] **WIN-04** Default render endpoint query. Owner: agent. Evidence:
  `a2dp-windows/src/audio_endpoint.rs`, 4 unit tests plus a
  `windows-integration` test. `default_render_endpoint` queries
  `MediaDevice.GetDefaultAudioRenderId(AudioDeviceRole::Default)`, resolves the
  name through `DeviceInformation.CreateFromIdAsync`, and returns the caller's
  localized fallback for a blank ID, a blank name, or a query failure. The error
  is carried in the result so the app can log both upstream messages without the
  platform layer depending on the locale. The integration test resolved
  `Headphones (HyperX Cloud III Wireless)` on this machine.
- [x] **WIN-05** Startup registry value. Owner: agent. Evidence:
  `a2dp-windows/src/startup.rs`, 7 tests including a real registry round trip
  under `HKCU\Software\A2DPReceiver\Tests` that cleans up after itself.
  `status` reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value
  `A2DPReceiver`, distinguishes enabled, disabled, points-elsewhere, and error,
  and compares commands case-insensitively. `set_enabled` writes
  `"<current exe>" --background`, treats a missing value or key as success on
  disable, and returns a typed Win32 error. The platform layer leaves logging
  and localized messages to the app. The identity follows ADR-0004.
- [x] **WIN-06** Theme registry value. Owner: agent. Evidence:
  `a2dp-windows/src/theme.rs`, 3 unit tests plus a `windows-integration` test.
  `current_theme` reads
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize` value
  `AppsUseLightTheme` as a DWORD; `0` is dark, any other value or a missing or
  non-DWORD value is light, and a read failure is returned with the light
  default. `watch_themes` replaces `SystemEvents.UserPreferenceChanged` with
  `RegNotifyChangeKeyValue` on a dedicated thread, sends the initial reading
  after arming the notification, deduplicates unchanged readings, and stops on
  drop. The integration test read and watched the real preference (dark on this
  machine). The palette and apply path belong to APP-06.
- [x] **WIN-07** Single instance and show event. Owner: agent. Evidence:
  `a2dp-windows/src/single_instance.rs`, 2 tests including a real second-instance
  signal. `SingleInstance::acquire` creates `Local\A2DPReceiver` and
  `Local\A2DPReceiver.Show`, acquires the mutex with a zero timeout, treats
  `WAIT_ABANDONED` as acquired, and on contention calls
  `AllowSetForegroundWindow(ASFW_ANY)`, signals the event, and reports
  `AlreadyRunning`. A failure to create the objects is `Degraded` so the app
  can log and continue, matching the upstream fail-open behavior. The guard is
  thread-affine and releases the mutex on drop. `watch_show` waits on the
  auto-reset event in a dedicated thread and stops on drop.
- [x] **WIN-08** Power resume notification. Owner: agent. Evidence:
  `a2dp-windows/src/power.rs`, 2 unit tests plus a `windows-integration` test.
  `watch_power_resume` registers
  `PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK)` with a
  heap-stable callback context that sends `()` for
  `PBT_APMRESUMEAUTOMATIC`, `PBT_APMRESUMESUSPEND`, `PBT_APMRESUMECRITICAL`, and
  `PBT_APMRESUMESTANDBY`. Suspend and unrelated power events are ignored.
  Dropping the guard unregisters before freeing the context. The integration
  test registered and unregistered the notification on this machine; no message
  window is required.
- [x] **WIN-09** Tray icon, menu, tooltip, and balloons. Owner: agent. Evidence:
  `a2dp-windows/src/tray.rs`, 5 unit tests plus a real `windows-integration`
  test. The tray owns a hidden window and a dedicated message loop. Left,
  double, and balloon clicks send `Open`; the menu sends Open, Reconnect,
  ToggleStartup, or Exit; the source header and startup check refresh when the
  menu opens; the tooltip is truncated to 63 characters; balloons use the 5 s
  timeout and info/warning/error icons. Icon creation retries five times, one
  second apart, then sends `CreationFailed` so the app can show the window. The
  platform layer uses the shared `IDI_APPLICATION` icon as a placeholder until
  REL-01 settles the icon choice; labels and localized text come from the app.
  The integration test created, updated, ballooned, and removed a real icon on
  this machine.
- [x] **WIN-10** Known folders and paths. Owner: agent. Evidence:
  `a2dp-windows/src/paths.rs`, 3 unit tests plus a `windows-integration` test.
  `AppPaths::resolve` calls `SHGetKnownFolderPath(FOLDERID_LocalAppData)` and
  frees the result with `CoTaskMemFree`, then builds
  `%LOCALAPPDATA%\A2DPReceiver\settings.json` and the `logs\receiver.log` /
  `logs\receiver.previous.log` paths from ADR-0004. `ensure_directories` creates
  the log directory. A missing or empty known-folder path is a typed error. The
  integration test resolved `C:\Users\pc\AppData\Local\A2DPReceiver` on this
  machine.
- [x] **WIN-11** Windows 11 version gate and manifest. Owner: agent. Evidence:
  `a2dp-windows/src/os_version.rs`, 5 unit tests, plus
  `a2dp-app/assets/app.manifest` and `a2dp-app/build.rs`. `RtlGetVersion`
  reports the real build; `WindowsVersion::is_supported` accepts major > 10 or
  build >= 22_000, and a query failure is unsupported. The manifest declares
  the Windows 10/11 supportedOS GUID, `asInvoker`, long-path awareness, and
  PerMonitorV2 DPI; `build.rs` embeds it with `rustc-link-arg-bins`. Two app
  tests check the manifest content. The release binary contains the manifest
  strings, and this machine reports `10.0.26300`. The startup error path is
  wired by APP-02.

Only one agent may edit `a2dp-windows/` at a time. WIN-03 and WIN-09 require
hardware or interactive validation; see `docs/HARDWARE-TESTS.md`.

## Application (M3/M5)

- [x] **APP-01** Worker actor and command/event protocol. Depends on CORE-03,
  CORE-04, CORE-05, CORE-06, and WIN-03. Owner: agent. Evidence:
  `a2dp-app/src/worker.rs` plus the `a2dp-app` library target, 11 worker tests.
  The worker owns the state machine, device catalog, selected source, generation,
  retry attempt, connection, watchers, and watchdog deadline on one thread. A
  `Platform` trait isolates WinRT; `WindowsPlatform` maps the real watchers and
  connection, and the mock exercises generation/force/duplicate/stale/open-in-
  flight/closed-during-open/timeout/kick/health/shutdown. The loop uses
  `crossbeam_channel::select!` with the next retry and health deadline. Shutdown
  stops the watchers, closes the connection, publishes Disabled, and the handle
  waits with a timeout. A source watcher failure logs and continues instead of
  aborting startup; this is recorded in the parity notes.
  Follow-up 2026-11-25: accept a successful `OpenAsync` even when the immediate
  state query is still `Closed` (the event drain still rejects a session that
  closed during open), log the `ExtendedError` on a non-success status, and run
  the host auto-connect once so device-list churn cannot reset the backoff.
  These changes were made after a real connection loop report.
- [x] **APP-02** App host composition and serialized settings mutations.
  Depends on APP-01. Owner: agent. Evidence: `a2dp-app/src/app_host.rs`, 4 host
  tests. The host owns the worker handle, settings store, diagnostic file sink,
  endpoint, startup state, devices, and snapshot. It loads settings, logs the
  app version, resolves the endpoint and startup value, starts the worker, and
  polls worker events. Settings mutations go through a gate, update the
  in-memory value, and persist before the worker command. Auto-connect uses the
  saved target and a guard that stays set through Enabling/Connecting. The host
  also provides reconnect, endpoint refresh, the Start with Windows toggle with
  localized messages, and timed shutdown. A mock-platform test loads a saved
  target, emits the source, and reaches Connected.
- [x] **APP-03** egui shell: status, source, output, preferences. Depends on
  APP-01. Owner: agent. Evidence: `a2dp-app/src/ui/mod.rs`, 2 UI tests plus the
  host/worker tests. The window is 720x640 with a 600x480 minimum (the larger
  test-matrix value), and shows the status message with its tone, the source
  combo, Connect/Reconnect, the default output with Refresh, the Start with
  Windows checkbox, and a scrollable diagnostics expander. Actions never block
  the UI; the window polls the host every 100 ms. `main` runs the Windows 11
  gate, claims the single instance, resolves paths, creates the host, and shows
  fatal startup errors with a native message box. The release binary launched,
  resolved the real endpoint, and started both watchers on this machine.
  Close-to-hide and the tray are APP-05; the palette and locale are APP-06.
  Follow-up 2026-11-30: the source picker connects on selection, the saved source
  stays visible when Windows has not enumerated it, and the primary connect
  action is disabled while connected or connecting. The window states that the
  automatic connection is on. UI helper tests cover the source text, the button
  state, and the localized automatic status.
- [x] **APP-04** Diagnostics panel and copyable report. Depends on APP-03 and
  CORE-07. Owner: agent. Evidence: `a2dp-core/src/redact.rs` (13 tests) and the
  `AppHost::diagnostics_report` host test. The report includes the app version,
  real Windows version, connection state, retry attempt, the last ten
  transitions, and the log. `redact` replaces `\\?\...` device paths with a
  stable `<device:xxxxxxxx>` token and hides `X:\Users\<name>` /
  `X:\Documents and Settings\<name>` segments; unknown text is unchanged. The
  raw log on disk remains unredacted per ADR-0006. The diagnostics expander has
  a Copy diagnostics button using the egui clipboard and shows Copied. The host
  test emits a real-shaped device ID and confirms it is absent from the report.
- [x] **APP-05** Tray integration and balloons. Depends on APP-01 and WIN-09.
  Owner: agent. Evidence: `a2dp-app/src/ui/mod.rs` and the real smoke test. The
  app creates the tray with localized labels and an initial status, updates the
  tooltip/header/startup check from the host, and shows one balloon per
  connection or outage through `NotificationPolicy`. Tray events Open,
  Reconnect, ToggleStartup, and Exit are wired; startup failures show a warning
  balloon. Closing the window hides it when the tray exists; a second launch and
  the tray Open item raise it. `--background` starts hidden. If the tray cannot
  be created or its icon fails, the window stays visible and closing exits. The
  smoke test sent `WM_CLOSE`, confirmed the window was hidden and the process
  alive, then launched a second instance and confirmed the window was visible
  again. Tray menu/balloon clicks remain in the manual M5 checklist.
- [x] **APP-06** i18n wiring and theme palette. Depends on APP-03, CORE-08, and
  WIN-06. Owner: agent. Evidence: `a2dp-windows/src/locale.rs` (2 tests),
  `a2dp-app/src/ui/theme.rs` (4 tests), and a Portuguese tray-text test. `main`
  reads the Windows user locale with `GetUserDefaultLocaleName` and selects
  `UiStrings::for_tag`; every `pt*` tag uses the neutral Portuguese catalog and
  unsupported tags use English. The palette ports all 21 Light/Dark tokens,
  maps them to `egui::Visuals`, applies the current theme at startup, and
  watches the registry for live changes. The app logged `UI locale: en-US` on
  this machine; the Portuguese tooltip/header/labels are covered by tests.
- [x] **APP-07** Multiple simultaneous sources (ADR-0010). Depends on APP-01,
  APP-02, APP-03, APP-05, and WIN-03. Owner: agent. Evidence:
  `a2dp-core/src/settings.rs` (saved-device list, legacy migration, duplicate
  normalization), `a2dp-app/src/worker.rs` (per-source sessions, select loop over
  every connection channel, per-source watchdog/retry/kick, bounded
  `StartAsync`), `a2dp-app/src/app_host.rs` (last-used auto-connect, per-source
  disconnect, aggregate state), `a2dp-app/src/ui/mod.rs` (one row per source,
  per-source notifications, tray actions), and `a2dp-windows/src/tray.rs`
  (dynamic per-source menu). Only the last used source auto-connects; the others
  connect on demand. The two-phone hardware matrix is `needs-hw` in
  `docs/HARDWARE-TESTS.md` and remains human-owned.

## Release (M6)

- [x] **REL-01** Build metadata, manifest, and icon. Depends on FND-01. Owner:
  agent. Evidence: `a2dp-app/build.rs`, `a2dp-app/src/version_info.rs`, and
  `a2dp-app/assets/app.manifest`. `A2DP_VERSION` and `A2DP_COMMIT` are supplied
  by the environment or derived from the package version and `git rev-parse`;
  the startup description logs version, commit, architecture, and the real
  Windows build. `tauri-winres` embeds `FileDescription`, `ProductName`,
  `FileVersion`, `ProductVersion`, `OriginalFilename`, `LegalCopyright`, and
  `CompanyName`; Explorer reports them. The manifest remains embedded with
  `rustc-link-arg-bins`. The user chose the default Windows icon for v1, so no
  image asset is copied and an icon file is intentionally absent.
- [x] **REL-02** Release script, SHA256, and static CRT validation. Depends on
  REL-01. Owner: agent. Evidence: `scripts/build-release.ps1` and
  `scripts/build-release.sh`. The PowerShell script requires a clean worktree
  (unless `-AllowDirty`), derives or accepts the version and commit, builds
  `x86_64-pc-windows-msvc` with `-C target-feature=+crt-static`, validates the
  version resource, embedded manifest, and (via `dumpbin /DEPENDENTS`) the
  absence of VCRUNTIME/MSVCP/ucrtbase imports, then stages the exe, LICENSE,
  NOTICE, README, SHA256SUMS, and a ZIP under the ignored `dist/`. It prints the
  hashes; uploading the assets to GitHub Releases is a separate manual step. The
  dry run produced a static exe that launched,
  and the SHA256 for `a2dp-receiver.exe` was
  `54c611f06d7dc9666aa1ca10f061b7f876a021bd55cf0d434e9c7d78df07f098`. The
  shell script is the Git Bash companion and warns when `dumpbin` is unavailable.
- [x] **REL-03** Local release dry run and distribution notes. Depends on
  REL-02. Owner: agent. Evidence: `docs/RELEASE.md` and the clean-worktree dry
  run at commit `baf490caa4ea`. The script produced a static exe and ZIP with
  SHA256 `b2c54e8e275fea2c99ac534964bcfb573470d4c4f24dc5072dfa848a105da002`
  and `0751ede7053e04650ee31807f517160f02dbf1d576775abe30deef77f19a127e`;
  the version resource reported `A2DP Receiver`, `0.1.0`, and
  `commit baf490caa4ea`; the distribution executable launched and logged the
  same commit. A real-device run connected to the paired iPhone and stayed open
  for the 20 s observation window. The notes cover prerequisites, build,
  verification, SmartScreen, install/upgrade, uninstall, licensing, and the
  release checklist. Nothing was uploaded during that dry run. The public
  GitHub release path is documented in the same file and automated by
  `.github/workflows/release.yml`.
- [x] **REL-04** Code signing. Deferred by decision: no certificate is
  available. SmartScreen and the SHA256 verification step are documented in
  `docs/RELEASE.md`; the shipped binary is unsigned.

There is no update-checker task. The application makes no network requests; see
ADR-0005.

## Quality and documentation (M7)

- [x] **QA-01** Parity matrix reviewed against the upstream app and
  `docs/TEST-MATRIX.md`. Depends on M3. Owner: agent. Evidence: the review added
  the window version label/title, the disabled Connect tooltip, and the
  Reconnect-enabled rule to APP-03 parity; the update-checker cases are removed
  by ADR-0005, the Windows 10 case is replaced by the Windows 11 gate, and the
  remaining visual/hardware items are in `docs/HARDWARE-TESTS.md`. The matrix
  now covers every upstream behavior that still applies.
- [x] **QA-02** Hardware test script finalized. Depends on M3. Owner: agent.
  Evidence: `docs/HARDWARE-TESTS.md` covers the A2DP gate, recovery/range,
  silent-session recovery, single instance, tray, interface, source/output/
  language, distribution, and the M2/M3/M4/M5/M7 checklists. Execution remains
  human-owned; no hardware item is marked passed.
- [ ] **QA-03** 8-hour soak, memory, handle, and duplicate-session checks.
  Depends on M7.
- [ ] **QA-04** Clean Windows 11 VM without .NET or a VC++ redistributable.
  Depends on M6.
- [x] **DOC-01** README, attribution, and migration notes. Owner: agent.
  Evidence: `README.md`, `docs/MIGRATION.md`, `NOTICE`, and `LICENSE`. The
  migration notes cover coexistence, settings/startup re-entry, the removed
  update checker, the system icon, Windows 11-only, and rollback.
- [x] **DOC-02** Architecture index and final ADR review. Owner: agent.
  Evidence: `docs/ARCHITECTURE.md` with the crate dependency direction, thread
  ownership, channels, error model, identity, UI/tray, release, and the
  ADR-0001..0009 index; ADR links were checked against the files on disk.

## Parallelization rules

- `CORE-*` and `WIN-*` may run in parallel after FND.
- Only one agent may edit `a2dp-windows/`.
- `APP-03` may start against a mock `Platform` trait before WIN-03 is complete.
- Hardware gates are serialized and human-owned. An agent must never mark a
  `needs-hw` task as done.
- CI and documentation tasks may run in parallel with everything.
