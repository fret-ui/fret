# Plan 110 — `fret-cpu` Measure-First Fearless Refactor & Performance Optimization

- **Status**: In Progress
- **Priority**: P1
- **Execution Mode**: Measure-First Sequential Waves (`110-W0` standalone `cpu-bench` harness & Apple M4 Pro before-baseline → `110-W1` exact `f32 -> sRGB8` LUT, pre-resolved clip/quad scene, localized spatial-layer damage replay, MTSDF `median3` parity & dense-slot glyph LRU → `110-W2` 9-slice solid/rounded quad span rasterizer, snapped monochrome glyph LUT row blit, precomputed Gaussian/Backdrop blur fast paths, world-space AABB + LUT compositing, opaque root clear elision, reusable `BandPool` & modular file split → `110-W3` after-baseline in `docs/benchmarks.md`, dual-model Gemini+Codex adversarial audit, real Metal GPU pixel parity, WASM & full CI verification)
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Benchmarks](../benchmarks.md), [ADR-0021](../adr/0021-shared-drawlist.md)

## 1. Objective

`fret-cpu` is Fret's `#![forbid(unsafe_code)]`, zero-external-renderer-dependency software rasterizer serving three critical roles:
1. Single-threaded WASM Canvas2D fallback when WebGPU is unavailable;
2. Headless and CPU-only desktop/server rendering (`fret-host`, `examples/settings-starter`);
3. The pixel-accurate reference oracle for `fret-wgpu` parity tests (`pixel_tests`, `small_text_calibration`, `worldspace_dolly`, `plan85_color_editor`).

While `fret-cpu`'s correctness and GPU semantics are strong, its current implementation operates as a scalar pixel-by-pixel shader interpreter. Plan 110 refactors `fret-cpu` from first principles — drawing on proven MIT/Apache-2.0/BSD software rasterizer designs (`tiny-skia`, `vello_cpu`, Fabian Giesen's IEEE-754 bit-indexed `f32 -> sRGB8` table, Skia/Pixman span decomposition) — while preserving `#![forbid(unsafe_code)]`, zero new third-party dependencies, `0 B` steady-state heap allocations, deterministic banded/partial-damage pixel invariance, and `<= 1` LSB GPU parity.

## 2. Hard Invariants

- **`#![forbid(unsafe_code)]` & Zero New Dependencies**: `crates/fret-cpu/Cargo.toml` keeps only `fret-render` and `rustc-hash`.
- **Pixel Fidelity & Determinism**:
  - Banded multi-threaded renders (`threads > 1`) and partial-damage renders MUST produce **bit-identical** output to single-threaded full-frame renders.
  - All existing `fret-cpu` unit/integration tests and `fret-wgpu` real-Metal pixel parity suites (`pixel_tests`, `gpu_regressions`, `vello_layer`, `small_text_calibration`, `worldspace_dolly`, `plan85_color_editor`) MUST pass without loosening tolerances.
  - `TextRenderMode::Mtsdf` is upgraded to match `fret-wgpu/src/shaders/glyph.wgsl` (`median3(r, g, b)` with `abs(msdf - a) > 0.25` guard).
- **Steady-State Memory Discipline**: `0 B` steady-state heap allocations on warmed renders (verified via `allocation-counter`) and unchanged `MAX_WORLD_INTERMEDIATE_BYTES` (`256 MiB`) / `MAX_WORLD_RASTER_PIXELS` (`16 Mpx`) bounds.

## 3. Wave Breakdown

- **`110-W0` (Measure-First `cpu-bench` & Baseline)**:
  - Add a lean `cpu` feature and `cpu-bench` binary in `benches/fret-bench` covering 7 representative workloads at `1920 × 1080` (`1.0×` / `2.0×`):
    1. `SolidCards200`: 200 axis-aligned rounded bordered cards (typical app/studio dashboard);
    2. `DenseTextPage`: 1,500+ snapped monochrome glyphs across clipped rows (editor/table/document page);
    3. `CursorDamageWithShadow`: 2×18 px cursor damage rect on a screen containing an unrelated shadowed toast layer (exercises spatial-layer damage culling);
    4. `BackdropBlurCards`: 6 frosted-glass backdrop-blur cards (`radius = 12 dp`, `saturation = 1.2`) over a multi-card background;
    5. `LayerGaussianDropShadow`: layered drop-shadow & Gaussian blur cards;
    6. `WorldSpacePanel3D`: perspective-projected 3D HUD panel occupying ~25% of a `1280 × 720` viewport;
    7. `SolidCards200_MT4`: 4-thread banded render of `SolidCards200` (measures thread-pool scaling vs per-frame spawn).
  - Capture quiet-host Apple M4 Pro `--release` before-baseline (p50/p95 ms, Mpx/s, steady-state heap alloc bytes).
- **`110-W1` (Foundations: Exact sRGB LUT, Pre-Resolved Scene, Localized Spatial Damage, MTSDF & Dense LRU)**:
  - Replace per-pixel `linear_to_srgb` (`powf(1/2.4)`) in `rgba8()` with an exact IEEE-754 float-bit piecewise-linear LUT (`0` `powf`, exhaustively verified across `[0.0, 1.0]`).
  - Pre-resolve `Clip` geometry + strict interior axis-aligned `inner_rect` once in `Scene::prepare` (`clip.rs`), eliminating per-pixel `list.resolve_clip` + `RoundBox::from_clip` and skipping clip checks when a draw lies inside `inner_rect`.
  - Store prepared `Quad` instances in `Scene` so `Quad::new` runs once instead of twice per command.
  - Replace the global `replay_halo` cliff for spatial `LayerEffect`s with exact intersection-based damage expansion (fixed-point per dirty rect) so unrelated spatial layers never trigger full-screen replays.
  - Implement true `MtsdfRgba8` `median3(r, g, b)` + `abs(msdf - a) > 0.25` parity in `glyph/mask.rs`.
  - Refactor `CpuGlyphCache` to a dense slot-indexed LRU (`Vec<Slot>` + `FxHashMap<MaskKey, u32>`) reducing 4–5 hash lookups per hit to 1.
- **`110-W2` (Span Rasterizer, Blur/World Fast Paths, Reusable `BandPool` & Modularization)**:
  - Add `span.rs`: 9-slice interior/perimeter decomposition for axis-aligned `SdfQuad`s with precomputed constant IGN dither amplitude (zero `sqrt`/`div` per pixel) and 4-wide slice loops for LLVM NEON/SSE2/WASM-SIMD auto-vectorization; incremental `local_x += dx` stepping on general quads.
  - Add snapped monochrome glyph LUT row-span blitting (`[Pixel; 256]` premultiplied LUT per run color/strength/gamma/transfer, zero per-pixel division/powf/clip walk).
  - Optimize `blur.rs`: precompute 1D Gaussian kernel weights once per pass, skip `karis()` on SDR pixels (`max(r, g, b) <= a`), pre-quantize horizontal rows once in `Blur::apply()`, and eliminate per-pixel 64-bit integer divisions with exact fixed-point reciprocal math.
  - Optimize `world.rs`: compute conservative projected screen-space AABB for `render_world`, fast-fill exterior clear pixels, and replace 12 `powf(2.4)`/pixel with `SRGB8_TO_LINEAR` + `linear_to_srgb8` LUTs.
  - Eliminate `Canvas::reset` double-write, elide root canvas clear when a full-coverage opaque background quad covers the replay rect, and replace per-frame `std::thread::scope` spawning with a safe reusable `BandPool` (`threads.rs`).
  - Split oversized `lib.rs` (1,233 LOC) and `quad.rs` (1,244 LOC) into cohesive modules (`world.rs`, `threads.rs`, `clip.rs`, `span.rs`, `quad/{mod,sdf,shadow,gradient,pattern}.rs`).
- **`110-W3` (Before/After Benchmarks, Dual-Model Audit & Full Verification)**:
  - Re-run `cpu-bench` on the same Apple M4 Pro host and record verified before/after numbers in `docs/benchmarks.md`.
  - Run fresh-context Codex `audit` (`astra + high`, JSON) + independent Gemini `research` audit, fix all confirmed P0/P1 and high-value P2 issues.
  - Run `fret-cpu` tests (including `0 B` alloc & bit-exact partial/banded parity), real Metal `fret-wgpu` parity suites, WASM checks (`fret-cpu`, `fret-host`, `site/wasm-demos`), Clippy/Rustdoc `-D warnings`, boundaries, and all 13 CI `fmt` manifests.
