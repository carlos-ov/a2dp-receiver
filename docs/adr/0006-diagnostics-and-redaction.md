# ADR-0006: Diagnostics, logging, and redaction

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The upstream application keeps a 500-entry diagnostics ring buffer, writes a
rotating log, and offers a copyable report. Device identifiers and paths can
appear in those records. The report is meant to be pasted into public issue
trackers.

## Decision

- Keep a 500-entry in-memory ring buffer for the diagnostics panel.
- Write `receiver.log` under `%LOCALAPPDATA%\A2DPReceiver\logs\`.
- Rotate at 2 MiB to `receiver.previous.log`.
- Use a bounded writer queue. Logging must never block the Bluetooth worker and
  must never recurse into itself.
- Redact full Bluetooth device IDs and user-specific paths in the copyable
  report. Keep a stable short prefix so two entries can still be correlated.
- Include the Windows build, application version, connection state, retry
  attempt, and recent state transitions in the report.
- Do not log secrets. There are no credentials in this application.

## Consequences

- The raw log may contain identifiers needed for local debugging; the copyable
  report does not.
- A redaction bug is a privacy bug. Tests must cover device IDs, file paths, and
  unknown fields.
- Diagnostics must remain useful when the Bluetooth worker is stuck; the UI
  reads a snapshot, not a live lock.
