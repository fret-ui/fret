# fret-graph

`JellyflowFretBridge` binds one Jellyflow 0.21 `CanvasEngine` and `GraphStore` to a
live Fret pane. Import engine types from `fret_graph::jellyflow`. The store owns the
document, validation and undo history. The engine owns camera, selection, gestures,
routing and hit testing. The host owns the clock, card components and their mount lifetime.

## Host-owned editing and history

Call `with_host_intents` at mount when the application owns the graph. It clears
local history and forwards gesture edits as borrowed `GraphIntent::Edit` batches.
Validate each batch and its document stamp in the host transaction. A rejected
intent needs no rollback. The bridge has not committed it. Publish accepted edits
with `apply_remote`, or use `replace_graph` for a complete validated snapshot.
`GraphIntent::Undo` and `GraphIntent::Redo` go to the same host transaction log.
Snapshot replacement cancels document-bound gestures and requires a new frame.
The default mount uses Jellyflow's local history for standalone canvases.

## Mount a retained canvas

1. Register `GRAPH_CANVAS_TAG` alongside `fret_base::CONTROL_TAGS` before compiling a
   Studio graph. Mount with change tracking. Bind `JellyflowFretBridge::mount` to the
   focusable, opaque `graph-canvas` render slot. Configure `CanvasProfile::shader_graph()`
   or another profile before mounting. Set `scene.compact_zoom` and `scene.overview_zoom`
   explicitly when using simplified cards.
2. Put a clipped, zero-padding stack over the pane in the Studio `canvas` slot. Give it
   the same origin and extent as the pane. Use `hit: .passthrough` on passive containers
   and `hit: .none` on decorative fills, headers and socket glyphs. Buttons, sliders and
   editors retain their normal hits. Use `with_custom_card_chrome(true)` when the
   components paint their own shells. To keep the minimap, marquee and connection preview
   above the cards, bind a final `render_slot(size: .fill, hit: .none)` in the stack with
   `set_feedback_slot`. Clear the binding when removing that slot.
3. Keep one `RetainedCards` per pane. After `begin_frame(bounds)`, reconcile
   `foreground_nodes` and `measure_only_nodes` by Jellyflow node ID in plan order.
   For each new or replaced component, call `CardSlot::new(tree, root)`, bind socket
   parts to their stable `PortId` with `bind_socket`, then `insert` the slot. Remove its
   binding on unmount. Reuse the same roots across camera changes. Keep the summary
   outside the `bind_detail` branch. Gate optional actions with `bind_adornment`.
4. Call `cards.sync_cards(tree, plan)` and run normal Fret layout. Card roots use
   absolute pane-local coordinates and the plan's screen size. Use
   `with_intrinsic_height()` for a content-sized height. Scale internal metrics with
   the plan's zoom. Set an initial estimate on the graph with
   `NodeSizing::fixed_width(w).with_fallback(size)` and position unmeasured sockets
   with `Port::with_fallback_ratio(ratio)`. Measured geometry replaces these estimates.
   Measure-only cards participate in layout without painting or picking.
5. Call `bridge.finish_frame_from_tree(tree, &cards)`. Fret's `UiTree::bounds` gives
   untransformed surface boxes. The bridge subtracts the card origin and divides by zoom
   so each wire lands at the socket center. Only resting full-detail cards write canonical
   geometry. Use `project_slot_semantics` when a sibling card is mounted, renamed or
   selected. A rejected pass returns `None`. Start a new pass before painting.

The [retained card tests](tests/jellyflow_bridge.rs) exercise this sequence with a real
`@fret(1)` component, including zoom, culling, pointer capture and cold versus warm frames.
`update_frame` is a synchronous alternative for hosts with a custom measurement pass.
`request_frame` invalidates that path after authored content changes.

## Input and scheduling

Route through Core/Base first. Pass the original event and response to `handle_input`,
including releases, cancellation and window blur. Only the pane takes canvas presses,
wheel zoom and canvas shortcuts. A captured drag can cross other controls. Choose
`TabNavigationPolicy::ExitAtBoundary` to let Tab leave the pane. Use `port_compatibility`
to color individual sockets during a wire drag. Deliver `CanvasEffects` events and
`apply_outcomes` in order, including undo conflicts. Forward mount deltas to `sync_mount`
and retire the bridge before discarding the pane.

Call `advance` with monotonic nanoseconds on wakes and preference changes. Schedule
`wake_demand()` after input, advancement and frame completion. Motion requests continuous
frames. A pending redraw requests an immediate one-shot. The independent settle timer
keeps its deadline until the generation changes. Stop requesting frames at `Parked`.

## Painting and Studio state

Use the bridge as a `PaintOverlay` or use `record_sandwich` to place a custom pass
between chrome and interaction feedback. `GraphPaint::default()` supplies adaptive dots.
Adjust `grid_minor`, `grid_major`, `dot_size` and `scale_factor` for high contrast and
physical resolution. `with_node_accent` colors frames and minimap thumbnails.
`with_edge_style` accepts `EdgeInk::gradient` or `EdgeInk::solid`. Jellyflow's default
open target arrow is suppressed for shader wires. Request it per edge with
`EdgeInk::with_target_marker(EdgeMarkerKind::Arrow)` or globally with
`GraphPaint::show_default_arrows`. Other authored markers are preserved.
Fork and organic trunks inherit the common source color and the narrowest branch
width. Use `EdgeInk::with_taper(start_px, end_px)` for variable widths. Each pane reuses
one `EdgeInkPlan` to retain junctions during deletion and paints in Jellyflow's draw order.
The scene's crossing policy selects hard gaps, feathered halos or raised bridges.

Seed a host path with `GraphProjection::default().to_value()` and pass it to Studio
`NodeGraph(projection: ...)`. Use `GraphBinding::bind` and `publish` after a completed
frame, before flushing Base. The binding skips unchanged revisions and updates the
canvas attributes and accessible description together. Rebind on mount reset.
`GraphProjection::read` also exposes the snapshot separately. Studio uses 64-bit display
keys. IDs created with `from_u64` round-trip, while UUID halves are folded for display.
Use Jellyflow IDs for edits. Supply `with_node_title` for accessible names and
`with_a11y_formatter` for localized labels and announcements.

## Allocation bounds

Reuse the bridge, slots and draw list. The retained layout test covers 100 warm frames
including port measurements and projection reads. Forcing 200 or 500 visible nodes and
up to 1,000 edges through Jellyflow 0.21.0's `begin_frame_into`, finishing, hit
publication, cached updates, and painting all allocate nothing on warmed scenes.
