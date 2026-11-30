# Architecture decision records

| ADR | Title | Status |
| --- | --- | --- |
| [0001](0001-rust-language.md) | Rust for the Windows implementation | accepted |
| [0002](0002-actor-worker.md) | Single worker thread owns WinRT state | accepted |
| [0003](0003-ui-and-tray.md) | egui window and Shell_NotifyIconW tray | accepted |
| [0004](0004-product-identity.md) | Product identity and coexistence with upstream | accepted |
| [0005](0005-no-update-checker.md) | No in-application update checker | accepted |
| [0006](0006-diagnostics-and-redaction.md) | Diagnostics, logging, and redaction | accepted |
| [0007](0007-windows-11-only.md) | Windows 11 only | accepted |
| [0008](0008-unsigned-releases.md) | Unsigned releases | accepted |
| [0009](0009-eframe-version.md) | Pin eframe/egui to 0.35 | accepted |
| [0010](0010-multiple-sources.md) | Multiple simultaneous A2DP sources | accepted |

Add a new record for any behavior that intentionally differs from the upstream
.NET implementation. Do not rewrite an accepted ADR; supersede it.
