# Plan 26: Studio Workbench, Multi-Document Architecture & Editor Foundations

> **Status**: In Progress (branched from `main` after Plan 25 completion)
> **Scope**: First-principles framework upgrades across `fret-base`, `fret-inspector`, `fret-data`, `fret-host`, `kits/fret-dockspace`, `kits/fret-ui-assets`, `@fret_ui/studio`, and the reference `examples/editor` workbench to make Fret's Studio stack production-ready for multi-document, multi-panel, plugin-extensible 3D editors.
> **Acceptance Matrix**: 25 end-to-end verification invariants spanning Outliner geometry & delta scaling (`T01`–`T05`), document causal edit ordering & save versioning (`D01`–`D05`), multi-document/multi-instance panels & plugin layout preservation (`P01`–`P05`), versioned asset catalog & selection coherence (`A01`–`A03`), viewport rotation & zero-upload parity (`V01`–`V03`), unified curve/timeline transactions (`C01`–`C02`), graph durability (`G01`), and extension lifecycle (`X01`).

---

## Operating Principles

1. **Framework Abstractions First, Reference Workbench Second.** Extract reusable primitives into hostless crates (`fret-base` keyed tree deltas, `fret-inspector` versioned `AssetCatalog` + coalesced edit handoff, `fret-dockspace` unknown-plugin placeholder persistence, `fret-data` borrowed source providers, `fret-host` window chrome slots & offscreen dock composite) rather than patching around gaps inside examples.
2. **Causal Document Ownership.** Keep scene hierarchy, object identity, asset references, and undo/redo replay 100% headless inside the host `Document` — never dependent on live UI surfaces, callbacks, or window redraw order.
3. **Zero Registry Drift & Strict Visual QA.** Align `examples/editor` with `@fret_ui/studio` skins and enforce all 15 compiler craft lints across example `.fret` sources; inspect real-GPU rendered PNGs pixel-by-pixel before merging every wave.
4. **1 MiB Unoptimized Stack Discipline.** Keep recursive compiler, mount, and layout frames bounded so downstream workspaces running unoptimized `opt-level = 0` debug builds on standard 1 MiB Windows/Linux threads do not overflow the stack.

---

## Wave Roadmap (`S1-A` | `S1-B` → `S2`)

| Wave | Focus Area | Primary Crates / Files | Key Invariants | Status |
| --- | --- | --- | --- | --- |
| **S1-A** | Core & Kit Editor Foundations | `fret-base`, `fret-inspector`, `fret-data`, `kits/fret-dockspace`, `kits/fret-ui-assets`, `@fret_ui/studio` | `T04`, `T05`, `A01`, `D03`, `P03`, borrowed `PackageSourceProvider`, `compile_app_with_tags`, `studio::ToolStrip` desktop ergonomics | In Progress |
| **S1-B** | Reference Studio Workbench Overhaul & Visual Craft | `crates/fret-host/examples/editor/**`, `examples/editor.fret` | `D01`, `D02`, `D04`, `T01`, `T02`, `A01`, `A02`, `C01`, `V01` rotation + 4 visual fixes (`X/Y/Z` alignment, `Visible` checkbox contrast, narrow `280px` Inspector, CommandPalette/Preview polish) | In Progress |
| **S2** | Multi-Doc Panel Instances, Host Chrome & 1 MiB Unoptimized Stack Audit | `fret-host`, `fret-compiler`, `fret-data`, `fret-core`, `examples/editor` | `P01`, `P03`, `P04`, `X01`, `T04` wired in editor, `WindowChromeSlots` + `capture_dock_composite`, shared read-only `DataStore` fallback, 1 MiB `opt-level = 0` stack verification | Planned |

---

## Wave Acceptance Details

### Wave S1-A — Core & Kit Editor Foundations
- **Keyed `TreeView` Incremental Delta Updates (`crates/fret-base`) (`T04`, `T05`)**:
  - Add keyed single-row and subtree delta operations (`update_row_label`, `update_row_flags`, `insert_row`, `remove_subtree`, `move_subtree`, and batched commit) on `TreeView` so renaming a single leaf in a 10,000–100,000 node hierarchy updates only the affected row without full-tree `replace_rows` resubmission.
  - Preserve selected keys, scroll anchor, and active inline rename drafts across both unfiltered and filtered updates; verify batch delete + restore of 1,000 siblings and filtered subtree moves.
- **Versioned `AssetCatalog` & Coalescer Handoff (`crates/fret-inspector`) (`A01`, `D03`)**:
  - Add monotonic `revision: u64` tracking on `AssetCatalog` plus explicit `AssetRefStatus` (`Resolved`, `Missing`, `Empty`) so `InspectorSession` automatically detects catalog mutations, surfaces missing references while preserving stable IDs for relinking, and re-resolves on re-import.
  - Provide clean outer-document transaction handoff from `GestureEditCoalescer` so host documents mixing structural and reflected-field commands can consume coalesced `DocumentEdit`s into one unified undo stack.
- **Unknown Plugin Placeholder Persistence (`kits/fret-dockspace`) (`P03`)**:
  - Preserve unrecognized or temporarily disabled panel descriptors (kind, state version, opaque state payload) as dock placeholders across save/restore cycles instead of silently pruning unknown keys, allowing plugins to reclaim their exact dock position and state on re-enable while supporting explicit discard.
- **Downstream Embedding Ergonomics (`fret-data`, `kits/fret-ui-assets`, `@fret_ui/studio`)**:
  - Add borrowed `PackageSourceProvider` trait in `fret-data` and zero-copy `BuiltinAssetProvider::compile_app_with_tags` helper in `kits/fret-ui-assets`.
  - Upgrade `@fret_ui/studio` `ToolStrip` with platform-native shortcut formatting (`Primary+S` → `Ctrl+S` / `⌘S`), tooltips, compact icon-only mode, and visual group separators (mirrored byte-for-byte into `kits/fret-ui-assets/assets/` with all 15 craft lints at `"deny"`).

### Wave S1-B — Reference Studio Workbench Overhaul & Visual Craft
- **Causal Headless Document & Cross-Panel Undo (`D01`, `D02`, `D04`)**:
  - Move full scene hierarchy ownership (parent/child order, names, alive/visible/locked flags, fields, monotonic revision) into `Document` so `Document::replay()` runs 100% headlessly with zero `HostedSurface` or Outliner callbacks (`D02`).
  - Remove `Workspace`'s deferred undo direction queue so cross-panel undo/redo and edits from `Preview`, `Scene`, and `Console` execute synchronously in strict arrival order (`D01`: deleting a sector, pressing Undo in `Preview`, and assigning `Stage` produces identical documents regardless of `Scene` event interleaving).
  - Track explicit `saved_revision` so an asynchronous save of version `N` completing after version `N + 1` leaves the document dirty, and failed saves never advance the save point (`D04`).
- **Outliner Hierarchy Geometry & Studio Visual Parity (`T01`, `T02`)**:
  - Restore `12dp * hud_scale` per-depth indentation and a fixed `16dp` disclosure trigger column in `examples/editor/outliner.fret`, locked by permanent depth-monotonicity geometry tests (`16 → 28 → 40 → 52dp`) alongside fold/drag-hover/range-selection tests.
  - Eliminate visual drift against `@fret_ui/studio`: fix top-aligned `X/Y/Z/W` scrub handles (remove `h: .fill` on `text` leaf), align `Visible` checkbox checkmark contrast (`$StudioTokens.text.on_accent`), keep narrow `280px` Inspector property headers/actions/badges (`Keyed`) cleanly grouped with their owning property, eliminate CommandPalette bottom half-line clipping, and widen `Preview` labels with bordered field styling.
- **Catalog/Selection Coherence, Curve History & Viewport Rotation (`A01`, `A02`, `C01`, `V01`)**:
  - Propagate `AssetCatalog` removals immediately to `Preview` (`Missing` status preserving reference) and browser list; clear `editor.active_asset` atomically when `AssetGrid` inventory replacement drops the active key.
  - Unify Curve edits into `Document` undo/redo and `SessionExit` dirty checking (`C01`).
  - Feed object `Rotation` quaternions into `scene.rs` 3D uniforms/shader so Inspector rotation edits visibly rotate the rendered mesh while keeping zero-UI-upload camera orbit parity intact.

### Wave S2 — Multi-Doc Panel Instances, Host Chrome & 1 MiB Unoptimized Stack Audit
- **Multi-Document, Multi-Instance Panels & Extension Lifecycle (`P01`, `P03`, `P04`, `X01`, `T04`)**:
  - Replace hardcoded 3-surface dispatch in `examples/editor` with a typed panel registry supporting multiple independent `Inspector` instances (pinned to Document A vs following Document B), dynamic command registration with focus-scoped availability/disabled reasons, `fret-dockspace` unknown-plugin placeholder persistence, keyed `TreeView` delta updates wired end-to-end (`T04` counter == 1), and an independent `AssetDependencies` plugin panel verified through the public registration API only (`X01`).
- **Host Window Chrome & Shared Pane Store (`fret-host`, `fret-data`)**:
  - Add typed `WindowChromeSlots` (top MenuBar/Play Bar + bottom StatusBar surrounding a non-zero dock `work_rect`), `HostSession::capture_dock_composite(...)`, and host-level shared read-only `DataStore` fallback across dock panes.
- **1 MiB Unoptimized Debug Stack Hardening (`fret-compiler`, `fret-data`, `fret-core`)**:
  - Audit and box oversized recursive stack frames so 60-level drop and 1,367-node workbench mount/reload/rollback/drop succeed within a 1 MiB stack even when all workspace crates compile at `opt-level = 0`.
