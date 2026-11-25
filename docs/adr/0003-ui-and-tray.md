# ADR-0003: egui window and Shell_NotifyIconW tray

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The upstream application references both WPF and WinForms solely to obtain
`NotifyIcon`, `SystemIcons`, and `SystemEvents`. It ships roughly 22 KB of
hand-written XAML control templates. The owner does not require pixel-level
visual parity with the WPF window.

## Decision

- Draw the window with `eframe`/`egui`.
- Implement the tray directly with Win32 `Shell_NotifyIconW`, a popup menu, a
  tooltip, and balloon notifications.
- Do not use Tauri or WebView2: a native tray utility should not ship a browser
  runtime.
- Do not use Slint: its available licenses are GPL-3.0-only or a custom
  commercial/royalty-free license, which does not fit this MIT project without a
  separate agreement.
- Port the upstream light and dark palette tokens into an egui theme module and
  preserve the WCAG AA contrast pairs.

## Consequences

- The window will not look identical to the WPF application. It must remain
  clean, readable, keyboard-accessible, and usable over RDP without a GPU.
- Balloon notifications require the raw Win32 API; the `tray-icon` crate alone
  is not sufficient.
- UI code stays in safe Rust (`a2dp-app`); only the tray platform layer lives in
  `a2dp-windows`.
