# ADR-0001: Rust for the Windows implementation

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The upstream application is a .NET/WPF tray utility that orchestrates
`Windows.Media.Audio.AudioPlaybackConnection`. It does not implement A2DP,
codecs, or audio routing; Windows owns the Bluetooth stack and the audio path.

The owner wants a smaller, more predictable application layer without the
`async void`, lock-heavy controller, and mixed WPF/WinForms stack of the
original. Two candidate languages were considered: C and Rust.

## Decision

Implement the new application in Rust, targeting
`x86_64-pc-windows-msvc`, using the `windows` crate for WinRT and Win32.

C was rejected for the platform layer:

- There is no official WinRT projection for C. A C implementation would need
  hand-written COM vtables or a C++/WinRT shim, adding a second language and
  more unsafe surface than the .NET code it replaces.
- Rust has a maintained WinRT projection generated from Microsoft metadata.
- The compile-time ownership and thread-safety checks address the exact class
  of bugs that makes the current controller hard to maintain.

## Consequences

- The toolchain is pinned in `rust-toolchain.toml`.
- `a2dp-core` is platform-independent and tested on Linux CI.
- `a2dp-windows` is the only crate allowed to contain `unsafe`.
- The WinRT API still requires Windows 11 x64 and COM initialization.
- Porting Rust does not fix Bluetooth driver, radio, or firmware defects. Those
  remain Windows and hardware concerns.
