# A2DP Receiver

A Windows 11 tray utility that turns a PC into an A2DP sink. A paired phone
streams audio to Windows, and Windows plays it through the default output
device.

This is a Rust reimplementation of
[Bluetooth Audio Receiver](https://github.com/vicromao/bluetooth-audio-receiver).
The upstream .NET project is the behavioral reference, not a runtime dependency.

> **Status: release engineering locally complete; hardware and hardening
> pending.** The application is feature-complete: core domain, Windows platform
> layer, worker actor, app host, egui window, tray, diagnostics copy, locale
> selection, and theme palette are implemented. Build metadata, the manifest, the
> version resource, the static-CRT release scripts, SHA256, the ZIP, and the
> clean-worktree dry run are done. The M2 audio smoke test, the M3/M4/M5 manual
> checks, and the M7 hardening remain. Do not call this a release until those
> gates are signed off.

## Scope

- Windows 11 x64 only (build 10.0.22000 or later).
- Orchestrates `Windows.Media.Audio.AudioPlaybackConnection`.
- Does not implement A2DP, SBC/AAC/aptX, audio capture, or a Bluetooth driver.
- Does not include microphones, HFP/HSP calls, codec selection, or bitrate
  control.
- No telemetry and no network access. Builds and updates are manual and local;
  this repository does not publish artifacts.
- Unsigned binaries. Windows SmartScreen may warn on first launch.

## Features

- System tray utility; closing the window hides it.
- Single instance; a second launch raises the running window.
- Remembers every source you connect and keeps simultaneous independent
  sessions; only the last used source reconnects automatically.
- Per-source rows and tray entries with Connect, Reconnect, and Disconnect.
- Start with Windows, optional background launch.
- Reconnect backoff of 1, 2, 5, 10, 20, and 30 seconds.
- Health watchdog and recovery from silent sessions.
- Tray notifications on connect and on the first loss of a connection.
- Diagnostics ring buffer, copyable redacted report, and rotating log file.
- Light and dark themes following Windows, including live switches.
- English, pt-BR, and pt-PT UI, with English fallback.
- No installer, no update checker, and no network access.

## Building

Requirements:

- Windows 11 x64.
- Rust 1.100.0 (pinned by `rust-toolchain.toml`).
- Visual Studio Build Tools with the MSVC toolchain and a Windows SDK.

For local development:

```powershell
cargo build --release --locked
```

The binary is written to `target\release\a2dp-receiver.exe`.

For a local release artifact with a static CRT, version metadata, SHA256, and a
ZIP:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1
```

Artifacts are staged under `dist/`. See [docs/RELEASE.md](docs/RELEASE.md) for
verification, SmartScreen, install/upgrade, uninstall, and distribution notes.
Nothing is uploaded or published.

## Repository layout

```text
crates/
  a2dp-core/      Pure domain logic. No Windows dependencies.
  a2dp-windows/   The only crate with WinRT, Win32, and unsafe code.
  a2dp-app/       Composition root, worker, tray, and egui UI.
docs/
  adr/            Architecture decision records.
  plan/TASKS.md   Task board for agents.
```

## Documentation

- [AGENTS.md](AGENTS.md): implementation contract, milestones, and agent rules.
- [docs/plan/TASKS.md](docs/plan/TASKS.md): task board.
- [docs/adr](docs/adr): architecture decisions.
- [docs/PARITY.md](docs/PARITY.md): parity checklist against the upstream app.
- [docs/HARDWARE-TESTS.md](docs/HARDWARE-TESTS.md): human-owned hardware tests.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): crate, thread, event, and ADR
  index.
- [docs/MIGRATION.md](docs/MIGRATION.md): coexistence and migration from the
  upstream application.
- [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md): dependency license inventory.
- [docs/RELEASE.md](docs/RELEASE.md): local release, verification, SmartScreen,
  install/upgrade, and distribution notes.

## License and attribution

MIT. See [LICENSE](LICENSE) and [NOTICE](NOTICE). This project is a fork and
derivative work of
[vicromao/bluetooth-audio-receiver](https://github.com/vicromao/bluetooth-audio-receiver)
and is not affiliated with or endorsed by the original author.
