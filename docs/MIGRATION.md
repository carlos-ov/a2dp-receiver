# Migrating from Bluetooth Audio Receiver

This application is a separate Rust implementation of
[Bluetooth Audio Receiver](https://github.com/vicromao/bluetooth-audio-receiver).
It uses its own identity so it can coexist with the upstream application, but
the two should not run at the same time: both try to open the same paired source.

## What carries over

- The A2DP orchestrator is the same Windows
  `Windows.Media.Audio.AudioPlaybackConnection` API.
- The source names, default output, reconnect delays, tray notifications, and
  diagnostics behavior are ported.
- English and Portuguese strings are ported from the upstream resources.

## What does not carry over

- **Settings are not imported.** The new app reads
  `%LOCALAPPDATA%\A2DPReceiver\settings.json`; the upstream file under
  `%LOCALAPPDATA%\BluetoothAudioReceiver` is ignored. Select the source again.
- **Start with Windows must be re-enabled.** The new registry value is
  `A2DPReceiver`, not `BluetoothAudioReceiver`.
- **The update checker and GitHub link are removed.** There is no in-app update
  flow, banner, or network access. Builds are local and manual.
- **The icon is the Windows default.** The upstream image asset is not copied.
- **Windows 11 only.** Upstream builds declared Windows 10 support; this port
  requires Windows 11 build 22000 or later.
- **No .NET or VC++ redistributable is required.** The release uses a static CRT.

## Recommended migration

1. Exit the upstream application from its tray menu.
2. Disable its Start with Windows option, or remove the
   `BluetoothAudioReceiver` value under
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
3. Install or run `a2dp-receiver.exe`, select the paired source, and connect.
4. Enable **Start with Windows** in the new app if desired.
5. Keep the upstream installation for rollback until the new app is validated;
   remove it later if it is no longer needed.

The two applications use different mutexes, so Windows will allow both to run.
Do not leave both connected to the same source; use one as the active receiver.

## Rollback

Run the upstream application again. Its settings and startup value were not
modified by this port. The new app's settings and logs remain under
`%LOCALAPPDATA%\A2DPReceiver`, and its optional startup value can be removed from
the tray or the registry.
