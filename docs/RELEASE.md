# Release guide

A2DP Receiver ships as a single self-contained Windows executable, distributed
through GitHub Releases. There is no installer, no update checker, and the
application itself makes no network requests. Building and publishing are
separate maintainer actions.

## Scope

- Windows 11 x64 only (build 10.0.22000.0 or later).
- A single `a2dp-receiver.exe`, no installer, no services, no drivers.
- Unsigned binary. No code-signing certificate is available; SmartScreen is
  documented for users.
- The executable and tray use the default Windows application icon in v1.

## Prerequisites

- Windows 11 with the Bluetooth stack and a paired A2DP source.
- Rust toolchain pinned by `rust-toolchain.toml` (MSVC target).
- Visual Studio Build Tools with the MSVC and Windows SDK components, including
  `rc.exe` and `dumpbin.exe`.
- Git, for the version metadata and the clean-worktree check.

## Build

From the repository root, on a clean worktree:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1
```

The script:

1. Refuses a dirty worktree unless `-AllowDirty` is passed.
2. Uses `A2DP_VERSION` or the workspace version, and `A2DP_COMMIT` or
   `git rev-parse --short=12 HEAD`.
3. Builds `x86_64-pc-windows-msvc` with `-C target-feature=+crt-static`.
4. Verifies the `VERSIONINFO` fields, the embedded manifest, and that `dumpbin`
   reports no `VCRUNTIME`, `MSVCP`, or `ucrtbase` imports.
5. Stages the executable, `LICENSE`, `NOTICE`, `README.md`, and
   `SHA256SUMS.txt`, then creates a ZIP, under the ignored `dist/` directory.

A version override is allowed for a deliberate release:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Version 0.2.0
```

A Git Bash companion is available as `scripts/build-release.sh`. The PowerShell
script is authoritative for the version-resource, manifest, and static-CRT
checks; the shell script warns when `dumpbin` is not on `PATH`.

## Dry-run evidence

The local dry run at commit `baf490caa4ea` produced:

- `dist/a2dp-receiver-0.1.0-windows-x64/a2dp-receiver.exe`
- `dist/a2dp-receiver-0.1.0-windows-x64.zip`
- `a2dp-receiver.exe` SHA256:
  `b2c54e8e275fea2c99ac534964bcfb573470d4c4f24dc5072dfa848a105da002`
- ZIP SHA256:
  `0751ede7053e04650ee31807f517160f02dbf1d576775abe30deef77f19a127e`
- `FileDescription`/`ProductName`: `A2DP Receiver`
- `FileVersion`/`ProductVersion`: `0.1.0`
- `Comments`: `commit baf490caa4ea`
- Static CRT: no VC runtime DLL imports.

A real-device smoke run of that artifact connected to a paired iPhone:
`A2DP opened for ...; OpenAsync=Success.` followed by
`Windows changed the A2DP state to Opened.`, and the session remained open for
the 20-second observation window. The full 30-minute M2 audio gate and the M3
matrix are still human-owned.

Hashes change with any source or metadata change; always verify the hashes from
the current `dist/SHA256SUMS.txt`, not these historical values.

## Verify an artifact

```powershell
Get-FileHash .\dist\a2dp-receiver-0.1.0-windows-x64\a2dp-receiver.exe -Algorithm SHA256
Get-Content .\dist\a2dp-receiver-0.1.0-windows-x64\SHA256SUMS.txt
```

The hash must match. Optionally inspect the version resource:

```powershell
[System.Diagnostics.FileVersionInfo]::GetVersionInfo(
  '.\dist\a2dp-receiver-0.1.0-windows-x64\a2dp-receiver.exe')
```

## Publish a GitHub release

Two paths are supported. Use the local build when you want to verify the binary
on real hardware before publishing; use the workflow when you trust CI.

### Option A: upload a local build (recommended for the first release)

1. Complete the [release checklist](#release-checklist).
2. Push the `main` branch only:

   ```powershell
   git push -u origin main
   ```

   Do not use `--follow-tags` yet: pushing a `v*` tag starts the CI release
   workflow, which would publish a second release.

3. Open `https://github.com/carlos-ov/a2dp-receiver/releases/new`, create the
   tag `v0.1.0` on `main`, and copy the body from `docs/releases/v0.1.0.md`
   (or the matching version).
4. Upload `dist/a2dp-receiver-0.1.0-windows-x64.zip` and
   `dist/SHA256SUMS.txt`.
5. Mark the release as a **pre-release** until the hardware matrix in
   `docs/HARDWARE-TESTS.md` is signed off.
6. Align the local tag with the one created on GitHub:

   ```powershell
   git tag -d v0.1.0
   git fetch --tags
   ```

### Option B: publish from CI

`.github/workflows/release.yml` builds the artifact on `windows-latest` and
attaches the ZIP and `SHA256SUMS.txt` when a `v*` tag is pushed. It can also be
started manually with **Run workflow** and an explicit version. The workflow
runs `scripts/build-release.ps1`, so it applies the same manifest, version
resource, static-CRT, and hash checks as a local build.

```powershell
git tag -a v0.1.0 -m "A2DP Receiver 0.1.0"
git push origin main --follow-tags
```

Do not publish from an untrusted fork. The maintainer owns tags and releases.

## Install and upgrade

1. Close any running A2DP Receiver.
2. Replace `a2dp-receiver.exe` with the new artifact.
3. Start it. Use `--background` to start hidden to the tray.
4. Settings are preserved in `%LOCALAPPDATA%\A2DPReceiver\settings.json`; logs
   are in `%LOCALAPPDATA%\A2DPReceiver\logs\`.
5. There is no in-application updater. Upgrading is a manual download and
   replace.

Optional Start with Windows is stored under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `A2DPReceiver`.

## Uninstall

1. Exit from the tray menu.
2. Delete `a2dp-receiver.exe`.
3. Remove the `A2DPReceiver` startup value if it was enabled.
4. Optionally delete `%LOCALAPPDATA%\A2DPReceiver`.

## SmartScreen and unsigned binaries

The binary is not code-signed. Windows may show "Windows protected your PC".
Verify the SHA256 first, then choose **More info** and **Run anyway** if the
source is trusted. Do not disable SmartScreen globally.

## Distribution

- Publish the ZIP from GitHub Releases. Keep the `SHA256SUMS.txt` asset next to
  it so users can verify the download.
- Keep `LICENSE`, `NOTICE`, and `README.md` with the binary; the release script
  already stages them inside the ZIP.
- The project is MIT licensed and is a derivative work of
  [Bluetooth Audio Receiver](https://github.com/vicromao/bluetooth-audio-receiver).
  Keep the upstream attribution.
- "Bluetooth" is a trademark of Bluetooth SIG, Inc. The project uses the word
  descriptively and does not use the Bluetooth logo.
- The diagnostics panel offers a redacted report for support. Full device IDs
  and user-profile paths are hidden; the raw log remains local.

## Release checklist

- [ ] `scripts/check.ps1` passes.
- [ ] The worktree is clean and committed.
- [ ] `scripts/build-release.ps1` completes without validation errors.
- [ ] `SHA256SUMS.txt` matches the staged executable and ZIP.
- [ ] The executable launches, shows the tray, and the version/commit match.
- [ ] Release notes in `docs/releases/` describe user-visible changes.
- [ ] The M2/M3/M4/M5 hardware and manual checks in
      `docs/HARDWARE-TESTS.md` are signed off, or the release is marked as a
      pre-release.
- [ ] The release records the version, commit, Windows build, and hashes.
