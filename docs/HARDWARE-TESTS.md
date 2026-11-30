# Hardware tests

These tests are human-owned. Agents may prepare the build and the checklist, but
only the human can attach a phone, observe audio, and sign off. Never mark a
hardware item as passed without a dated note.

Upstream contract: `F:\dev\bluetooth-audio-receiver\docs\TEST-MATRIX.md`.

## Environment to record for every run

- Windows edition, version, and build (`winver`).
- PC model, Bluetooth adapter model, and driver version.
- Phone model, OS version, and whether it was paired before the test.
- Output device (speakers, headset, HDMI) and whether it is the default.
- Rust commit, build profile, and whether the binary was signed.
- Whether the window was visible or hidden to tray.
- Exact timings of retries and state changes.

## M2: WinRT smoke test

Preconditions: Windows 11, one paired A2DP source, default output device
available, no other application holding the source.

The console harness is `crates/a2dp-windows/examples/spike.rs`. From the
repository root:

```text
cargo run -p a2dp-windows --example spike -- 1800
```

1. The harness lists the paired sources; select the phone.
2. It creates, starts, and opens the connection.
3. Play audio from the phone for 30 minutes without interruption.
4. The harness prints `StateChanged` events with elapsed timestamps.
5. It closes the connection after 1800 seconds and the phone reports
   disconnected.
6. Repeat with the window hidden and with the default output changed once the
   app shell exists (M5).

Pass criteria: audio is audible for 30 minutes, no duplicate connection object,
clean close, no panic, and the console shows the expected state sequence. Attach
the console excerpt to the signed hardware note.

## M3: Worker and reconnect matrix

| Test | Action | Pass criteria |
| --- | --- | --- |
| Connect | Select source, connect | Connected state and audio |
| Manual disconnect | Disconnect from the app | Clean closed state, no retry storm |
| Phone disconnect | Toggle Bluetooth off on the phone | Loss detected, backoff 1/2/5/10/20/30 s |
| Phone return | Toggle Bluetooth on | Reconnects automatically |
| Ten toggles | Ten off/on cycles | No duplicate sessions, no orphaned handles |
| Range | Walk to 1, 3, 5, 8 m | Loss and recovery match the backoff |
| Phone restart | Restart the phone | Reconnects when the source returns |
| PC restart | Restart Windows | App starts if enabled and reconnects |
| Sleep/resume | Sleep 5 minutes, resume | Reconnect attempt within 10 s |
| Stuck open | Simulate or observe a stuck open | Worker survives, session abandoned |
| Second launch | Start the app twice | Existing window is raised, no second instance |

## M3b: Multiple simultaneous sources (ADR-0010)

Preconditions: two paired phones with A2DP, both reachable, one default output,
and the application started with at least one source saved.

| Test | Action | Pass criteria |
| --- | --- | --- |
| Save two sources | Connect phone A, then phone B from the app | Both appear as saved rows and in the tray menu |
| Simultaneous audio | Play audio from A, then start B | Both sessions report Connected; Windows mixes both into the default output |
| Independent state | Stop audio or disconnect A | A recovers or disconnects; B stays Connected and audible |
| Last used only | Restart the app | Only the last used source connects automatically; the other waits |
| Manual second | Connect the other source from its row or tray entry | It connects without disturbing the automatic source |
| Range loss | Walk away with A until it drops | Only A retries with 1/2/5/10/20/30 s; B is unaffected |
| Phone return | Bring A back | A reconnects; no duplicate session for B |
| Ten toggles | Toggle Bluetooth on one phone ten times | No duplicate sessions, no orphaned handles, other source stable |
| Interference | Alternate which phone starts first; restart each phone | No mutual disconnects or reconnect loops |
| Disconnect one | Disconnect B from the app | B stops retrying but stays saved; A stays connected |
| Tray actions | Use the tray entry for each source | The chosen source connects or disconnects; the other is untouched |
| Per-source balloons | Force one outage at a time | One balloon per affected source, not per retry and not duplicated |
| Reconnect all | Use the global Reconnect item | Every active session restarts once |

Record both phone models, which one was last used, and the exact state sequence
for each source. A pass requires simultaneous audio and no cross-source
disconnect.

## M4: Platform services

- Startup value appears, survives reboot, and is removed on toggle off.
- Second launch raises the hidden window through the show event.
- Theme switches while the window is open; default is light.
- Default output refresh reflects a device change.
- Log rotates at 2 MiB; the previous file is preserved.
- Settings survive restart and invalid JSON falls back to defaults.

## M5: UI and tray

- Tray menu: open, reconnect, startup toggle, exit, plus one entry per source.
- A source entry connects or disconnects only that source; the header lists the
  visible sources.
- One balloon per outage, not one per retry.
- Tooltip follows state and is at most 63 characters.
- Closing the window hides it; exit from the tray terminates cleanly.
- A second launch raises the hidden window; `--background` starts hidden.
- With the tray unavailable, closing the window exits instead of hiding.
- Window minimum size is usable at 100%, 150%, and 200% DPI.
- The saved source stays visible before Windows enumerates it; picking a source
  starts the connection immediately.
- The primary connect action is disabled while connecting or connected;
  Reconnect remains the deliberate recovery action.
- Over RDP without a GPU, the window remains responsive.
- English, pt-BR, and pt-PT render; an unsupported locale falls back to English.

## M7: Soak and release candidate

- 8 hours hidden to tray with no handle growth, no duplicate sessions, and idle
  CPU below the target.
- Memory stays below the target in `AGENTS.md`.
- Clean Windows 11 VM without .NET and without a VC++ redistributable.
- Unsigned binary shows the documented SmartScreen warning.
- No network traffic from the application.

## Failure capture

Attach the log excerpt, diagnostics report, Windows build, adapter and driver
versions, phone model, and exact retry timings. If the window was hidden, say so.
