# Parity matrix

Status key: `pending`, `in progress`, `done`, `n/a` (intentionally different).

The upstream .NET implementation is the behavioral oracle. Each Rust task must
cite the upstream file or test it reproduces. Differences require an ADR.

| Area | Upstream behavior | Rust task | Status |
| --- | --- | --- | --- |
| Version parsing | Three numeric parts, prerelease rules, build metadata ignored | CORE-01 | done |
| Settings | JSON field names, defaults, invalid JSON fallback | CORE-02 | done |
| Settings persistence | Atomic replace, writer shutdown | CORE-02 | done |
| State machine | Connect, open, connected, disconnected, failed transitions | CORE-03 | done |
| Tones | State-to-tone mapping | CORE-03 | done |
| Reconnect | 1, 2, 5, 10, 20, 30 s backoff, 30 s cap | CORE-04 | done |
| Health policy | 2 consecutive strikes, reset on a healthy observation | CORE-05 | done |
| Health watchdog | 10 s interval, kick throttle 2 s | APP-01 | done |
| Worker actor | Per source: generation, retry, watchdog, kick, open timeout; shutdown | APP-01 | done |
| App host | Settings gate, last-used auto-connect, endpoint, startup, shutdown | APP-02 | done |
| Notifications | One balloon per source on connect, one on first loss | CORE-06 | done |
| Multiple sources | Simultaneous independent A2DP sessions | ADR-0010 | done (code) |
| Saved sources | Ordered list plus the last used source | ADR-0010 | done |
| Per-source UI/tray | One row and one tray entry per source | ADR-0010 | done |
| Diagnostics ring | 500 entries, timestamped, copyable report | CORE-07 | done |
| Redaction | Device IDs and user paths in the copyable report | APP-04 | done |
| Log file | 2 MiB rotation, bounded writer | CORE-07 | done |
| i18n | English, neutral `pt` shared by pt-BR/pt-PT, English fallback | CORE-08 | done |
| Device list | ID-keyed records, case-insensitive name sort | CORE-09 | done |
| Source enumeration | Paired A2DP sources via DeviceWatcher | WIN-02 | done |
| Connection lifecycle | Start/Open/Close, state events, stale-event guard | WIN-03 | done |
| Open timeout | Abandon a stuck `OpenAsync`, never reuse it | WIN-03, APP-01 | done |
| Default output | Resolve the default render endpoint name | WIN-04 | done |
| Startup | `HKCU\...\Run`, `--background` | WIN-05 | done |
| Theme | `AppsUseLightTheme`, default light, live switch | WIN-06 | done |
| UI locale | Windows user locale, pt-BR/pt-PT, English fallback | APP-06 | done |
| Single instance | Named mutex plus show event | WIN-07 | done |
| Power resume | Reconnect after resume | WIN-08 | done |
| Tray | Icon, menu, tooltip, 5 s balloons, 63-char tooltip | WIN-09, APP-05 | done |
| Close to tray | Window close hides; tray/second launch raises | APP-05 | done |
| Paths | `%LOCALAPPDATA%\A2DPReceiver` | WIN-10 | done |
| Minimum OS | Windows 11 build 22000 runtime gate plus manifest | WIN-11 | done |
| Window | Status, source, connect/reconnect, output, preferences, version | APP-03 | done |
| Diagnostics panel | Ring report, expander, copyable redacted report | APP-04 | done |
| Minimum window size | Upstream discrepancy: 560x420 vs 600x480 | APP-03 | done |
| Light/dark palette | Upstream tokens, WCAG AA pairs | APP-06 | done |
| Logging | Diagnostics plus rotating file | CORE-07 | done |
| Build metadata | Version, commit, manifest, VERSIONINFO | REL-01 | done |
| Release artifacts | Static CRT exe, SHA256, ZIP, no upload | REL-02 | done |
| Code signing | None; SmartScreen and hash verification documented | REL-04 | n/a (deferred) |
| Update checker | Upstream polls GitHub releases | n/a | removed by ADR-0005 |
| Telemetry | Upstream has none | n/a | none added |

## Intentional differences

- Windows 11 x64 only.
- No in-application update checker or network access.
- egui window instead of WPF; visual parity is not a requirement.
- New settings path, binary name, mutex, event, and startup value (ADR-0004).
- No automatic import of upstream settings in v1.
- State snapshots are returned and published through channels instead of a
  `Changed` event fired while holding a lock.
- The selected locale is injected through `UiStrings` and `StateMessages`; there
  is no global `CurrentUICulture` mutation. The upstream neutral `pt` resource is
  shared by pt-BR and pt-PT, and unsupported languages fall back to English.
- Update-checker strings are not ported; the catalogs contain only strings the
  application still uses. The tray tooltip uses the new product name.
- Device names are sorted with a Unicode case- and diacritic-insensitive key
  instead of full `CurrentCultureIgnoreCase` collation. The approximation folds
  Latin diacritics and common ligatures; the order matched .NET for the supported
  languages in the differential harness.
- Diagnostics events are bounded subscriptions. A slow subscriber drops entries
  instead of blocking the Bluetooth worker; the ring buffer keeps them.
- `OpenAsync` has a 30 s upper bound instead of waiting forever. A timed-out
  attempt is abandoned: the state handler is detached, the helper thread closes
  the connection when the call returns, and the handle is never reused.
- Theme changes use `RegNotifyChangeKeyValue` instead of
  `SystemEvents.UserPreferenceChanged`. There is no message window dependency,
  and the watcher thread is joined when it is dropped.
- Resume notifications use `PowerRegisterSuspendResumeNotification` with a
  callback instead of `SystemEvents.PowerModeChanged`.
- The tray uses a hidden Win32 window and `Shell_NotifyIconW`. Menu labels and
  all localized text are supplied by the app. The platform layer reports a
  failed icon creation after five retries; the app shows the window instead.
- Tray tooltips are truncated to 63 Unicode scalar values rather than 63 UTF-16
  code units; the result still fits the 128-unit Win32 buffer.
- The worker serializes every connection operation on one thread. The upstream
  duplicate-request guard is retained defensively, but the actor makes the
  original two-concurrent-request race unreachable.
- A source watcher creation failure is logged and the worker continues, instead
  of aborting startup. Without the list, the user can still reconnect a saved
  source.
- `OpenAsync` success is accepted even if the immediate `State` query is still
  `Closed`; the drain of `StateChanged` events still marks a session that closed
  during open as a failure, matching upstream. This avoids discarding a valid
  asynchronous open before its state event arrives.
- The host auto-connect runs once per process for the last used source. The worker
  keeps that source and handles later source re-adds, so device-list churn cannot
  reset the reconnect backoff. A manual Reconnect still restarts the attempt.
- The application manages multiple simultaneous sources (ADR-0010), which the
  upstream single-target controller does not. Settings store an ordered
  `SavedDevices` list plus `LastDeviceId`; the legacy `TargetDeviceId` and
  `TargetDeviceName` fields are migrated on load. Each source has its own
  connection, state machine, retry schedule, watchdog strikes, and notification
  policy. Only the last used source connects automatically; the others wait for
  an explicit action. The window shows one row per source with Connect,
  Reconnect, and Disconnect, and the tray rebuilds a per-source menu on each
  open. The aggregate snapshot prefers a connected source, then the highest
  retry attempt, then the last used source. `StartAsync` is bounded at 30 s for
  the same reason as `OpenAsync`.
- The window keeps every saved source visible when Windows has not enumerated it,
  connects a source as soon as the user picks it in the source list, and disables
  the primary connect action while a session is being opened or is already open.
  It also states which source connects automatically. This is a UI-only change:
  the host and worker keep the upstream auto-connect and retry rules per source.
- A non-success `OpenAsync` status logs the `ExtendedError` HRESULT when Windows
  provides one.
- The app host is synchronous and poll-based: the UI calls `poll` each frame for
  worker events. Settings mutations and the saved-source auto-connect remain
  serialized, but no WPF dispatcher is involved.
- A failure to start the diagnostic file sink is logged and the app continues
  with the in-memory report; the upstream constructor would fail startup.
- The window uses eframe/egui 0.35 instead of the newest line because
  `read-fonts 0.41.0`, pulled by eframe 0.36/0.37, fails to build with its `std`
  feature. See ADR-0009. The UI uses only stable APIs.
- The minimum window width/height is 600x480, the larger value from the upstream
  test matrix; the XAML value is 560x420.
- The locale comes from `GetUserDefaultLocaleName` (the user locale) rather than
  WPF `CurrentUICulture` (the UI language). They normally match; only English and
  Portuguese are supported, so the difference is limited. The user's locale tag
  is logged at startup.
- The palette token values match `Light.xaml` / `Dark.xaml`; the mapping onto
  egui widget visuals is an approximation because the two toolkits do not have
  identical widget roles. Contrast pairs are preserved.
- Closing the window hides it only when the tray exists. If the tray cannot be
  created, the window stays visible and closing exits, so the user is never left
  with an unreachable hidden process.

## Known unresolved items

- Upstream `MainWindow.xaml` sets a 560x420 minimum while
  `docs/TEST-MATRIX.md` says 600x480. Resolved in APP-03: the port uses the
  larger 600x480 minimum.
- No custom icon is shipped in v1; the executable and tray use the Windows
  default application icon. A branded icon is a future change.
