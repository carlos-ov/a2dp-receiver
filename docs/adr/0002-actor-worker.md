# ADR-0002: Single worker thread owns WinRT state

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The upstream `BluetoothAudioController` is a 762-line class that combines
`lock`, `SemaphoreSlim`, `Interlocked`, `Volatile`, generation counters, retry
cancellation tokens, and a dispose timeout. WinRT events arrive on arbitrary
threads, and `OpenAsync` cannot be cancelled. A stuck open can retain a lock
indefinitely.

## Decision

One dedicated worker thread owns every WinRT object, the selected device, the
generation counter, the retry attempt, and the watchdog deadlines. The UI, tray,
and platform callbacks communicate with the worker through commands and events
on channels.

- `crossbeam-channel::select!` drives the loop with deadlines for the next retry
  and the 10-second health tick.
- No `Mutex` is held around COM objects or WinRT calls.
- `OpenAsync` runs on a short-lived helper thread with a cloned agile connection
  handle. The worker waits with `recv_timeout`. On timeout the session is marked
  abandoned and never reused; the worker continues.
- Every thread that touches WinRT initializes a multithreaded apartment.
  `RPC_E_CHANGED_MODE` is handled explicitly and logged.
- Event handler tokens are revoked before the connection is dropped.
- Shutdown stops watchers, revokes handlers, closes the connection, joins the
  worker with a timeout, and exits best-effort.

## Consequences

- The generation, force, duplicate-request, stale-event, open-in-flight, and
  closed-during-open rules from the upstream controller remain requirements.
- Actor behavior is tested against a mock `Platform` trait. Real WinRT behavior
  is validated by human hardware tests.
- No blocking call may be added to the UI thread or to the worker without a
  timeout.
