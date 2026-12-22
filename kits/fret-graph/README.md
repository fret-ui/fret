# fret-graph

Hostless node graph and animation state machine shell built directly over `fret-canvas`, `fret-core`, and `fret-base`.


Route `GraphInput::Key` while the canvas owns keyboard focus. Tab and Shift+Tab cycle visible
nodes. Arrow keys move the selected unlocked nodes by ten world units, or one with Shift.
Held arrows share a transaction that settles when the last arrow is released. Escape rolls back
an active gesture. Delete and Backspace propose removal of selected nodes and edges, including
the incident edges of removed nodes. F frames the selection or the whole graph when the
selection is empty, and Shift+F always frames the whole graph.

Press `[` or `]` to focus a port on the selected node. Enter starts a wire at that port, defaulting
to the first output or bidirectional port and then the first input. Tab and Shift+Tab cycle
compatible destinations. Enter commits and Escape cancels.

`SelectionTool::Knife` takes a primary-pointer stroke and proposes one `DisconnectEdges` edit.
Route `GraphInput::InsertReroute` from a canvas command at the pointer to insert at the nearest
point on the picked wire. A single eligible node dragged over a compatible wire previews a
splice. The move and splice settle in one `GraphEdit::Batch`. The transaction sink owns document
validation, new keys, and Undo. Once it accepts a topology edit, publish the result through
`GraphController::replace_snapshot`.

Marquee and lasso gestures query world geometry across the full auto-pan gesture. Captured
samples beyond the pane stay bounded by the world extent visited during the gesture.
Both the spatial query and lasso tests use that inclusive extent. Edge or corner contact
counts for intersection. A lasso must enclose the visited part of a card or group, including
when only a boundary is visible. Touching a visible wire chord selects it. A containment
marquee requires the entire item, while a crossing marquee accepts boundary contact.

`SnapConfig` enables world-grid snapping and screen-space alignment magnets. The display
can skip grid lines at low zoom. Drag and resize use the original interval. In-range guides
win over grid points, then size and group constraints take priority. Selected nodes share
one translation. Equal guide distances favor the lowest node ID. A single selected
expanded node or group exposes corner and edge grips. A node grip respects the parent group's
content bounds, and a group grip retains its member nodes inside those bounds. Move and resize
samples are cumulative from `Begin`. The read-only projections for guides, the knife stroke,
splice feedback, and resize grips feed `build_graph_scene` and are available to custom painters.

Use `build_graph_sandwich` for a standalone pane, or `record_graph_sandwich` to append the same
paint to a surface `DrawList`. The graph records its background, wires, and card silhouettes
before calling the host to paint retained widgets. Ports and editing feedback follow the widgets.
Cull card layout to `GraphWidgetLayer::card` and apply its opacity to the widget output. With the
default zoom tiers, widget opacity fades through `0.45x` to `0.35x`. Schematic frames below that
range keep silhouettes and wires while skipping the widget callback and label projection.

For GPU analytic wires, register a batchable, shader-clipped triangle strip by appending
`fret_canvas::CURVE_SDF_SHADER_WGSL` to `fret_render::QUAD_SHADER_PRELUDE`. Pass its material to
`GraphWirePaint::Analytic` along with the existing vertex-pulled stroke material for directed
arrowheads. Each cubic has a 48-byte payload. `build_graph_scene` retains the vertex-pulled stroke
path for callers already using it. Both paths query the headless `jellyflow` spatial index before
projecting visible geometry.

Use `GraphController::set_motion_profile` with `MotionProfile::for_preset` to choose Snappy,
Fluid, or Instant camera motion. A configured profile drives keyboard framing,
`frame_bounds_with_motion`, and cursor-anchored `zoom_at`. Call `coast_pan` with the release
velocity in logical pixels per second when the host tracks pan velocity. Advance motion with
`advance_viewport` while `is_viewport_moving` is true. Call `set_reduced_motion(true)` to settle
the active transition, make subsequent framing and zoom instant, and stop coasting.

`GraphRenderOptions` enables centered side-port fan-out, wire crossing gaps, and offscreen
direction indicators through `GraphController::set_render_options`. All three default to off.
Fan-out offsets tangent handles while keeping wire tips attached to their ports. Crossing gaps
cut the lower wire's paint in both rendering modes and preserve its full hit geometry.
Indicators cluster near the pane edge and can be limited to selected nodes. In all-node mode,
the renderer samples the spatial index near each edge and prioritizes selected cards within
each sector. The sample has a fixed work budget per edge, so a dense graph may omit distant
cards. The retained Jellyflow bridge uses the engine's interactive indicators instead.

`GraphMinimap::new` reuses content bounds across camera changes. Pan and zoom project the
viewport lens from the current camera, while edits invalidate the content bounds cache.
Read `GraphController::diagnostics` on demand for graph and selection counts, route and spatial
index sizes, invalidation revisions, and camera wake state.

`GraphController::solve_layout` sends immutable node bounds and edges to a `GraphLayoutSolver`.
`LayeredLayoutSolver` assigns topological ranks with deterministic key ordering. Apply returned
placements through the same document transaction path as other graph edits.

## Retained Jellyflow panes

Mount one `JellyflowFretBridge` per pane. Set `profile.bindings.tab_navigation` before
mounting. `Host` leaves Tab traversal to Fret, `CycleNodes` cycles inside the canvas, and
`ExitAtBoundary` returns traversal to Fret at either end. Retained children keep their own
keys. Call `end_edit_with_policy` with `Preserve` when another editor owns composition.

Pass the original Fret response to `handle_input`. Read all returned `CanvasEffects` events
in order, including `CanvasEvent::UndoConflict` even when replay also produced a receipt.
Use `set_host_reduce_motion` for application settings and `advance` after a system preference
change. Schedule `wake_demand` in the same monotonic clock domain as input.

After layout, `update_frame` runs mount, measurement and hit publication on dirty frames.
It reuses the completed plan at rest. Jellyflow 0.17 still creates owned plans on camera
changes. Project cards and the visible minimap group onto retained children with
`project_card_semantics` and `project_minimap_semantics`. Supply localized labels through
`with_a11y_formatter`. After the first frame, `focus_node` accepts `FocusOptions` including
a safe-area `ViewportAnchor`.
