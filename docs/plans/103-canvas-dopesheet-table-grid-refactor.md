# Plan 103: `fret-canvas` Modularization & Shared GPU Core, `fret-dopesheet` GPU Acceleration, `fret-table`/`fret-grid` Perf & Refactor, and `fret-host` Shell Slimming

Status: **In Progress (Wave 1 Active)**
Base Commit: `main @ 91406fecc`
Clean Room Policy: MIT / Apache-2.0 references & public engineering articles only.

## Architectural Decisions (Post-`arch-design-gate` Adversarial Review)

1. **`crates/fret-canvas` remains one cohesive crate, modularized internally + canonical `gpu` module**:
   - `StrokePaint::Ramp(&GradientRamp)` creates a genuine internal rendering dependency on `GradientRamp`, and `ViewPanner` / `SnapshotEdit` already depend on `fret-core`. Splitting `editors/` into a separate crate would add circularity or trait indirection without reducing dependency closure.
   - Instead, decompose the two largest files (`panner.rs` 1,667 LOC → `panner/{axis,grid,physics}.rs`, `painter.rs` 1,199 LOC → `painter/{commands,path_cache,emit}.rs`) while keeping root files and `FIXED_RECORDS` paths intact, and introduce `fret_canvas::gpu` as the single source of truth for inline `CustomMaterial` 2D vector/grid shaders (`SegmentInstance`, `DotGridInstance`, `SdfCurveInstance`, `CanvasMaterials`).
   - Speculative abstractions without two real consumers (`SpatialIndex`, generic public `RetainedLayer<K>`, automatic GPU routing across all `Painter2D` contracts) are explicitly excluded.
2. **`kits/fret-dopesheet` GPU acceleration + realistic dense benchmark + interactive WASM demo; keep `kits/fret-timeline` intact for now**:
   - Wire `DopesheetRenderer` onto explicit `fret_canvas::gpu::{CanvasMaterials, SegmentInstance, SdfCurveInstance}` via a `#[non_exhaustive]` `DopesheetGpuConfig` (`materials`, `scale_factor`, `generation`) invalidated cleanly in `PaintFrame` (handling device loss and WebGPU ↔ Canvas2D fallback safely).
   - Guard `SdfCurveInstance` with a bounding-box overdraw budget (falling back to batched `SegmentInstance` chords on huge steep spans), coalesce consecutive identical `[min, max]` columns in `envelope()`, and keep adaptive `ruler`, `value_grid`, and `digits()` on fast 64 B `SimpleQuad` batching.
   - Defer `kits/fret-timeline` retirement to a dedicated follow-up plan: `@fret_ui/studio`'s `TimelineEditor` carries distinct studio contracts (range bar, dual panes, host-rejectable `TransactionSink`, 17 test suites, 4 stories) that must be migrated deliberately rather than bundled into this refactor.
3. **`kits/fret-table` and `kits/fret-grid` remain 2 focused domain crates; fix the P0 `O(R × C)` cell-marquee cliff & modularize monoliths**:
   - `fret-table` (relational tabular & tree tables on `gridloom-core`) and `fret-grid` (responsive tile flow & sparse 2D inventory matrices with zero external table engine) serve distinct topologies, ARIA roles, and `RowKey` types.
   - Fix `fret-table`'s P0 `preview_marquee_with` Cartesian `Vec<CellKey>` expansion (`O(R × C)` → per-seat bounded `row_range × [Option<Range<usize>>; 3]` region contribution handling RTL + pinned columns in `O(1)`), fix `table_showcase`'s lazy Select-All count bug (`row_selection().len()` → `selected_row_count()`), optimize lazy count hot paths, modularize `fret-grid` (`interaction/` & `selection/`), enable `#![warn(missing_docs)]` + `#![deny(missing_debug_implementations)]` on both, and ship `table-bench` + interactive `site/demos/table/` WASM demo.
   - Defer hoisting `GridSelectionExpr<K>` into `fret-base` until `fret-table` defines a real controlled selection port; keep `ReadyFocus` and `MarqueeDrag` domain-owned.
4. **`crates/fret-host/src/shell` slimming**:
   - Keep `driver/redraw.rs`, `docking.rs`, and `window/ime.rs` as thin module root facades preserving `#[path]`, `pub(in crate::session)`, `#[cfg(...)]` matrices, and `check_boundaries.py` `builtin.rs` rules, while extracting cohesive internal submodules.

## Execution Waves

- **Wave 1 (`feat/plan103-canvas-gpu-core`)**: `fret-canvas` modular split (`panner/`, `painter/`, `gpu/`) + promote `SegmentInstance` & `DotGridInstance` + unify `kits/fret-graph` WGSL/packers + real-Metal parity pixel tests + Codex audit → merge to `main`.
- **Wave 2 (`feat/plan103-dopesheet-gpu-demo`)**: `fret-dopesheet` GPU materials + `envelope()` extrema coalescing + dense real-Metal `dopesheet-bench` (`docs/benchmarks.md`) + interactive `site/demos/dopesheet/` WASM demo + visual PNG verification + Codex audit → merge to `main`.
- **Wave 3 (`feat/plan103-table-grid-perf-demo`)**: Parallel `fret-table` (P0 `O(R × C)` marquee fix + lazy count + `table_showcase` fix + `missing_docs`) || `fret-grid` (`interaction/` + `selection/` modularization + revision/parse hot paths + `missing_docs`) → real-Metal `table-bench` + interactive `site/demos/table/` WASM demo + visual PNG verification + Codex audit → merge to `main`.
- **Wave 4 (`feat/plan103-host-shell-slimming`)**: Modularize `crates/fret-host/src/shell/{driver/redraw.rs, docking.rs, window/ime.rs}` + full feature-matrix & IME replay verification + Codex audit → merge to `main`.
