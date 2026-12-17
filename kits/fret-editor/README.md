# fret-editor

Headless caret, selection, hit-test, and IME geometry for host-owned rich documents.

## Overview

- **`EditorGeometryBuilder`** reads mounted plain and rich text through Fret's text layout cache. Append text nodes and inline boxes in document order using stable `EditorLeafKey` values.
- **`EditorGeometry`** maps directed ranges and individual positions between the document and visual lines. The host owns the document, formatting spans, object identities, composition, and undo history.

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
