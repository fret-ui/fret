# Plan 111: `fret-cpu` Second-Wave Optimization, `cpui`-Parity Benchmarks & Zero-Copy Native CPU Presentation

- **Status**: In Progress
- **Priority**: P1
- **Tracks**: `111-W0` (Plan & `cpui`-Parity Baseline) → Parallel `111-W1A` (`fret-cpu` L2 Strip Tiling, SDR Linear `u16` Fast Path, No-Op IGN Skip, Occlusion, Shadow Peak Spans, `Xrgb32` Target, `scroll_pixels`, Auto-Threads) ‖ `111-W1B` (`platform/fret-platform-macos` Safe `IOSurface` + `CALayer` + `PurgeableVolatile` Presenter) → `111-W2` (`fret-host` Zero-Copy CPU Presentation, Adaptive Multi-Threading & `cpui`-Parity Scroll Benchmarks) → `111-W3` (Dual-Model Audit, Metal GPU Parity, Visual Proof & Docs)
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Benchmarks](../benchmarks.md), [ADR-0021](../adr/0021-shared-drawlist.md), [ADR-0026](../adr/0026-platform-adapter-layer-and-windows-tsf-ime.md), [Plan 110](./110-fret-cpu-fearless-refactor-and-optimization.md)

## 1. Motivation & First-Principles Diagnosis

Plan 110 achieved **4.9×–12.9×** full-frame speedups and **4,209×** localized cursor damage speedup on `fret-cpu` with `0 B` steady-state heap allocation. Comparing Plan 110 against pure-CPU desktop UI engines (`cpui`, `vello_cpu`, Skia `SkRasterPipeline`) on the same Apple M4 Pro hardware reveals five remaining structural bottlenecks:

1. **No-op per-pixel IGN dithering on exact sRGB8 solid fills**: `Solid::new` in `crates/fret-cpu/src/span.rs` computes non-zero `dither_amp` for opaque `Color::from_srgb8` backgrounds and cards even though `1.4 * sqrt(c)` is strictly smaller than half an sRGB8 quantization step across `[0, 1]`. Consequently, millions of opaque background and card body pixels run scalar `ign(x, y)` instead of vectorized `row.fill()`.
2. **Full-frame `[f32; 4]` working set thrashing L2 and blowing 6K budgets**: Single-threaded renders allocate an entire `width * height * 16 B` linear buffer (`33.2 MiB` at 1080p, `293.6 MiB` at 6K), flushing L2 on every command and exceeding default scratch budgets at 6K.
3. **16 B/px bandwidth & per-pixel float encode on SDR frames**: 95%+ of UI frames are pure SDR (`[0, 1]`, `SrcOver`, no `ColorMatrix`/`CustomMaterial`/`LayerEffect`). A localized **linear premultiplied `[u16; 4]`** (`8 B/px`, 20× finer than the darkest sRGB8 step) strip canvas cuts memory bandwidth in half, turns `src_over` and snapped `GlyphLut` into auto-vectorizable branchless `u32` fixed-point math (`div65535`), eliminates `blur.rs`'s `f32 <-> u16` round-trip, and encodes opaque pixels via a single `LINEAR16_TO_SRGB8` table lookup while maintaining `<= 1 LSB` linear-light GPU parity with `fret-wgpu`.
4. **Overdraw, default single-threading & shadow peak spans**: Full-screen backgrounds still paint pixels completely covered by opaque axis-aligned cards; `SdfQuad` analytical `box-shadow` evaluates `erf7` across flat constant-peak horizontal spans; and `CpuUiRenderer::new()` runs 1T everywhere because `fret-host` has no auto-thread opt-in.
5. **Double-buffered host presentation & missing scroll blit**: `fret-host`'s `CpuPresenter` renders into a retained `Vec<u8>` (`Rgba8Srgb`) and repacks every pixel into `softbuffer`'s `&mut [u32]` (`copy_rgb`). On macOS, a dedicated `platform/fret-platform-macos` `IOSurface` + `CALayer` presenter with `PurgeableVolatile` idle reclamation eliminates both extra copies and lowers idle resident memory; on Windows/Linux `softbuffer`, a safe `CpuTarget::from_xrgb32` target eliminates the duplicate buffer on aged surfaces; and a strict whole-pixel `scroll_pixels` primitive enables bit-exact scroll blitting.

## 2. Hard Invariants

- `crates/fret-cpu` and `crates/fret-host` remain `#![forbid(unsafe_code)]` and `#![warn(missing_docs)]`.
- Zero new third-party dependencies in `crates/fret-cpu/Cargo.toml`.
- All macOS Objective-C / `IOSurface` / `CALayer` FFI is strictly isolated in `platform/fret-platform-macos` behind a safe, non-reentrant API (`tools/check_boundaries.py` enforced).
- `<= 1 LSB` linear-light pixel parity with `fret-wgpu` Metal (`pixel_tests`, `gpu_regressions`, `vello_layer`, preserving existing backdrop box-vs-Gaussian tolerance).
- Bit-identical output between: single-thread vs multi-thread `BandPool`, partial damage vs full repaint, and `scroll_pixels + partial repaint` vs full repaint.
- `0 B` steady-state caller-thread and worker-thread heap allocations across all `cpu-bench` workloads.

## 3. Execution Waves

### `111-W0` — Plan Lock & `cpui`-Parity Baseline (`benches/fret-bench`)
- Lock Plan 111 and register in `docs/plans/README.md`.
- Extend `benches/fret-bench/src/bin/cpu_bench.rs` with `cpui`-parity workloads alongside all 9 Plan 110 workloads:
  - `CpuiHello800x600_2x` (`1600×1200`, `2.0×`, `1T`)
  - `CpuiList6K_2x` (`5528×3320`, `2.0×`, `1T`) & `CpuiList6K_2x_MT4` (`4T`)
  - `CpuiShadowedCards6K_2x_MT4` (`5528×3320`, `2.0×`, `4T`)
- Capture quiet-host Apple M4 Pro before-baseline JSON.

### `111-W1A` — `fret-cpu` Second-Wave Fearless Refactor (Isolated Worktree)
- Skip no-op `ign()` in `Solid::new` when `rgba8(dither(c, amp, -1)) == rgba8(dither(c, amp, +1))` on opaque root fills (matching `world.rs`).
- L2-resident horizontal strip tiling (64 rows / ~1–2 MiB per strip) + zero-alloc reusable CSR strip command binning for both 1T and `BandPool` paths (bounding 6K scratch to single-digit MiB).
- Localized SDR linear premultiplied `[u16; 4]` strip canvas (`clear`, `solid`, `glyph_row`, `paint`, `backdrop_blur`, `encode_row` via exact `LINEAR16_TO_SRGB8` LUT) with automatic `[f32; 4]` fallback for HDR / `ColorMatrix` / `CustomMaterial` / non-`SrcOver` / `LayerEffect`.
- Root opaque axis-aligned occlusion subtraction for full-screen opaque backgrounds (`uncovered` span skip when no intervening backdrop-blur reads the background).
- Horizontal constant-peak span fast path for analytical `SdfQuad` shadows + 4-wide `LayerEffect` Gaussian convolution pass.
- Safe zero-copy `CpuTarget::from_xrgb32(&mut [u32], ...)` target, `CpuUiRenderer::set_auto_threads()` (capped at `min(cores, 4)`), and strict whole-physical-pixel `CpuTarget::scroll_rect_pixels` / `scroll_pixels` helper with bit-exact tests.

### `111-W1B` — `platform/fret-platform-macos` Safe `IOSurface` Presenter (Parallel Worktree)
- Add `IosurfacePresenter` in `platform/fret-platform-macos/src/iosurface.rs` using already-locked `0.3.2` `objc2-core-foundation`, `objc2-core-graphics`, `objc2-io-surface`, and `objc2-quartz-core`.
- Triple-buffered `kCVPixelFormatType_32BGRA` (`sRGB`) `IOSurface` ring on a dedicated flipped `CALayer` sublayer, returning exact `buffer_age`, zero-copy locked `&mut [u8]` paint callback, atomic `CATransaction` commit, and idle `PurgeableVolatile` reclamation (`mark_idle_purgeable`).
- Update `tools/check_boundaries.py` allowlist and add unit/lifecycle tests.

### `111-W2` — `fret-host` Zero-Copy Presentation & `cpui`-Parity Scroll Benchmarks
- Wire macOS `CpuPresenter` in `crates/fret-host/src/cpu/native.rs` to `fret_platform_macos::IosurfacePresenter` (zero-copy `Bgra8Srgb`, automatic `softbuffer` fallback, idle purgeable hook).
- Wire non-macOS `softbuffer` `CpuPresenter` to render directly via `CpuTarget::from_xrgb32` when `buffer.age() >= 1` and `!reblit_on_redraw`.
- Enable `set_auto_threads()` in `SharedCpuContext` / live CPU windows and add `CpuiShadowedCardsScroll6K_2x` (using `scroll_pixels`) to `cpu_bench.rs` plus optional auto-thread support in `gui_bench.rs`.

### `111-W3` — Dual-Model Audit, Metal GPU Parity, Visual Proof & Ship
- Fresh-context Codex `audit` (`astra + high`, structured JSON) + independent Gemini `research` auditor across all Plan 111 diffs; fix all confirmed P0/P1 and high-value P2 findings with regression tests.
- Run full Apple M4 Pro Metal GPU regressions (`pixel_tests`, `gpu_regressions`, `vello_layer`), visual PNG inspection, `wasm32` checks, `fuzz` corpus sweep, quiet-host final benchmarks, doc updates, and full CI gates.
