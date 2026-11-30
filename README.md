# A2DP Receiver

[![Rust CI](https://github.com/carlos-ov/a2dp-receiver/actions/workflows/rust-ci.yml/badge.svg)](https://github.com/carlos-ov/a2dp-receiver/actions/workflows/rust-ci.yml)
[![Latest release](https://img.shields.io/github/v/release/carlos-ov/a2dp-receiver?include_prereleases)](https://github.com/carlos-ov/a2dp-receiver/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Turn a Windows 11 PC into a Bluetooth A2DP sink. Pair your phone, play music,
and Windows routes the audio to the default output device. A2DP Receiver is a
small tray utility that manages the connection for you.

This is a Rust reimplementation of
[Bluetooth Audio Receiver](https://github.com/vicromao/bluetooth-audio-receiver).
The original .NET project is the behavioral reference, not a runtime
dependency.

> **Status: 0.1.0 preview.** The application is feature-complete and builds as a
> single static executable, but the full hardware test matrix (long soak,
> Bluetooth toggling, sleep/resume, clean-VM check) is still pending. The window
> is a functional first pass; a UI refresh is planned.

## Download

1. Open the [latest release](https://github.com/carlos-ov/a2dp-receiver/releases/latest).
2. Download `a2dp-receiver-<version>-windows-x64.zip` and extract it.
3. Run `a2dp-receiver.exe`.

No installer, no services, and no administrator rights are required. The ZIP
contains the executable, `LICENSE`, `NOTICE`, `README.md`, and
`SHA256SUMS.txt`. Verify the download before running:

```powershell
Get-FileHash .\a2dp-receiver.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

The binary is unsigned, so Windows SmartScreen may show **Windows protected your
PC**. Check the hash, then choose **More info** > **Run anyway**. Never disable
SmartScreen globally.

## Features

- Tray utility: closing the window hides it; the tray menu reopens it.
- Single instance: launching again raises the running window.
- Remembers every source you connect and supports several phones at the same
  time; only the last used source reconnects automatically.
- Per-source **Connect**, **Reconnect**, and **Disconnect** in the window and
  the tray menu.
- Retry backoff of 1, 2, 5, 10, 20, and 30 seconds.
- Health watchdog that recovers from silent sessions.
- Tray notifications on connect and on the first loss of a connection.
- Optional **Start with Windows** (hidden to the tray with `--background`).
- Diagnostics ring buffer with a copyable, redacted report and a rotating log.
- Light and dark themes that follow Windows, including live switches.
- English, Brazilian Portuguese, and European Portuguese, with English
  fallback.
- No telemetry, no update checker, and no network access of any kind.

## Requirements

| | |
| --- | --- |
| OS | Windows 11 x64, build 22000 or later |
| Bluetooth | A paired A2DP source (phone, tablet, or player) |
| To build | Rust 1.100.0 (pinned) and Visual Studio Build Tools with the MSVC toolchain and a Windows SDK |

Windows 10, ARM64, and 32-bit Windows are not supported.

## Build from source

### 1. Install the prerequisites

1. Install [Rust](https://rustup.rs/) with `rustup`. The repository pins the
   toolchain in `rust-toolchain.toml`, so `rustup` selects the right version
   automatically.
2. Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/)
   and select the **Desktop development with C++** workload. That workload
   includes the MSVC compiler, the Windows SDK, `rc.exe`, and `dumpbin.exe`.
3. Open a new terminal so `cargo` and the MSVC tools are on `PATH`.

Check the setup:

```powershell
rustc --version        # 1.100.0
rustup target list --installed
```

`x86_64-pc-windows-msvc` must be listed. If it is missing:

```powershell
rustup target add x86_64-pc-windows-msvc
```

### 2. Clone and build

```powershell
git clone https://github.com/carlos-ov/a2dp-receiver.git
cd a2dp-receiver
cargo build --release --locked
```

The executable is written to `target\release\a2dp-receiver.exe`. Run it:

```powershell
.\target\release\a2dp-receiver.exe
```

During development, `cargo run` is enough. This build links the MSVC runtime
normally and is intended for local use. The release script below builds with a
static CRT, so the distributed executable does not require a Visual C++
redistributable.

### 3. Run the checks (optional, for contributors)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1
```

The gate runs `cargo fmt --check`, `cargo clippy -D warnings`, the full test
suite, a locked release build, and `cargo deny`. Install `cargo-deny` first if
needed:

```powershell
cargo install cargo-deny --locked
```

To produce a distributable artifact with a static CRT, embedded version
metadata and manifest, `SHA256SUMS.txt`, and a ZIP:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1
```

Artifacts are staged under `dist\`. The script requires a clean Git worktree.
See [docs/RELEASE.md](docs/RELEASE.md) for details and the release checklist.

## Usage

1. Pair your phone with Windows in **Settings > Bluetooth & devices**.
2. Start A2DP Receiver and select the phone in the **Sources** list.
3. Play audio on the phone. Windows outputs it through the default device.
4. Closing the window keeps the receiver running in the tray. Use the tray menu
   to reopen it, reconnect, toggle startup, or exit.

Settings and logs live in `%LOCALAPPDATA%\A2DPReceiver`:

| Path | Purpose |
| --- | --- |
| `settings.json` | Saved sources and preferences |
| `logs\receiver.log` | Current log (rotates at 2 MiB to `receiver.previous.log`) |

Start with Windows is stored in
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` as the value
`A2DPReceiver`. It is removed when you disable the option or uninstall.

## How it works

A2DP Receiver does not implement Bluetooth, A2DP, or any codec. It orchestrates
`Windows.Media.Audio.AudioPlaybackConnection`, the same WinRT API the Windows
Settings app uses. Windows owns the pairing, the codec, and the audio path; the
application only opens and monitors the connection.

- One worker thread owns every WinRT object and receives commands over a
  channel. The UI never blocks on Bluetooth.
- `OpenAsync` has no cancellation in WinRT, so it runs on a helper thread with a
  timeout and the session is abandoned if it stalls.
- A 10-second health watchdog reconnects a silently dropped session.
- No network calls: the application has no update checker, telemetry, or
  analytics.

This design is described in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and the
[ADRs](docs/adr).

## Scope and limitations

- Windows 11 x64 only.
- No microphone, HFP/HSP calls, codec selection, or bitrate control.
- No kernel driver and no audio capture; Windows provides both.
- No installer and no automatic updates. Releases are published manually.
- The binary is unsigned and uses the default Windows application icon.
- The current window is deliberately minimal; the visual interface will be
  improved in a future release.
- The hardware test matrix is not complete yet. See
  [docs/HARDWARE-TESTS.md](docs/HARDWARE-TESTS.md).

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| SmartScreen warning | Verify `SHA256SUMS.txt`, then **More info** > **Run anyway**. |
| Phone is not listed | Pair it in Windows Settings and reopen the source list. |
| Connected but no sound | Check the Windows default output device and the phone volume. |
| Connection drops | The retry backoff takes over; wait up to 30 seconds or press **Reconnect**. |
| The window will not open | The app may already be minimized to the tray. Launch it again to raise it. |
| Need support details | Use **Diagnostics > Copy diagnostics**. The report redacts device IDs and user-profile paths. |

Logs are in `%LOCALAPPDATA%\A2DPReceiver\logs\`. Do not paste full logs publicly
without checking them for personal information.

## Repository layout

```text
crates/
  a2dp-core/      Pure domain logic, no Windows dependencies.
  a2dp-windows/   The only crate with WinRT, Win32, and unsafe code.
  a2dp-app/       Composition root, worker actor, tray, and egui window.
docs/
  adr/            Architecture decision records.
  plan/TASKS.md   Task board and milestone history.
scripts/          Local check and release build scripts.
```

## Contributing

Issues and pull requests are welcome. Before opening a pull request:

1. Read [AGENTS.md](AGENTS.md) for the architecture and review rules.
2. Run `scripts/check.ps1`.
3. Keep behavior aligned with the upstream .NET application, or explain the
   intentional difference in an ADR.

Hardware tests are human-owned; see [docs/HARDWARE-TESTS.md](docs/HARDWARE-TESTS.md)
for the contract and the diagnostics to include in a bug report.

## Documentation

- [docs/RELEASE.md](docs/RELEASE.md): building, verifying, and publishing a release.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): crates, threads, events, ADR index.
- [docs/PARITY.md](docs/PARITY.md): feature parity with the upstream app.
- [docs/HARDWARE-TESTS.md](docs/HARDWARE-TESTS.md): manual hardware test matrix.
- [docs/MIGRATION.md](docs/MIGRATION.md): coexistence with the upstream app.
- [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md): dependency license inventory.
- [docs/plan/TASKS.md](docs/plan/TASKS.md): milestones and task history.

## License and attribution

MIT. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

This project is a derivative work of
[vicromao/bluetooth-audio-receiver](https://github.com/vicromao/bluetooth-audio-receiver)
(MIT, Copyright (c) 2026 Victor Romão). It is not affiliated with or endorsed by
the original author. "Bluetooth" is a trademark of Bluetooth SIG, Inc.; the word
is used descriptively and the Bluetooth logo is not used.
