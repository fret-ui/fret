# ADR-0030: Live Virtualized Code Editor Surface and Viewport Projection

- **Status**: Accepted
- **Date**: 2026-12-26

## Context & Decision Drivers

- `kits/fret-editor` (Plans 85, 89, and 90) provides a zero-dependency, `#![forbid(unsafe_code)]`, WASM-safe headless editing kernel (`Rope`, multi-cursor `SelectionSet`, immutable `ChangeDesc`/`ChangeSet`, `RangeSet<Decoration>`, dual-stack `UndoHistory`, chunked Fenwick `VirtualLineViewport`, `FoldState`, `SearchSession`, streaming `SyntaxHighlighter`, and bracket/pair/indent commands).
- `@fret_ui/studio`'s `CodeEditor*` compound primitives (Plan 90) provide declarative chrome (`CodeEditorHeader`, `CodeEditorFindBar`, `CodeEditorStatusBar`), while rendering lines as per-row Taffy Flexbox subtrees (`CodeEditorLine`) works only for bounded snippets and cannot scale to 100k-line live files, cross-line drag/column selection, soft-wrap coordinate hit-testing, multi-caret rendering, or interactive minimaps.
- Flattening a 100k-line `Rope` into a contiguous `String` for OS IME (`TSF`/`NSTextInputClient`) or AccessKit violates bounded-memory guarantees and causes input latency spikes.
- Under [ADR-0002](./0002-capability-placement.md), [ADR-0016](./0016-retained-text-editing.md), and [ADR-0021](./0021-shared-drawlist.md), domain-heavy surfaces connect through Fret's host extension seam and emit into the single shared `DrawList` ABI without adding editor-specific syntax to `@fret(1)` or non-interactive helpers to `crates/fret-base`.

## Decision Outcome

1. **Single Retained `EditorViewportSurface` Host Extension Seam**:
   - Live code editing runs through one retained custom-paint and custom-input surface adapter backed by `kits/fret-editor`, analogous to `fret-canvas`, `fret-timeline`, and `fret-graph`.
   - Declarative `@fret_ui/studio` primitives own surrounding skinnable chrome (`CodeEditorHeader`, `CodeEditorFindBar`, interactive `CodeEditorStatusBar`, and anchored overlay shells); `EditorViewportSurface` owns the gutter, fold column, shaped code viewport, inline widgets, multi-caret/selection/search/diagnostic layers, and interactive minimap/overview ruler.
   - Gutter line numbers, fold chevrons, indent guides, active-line highlights, selections, carets, and Plan 85 wavy/dotted/dashed underlines consume the **same Parley shaped line-box metrics** (baseline, ascent, descent, soft-wrap breaks) so alignment remains exact across `1×`/`1.5×`/`2×` text scale, wrapped lines, and inline widgets.
   - Steady-state vertical/horizontal scroll, cursor motion, and caret blinking maintain `0 B` heap allocations using a bounded shaped-line LRU cache invalidated incrementally by `ChangeDesc` and dirty syntax ranges, horizontal slicing for ultra-long lines, and `WakeDemand::Parked` when idle or unfocused.

2. **Pluggable `LanguageGrammar` Seam with Zero-Dependency Default**:
   - `kits/fret-editor` exposes a `LanguageGrammar` / `SyntaxProvider` trait while keeping its zero-dependency `@fret(1)` streaming lexer as the default WASM-safe implementation.
   - Tree-sitter incremental AST highlighting, structural folding, and syntax-aware selection expansion live in an optional companion adapter (`kits/fret-editor-treesitter`) outside the core zero-dependency crate graph.

3. **Cursor-Anchored Native Overlays & Windowed IME / Accessibility Projection**:
   - `EditorViewportSurface` projects live anchor rectangles (caret rect, hovered token rect) to Fret's native `Layer`/`Portal` system for Completion, Hover, Signature Help, and Quick Fix overlays without stealing text focus or cancelling active IME compositions.
   - OS IME (`Windows TSF`, macOS `NSTextInputClient`) and `fret-a11y` (AccessKit `TextRun`) consume a **windowed viewport + active-selection neighborhood projection** bounded in byte length, keeping memory and latency independent of total `Rope` size.

4. **Strict Separation from `crates/fret-base`**:
   - Pure text search, syntax analysis, folding, and rope editing remain in `kits/fret-editor` and the editor surface adapter; `crates/fret-base` remains dedicated exclusively to interactive headless UI controls.

## Consequences & Trade-offs

- **Gains**: Scales smoothly to `100,000+`-line documents at 120 Hz; unifies gutter, soft-wrap hit-testing, multi-cursor selection, decorations, and minimap on one source of geometry truth; keeps `crates/` lean, WASM bundle sizes bounded, and Playground/Studio dogfooding on the same production editor stack.
- **Costs**: Introduces a dedicated host surface adapter and shaped-line LRU cache requiring dedicated GPU/CPU parity, IME, and AccessKit regression tests; Tree-sitter grammar packs add optional build complexity in a separate companion crate.

## Considered Options

- **Single `EditorViewportSurface` via Host Extension Seam (Chosen)**: Selected because it matches Zed/CodeMirror 6 geometry unification, preserves `0 B` steady-state allocations and single-`DrawList` portability, and respects ADR-0002 crate layering.
- **Per-Line Declarative `@fret(1)` `CodeEditorLine` Trees**: Rejected for live editing because Taffy layout, retained node counts, cross-line hit-testing, and multi-caret overlays cannot scale or align cleanly on 100k-line soft-wrapped documents; retained only for small read-only/declarative inspector snippets.
- **Adding String/Regex Search Controllers to `crates/fret-base`**: Rejected because non-interactive computation helpers bloat `CONTROL_TAGS` and the canonical controller wire ABI (ADR-0029) instead of living in `kits/fret-editor`.
