# ADR-0007: Windows 11 only

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner

## Context

The upstream application supports Windows 10 version 2004 (10.0.19041.0) and
later. The `AudioPlaybackConnection` API itself is available from that build.
Supporting Windows 10 adds an operating-system matrix, older Bluetooth stacks,
and UI differences that this project does not need.

## Decision

Target Windows 11 x64 only, build 10.0.22000.0 or later.

- The application checks the build at startup and exits with a clear message on
  an older system.
- The manifest declares Windows 10/11 compatibility because Windows 11 uses the
  same compatibility GUID, but the runtime gate enforces Windows 11.
- CI builds and tests on Windows 11 runners only.

## Consequences

- Windows 10 users cannot run this application; they can keep using the upstream
  .NET version.
- The hardware test matrix covers Windows 11 only.
- The application may still use APIs introduced in Windows 10 2004, because every
  supported Windows 11 build includes them.
- Supporting Windows 10 later requires a new ADR, a runtime gate change, and a
  new hardware matrix.
