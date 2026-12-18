# Plan 40: Shared-Element Hero FLIP, Typed Navigation Stack, 3-Channel MTSDF Text & Curved Diegetic HUD

> **Status**: In Progress
> **Scope**: Deliver four orthogonal, zero-dependency core/rendering capabilities identified in `docs/roadmap.md` — cross-node Shared-Element / Hero FLIP transitions in `fret-core`, a hostless typed `NavigationStack<R>` with dirty-state leave guards and focus/scroll restoration in `fret-core`, an opt-in 3-channel MTSDF distance-field atlas (`skrifa`-sourced, `Rgba8Unorm`) for sharp-corner `WorldSpace3D` & high-zoom text in `fret-render` + `fret-wgpu`, and curved cylindrical diegetic 3D HUD projection & pointer arbitration in `fret-core` — plus a full `docs/roadmap.md` status sync reflecting Plans 35–39. Preserves frozen `@fret(1)` syntax, `.fretb`/`.fretpak` ABI v1, `#![forbid(unsafe_code)]`, offline locked builds, and zero new Cargo dependencies or built-in `.wgsl` shaders.

---

## Codebase-Truth Baseline

Verified against `main` (`681dd17cdb`, immediately after Plan 39):
- **Already implemented (skip duplicate work)**:
  - Same-node layout FLIP (`LayoutTransitions` in `crates/fret-core/src/behaviors/motion/flip.rs`, `FlipProjection` in `crates/fret-core/src/spatial.rs`).
  - Infinite-canvas primitives (`ViewPanner`, `ViewGrid`, `SnapGrid`, `SelectionRect`, `SelectionLasso`, `BezierCurve`, `GradientRamp` in `crates/fret-canvas`), node-graph minimap/LOD/alignment (`kits/fret-graph`), and narrow rich-editor geometry (`kits/fret-editor`).
  - Mobile keyboard occlusion & rotation reflow (`crates/fret-host/tests/suite/wave5c_mobile_web.rs`).
  - Single-channel `R8Unorm` EDT distance-field atlas (`crates/fret-wgpu/src/atlas/edt.rs`, `PageKind::Distance`, `fs_distance` in `crates/fret-wgpu/src/shaders/glyph.wgsl`) and planar `WorldUiQuad` ray arbitration (`crates/fret-core/src/input/world.rs`).
- **Confirmed Plan 40 gaps**:
  1. **Cross-node Shared-Element / Hero FLIP (`fret-core`)**: `LayoutTransitions` only tracks geometry changes on the same `NodeId`. Unmounting/re-keying an indicator or card on node A and mounting its successor on node B (tab indicator, segmented pill, dock tab reorder, card-to-detail hero, inventory slot flight) cannot inherit node A's live visual bounds and velocity.
  2. **Hostless Typed Navigation Stack (`fret-core`)**: No typed route history stack with dirty-state leave-guard receipts, token-validated async confirm/cancel, or per-entry focus/scroll restoration exists across `crates/` or `kits/`.
  3. **True 3-Channel MTSDF Distance Atlas (`fret-render` + `fret-wgpu`)**: Single-channel `R8Unorm` EDT rounds sharp corners on Latin and CJK glyph stems under high zoom or close-up oblique `WorldSpace3D`. `fret-render` already links `skrifa` (`OutlinePath`), and `GlyphMaskMeta` bit 3 is free for per-instance multi-channel decoding inside the existing `glyph.wgsl::fs_distance` shader without adding any new `.wgsl` file or dependency.
  4. **Curved Diegetic Mesh HUD Projection (`fret-core`) & Roadmap Sync (`docs/`)**: `crates/fret-core/src/input/world.rs` only supports flat planar `WorldUiQuad` panels; curved cylindrical visor/cockpit/VR HUD arcs have no analytical ray-cylinder intersection, capture continuation, or `WorldPointerRouter` support. Meanwhile `docs/roadmap.md` still shows multiple completed Plans 35–39 deliverables as `[PLANNED]` or `[IN PROGRESS]`.

---

## Plan 40 Wave Roadmap

Tier A runs two strictly crate-disjoint waves in parallel (`P40-W1` in `fret-core` || `P40-W3` in `fret-render` + `fret-wgpu`). Tier B runs two strictly file-disjoint waves in parallel (`P40-W2` || `P40-W4`) after Tier A merges and passes targeted verification. Workers edit and `cargo fmt` strictly inside their owned T0 worktrees; all Cargo compilation, tests, GPU verification, and commits run strictly serially on `main`.

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P40-W1** | Cross-Node Shared-Element / Hero FLIP | `crates/fret-core/src/behaviors/motion/flip.rs`, `crates/fret-core/src/behaviors/motion/mod.rs` (or `motion.rs`), `crates/fret-core/src/lifecycle.rs`, `crates/fret-core/src/spatial.rs`, `crates/fret-core/src/lib.rs`, `crates/fret-core/tests/plan40_shared_flip.rs` | Add `SharedElementKey` and `UiTree::{set_shared_element_key, shared_element_key, capture_shared_element_departure, set_shared_element_transition}` (supporting `FlipMode::Scale` & `FlipMode::Redraw`), bounded same-surface departure snapshots (capturing live mid-flight visual rect + velocity on unmount/hide/re-key), automatic root-to-parent coordinate handoff into `CurveTrack` on target layout, frame-epoch TTL expiry (zero memory leak), `reduced_motion` instant snap, and mid-flight reversal continuity tests | **In Progress** |
| **A** | **P40-W3** | Opt-In 3-Channel MTSDF Distance Atlas (`skrifa` + `glyph.wgsl`) | `crates/fret-render/src/glyph.rs`, `crates/fret-render/src/raster/{mod.rs,msdf.rs,outline.rs,scaler.rs}`, `crates/fret-wgpu/src/{lib.rs,atlas.rs,atlas/page.rs,atlas/edt.rs,renderer/mod.rs,renderer/pipeline.rs,shaders/glyph.wgsl}`, `crates/fret-wgpu/tests/plan40_world_mtsdf.rs` | Add `DistanceFieldMode::{Sdf, Mtsdf}` (`#[non_exhaustive]`, default `Sdf` = 1 B/texel `R8Unorm`, opt-in `Mtsdf` = 4 B/texel `Rgba8Unorm` `PageKind::DistanceMtsdf`), Chlumský sharp-corner edge-colored 3-channel MSDF + exact true-SDF alpha channel generator over bounded `skrifa` contours with automatic EDT fallback for stroked/emboldened/degenerate/over-budget glyphs, per-instance `GlyphMaskMeta` bit-3 decoding in `glyph.wgsl::fs_distance` (`median(r,g,b)` with `a` artifact guard, zero new `.wgsl` files), and real-GPU side-by-side SDF vs MTSDF visual sharpness & VRAM tests | **In Progress** |
| **B** | **P40-W2** | Hostless Typed Navigation Stack with Leave Guards | `crates/fret-core/src/behaviors/navigation.rs`, `crates/fret-core/src/behaviors/mod.rs`, `crates/fret-core/src/lib.rs`, `crates/fret-core/tests/plan40_navigation.rs` | Add hostless `NavigationStack<R>`, `NavigationEntry<R>`, monotonic `NavigationEntryId` & `NavigationGuardToken`, monotonic `NavigationBudget::tighten()`, `NavigationAction` (`Push`/`Pop`/`Replace`/`Reset`/`GoBack`/`GoForward`/`JumpTo`), dirty-state `LeaveGuard` -> `PendingNavigation<R>` confirm/cancel transaction protocol, and per-entry focus/scroll restoration helpers | **Pending** |
| **B** | **P40-W4** | Curved Diegetic Cylindrical HUD & Roadmap Truth Sync | `crates/fret-core/src/input/world.rs`, `crates/fret-core/src/input/mod.rs`, `crates/fret-core/tests/plan40_curved_world.rs`, `docs/roadmap.md`, `docs/plans/README.md`, `docs/plans/40-shared-flip-navigation-mtsdf-and-curved-hud.md` | Add `WorldUiCylinder` (analytical ray-cylinder intersection, inward/outward concave cockpit & convex pillar support, front/back culling, UV-to-logical pixel mapping, drag-capture continuation beyond finite arc edges) + `WorldUiSurface` enum unifying planar `WorldUiQuad` and `WorldUiCylinder` in `WorldPointerRouter`; sync `docs/roadmap.md` `[DONE]` statuses for Plans 35–39 | **Pending** |

---

## Verification & Acceptance Gates

- **Parallel workers**: Edit strictly within disjoint owned files + `cargo fmt` + `git diff --check` inside isolated T0 worktrees (no Cargo builds/tests or git commits inside worktrees).
- **Visual inspection gate (`P40-W3`)**: Capture real RTX 4090 GPU PNG renders comparing `DistanceFieldMode::Sdf` vs `DistanceFieldMode::Mtsdf` on zoomed and oblique `WorldSpace3D` sharp-corner Latin/CJK glyphs and visually inspect every PNG via `read_file`.
- **Adversarial cross-audit**: Post-merge Codex P0/P1/P2 audit covering all 4 waves, with full closure of all confirmed findings before final CI-parity verification.
- **Merged `main` CI-parity gates (strictly serial)**: `cargo fmt --check` (all workspaces), `tools/check_boundaries.py`, `python -m unittest tools/test_check_boundaries.py`, `tools/check_docs.py`, Clippy (`-D warnings` across root, `vello`, `backend-cpu,external-driver`, `kits`, `fuzz`, `ffi`, `bridges/fret-bevy`, `site/wasm-demos`), `rustdoc -D warnings`, `wasm32-unknown-unknown` package checks, full root/GPU/Vello/kits/fuzz/ffi/bevy/settings-starter test suites, and 0-hit privacy/attribution scan before pushing to `origin/main`.
