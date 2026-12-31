# `fret-dopesheet`

Hostless nonlinear timeline, dope sheet, F-Curve editor, and NLE adapter for Fret backed by
[`dopesheet`](https://crates.io/crates/dopesheet) (`0.6.0`) and `fret-canvas` (`Painter2D`).

- `#![forbid(unsafe_code)]`, hostless, `wasm32-unknown-unknown` compatible, zero ambient clocks.
- Renders `dopesheet::view::TimelineViewSnapshot` directly into Fret's shared `DrawList` ABI
  through `PaintOverlay` with zero steady-state frame heap allocations. Keep one renderer per
  pane so playback and scrubbing can reuse static geometry via `LayerRevisions`.
- Projects playhead readouts, track headers, transport state, and selected-key properties into
  `fret-data::DataStore` for declarative `.fret` studio toolbars and inspectors.
- The adapter enables `edit`, `nle`, `binary` and `std` directly. `serde`, `gltf`, `otio` and
  `parallel` are optional pass-through features.

## Frame and input order

Open a session with `DopesheetSession::from_doc` or `multi_view`. Opening and reloading discard
external preview leases. Constructors, reload and viewport changes return `Result`.

1. Set the full logical canvas size with `set_viewport_size` during layout. A smaller destination
   pane crops the drawing at its origin. It leaves the projection scale and split height intact.
   Validate saved layouts through `set_viewport` and constrain interactive splitter input with
   `Viewport2D::clamp_split_ratio` before calling `set_view_mode`.
2. Route surface input through `handle_tree_event` for live tree occupants. For native devices,
   use `UiTree::with_input_origin` with the routed seat and pass its keyboard state to
   `handle_tree_event_with_modifiers`. Apply the returned `CaptureEffect` to the originating Fret
   pointer and retain its device and controller capture token until release. Call `cancel` when
   the host loses capture. For pre-mapped layout points use `handle_event` or `handle_clipped_event` with the
   same origin and scissor as paint.
   A moved or transformed pane cancels capture. The default map binds F to frame all and Shift+F
   to frame the selection. Use `set_key_map` with `KeyMap::default()`, `blender()`, `maya()`, or `daw()`.
3. While `needs_tick()` is true, advance shared playback once per frame with `step_playback`. Its `PlaybackIntervals` report
   holds an advance and a subsequent seek inline. Append later input `playback_interval` values
   and explicit seek results in event order. Use `advance_playback` for a single interval.
4. Call `rebuild_all_panes` or `rebuild_pane` before borrowing any
   `pane_projection`. Each projection supplies the snapshot, interaction, document and viewport.
   Removing a captured pane returns `Ok(true)` to request release. The last pane must stay open.

## Projection and clocks

Use `update_snapshot_detailed` for incremental damage and `UpdatedLayers`. Static geometry is
keyed by `snapshot_id` and `static_content`. Resolve selected indices, summary coverage, hover
indices, dense graph keys and tangent handles against the same frame's `interaction`. A selection
or hover change can update these buffers independently of the static geometry.

Choose `DenseCurveOutput::Envelope` on the viewport or via `set_dense_curve_output` for dense
channels. Both renderers consume the merged `VisibleM4Span` rectangles directly. `Polyline`
keeps chronological M4 strokes. `Both` adds those strokes to the native envelopes.

Compare `playhead_seek_revision()` between host samples and discard the elapsed time across a
seek, even if the target equals the previous position. `last_seek_cause()` identifies the command.
Use `set_clock_binding` for independent, grouped or externally sampled panes. Call
`step_playback_into` once per frame with a reusable vector for all internally driven panes.
External panes take explicit samples and contribute no traversal to that vector.

Project skinless thumbs with `time_range_bar` and `value_range_bar`. Pass a track-local pixel
coordinate to `begin_time_range_drag` or `begin_value_range_drag`, then reuse the returned drag
for every update on that pane. The value axis increases toward the domain maximum. Reverse the
pixel coordinate for a bottom-up graph.

## Shared edits

Use `apply_edit` for the active pane or `apply_edit_for_pane` to name the initiating pane without
changing focus. On a merge, each pane follows the surviving key on the same track and retains
its other selections, zoom and scroll. A duplicate changes selection only in the initiating pane.
Use `set_retime_cage_enabled` to expose handles for retiming selected keys across tracks. Marker
drag and retime previews are visible in sibling panes until the gesture commits or cancels.

Input reports committed transactions as `DopesheetOutcome::committed`. Programmatic callers can
read the latest `CommitSummary` through `last_commit`. Use `apply_key_field_edit`,
`apply_clip_field_edit` and `apply_marker_field_edit` for inspector fields. Reuse a `CoalesceKey`
across updates in one continuous edit and call `break_history_coalescing` at the end of that edit.

For raw engine input, `handle_input` prepares a controlled outcome. Call `apply_input_outcome`
on the same pane to route it, or use `dispatch_input` for both steps. With `CommitPolicy::External`,
inspect `pending_transaction()` and decide before sending another edit. `accept_pending()` returns
the publication. Drain `take_pending_capture_release()` after accepting a deferred drag. On
rejection, forward the capture effect from `reject_pending()` and refresh the preview in every pane.
`dispatch_input_with_gate` and `execute_command_with_gate` decide synchronously for one event.

Choose `HistoryPolicy::External` to put timeline and engine edits on a single undo stack. Push
the inverse from each direct publication, including `apply_external_delta` for already approved
host edits. For immediate edits returning only a receipt, use `take_undo_record` or
`drain_undo_records` in FIFO order. `replay_undo` exchanges an inverse for its opposite.
`try_replay_undo` also returns the original record on failure so the stack can retain it.

Direct changes through `doc_mut` carry no replacement map. Call `reconcile_external_doc_edit`
afterwards to prune stale handles and reset disconnected history. Reload keeps pane IDs and
layouts while resetting selection, history and playback.

## Studio data

Rebuild the active pane before calling `try_publish` to seed the store for mounting or to refresh
it after input. Both `try_publish` and `flush` return whether values changed
and report rejected paths. A failed ownership check precedes all writes. A schema rejection can
follow successful writes to earlier fields. Correct the contract and retry. During playback,
`publish_numeric` leaves the text clock untouched until the next full publication. Use integer
`ticks_per_second`, `fps_num` and `fps_den` for conversions and `fps` for display.

```fret
struct SelectedKey {
    kind: String, tick: Int, effective_locked: Bool, scalar: Number?, payload_id: Int?,
    quaternion_x: Number?, quaternion_y: Number?, quaternion_z: Number?, quaternion_w: Number?,
    interpolation: String?, tangent_mode: String?,
}
extern readonly selected_key: SelectedKey? = "ds.selected_key"
```

A single selected key supplies `curve`, `discrete` or `quat` in `kind`. Unused fields are null.
Discrete payload IDs outside the signed 64-bit `Int` range produce an explicit error.

Track headers use logical pixels. Place a clipped header viewport below `ruler_height_px`
with height `sheet_height_px`. Inside it, position each visible row at `top_px - scroll_y_px`
with height `height_px`. The full filtered extent is `content_height_px`. Forward vertical
input to `scroll_tracks` and use `activate_header` or `track_id_for` against the publishing
pane. Set variable heights with `set_row_height_policy` and `set_track_row_height`, optionally
passing the canvas-local Y anchor to preserve a row under the pointer. Both rows and the selected
key expose `effective_locked`, including ancestor locks.
