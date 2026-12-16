# fret-game

Hostless game UI mechanics and HUD telemetry controllers for Fret (`wasm32-unknown-unknown` clean; `fret-canvas` strictly gated behind the optional `graph` feature).

## Connecting HUD recipes

For a `HoldAction` with controller-owned progress, call `HoldProgressMount::attach(&tree, &mounted, root)` after Base mounts the control. Use the component root, even when several holds share a surface. Call `binding.project(&mut tree)` after advancing Base and before painting each frame. This reads the same progress that drives confirmation and decay. A `false` result means the binding has retired. Attach again after replacing the component or switching back from controlled progress. Supplying `progress` or `ready` lets the recipe render directly without a binding.

For `PauseMenuShell` and `SeatModalHost`, pass raw gamepad input through `stack::modal_input` while the modal owns input. Start and East become a cancel for the originating seat. Resolve the resulting Core dismissal attempt to deliver `dismiss`, then clear the host's `open` flag. Set `dismiss_on_escape` to `false` to opt out of those resume shortcuts.
