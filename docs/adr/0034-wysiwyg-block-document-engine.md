# ADR-0034: WYSIWYG Block-Document Kernel and Virtualized Rich Editor

- **Status**: Accepted
- **Date**: 2026-12-30

## Context & Decision Drivers

Structured rich-text and Notion-class block documents need hierarchical blocks,
tables, collapsible toggles, inline marks, atomic inline objects, embedded live
code blocks, and interactive host widgets while scaling to 10,000+ heterogeneous
blocks at desktop frame rates. Extending `fret-editor-core` with tree schemas or
inline marks would bloat the flat-text code editor, while flat integer token
offsets invalidate sibling identities across the entire document on every edit.
Rich editing also has to reuse Fret's single-track `TextInputTarget`,
`TextA11ySource`, `ShapedParagraph`, and `DrawList` seams without platform IME
forks or split-brain Undo stacks.

## Decision Outcome

### Two-crate ownership and dependency closure

- **`kits/fret-rich-doc`** owns the zero-UI, `#![forbid(unsafe_code)]`, WASM-safe
  block-document kernel: immutable `Arc<DocState>` snapshots, `DocumentSchema`,
  `InlineContent` (UTF-8 text with atomic `U+FFFC` sentinels, relative-offset
  `InlineObjects`, normalized `AttributedSpans`), 11 invertible atomic step
  families (13 named variants) returning `(Arc<DocState>, InversePatch, StepMap)`,
  target-side `RecoverToken` `Mapping`, a three-case `replace_selection` planner,
  and single-source `RichHistory` with `HistoryPolicy::Skip` commutation/barriers.
  Its mandatory Fret dependency is `fret-editor-core` (`Rope`, `ChangeSet`,
  `ChangeDesc`, `VisualAffinity`, `MapAssoc`), sharing `Rope` zero-copy with
  `CodeBlock`s and promoting oversized inline paragraphs above `16 KiB`. Optional
  features (`serde`, `markdown` via `pulldown-cmark` with `default-features = false`
  and explicit GFM flags, `stream`, and zero-dep allowlist `html`) stay off under
  `--no-default-features`.
- **`kits/fret-rich-editor`** owns the `#![forbid(unsafe_code)]`, hostless
  virtualized rich editor depending on `fret-rich-doc`, `fret-editor`, `fret-core`,
  and `fret-render`. Platform adapters (`platform/fret-platform-*`) and `fret-host`'s
  single-track IME protocol remain untouched.

### Versioned page index and three document orders

`Arc<DocState>` atomically owns the root `Arc<OrderPage>`, `blocks` map (carrying
monotonic `content_stamp` and zero parent pointers), `page_parents`
(`Page(PageId) | Owner(ParentId)`), and `block_loc` (`RichBlockId -> PageId`).
Forward traversal descends immutable `Arc<OrderPage>` edges using checked `u64`
summaries (`direct_children`, `total_blocks`, `visible_rows`, `subtree_height`,
`native_utf8_len`, `native_utf16_len`). Every non-empty `OrderPage` split, concat,
wrap, or unwrap updates all changed `PageParent` edges and retires obsolete pages
atomically within the candidate state. Three canonical orders stay strictly
separate:

1. **Structural Tree Order** (`structural_rank` via `total_blocks`, `sibling_index`
   via `direct_children`): strict total pre-order DFS over all nodes.
2. **Virtual Row Order** (`visible_rows`, driving `LineExtentIndex` + `RowHeightMemo`):
   `Table` contributes `0` rows, `TableRow` contributes `1` shared row sized to
   `max(cell_height)`, and collapsed `Toggle` subtrees contribute only their header
   row (`1`).
3. **Editable Leaf Order**: row-major traversal of editable text, code, cell, and
   atomic leaves driving `Tab`/`Shift+Tab` and linear `NativeTextProjection`.

### Transform invertibility, table safety, and single-Undo embedded code blocks

- Uniform checked depth checks enforce `depth(root) = 0`, `height(leaf) = 0`,
  `MoveSubtree` (`depth(new_parent) + 1 + height(block) <= max_depth`), and
  `WrapInContainer` (`depth(parent) + 2 + max(height(child)) <= max_depth`).
- Every `JoinBlock` unconditionally records `text_cut`, `child_cut`, `absorbed_id`,
  kinds/attrs, and boundary mark/object state. Redo stores materialized forward
  patches so exact `RichBlockId`s survive `Undo -> Redo`.
- A **Hard Table Wall** classifies every `Table` intersecting a selection
  independently: strictly enclosed tables may delete whole, while any partially
  intersected table preserves its rectangular grid and clears/clips covered cells
  individually (inserting inline replacement slices once at `start`'s clipped
  offset when `start` lies in a `TableCell`).
- Embedded `CodeBlock`s mount `fret_editor::EditorView` instances inside a bounded
  LRU pool (default `K = 16`), each owning a releasable `EditorStore` in
  `SettlementMode::HostSettled` with opt-in `EditorConfig::deferred_syntax` sharing
  a single per-frame `StepBudget`. Overflowing visible `CodeBlock`s render via
  read-only `ShapedParagraph` previews (`DeferredPromotion` when all `K` slots are
  hard-pinned). Two-phase settlement guarantees every `Proposed` reaches a terminal
  state; `RichDocument::undo()/redo()` updates mounted code views through a
  multi-edit merged CRLF/grapheme-safe `EditorStore::sync_host_authoritative`
  adapter.

### Geometry, IME, accessibility, and sandwich extensions

- `fret-rich-editor` shapes visible blocks directly with `TextLayoutCache::shape_paragraph`
  and `ShapedParagraph` (paired with an outer 2D `RichFlowNavigator` and sandwich
  `RichEditorLayer`s), avoiding `UiTree` per-paragraph allocation. Standalone
  `ParagraphMetricSpan` `DisplayMap` remapping and native `ParagraphPaintStyle::strikethrough`
  coordinate with Plan 101 Track B (`101-W3A`).
- Cross-block IME uses a `ProvisionalComposition` overlay that keeps `doc_rev`
  constant during active preedit, translates explicit `ReplaceRange` /
  `SetMarkedText` coordinates via a bidirectional `splice_map`, enforces Wayland's
  `3,999`-byte surrounding cap (forbidding `DeleteSurrounding` on truncated
  selections), and buffers concurrent streaming appends until composition ends.
- Windowed accessibility implements `TextA11ySource` over flat multi-line text
  runs backed by a bijective `A11yRunTokenTable` (reusing tokens strictly for
  continuously exposed unchanged runs and retiring/rotating on window exit or
  semantic change); structured block semantics layer via bounded companion
  `SemanticsNode`s per [ADR-0017](./0017-semantic-projection.md).
- `CustomHostBlock` widgets validate height backfill through versioned
  `(doc_id, view_id, block_id, mount_lease_id, block_content_stamp, width_q, layout_gen, request_seq)`
  receipts. Lossless intra-Fret clipboard uses versioned `application/x-fret-rich-doc+json`
  over `ClipboardOffer`, degrading to allowlist HTML and plain text.

## Consequences & Trade-offs

- **Gains**: `O(1)` immutable snapshots, `O(depth * log N)` forward virtual-row
  descent, mathematically invertible structural Undo with exact `RichBlockId`
  preservation, zero dual-Undo split-brain for embedded code blocks, and zero
  platform IME forks.
- **Costs**: Reverse queries (`visible_row_of`, `structural_rank`) carry a
  documented `O(depth * log^2 N)` persistent-map factor; bounded `0 B` allocation
  gates apply strictly to warmed fixed-window steady-state paths while full
  heterogeneous workloads report telemetry under Plan 97; `StreamRegion` defers
  final Markdown link-reference resolution to an authoritative `finish()` pass.

## Considered Options

- **Two companion crates (`fret-rich-doc` + `fret-rich-editor`) with versioned
  page index and direct `ShapedParagraph` (chosen)**: Keeps `fret-editor-core`
  unpolluted, avoids forcing 2D table cells into 1D `MountedLeafGeometry`, and
  isolates optional format parsers behind Cargo features.
- **Flat integer token-stream positions (`ProseMirror` model verbatim)**: Rejected
  because every intra-block keystroke shifts integer coordinates of all subsequent
  blocks, complicating stable virtual-row memos and mounted widget identities.
- **Independent Undo stacks per embedded `CodeBlock`**: Rejected because users
  cannot undo seamlessly across code-block creation/deletion and code edits.
- **Mutating `doc_rev` on first cross-block `SetMarkedText`**: Rejected because
  Windows IMM32 and Linux Wayland reject `doc_rev` changes mid-composition and
  cancellation would fail to restore the original cross-block selection losslessly.

## Benchmark Addendum

The [RichDoc10k measurements](../benchmarks.md#rich-block-document-stress-benchmarks-richdoc10k-plan-99-w4)
on Apple M4 Pro Metal cover 10,000 blocks, 9,400 virtual rows and 50 code blocks
with a 16-slot pool. Across 64 measured frames per paced scenario, resident
scrolling, full-document sweeps and typing with undo reached p99 times of
`2.4523 ms`, `3.5762 ms` and `3.4544 ms` at 120 Hz. Streaming reached `3.4627 ms`
at 60 Hz. All four met every deadline. Resident scrolling allocated `0 B` on
the CPU through paint extraction and uploaded `0 B` to the atlas. Cold startup
took `45.8943 ms`, including `21.9294 ms` of setup and `11.1018 ms` in GPU
preparation (warm Metal pipeline cache).

The browser demo shares the notebook and renders one `DrawList` through WebGPU
or Canvas2D. The `rich_editor_web` release WASM measured **1,596,711 B gzipped**
after `wasm-bindgen` and `wasm-opt -Oz` with Rust `1.101.0`, excluding JavaScript
and separately loaded fonts. The browser uses the built-in syntax providers.
The native benchmark injects Tree-sitter for Rust.
