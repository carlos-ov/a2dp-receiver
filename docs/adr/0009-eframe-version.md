# ADR-0009: Pin eframe/egui to 0.35

- Status: accepted
- Date: 2026-11-25
- Deciders: project owner, implementation agent

## Context

The application uses eframe/egui for the window. The latest available line is
0.37.0, but both 0.36 and 0.37 resolve `read-fonts 0.41.0` through
`epaint -> skrifa 0.44 -> read-fonts` and `epaint -> harfrust 0.12`. With the
`std` feature enabled, `read-fonts 0.41.0` compiles its GSUB/layout closure
modules, which import `crate::Tag` and `super::GlyphId`; those names are not
exported at the crate root. The result is a build failure in the release
profile. The published 0.41.0 source has the same problem, and no 0.41.x patch
is available.

The 0.35 line resolves `read-fonts 0.39.2` (through skrifa 0.42.1 and harfrust
0.7.0), which compiles cleanly. The UI only uses stable egui APIs that exist in
0.35: `App::ui`, viewport builders, panels, combo boxes, scroll areas, rich
text, and collapsing headers.

## Decision

Pin `eframe` to `0.35` with `default-features = false` and the `glow` and
`default_fonts` features. Do not enable the wgpu backend.

## Consequences

- The release binary builds with the pinned toolchain and the local gate.
- The window code uses the `App::ui` API introduced before 0.35; it remains
  valid for the pinned line.
- The dependency must be revisited when egui publishes a release that uses a
  fixed `read-fonts` version. At that point, update eframe and re-run the gate.
- The font licenses (OFL-1.1 and Ubuntu-font-1.0) and the clipboard support
  licenses (BSL-1.0) are allowed in `deny.toml`; see `NOTICE`.
