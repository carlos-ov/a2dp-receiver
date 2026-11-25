# ADR-0008: Unsigned releases

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner

## Context

Code signing requires a certificate and a timestamping setup. The project owner
does not have a certificate. Unsigned Windows binaries trigger SmartScreen and
may trigger antivirus heuristics, especially for a small tray utility that
starts with Windows.

## Decision

Ship unsigned release binaries for now.

- Publish `a2dp-receiver.exe` and `SHA256SUMS.txt`.
- Document the SmartScreen warning and the hash verification step in the README
  and release notes.
- Do not use an installer or a background updater that could hide the warning.
- Revisit signing if distribution grows or if users report repeated blocks.

## Consequences

- Users see a "Windows protected your PC" prompt on first launch and must choose
  "More info" and "Run anyway".
- The project cannot claim a verified publisher.
- The SHA256 file is the integrity check; release notes must publish the same
  hash.
- Signing later does not change the application behavior, only distribution.
