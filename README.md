# A2DP Receiver

A Windows 11 tray utility that turns a PC into an A2DP sink. A paired phone
streams audio to Windows, and Windows plays it through the default output
device.

This is a Rust reimplementation of
[Bluetooth Audio Receiver](https://github.com/vicromao/bluetooth-audio-receiver).
The upstream .NET project is the behavioral reference, not a runtime dependency.

> **Status: M3/M5 in progress; M2 hardware sign-off pending.** The workspace, CI,
> licensing, and architecture records exist. The core domain, Windows platform
> layer, worker actor, and app host are implemented, and the egui window shows
> status, source selection, connect/reconnect, output, startup, and diagnostics.
> The diagnostics report is copyable and redacted. The tray shows the status and
> balloons, closing hides to the tray, and a second launch raises the window.
> Locale selection and the Windows theme palette remain; the M2 audio smoke test
> still needs a paired phone. Do not expect a finished product until those
> tasks and the hardware tests are complete.

## Scope

- Windows 11 x64 only (build 10.0.22000 or later).
- Orchestrates `Windows.Media.Audio.AudioPlaybackConnection`.
- Does not implement A2DP, SBC/AAC/aptX, audio capture, or a Bluetooth driver.
- Does not include microphones, HFP/HSP calls, codec selection, or bitrate
  control.
- No telemetry and no network access. Builds and updates are manual and local;
  this repository does not publish artifacts.
- Unsigned binaries. Windows SmartScreen may warn on first launch.

## Planned features

- System tray utility; closing the window hides it.
- Single instance; a second launch raises the running window.
- Remembers the selected source and reconnects when it appears.
- Start with Windows, optional background launch.
- Reconnect backoff of 1, 2, 5, 10, 20, and 30 seconds.
- Health watchdog and recovery from silent sessions.
- Tray notifications on connect and on the first loss of a connection.
- Diagnostics ring buffer, copyable report, and rotating log file.
- Light and dark themes following Windows.
- English, pt-BR, and pt-PT UI, with English fallback.

## Building

Requirements:

- Windows 11 x64.
- Rust 1.100.0 (pinned by `rust-toolchain.toml`).
- Visual Studio Build Tools with the MSVC toolchain and a Windows SDK.

```powershell
cargo build --release --locked
```

The binary is written to `target\release\a2dp-receiver.exe`. The release build
is currently a scaffold and does nothing useful.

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

## License and attribution

MIT. See [LICENSE](LICENSE) and [NOTICE](NOTICE). This project is a fork and
derivative work of
[vicromao/bluetooth-audio-receiver](https://github.com/vicromao/bluetooth-audio-receiver)
and is not affiliated with or endorsed by the original author.
