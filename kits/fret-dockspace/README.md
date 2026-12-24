# fret-dockspace

Embed dockspace tabs, splits, grids, edge drawers, and floating panes in a Fret surface. The kit adapts Fret text measurement, tab-strip chrome (`dockspace_chrome`), back-to-front pane painting, and synchronous pointer/gesture routing to `dockspace::Dockspace`.

Supply surface bounds, layout metrics, pointer events, and monotonic time from your host. Retain each committed `SolvedSurface` for hit-testing and accessibility while uncommitted candidate frames are dropped.

## Frame lifetime

Keep one `DockChromeState` per surface. It reuses solver buffers, tab measurements and released layout storage. A retained `SolvedSurface` stays immutable. Use it only with the workspace that produced it, and solve a fresh frame after a reset or document load. Each solved pane exposes the effective `sizing` and `overflowed` values used for that frame.

Use `solve_frame_animated` with a caller-supplied `dockspace::MotionFrame` for animated layouts. Read `SolvedSurface::motion_enabled` for chrome effects. Continue servicing dwell deadlines when motion is disabled.

## Pinned tabs

Use `WorkspaceManager::pin_tab`, `unpin_tab` or `set_tab_pinned` with the owning tabs node and a direct `TabKey`. Pinned members form a leading group and retain their pin state in schema v4 documents. Read `is_tab_pinned` or `tab_capabilities` for live state. Solved strip entries and popup rows expose `pinned`. The declarative projection exposes `is_tab_pinned` by row key.

Use `can_close_tab` and `request_interactive_close` for user actions. Pinning blocks interactive closes, including middle clicks, while explicit removal and application shutdown retain their own authority.

## Workspace geometry and header actions

Start with `LayoutConfig::docked()` for contiguous panes or `LayoutConfig::island()` for eight-point gutters. Set the configuration with `WorkspaceManager::set_layout_config` between gestures. A drawer's mode is independent of spacing. Use `EdgeDockSpec::with_mode` when creating it and `WorkspaceManager::set_edge_dock_mode` to change it under the current policy. A successful change emits `DockEvent::EdgeDockModeChanged`.

Register leading and trailing `HeaderActionSlot` slices with `DockChromeState::set_header_actions` for each tabs node. Paint the solved actions in `DockPainter::paint_tabs_chrome` using their surface rectangles. The solver mirrors logical order in RTL and reports omitted IDs in `hidden_actions`. A matching primary release returns the group and ID in `DockInputOutcome::header_action`. Remove a registration with two empty slices when retiring its group.

Hosts that close multiple native surfaces together can use `dockspace::SurfaceCloseBatch::begin`. Keep the batch until the last approval or veto and forward window effects only after the batch commits.
