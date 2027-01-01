# Plan 110 — `fret-cpu` Measure-First Fearless Refactor & Performance Optimization

- **Status**: Completed (Merged to `main`)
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
  - Quiet-host Apple M4 Pro `--release` `cpu-bench` recorded in `docs/benchmarks.md`: `SolidCards200` `143.75 → 11.15 ms` (**12.89×**, 90 FPS), `SolidCards200_MT4` `38.23 → 3.15 ms` (**12.15×**, 318 FPS / `659.1 Mpx/s`, `680 B → 0 B`), `DenseTextPage` `53.44 → 6.50 ms` (**8.22×**, 154 FPS), `CursorDamageWithShadow` `117.85 → 0.028 ms` (**4,209×**, bit-exact show/hide cursor toggle parity), `BackdropBlurCards` `188.11 → 19.93 ms` (**9.44×**), `LayerGaussianDropShadow` `134.00 → 27.25 ms` (**4.92×**), `WorldSpacePanel3D` `36.94 → 3.48 ms` (**10.61×**, `200 B → 0 B`), plus `2.0×` HiDPI coverage (`DenseTextPage_2x` `6.66 ms`).
  - Fresh-context Codex `audit` (`astra + high`, JSON) + independent Gemini `research` audit surfaced 0 P0, 6 confirmed P1s (linear budget on spatial damage fixed-point expansion, exact CPU/GPU texture upload parity, RAII unwind state recovery in `render_world`/`render_with_budget`, `staged` partial-damage stats & distant non-spatial layer deferral, cold-cache SDF/MTSDF probe bounds on `DstIn`/`SrcIn` layers, 32-bit checked spatial canvas dimensions) and 7 high-value P2s (`size_of::<Quad>() <= 96` side-table storage, disjoint nested spatial mask short-circuit, `BandPool` sparse packing / `set_threads(1)` / poison-safe `Drop` / multi-panic drain, ill-conditioned projection matrix fallback, stack `[f32; 25]` Gaussian weights, `set_max_bytes(0)` clearing `last_font`, and `cpu-bench` cursor parity + `2.0×` HiDPI); all 13 findings were fixed with regression tests (`109/109` `fret-cpu` tests).
  - Verified all `378/378` real Apple M4 Pro Metal GPU tests (`pixel_tests`, `gpu_regressions`, `vello_layer`, `--run-ignored all`), WASM (`fret-cpu`, `fret-host`, `site/wasm-demos`), `fuzz` CPU corpus, Clippy/Rustdoc `-D warnings`, `check_boundaries.py` (`210/210`), `check_docs.py`, and all 13 CI `fmt` manifests.
