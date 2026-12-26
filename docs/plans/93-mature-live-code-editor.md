# Plan 93 — Mature Live Code Editor (`EditorViewportSurface`, Multi-Language Grammars & IDE Loop)

**Status:** Planned (Scheduled under Route A after [Plan 91](./91-arena-ir-compiler-and-pre-v1-dsl-upgrade.md) and Plan 92)  
**Specs:** [ADR-0030](../adr/0030-live-code-editor-surface-and-viewport-projection.md), [ADR-0002](../adr/0002-capability-placement.md), [ADR-0016](../adr/0016-retained-text-editing.md), [ADR-0021](../adr/0021-shared-drawlist.md), [Core Contracts](../contracts.md), [Studio Visual Checklist](../studio-visual-checklist.md)

## Goal

Promote Fret's code editor from a headless editing library (`kits/fret-editor`, Plans 85/89/90) plus static per-row `.fret` chrome (`@fret_ui/studio` `CodeEditor*`) into a truly mature, 120 Hz, Zed / CodeMirror 6-grade **live interactive code editor** built on a single retained `EditorViewportSurface` host extension seam — complete with unified Parley-metric gutter/fold alignment, multi-cursor soft-wrap editing, Tree-sitter multi-language grammars, linear-time regex search, GPU interactive minimap, LSP-ready overlays, clickable status bar commands, windowed IME/AccessKit projection, and live dogfooding in Fret Playground and Studio Gallery.

## Non-Negotiable Architecture Invariants

- `#![forbid(unsafe_code)]`, single `DrawList` ABI (`QuadInstance == 64 B`, `QuadPaint == 40 B`, `DrawCmd <= 64 B`), and hostless `kits/fret-editor` core with zero external runtime dependencies.
- `0 B` steady-state heap allocations during 100k-line vertical/horizontal scroll, cursor motion, and caret blink; `WakeDemand::Parked` whenever idle or unfocused (`OneShotDeadline` only for active caret blink).
- Exact single source of truth between Parley shaped line-box metrics and gutter line numbers, fold chevrons, selections, carets, inline widgets, and hit-testing across `1×`/`1.5×`/`2×` text scale and RTL/BiDi.
- Never flatten a full `Rope` into a contiguous `String` for shaping, rendering, OS IME, or AccessKit projection.

## Execution Waves

### Wave 1 — Unified Live `EditorViewportSurface` (Host Extension Seam)
- Connect `kits/fret-editor` (`Rope`, `SelectionSet`, `ChangeDesc`, `RangeSet<Decoration>`, `UndoHistory`, `VirtualLineViewport`, `FoldState`, `SyntaxHighlighter`, `ergonomics`) to a single retained custom-paint/custom-input surface adapter emitting directly into `DrawList`.
- Implement bounded shaped-line LRU caching (Parley -> `DrawList`) invalidated incrementally by `ChangeDesc` and dirty syntax ranges, plus horizontal viewport slicing for ultra-long single lines (`50,000+` chars).
- Paint gutter line numbers, fold chevrons (mathematically centered on first-line Parley metrics), indent guides, active-line highlight, multi-range selections, matching brackets, multi-carets, and Plan 85 wavy/dotted/dashed diagnostic underlines in one pass.
- Wire full interactive input: exact `(x, y) <-> byte offset` hit-testing across soft wraps, tabs, CJK, emoji ZWJ, and fold placeholders (`…`); visual-line `Up`/`Down` with sticky goal column; double-click word / triple-click line / drag edge-scroll / `Alt+Drag` column selection / `Ctrl+Click` multi-cursor / `Ctrl+D` next occurrence / `UndoHistory` / `BeforeInputPolicy`.

### Wave 2 — Pluggable `LanguageGrammar` Trait & Tree-sitter Companion Adapter
- Extract a clean `LanguageGrammar` / `SyntaxProvider` trait in `kits/fret-editor` keeping the zero-dep `@fret(1)` streaming lexer as the default WASM-lean backend.
- Add optional `kits/fret-editor-treesitter` (native + WASM) delivering incremental AST syntax highlighting, structural code folding (functions, blocks, imports, comments), and `Expand Selection` for `@fret(1)`, Rust, TypeScript, WGSL, JSON, and Markdown.

### Wave 3 — Linear-Time Regex Search, Interactive GPU Minimap & Overview Ruler
- Extend `SearchSession` with a ReDoS-proof linear NFA regex engine supporting capture-group replacement (`$1`) and wire live search highlights + active-match emphasis directly to `CodeEditorFindBar` (removing all story-level mock search logic).
- Replace the decorative `hit: .none` `CodeEditorMinimap` with a real GPU-painted interactive Minimap and Scrollbar Overview Ruler sourced from `Rope` + `RangeSet` (code density, error/warning ticks, search-hit ticks, git-diff gutter bars, smooth click/drag viewport scrubbing).

### Wave 4 — IDE Overlay Loop, Interactive Status Bar & Windowed IME / AccessKit
- Project live cursor and hovered-token anchor rectangles from `EditorViewportSurface` into Fret's native `Layer`/`Portal` system without stealing focus or aborting active IME compositions:
  - **Completion Popover** (fuzzy ranking, kind icon, detail + documentation side panel, `Tab`/`Enter` commit, snippet tab-stops).
  - **Hover Card**, **Signature Help**, **Quick Fix Lightbulb**, **Inlay Hints** (participating in shaping and hit-testing), and **Inline Ghost Text**.
- Upgrade `@fret_ui/studio` `CodeEditorStatusBar` segments (`⊗ 0 △ 1`, `Ln/Col`, `UTF-8`, `LF`, language mode) into interactive clickable triggers (`on open_problems`, `on goto_line`, `on select_encoding`, `on select_eol`, `on select_language`) with subtle hover feedback and full keyboard/screen-reader parity.
- Implement windowed IME (`Windows TSF` / macOS `NSTextInputClient`) and `fret-a11y` AccessKit `TextRun` projection covering only the visible viewport plus active-selection neighborhood.

### Wave 5 — Live Dogfooding, Benchmarks & RTX 4090 Visual Proof
- Migrate **Fret Web Playground** (`site/demos/playground`) and **Gallery Code Inspector / `studio.code-editor`** to the live `EditorViewportSurface`.
- Gate with automated 100k-line frame-time & `0 B` warmed-allocation benchmarks, CJK IME + AccessKit incremental tests, and RTX 4090 Vulkan visual goldens across Dark, Light, High Contrast, `2×` soft-wrap, RTL, active Completion/Hover overlays, and interactive Minimap.
