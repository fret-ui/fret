# Plan 108 — Complete `kits/` SemVer Burn-Down, Shared Viewport Helpers & `live_hud` `AppHost` Migration

- **Status**: Completed (Merged to `main`)
- **Priority**: P1
- **Execution Mode**: Disjoint Parallel Waves (`108-W1A` `kits/fret-tooling` 80 SemVer structs ‖ `108-W1B` Shared Viewport Helpers across `fret-canvas`/`fret-timeline`/`fret-dopesheet`/`fret-graph` ‖ `108-W1C` `live_hud` migration onto `AppHost` preserving its isolated 16 ms reload gate → `108-W2` `kits/fret-test` 30 SemVer structs bringing `kits/` to `0` remaining exceptions → `108-W3` dual-model Gemini+Codex audit, real-Metal `live_hud --headless` verification & full CI green)
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md), [Plan 103](./103-canvas-dopesheet-table-grid-refactor.md), [Plan 107](./107-incremental-a11y-apple-metal-tbdr-and-semver.md)

## 1. Cross-Machine Zero-Conflict Boundary

Plan 108 remains strictly orthogonal to core runtime Perf Wave 6A/6B and **never modifies** any file inside the core runtime hot-zone lock set:
- `crates/fret-core/src/{layout/,text/cache/,tree.rs,spatial.rs}`
- `crates/fret-data/src/runtime/mount/`, `crates/fret-data/src/patch/virtual_adapter*`
- `crates/fret-base/src/runtime*`, `crates/fret-base/src/mounted_parts.rs`
- `crates/fret-host/src/shell/{fonts.rs,window/lifecycle.rs,driver/redraw/frame.rs}`
- `crates/fret-driver/src/surface/gpu.rs`
- `crates/fret-wgpu/src/renderer/`

## 2. Track A — Complete `kits/` SemVer Burn-Down (`108-W1A` + `108-W2`)

Burn down all **110** remaining `EXISTING_LITERAL_SEAMS` structs in `kits/` (`301 → 191`), leaving **0** remaining SemVer literal-seam exceptions across all 26 crates in the `kits/` workspace:
1. **`108-W1A` — `kits/fret-tooling` (80 structs across 25 files)**:
   - Classify each struct from first principles: config/input/limit structs with sensible defaults become `#[non_exhaustive]` + `Default` (and are locked into `DEFAULT_SEAMS` in `tools/check_boundaries.py`); diagnostic/report/snapshot/patch/error/AST-projection records become private/crate-visible fields with constructors and read-only accessors (and `into_*` consumers where ownership moves). Zero bogus `Default`s, `FIXED_RECORDS <= 118`, `NON_DEFAULTABLE <= 2`.
   - Reconcile all callers across `kits/fret-tooling`, `kits/fret-cli`, `kits/fret-lsp`, `kits/fret-test`, `kits/fret-ui-assets`, `kits/fret-bindgen`, `kits/fret-table`, `crates/fret-host`, and `fuzz`.
   - Ratchet `EXISTING_LITERAL_SEAMS` from `301 → 221`.
2. **`108-W2` — `kits/fret-test` (30 structs across 15 files, sequential after `108-W1A` merge)**:
   - Harden all 30 remaining structs in `kits/fret-test` (`MatrixConfig`, `GoldenTolerance`, `Budget`, `StepOracles`, driver/report/tape/capture structs) using the same classification rubric, locking config structs in `DEFAULT_SEAMS`.
   - Reconcile all test callers across `kits/*`, `crates/fret-host/tests`, `fuzz`, and `kits/fret-timeline/tests/offscreen`.
   - Ratchet `EXISTING_LITERAL_SEAMS` from `221 → 191`, achieving **0** remaining exceptions across the entire `kits/` workspace.

## 3. Track B — Shared Viewport Helpers First-Principles Consolidation (`108-W1B`)

Consolidate genuinely duplicated viewport interaction, snapping, and framing logic into `crates/fret-canvas` without over-abstracting external engine wrappers (`jellyflow`, `dopesheet`) or editor text geometry:
1. **Unified Viewport Gesture Decoder (`crates/fret-canvas/src/panner/gesture.rs`)**:
   - Introduce `ViewportGesturePolicy` (`#[non_exhaustive] + Default`) and `ViewportGesture` (`Pan`, `Zoom`) plus `decode_viewport_gesture(event, host_modifiers, pane, policy)` and finite pane-coordinate helpers (`pane_contains`, `pane_local_point`).
   - Add `ViewPanner::apply_viewport_gesture(...)` and device-aware `ViewPanner::apply_viewport_gesture_for_device(...)` wiring trackpad inertia, cursor-anchored pinch with rubber-band rebound, and glided `Ctrl+Wheel` zoom through one canonical entry point.
   - Refactor `kits/fret-timeline/src/controller/pointer.rs` (`handle_viewport_gesture_with_modifiers`) onto `decode_viewport_gesture`, preserving `CurveEditor` `Shift`/`Alt` vertical zoom and `DopeSheet` vertical scroll semantics.
   - Deduplicate finite pane hit/local coordinate checks and pinch factor helpers in `kits/fret-dopesheet/src/input.rs` and `kits/fret-graph/src/jellyflow_adapter/input.rs` where clean, without fighting `dopesheet`/`jellyflow` engine ownership.
2. **Unified 1D Interval & Magnetic Screen-Space Snapping (`crates/fret-canvas/src/panner/grid.rs` / `snap.rs`)**:
   - Expose `SnapGrid::snap_interval(value, step)` (eliminating duplicate `snap_interval` in `kits/fret-timeline/src/time_axis.rs`) and `MagneticSnap1D` (screen-pixel tolerance + ULP-safe epsilon + order-independent `(priority, distance, target)` deterministic tie-breaking).
   - Refactor `kits/fret-timeline/src/controller/timing.rs` (`snap_time`) to delegate candidate selection to `fret_canvas::MagneticSnap1D`, making the same magnetic solver reusable for 2D canvas and graph alignment guides.
3. **2D Framing Helper (`ViewPanner::fit_rect`)**:
   - Add `ViewPanner::fit_rect(&mut self, data_bounds: Rect, padding_px: f64) -> bool` for aspect-preserving content/selection framing respecting zoom limits and pan bounds (parallel to `AxisTransform::fit` and `ValueAxisTransform::fit_values`).
4. **Zero New SemVer Seams**: Every newly exported public struct uses `#[non_exhaustive] + Default` or private fields with constructors/accessors.

## 4. Track C — `live_hud` Migration to `AppHost` (`108-W1C`)

Retire the final bespoke `winit` + `wgpu::Surface` + `ImeWindowAdapter` + `OverlayWindowAdapter` + `native_gamepad` event loop in `crates/fret-host/examples/live_hud/window.rs` by migrating windowed execution onto `AppHost` (with zero edits to `crates/fret-host/src/`):
1. **Shared Domain & GPU Core**:
   - Factor shared HUD state/behavior (`Hud` vs `AppHost`'s `HostedSurface`) and GPU material/LiveOps page-transaction helpers so windowed `AppHost` and headless `acceptance.rs` share one implementation with zero drift.
2. **Native `AppHost` Integration (`crates/fret-host/examples/live_hud/window.rs`)**:
   - Mount on `AppHost` with `PresentGear::ReactiveDemand`, `HostApp::ready` wiring `reload::Worker` wakeups through `HostEventProxy::send_event(HostEvent::Commands(vec![HostCommand::Redraw(SurfaceId::ROOT)]))`, dynamic title updates via `HostCommand::SetTitle`, Escape-to-quit via `HostCommand::Exit` when unhandled & `can_quit_on_escape()`, custom hot-reloaded WGSL material + LiveOps `TextureTransaction` staged on `SharedGpuContext.renderer` inside `before_frame`, GPU loss recovery in `on_gpu_recovered`, and DevTools `paint_overlay` + `wants_batch_trace`/`batch_trace` + `presented` stats.
   - Inherit full native AccessKit, OS IME, clipboard, DPI, and gamepad routing from `AppHost`.
3. **Isolated 16 ms Headless Reload Gate Preserved**:
   - Keep `live_hud --headless` (`acceptance::run`, verifying `< 16 ms` save-to-GPU-submit reload budget, atomic cross-class LiveOps rollback, shader generation monotonicity, and DevTools telemetry) and `live_hud --headless-input` (`acceptance::input_only`) 100% intact and passing on real Apple M4 Pro Metal GPU.

## 5. Dual-Model Audit & Verification Gate (`108-W3`)

- Fresh-context **Codex `audit`** (`astra + high`, structured JSON) + independent **Gemini `research`** auditor across the complete Plan 108 diff; triage and fix all confirmed P0/P1 and high-value P2 findings.
- Mechanical lock-zone audit confirming zero overlap with core runtime Wave 6A/6B locked directories.
- Full verification across all workspaces (`root`, `kits`, `fuzz`, `ffi/fret-ffi`, `bridges/fret-bevy`, `site/wasm-demos`), all 13 CI `cargo fmt --check` manifests, Clippy `-D warnings` (including `wasm32`), Rustdoc `-D warnings`, `check_boundaries.py`, `test_check_boundaries.py`, `check_docs.py`, live `live_hud --headless` on Metal (`< 16 ms` gate), and green GitHub Actions CI.

## 6. Outcomes & Dual-Model Audit Summary

- **Track A (`kits/` SemVer 0 Remaining)**: Hardened all **110** remaining structs in `kits/` (`80` in `kits/fret-tooling`, `30` in `kits/fret-test`; `EXISTING_LITERAL_SEAMS` `301 → 191`, **`0`** remaining in `kits/`, `FIXED_RECORDS = 118`, `NON_DEFAULTABLE = 2`, zero bogus `Default`s), locked `SourceEditBatch`, `Budget`, `GoldenTolerance`, `MatrixConfig`, `StepOracles`, and `ViewportGesturePolicy` into `DEFAULT_SEAMS`, and updated `tools/packaged_smoke/builtin.rs` for standalone packaged-crate CI.
- **Track B (Shared Viewport Helpers)**: Consolidated `ViewportGesturePolicy`/`ViewportGesture`/`decode_viewport_gesture`, disjoint `pane_local_point`/`pane_contains`, device-aware `ViewPanner::apply_viewport_gesture_for_device`, `SnapGrid::snap_interval`, order-independent ULP-aware `MagneticSnap1D`, and `ViewPanner::fit_rect` in `crates/fret-canvas`, adopted cleanly across `fret-timeline`, `fret-dopesheet`, and `fret-graph` (`0` new literal seams).
- **Track C (`live_hud` `AppHost` Migration)**: Retired the 620-line bespoke `winit` + `wgpu::Surface` loop in `crates/fret-host/examples/live_hud/window.rs` onto `AppHost` with zero edits to `crates/fret-host/src/` or `acceptance.rs`; verified live on Apple M4 Pro Metal (`12.64 ms` max save-to-commit, `12.78 ms` max save-to-GPU-submit < `16 ms` budget; WGSL body edit `3.28 ms` / `6.03 ms`).
- **Dual-Model Adversarial Audit (`108-W3`)**: Fresh-context Codex `audit` (`astra + high`) and independent Gemini `research` audit caught and drove fixes for `tools/packaged_smoke/builtin.rs:156` (CI blocker), `live_hud` same-frame `controls.flush` after reload/cooldown + DevTools Perf idle parking + `GamepadEast -> Cancel` + `InputDeviceId` pick isolation, `ViewPanner` out-of-pane coasting theft + `Ctrl`-on-`Ended` pan completion + contact-aware gesture ownership + `end_pinch` return value, `MagneticSnap1D` permutation invariance + high-zoom ULP tolerance, `pane_local_point` adjacent fractional-`f32` edge disjointness, and `SourceDiagnostic`/`OracleFinding`/`#[must_use]` builder polish.
- **Zero Lock-Set Overlap**: Mechanical diff audit confirmed `0` files touched in the Wave 6A/6B core runtime lock set.
