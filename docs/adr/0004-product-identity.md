# ADR-0004: Product identity and coexistence with upstream

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The upstream application installs no service and keeps its identity in a few
user-scoped locations. Reusing those locations would make the Rust application a
drop-in replacement and could corrupt the upstream settings. The owner chose a
new repository and a new installation path.

## Decision

Use a distinct identity so both applications can coexist:

| Item | Value |
| --- | --- |
| Product name | A2DP Receiver |
| Binary | `a2dp-receiver.exe` |
| Settings | `%LOCALAPPDATA%\A2DPReceiver\settings.json` |
| Single-instance mutex | `Local\A2DPReceiver` |
| Show event | `Local\A2DPReceiver.Show` |
| Startup registry value | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, `A2DPReceiver` |
| Logs | `%LOCALAPPDATA%\A2DPReceiver\logs\receiver.log` |

There is no automatic import of upstream settings in v1. If migration is added
later, it must be explicit, read-only, and must never modify the upstream
directory.

## Consequences

- A user can run both applications, although only one should own the phone
  connection at a time.
- The upstream settings schema is still the compatibility reference for field
  names and defaults.
- Renaming the product later requires a migration for the settings directory,
  startup value, and instance names.
