# Plan 29: Zero-Alloc Scroll & Paint, DCC World-Space Craft, Text/A11y Parity & Incremental LSP

> **Status**: Completed (All 4 waves `P29-A`, `P29-B`, `P29-C`, and `P29-D` independently audited, verified, and merged to `main`)
> **Scope**: Close the highest-leverage OSS-benchmarked P0/P1 engineering gaps across Fret's engine core, DCC authoring kits, text/accessibility geometry, and DSL tooling — eliminating steady-state layout/paint/curve allocations, separating world-space selection from viewport culling, unifying snap/grid precision, completing TreeGrid & text boundary parity, and wiring incremental CST reparsing into `fret-lsp`.

---

## Operating Principles

1. **Zero Allocations on Real Interactive Hot Paths.** Eliminate per-frame heap allocations on 1px table scroll layout (previously 86 allocs / 8,512 B from rewriting `inset.top` into layout style), `fret-timeline` curve-editor painting, and `fret-graph` live alignment-guide drag updates, locking every path with `allocation-counter` tests.
2. **Separate World-Space Queries from Viewport Culling.** Never clip world-space selection queries (Graph marquee / lasso / wire selection) to the final visible viewport after auto-pan; keep draw culling and selection queries cleanly decoupled.
3. **Single Source of Precision Across Controls & Kits.** Share grid/snap specs across `fret-canvas` & `fret-graph`, decimal step precision across `RangeSlider` collision/min-spacing, Unicode grapheme boundaries across `PinInput` / `fret-core` / `fret-a11y`, and per-pane sizing across `fret-dockspace` & `fret-host`.
4. **Fix Once, Ratchet Forever.** Lock every improvement into deterministic differential oracles, allocation budgets, AccessKit round-trip suites, and LSP conformance tests.

---

## Wave Roadmap (`P29-B` || `P27-C`/`P28-B` → `P29-A` || `P29-C` || `P29-D`)

| Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- |
| **P29-B** | DCC Kits World-Space Craft & Zero-Alloc Curve Paint | `crates/fret-canvas/**`, `kits/fret-graph/**`, `kits/fret-timeline/**` | Fix P0 Graph auto-pan marquee dropping offscreen objects (`f64` world-space queries & lasso bounds), unify Graph grid/drag/resize snap precision via `fret-canvas`, replace O(N) full-graph alignment-guide scan with bucketed coaxial axial anchor index (0 allocs warmed), fix P0 Timeline curve-editor duplicate track collect & live key/tangent drag allocs (`emit_segments` + reusable stroke/mask buffers + ADR-0023 shrink-back), add Blender-style feasible Marker magnetic snap & single-sided `TimeExtend` | Completed |
| **P29-A** | Zero-Alloc 1px Table Scroll Layout & Paint Scroll/Culling Fast Path | `kits/fret-table/src/mount/**`, `crates/fret-core/src/{tree.rs,layout/**,paint/**}`, `crates/fret-render/src/damage.rs` | Move pure scroll translation of resident table rows out of layout `style` (`inset.top`) via batched virtual offsets & surface-scoped sticky/resize updates so 1px scroll layout hits 0 allocs / 0 B / 0 Taffy re-solves on 10k–1M rows (`0.2–0.4 µs` P95); expand safe scroll offset-only paint replay across normal borders/themes/decorations/damage with `NodeId`-keyed subtree cache, ADR-0023 shrink-back & `visited_nodes`/`culled_subtrees`/`replayed_subtrees` stats | Completed |
| **P29-C** | Dockspace Per-Pane Sizing, DateTime Locale/Stepping & Incremental LSP | `kits/fret-dockspace/**`, `crates/fret-host/src/shell/driver/dock*`, `kits/fret-datetime/**`, `kits/fret-tooling/**`, `kits/fret-lsp/**` | Per-pane Dock min-size constraints, versioned resize gestures, exclusive splitter keyboard focus/highlight/AccessKit & zero-alloc warmed native dock frames; CLDR 48 generated week-start + strict BCP-47 + Date/Time `PageUp`/`PageDown` aligned stepping; real incremental `fret-lsp` reparse telemetry, cross-branch & cross-file slot/fill rename with damaged/desynced edge safety, and compiler-parity linear-RGBA `DocumentColor` & `ColorPresentation` | Completed |
| **P29-D** | Text/IME/A11y Boundary Parity, TreeGrid Semantics & Input Precision | `crates/fret-core/src/{text/**,semantics.rs}`, `crates/fret-a11y/**`, `crates/fret-base/src/controls/{form.rs,range.rs,drag_number/**}` | Single-line multiline/BiDi IME candidate anchor with caret-consistent clipping; implicit AVL UTF-8/UTF-16/RI-parity index & zero redundant UTF-8 re-validation; AccessKit long-grapheme deterministic boundary normalization, incremental text-run reuse, 0-alloc 3/4-level Table column-header target relations, merged spans & grouped TreeGrid virtual/offscreen-parent semantics; P0 context-aware `PinInput` grapheme integrity, P1 `RangeSlider` keyboard/AccessKit decimal spacing parity, and transaction-bound 0-alloc localized `NumberField`/`ScrubNumber` parsing | Completed |

---

## Verification & Acceptance Gates

- **Allocation & Hot-Path Oracles**: 0 allocs on 10k/100k/1M table 1px scroll layout (`layout_solve_count()` unchanged), 0 allocs on warmed Graph guide drag & Timeline curve/tangent painting (32 curves, 10k selected keys on 1 track, 256 tangent handles), differential oracle matching brute-force Graph guides.
- **World-Space & Editor Parity**: Multi-screen auto-pan Graph marquee/lasso/Bézier wire selection & shrink-back; 8-handle snapped Graph resize; Timeline 23.976/29.97/59.94fps drift-free Marker snap & locked-track-respecting `TimeExtend`; multiline/BiDi IME anchor within 1 physical px; 10 KiB–1 MiB local grapheme/UTF-16 editing; AccessKit `SetTextSelection` round-trip on >255-byte extended grapheme clusters + multi-level Table/TreeGrid relations.
- **Tooling & Component Precision**: `fret-lsp` incremental reparse latency & broken-syntax resilience + cross-file slot/fill rename + `DocumentColor` without full compile; `PinInput` combining-cluster integrity; `RangeSlider` 10k-cycle zero decimal drift; `NumberField`/`ScrubNumber` localized decimal/group parsing; Dockspace per-pane constraint solver & keyboard resize.
