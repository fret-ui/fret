# fret-editor

Headless caret, selection, hit-test, and IME geometry for host-owned rich documents.

## Overview

- **`EditorGeometryBuilder`** reads mounted plain and rich text through Fret's text layout cache. Append text nodes and inline boxes in document order using stable `EditorLeafKey` values.
- **`EditorGeometry`** maps directed ranges and individual positions between the document and visual lines. The host owns the document, formatting spans, object identities, composition, and undo history.

## Code documents

Use `EditorDocument` for rope-backed text. All search results and edit offsets use UTF-8 bytes. `SearchOptions::find_all_in_range` scans a half-open window. Navigation wraps once and matches complete grapheme clusters. Case-insensitive mode compares Unicode lowercase expansions without normalization. Build a single replacement from a `SearchMatch` or prepare all replacements with `SearchOptions::build_replace_all`. Pass the resulting `MultiCursorEdit` to `EditorDocument::apply_edit` for one undo step.

Fold ranges use zero-based inclusive endpoints. Only the header stays visible. Each `VirtualLineViewport` owns its folds and measured heights. Window indices refer to visible rows. Use `VisibleLineSlot::line_index` for the original document line. Use `update_folds_anchored` to edit the fold map and add the returned pixel delta to the current scroll position before projecting again. Surviving rows keep their measured heights. Prewarm the viewport for the largest expected window, line and overlay capacities.

Keep the old rope snapshot across edits. Pass the forward change descriptor to both `VirtualLineViewport::apply_change_desc` and `HighlightState::apply_change_desc`. Document commands return the inverse change set, so use `inverse.desc().invert()` for the forward descriptor. Initialize highlighting with `HighlightState::rebuild`, `FretTokenizer` and a palette such as `FretTokenizer::decoration`. Publish the resulting decoration layer after each update. Rebuild if the language, palette or document changes without a corresponding descriptor.

## Usage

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
