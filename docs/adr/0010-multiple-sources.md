# ADR-0010: Multiple simultaneous A2DP sources

- Status: accepted
- Date: 2026-11-30
- Deciders: project owner

## Context

The upstream .NET application and the first Rust port manage exactly one saved
source. `BluetoothAudioController` owns one `AudioPlaybackConnection`, one
generation, one retry counter, and one state snapshot. Selecting another phone
replaces the previous target.

Windows itself is not limited to one source. `AudioPlaybackConnection` is
per-device, and Windows can keep several paired phones connected at the same
time. Real logs from this machine show `Carlos's iPhone` and `S20+ 5G`
enumerated together; when the S20+ appeared, the iPhone session closed and the
single-device worker immediately reconnected it. That is the interference the
user reported: the application was fighting the second phone instead of
managing both.

The requested behavior is:

- remember more than one source;
- keep independent simultaneous connections;
- show and control each source in the window and the tray;
- reconnect each source independently;
- connect only the last used source automatically; other saved sources wait for
  an explicit action.

This is an intentional divergence from the upstream single-target behavior, so
it needs a record before implementation.

## Decision

### Settings

`AppSettings` now stores:

- `SavedDevices`: an ordered list of `{ "Id", "Name" }` entries;
- `LastDeviceId`: the only source that reconnects automatically.

The legacy fields `TargetDeviceId` and `TargetDeviceName` are still read and
migrated into the list with the target as the last used source. Unknown fields
are ignored, as before. A missing `SavedDevices` array distinguishes a legacy
file from a new file whose list is intentionally empty. Invalid JSON still
falls back to defaults with a diagnostic.

### Worker

The worker owns a `Session` per source. Each session has its own:

- `ConnectionStateMachine` and `DeviceConnectionSnapshot`;
- generation, retry attempt, and next retry deadline;
- `AudioPlaybackConnection`, event channel, and connection generation;
- `open_in_flight` / `closed_during_open` guard;
- health policy, watchdog strikes, and endpoint-kick throttle.

The select loop watches the command channel, both watchers, every per-source
connection channel, and the next timer deadline. An event or a failure for one
source never disposes another source's connection. The upstream rules are
preserved per source: force on selection and reconnect, duplicate suppression
on retries, stale-event rejection by generation, closed-during-open treated as
a failure, 1/2/5/10/20/30 s backoff, two health strikes, and a 2 s kick
throttle.

`StartAsync` and `OpenAsync` each run on a helper thread with a 30 s bound. A
timed-out session is abandoned and closed by its helper; the worker continues
with the other sources. Opens are still serialized by the worker, so a stuck
source can delay another source's open by at most the bound, never forever.

### Application

- Selecting or connecting a source remembers it and makes it `LastDeviceId`.
- Only `LastDeviceId` is auto-connected at startup or when it appears.
- Disconnecting a source stops its retries and clears it as the automatic
  source, but keeps it in `SavedDevices`.
- The window lists the union of saved, detected, and active sources. Each row
  shows its own state and offers Connect, Reconnect, or Disconnect.
- The tray rebuilds its menu from the latest status each time it opens, with
  one checked entry per connected source. Choosing a connected source
  disconnects it; choosing a disconnected source connects it. The global
  Reconnect item still forces every active session.
- Each source has its own `NotificationPolicy`, so one outage produces one
  balloon and a second phone does not suppress or duplicate it.
- The aggregate snapshot prefers any connected source, then the highest retry
  attempt, then the last used source, and is used for the tray tooltip.

### WinRT lifetime

WinRT objects stay on the worker thread. The `StartAsync` and `OpenAsync`
helpers initialize their own MTA. A timed-out helper owns the close and the
worker never reuses the handle. Event tokens are removed when the session's
connection is dropped.

## Consequences

- This is a deliberate parity exception. `docs/PARITY.md` marks the
  single-target controller, tray header, and window source picker as `n/a` with
  this ADR.
- The settings schema is new. An older build ignores `SavedDevices` and
  `LastDeviceId`, falls back to defaults, and loses the saved list. The new
  build migrates the legacy fields forward.
- Two phones can now stream at once. Windows still mixes them into the default
  output; the application does not choose a codec or route per source.
- Hardware validation is required: simultaneous audio, interference between
  phones, no duplicate sessions, range loss on one source, and auto-connect of
  only the last used source. This remains a human-owned gate.
- The worker still serializes starts and opens. If hardware testing shows that
  a slow source unacceptably delays another, the next step is a fully
  asynchronous per-source start/open pipeline, not a longer timeout.
