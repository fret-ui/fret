# Plan 99 — Phase II WYSIWYG Block-Document Engine (`fret-rich-doc` & `fret-rich-editor`) & Full-Stack Framework Stress Showcase

**Status:** Planned (Dedicated `arch-design-gate` crucible immediately after [Plan 98](./98-editor-ide-ecosystem-and-ai-primitives.md) lands on `main`)  
**Depends On:** [Plan 95](./95-editor-ecosystem-fearless-refactor.md) (Phase I Completed), [Plan 98](./98-editor-ide-ecosystem-and-ai-primitives.md) (IDE/AI Primitives)  
**Profiling Integration:** Full-stack heterogeneous workload feeding [Plan 97](./97-end-to-end-profiling-and-120hz-performance-hardening.md)  
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0002](../adr/0002-capability-placement.md), [ADR-0016](../adr/0016-retained-text-editing.md), [ADR-0021](../adr/0021-shared-drawlist.md), [ADR-0030](../adr/0030-live-code-editor-surface-and-viewport-projection.md)

## Strategic Objective

Deliver Fret's Phase II **Notion-class WYSIWYG block-document ecosystem** in dedicated companion crates (`kits/fret-rich-doc` + `kits/fret-rich-editor`) while keeping the flat-text code kernel (`kits/fret-editor-core`) completely unpolluted — and use a **10,000-block heterogeneous document** (rich paragraphs, headings, nested toggles, callouts, tables, inline equations/mentions, embedded live `CodeEditorView` blocks, and interactive `@fret(1)` widget blocks) as the ultimate **full-stack framework stress test** for Fret's dynamic virtualization, Parley `InlineBox` shaping, cross-block geometry, native IME, AccessKit, GPU batching, and 120/144 Hz frame pacing.

## Clean Room Architectural Blueprint (Subject to Pre-`99-W1` `arch-design-gate` Cross-Audit)

Clean Room reference models (MIT/Apache-2.0 only): `ProseMirror` (document/schema/invertible `Step`/`StepMap`/`Mapping` algebra — DOM-free), Flutter `super_editor` (`super_text_layout` sandwich layers + `EditRequest -> Command -> Reaction` pipeline), and `Parley` (`InlineBox` shaping).

1. **Zero-UI Headless Block-Document Kernel (`kits/fret-rich-doc`, `#![forbid(unsafe_code)]`, WASM-safe)**:
   - Ordered hierarchical block tree with stable generational `BlockId`s (`Paragraph`, `Heading`, `BulletList`/`OrderedList`/`TaskList`, `Toggle`, `Callout`, `Quote`, `Divider`, `Table`, `CodeBlock`, `CustomHostBlock`) and strict declarative `DocumentSchema` validation.
   - Half-open typed `AttributedSpans` (bold, italic, underline, strike, inline code, link, color/highlight, custom mark types) + atomic `InlineObject`s (`@mention`, inline formula, badge, inline chip) mapped cleanly to `Parley` `InlineBox` placeholders (`U+FFFC`).
   - **ProseMirror-Grade Invertible `StructuralStep` & `StepMap` Algebra**: `ReplaceText`, `AddMark`/`RemoveMark`, `InsertBlock`/`DeleteBlock`, `SplitBlock`, `JoinBlock`, `WrapBlock`/`UnwrapBlock`, `MoveSubtree`, `SetBlockAttr` with composable `Mapping` chains, deletion-aware `MapResult`, structural Undo/Redo, and differential property fuzzing in `fuzz/`.
2. **Heterogeneous Dynamic Virtualized Rich Editor (`kits/fret-rich-editor`, `#![forbid(unsafe_code)]`)**:
   - Dynamic variable-height virtualization over 10,000+ heterogeneous blocks (`ExtentIndex` Fenwick slab + post-mount measurement backfill + `0.0 px` upward reading-anchor compensation + `0 B` steady-state sliding-window reuse).
   - Cross-block selection, Shift-click/drag selection, and `goal_x` vertical arrow navigation built directly atop Plan 95's `MountedLeafGeometry` + `ShapedParagraph`!
   - Embedded live **`CodeEditorView`** blocks (with Tree-sitter syntax + focus/IME handoff) and embedded live **`@fret(1)`** host component blocks mounted cleanly inside the virtualized block flow.
   - Zero-duplication native OS IME (`TextInputTarget`) and windowed AccessKit (`TextA11ySource`) spanning active/adjacent blocks seamlessly through `TextSurfaceHostBridge`.
3. **Interactive Authoring Craft & Streaming Markdown**:
   - `AmendTransaction` Markdown reactions (`# ` -> Heading, `- ` / `1. ` / `[ ] ` -> Lists/Tasks, `> ` -> Quote, ```` ```lang ```` -> embedded `CodeEditorView`), `mdstream` incremental streaming Markdown import/export, and Markdown/HTML clipboard round-trip.
   - Native Fret compound-primitive UX integration: `/` slash-command menu (`CommandPalette`), block drag-handle reordering (`ControlKind::Sortable`), and floating selection formatting toolbar (`Popover`), plus sandwich Underlay/Overlay layers for comment highlights and annotations.
4. **Full-Stack Mega Stress Showcase (Plan 97 Link)**:
   - Interactive 10,000-block mixed workbench (rich text + 50 embedded live `CodeEditorView` blocks + tables + images/inline chips + live streaming Markdown append + 120 Hz fling scroll + split-pane resize) measuring per-stage CPU/GPU timings, draw calls, PSO switches, glyph atlas pressure, RSS/VRAM, and WASM 60 fps margin. Any framework bottleneck or infra defect uncovered feeds directly into [Plan 97](./97-end-to-end-profiling-and-120hz-performance-hardening.md) and core runtime hardening.

## Planned Execution Waves

| Wave | Scope | Primary Owned Paths | Exit Gates |
| --- | --- | --- | --- |
| **99-W0** | **Pre-Coding `arch-design-gate` Crucible**: Author full RFC for `kits/fret-rich-doc` + `kits/fret-rich-editor` (`BlockId` tree vs flat token stream, `StructuralStep` algebra, cross-block IME/AccessKit projection window, embedded `CodeEditorView` focus/undo isolation) and pass fresh-context Codex `plan-review` (`astra + max`). | `docs/plans/99-*.md`, ADR draft | All adversarial counterexamples resolved on paper before coding `99-W1`. |
| **99-W1** | **Zero-UI `kits/fret-rich-doc` Kernel + Fuzz Oracle**: Schema, `BlockId` tree, `AttributedSpans`, `InlineObject`, invertible `StructuralStep`/`StepMap`/`Mapping`, structural Undo/Redo, and differential fuzz oracle in `fuzz/`. | `kits/fret-rich-doc/`, `kits/Cargo.toml`, `fuzz/`, `tools/check_boundaries.py` | 100k-step randomized structural fuzzing proves `apply(invert(step), apply(step, doc)) == doc`, schema invariants, `0 unsafe`, WASM build, and `check_package.py` green. |
| **99-W2** | **`kits/fret-rich-editor` Virtualized Heterogeneous Canvas & Embedded `CodeEditorView`**: 10k-block dynamic `ExtentIndex` virtual scroll (`0 B` steady-state, `0.0 px` anchor), cross-block `MountedLeafGeometry` selection & `goal_x`, `Parley` `InlineBox` shaping, embedded `CodeEditorView` & `@fret(1)` block mounting, and `TextInputTarget`/`TextA11ySource` integration. | `kits/fret-rich-editor/`, `kits/Cargo.toml`, `tools/check_boundaries.py` | 10k heterogeneous blocks scroll at `0 B` warmed & `WakeDemand::Parked`; cross-block IME/AccessKit & embedded code-block focus/Undo isolation tests green; visual CPU/GPU renders verified. |
| **99-W3** | **Markdown Reactions, `mdstream`, Slash Commands, Block DnD & Selection Toolbar**: `AmendTransaction` Markdown shortcuts, streaming Markdown import/export, `/` `CommandPalette`, `Sortable` drag-reorder, `Popover` floating toolbar, Markdown/HTML clipboard, and sandwich annotation layers. | `kits/fret-rich-editor/`, `registries/fret-ui-studio/` (if companion chrome needed) | Full authoring craft matrix (dark/light/HC/RTL/2× scale), streaming Markdown fuzz, keyboard/a11y navigation, and visual screenshots verified. |
| **99-W4** | **Full-Stack Mega Stress Showcase & Plan 97 Performance Report**: 10k-block heterogeneous stress workbench + WASM demo + stage-breakdown profiling baseline feeding Plan 97, plus final adversarial audit & full CI/GPU verification. | `crates/fret-host/examples/`, `site/wasm-demos/`, `docs/benchmarks.md` | Full 3-workspace CI, WASM, boundaries, docs, real Metal GPU & Windows `opt-level=0` `1 MiB` stack gates green; measured stress report published. |

## Explicit Non-Goals

- No networked CRDT sync layer (`fret-editor-collab` remains out of scope; `StructuralStep` + `Mapping` cleanly preserves future OT/CRDT readiness without runtime overhead).
- No HTML DOM / WebView embedding; 100% pure Fret self-drawn rendering over `DrawList`.
