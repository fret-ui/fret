# fret-editor

`EditorView` presents a rope-backed code document using standalone shaped paragraphs. The crate re-exports `fret-editor-core` for editing, syntax, folds and search. Hosts supply time, fonts and a render target.

## Code documents

Use `EditorView::from_text` for one editor. For split panes, open one document and two views in `EditorStore`, then attach each `ViewKey` with `EditorView::from_store` using the same `Rc<RefCell<EditorStore>>`. Release the store borrow before driving the views. Each pane synchronizes on `prepare_frame` and retains its own selection, scroll position and collapsed folds.

Call `prepare_frame` after changing input, scroll or configuration. The returned `PreparedViewportSnapshot` pins its paragraphs until the next preparation. Use `snapshot`, `paint_prepared`, `TextInputTarget` and `TextA11ySource` to query the same publication. A mounted host can use `mount_overlay` and `PaintOverlay`. Register an `EditorLayer`, `GutterColumn` or `OverviewContributor` to extend the six paint passes. The built-in completion menu supports keyboard and pointer selection. Disable `show_completion_menu` for a native popup. Hosts receive anchors from the completion, signature, hover and quick-fix snapshots.

### Coordinates and shaping

The structural index combines nested folds, validated spacers and a Fenwick tree of row extents. `TransformMap` maps absolute document bytes to paragraph-local UTF-8 bytes. `VisualAffinity` independently chooses the visual side at a soft break or bidi boundary.

| Source | Forward mapping | Reverse mapping |
| --- | --- | --- |
| Ordinary text | Translate byte offset | Exact inverse |
| Tab | Map endpoints to expanded spaces | Bias chooses the edge inside a tab |
| Inlay or ghost | Bias selects before or after the insertion | Collapse to its anchor |
| Fold or preedit | Bias selects the edge of replaced text | Bias selects the source edge. Native input also resolves positions inside the mark |

`EditorViewConfig` sets metrics and the measurement budget. `EditorTheme` only changes paint. Width changes reuse shaped glyphs. Soft wrapping is exact through 32 KiB of source per logical line. Larger lines use independent 4 KiB UTF-8 chunks, so bidi reordering and line breaking restart at each chunk. The viewport measures visible chunks immediately and refines queued estimates within `max_off_viewport_measurements_per_frame`. Read `pending_measurements` and `offscreen_measurements` on the snapshot to monitor convergence.

Install `EditorKeymap` on the host keymap and dispatch resolved actions with the caller's timestamp. Use `schedule_background_work` and `advance_background_work` to step through syntax and search on the host's budget. `wake_demand` reports idle, blink deadlines and pending work.

## Mounted rich documents

`mounted_leaf::MountedLeafGeometryBuilder` collects host text and inline objects. `mounted_leaf::MountedLeafGeometry` maps cross-block positions to visual lines. The host owns formatting, object identity, composition and history.

After layout, call `push_text` for each mounted text leaf and `push_inline` for each atomic object. Supply object bounds in the same logical tree coordinates as the text, a baseline measured from the box top, and the resolved writing direction. Append leaves in logical reading order. `push_text` returns `EditorError::InvalidGeometry` for masked, truncated, ellipsized, or partially revealed nodes. The core visitor returns `None` for these nodes before emitting any boundaries.

Call `build` for the initial snapshot. Advance `EditorLayoutRevision` on every edit, reflow, or placement change and use `replace` to install the new builder. For repeated builds, use `replace_reusing(&mut builder)` to recover the previous snapshot's buffers, then call `builder.clear(next_revision)` before appending the next generation. Oversized buffers shrink when the document contracts. Validate a deferred hit's revision before using its position. Display points carry their revision and are checked on conversion.

Text offsets are leaf-local UTF-8 byte indices at extended grapheme boundaries. Objects have two offsets, 0 and 1. Use `utf8_to_utf16` and `utf16_to_utf8` for native text services. At a soft wrap, upstream places the caret on the preceding line and downstream places it on the following line. Display columns count graphemes from the line start. The display offset counts caret stops across leaves, keeping adjacent leaf edges distinct.

Reuse a `Vec<Rect>` for `selection_rects` and `marked_rects`. Once it holds the requested fragments, geometry queries allocate zero bytes. Pass the active position to `ime_anchor_rect` for a single-line candidate anchor even during multiline composition.

## Authored selection binding

Bind a directed selection to a local component as a pair of positions in anchor, focus order.
Each position is a triple of unsigned values: stable leaf key, leaf-local offset, and affinity
(0 upstream, 1 downstream). Use an offset of 0 or 1 for an inline object and a UTF-8 byte
offset for text. A matching authored tuple type is `((u64, u64, u64), (u64, u64, u64))`.
Publish `EditorRange::to_ui_value()` after selection changes. Decode the returned event with
`EditorRange::from_ui_value()`, then call `range_to_display` on the current geometry to validate
both endpoints before applying the selection. Keep document data and IME composition in the host.

## Examples

Run the [rich document host](examples/rich_document.rs) to edit bold and italic leaves, select across a mention chip, compose and commit text, and restore the document through `EditHistory`.

```sh
cargo run --manifest-path kits/Cargo.toml -p fret-editor --example rich_document
```

## License

Dual-licensed under Apache-2.0 or MIT.
