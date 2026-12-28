# ADR-0030: Live Virtualized Code Editor Surface and Viewport Projection

- **Status**: Accepted
- **Date**: 2026-12-26

## Context & Decision Drivers

Live files need shared editing history, independent views, and stable geometry across
composition, folding, soft wrapping and scrolling. A retained layout subtree for
every source line makes work and memory grow with the entire file. IME and
accessibility clients also need bounded access to text outside the visible rows.

## Decision Outcome

### Ownership and mounting

`fret-editor-core` owns `Rope`, transactions, history, search and syntax contracts.
Its only normal or build dependency is `unicode-segmentation`. `EditorStore`
serializes writes to each `DocumentKey`. Each `ViewKey` has its own selection,
composition and collapsed folds. `EditorView` in `fret-editor` coordinates the
view with shaping and painting. The document stays in the store when a provider
changes. This division follows [ADR-0002](./0002-capability-placement.md).

`@fret_ui/studio` exports `CodeEditorSurface`. It supplies one focusable, opaque,
left-to-right `render_slot` with multiline input semantics, a localized label,
`readonly` and the `editor_canvas` paint part. A host attaches its live view,
routes input and paints into the slot. A hit-transparent sibling paints the
keyboard focus outline after the host canvas. The declarative component supplies the
mount point. It creates no document or parser. `CodeEditorHeader`, `CodeEditorFindBar`
and `CodeEditorStatusBar` remain composable chrome. `CodeEditorLine` serves small
bounded examples, including the existing Studio story.

### Geometry and native services

`DisplayMap` maps source bytes through transformed paragraphs, wraps and block
extents to viewport rows. `PreparedViewportSnapshot` retains the result for
painting, hit testing, selection, overlays and native geometry. The view uses
`TextLayoutCache::shape_paragraph` and `ShapedParagraph` directly. The
`mounted_leaf` module handles rich text that already has mounted geometry.
Extension layers append through `EditorPaintContext` to the shared
[DrawList](./0021-shared-drawlist.md). Warm scroll and repaint paths reuse
storage. Idle views return `WakeDemand::Parked`.

`TextSurfaceHostBridge` connects the host to the `TextInputTarget` and
`TextA11ySource` contracts in `fret-core`. `fret-a11y` adds windowed text runs
in the same accessibility update as their parent. Protected targets withhold
public text before projection. See [ADR-0016](./0016-retained-text-editing.md)
and [ADR-0026](./0026-platform-adapter-layer-and-windows-tsf-ime.md).

### Language providers

`SyntaxProvider` defaults to resumable streaming lexers. A provider can instead
return an `IncrementalSyntaxSession` from `create_session`. The view passes both
rope snapshots and the `ChangeDesc` to the session before resuming syntax work.
Only a completed `SyntaxPassResult` publishes document spans and fold candidates.
User collapses remain independent. The session can answer bracket and enclosing
selection queries for the current snapshot. Pending or exhausted expansions leave
all selections intact. `schedule_syntax` replaces the active provider across edits.
Metric-affecting syntax adds bold emphasis before paragraph cache lookup. Paint-only
syntax never contributes to the shape key.

Hosts opt into `fret-editor-treesitter` explicitly. It shares validated language
configuration and keeps a parser and concrete syntax tree per session. Edits use
LF rows and UTF-8 byte columns. The parser reads borrowed rope leaves. Finite
passes retain the native parser and borrowed query iterators on a worker stack.
Each host grant limits input bytes, logical lines and operations. A single cursor
visits each query once. Bracket pairs are indexed before publication.
The companion's `lang-fret` feature links `tree-sitter-fret`, which owns the C
binding, generated parser and external scanner. The default editor, kernel,
host and WASM demos remain independent of both packages.

`crates/` and `kits/` retain `#![forbid(unsafe_code)]`. In addition to the audited
OS bindings in `platform/fret-platform-*`, `tools/check_boundaries.py` permits
only the generated C function declaration and a single-line `LanguageFn::from_raw`
conversion in `editors/tree-sitter-fret/bindings/rust/lib.rs`.

## Consequences & Trade-offs

- Syntax replacement preserves the document key, revision, history, selection,
  collapsed folds and scroll origin. Background work can wake a parked host.
- The optional backend retains a tree and requires a C compiler. A single native
  parser operation can exceed a requested slice before the next progress callback.
  The host stops waiting after 1 ms and keeps only one outstanding grant. Dropping
  the channel cancels an interrupted pass at the next checkpoint. Unlimited passes
  run inline. Publication orders captures during insertion and charges each sweep
  operation and output fold.
- The line lexer remains available on hosts with a smaller dependency budget.
  A line-only API cannot carry a complete incremental syntax tree.

## Considered Options

Per-line declarative layout works for small samples. Large editable files use one
virtualized surface so shaping, input and painting agree about the current rows.
Adding search and parsing to `fret-base` would couple unrelated controls to
editor-specific services.
