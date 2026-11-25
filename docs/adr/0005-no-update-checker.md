# ADR-0005: No in-application update checker

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner

## Context

The upstream application polls the GitHub releases API, shows a banner, and can
notify the user about a newer version. The owner does not want to maintain an
automatic update channel and prefers manual releases for this Rust project.

## Decision

The application performs no network requests. It contains no update checker, no
release banner, no telemetry, and no analytics.

Releases are published manually. The README links to the repository's releases
page, and users update by downloading a new binary.

## Consequences

- `ureq`, the GitHub client, the update policy, the update scheduler, and the
  dismiss-per-version setting are removed from the port.
- The settings schema has no update-related fields.
- The application works fully offline.
- Any future network feature requires a new ADR and an explicit privacy review.
- The release workflow still builds and publishes artifacts; it does not feed an
  in-app updater.
