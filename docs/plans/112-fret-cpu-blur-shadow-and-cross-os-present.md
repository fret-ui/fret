# Plan 112: `fret-cpu` Heavy Blur & Shadow Acceleration and Cross-OS Persistent CPU Presentation

## Context

[Plan 110](./110-fret-cpu-fearless-refactor-and-optimization.md) and [Plan 111](./111-fret-cpu-v2-cpui-parity-and-native-present.md) brought `fret-cpu`'s core UI rasterization to `0.639 ms` (`3,006 Mpx/s`) on `CpuiHello800x600_2x_Xrgb32`, `4.439 ms` (`4,135 Mpx/s`) on `CpuiList6K_2x_MT4`, `2.014 ms` on `DenseTextPage`, and `2.671 ms` on `CpuiShadowedCardsScroll6K_2x`, all at `0 B` steady-state caller allocation under `#![forbid(unsafe_code)]`, with zero-copy `IOSurface` + `CALayer` presentation on macOS.

Two high-leverage gaps remain:

1. **Heavy blur and outer-shadow workloads in `fret-cpu`** (the only remaining `19–22 ms` workloads in `cpu-bench`):
   - `CpuiShadowedCards6K_2x_MT4` (`21.919 ms`): `quad::shadow::blurred_box` recomputes per-shadow constants (`(-sx * sx).exp()`, `(-sy * sy).exp()`, `hypot`/`sqrt`, `erf7(peak)`, spread radii, premultiplied color) on every single pixel, and `Quad::card_edge` bails whenever `shadow_count > 0`, sending every shadow-fringe pixel through generic `paint_clipped` (which also evaluates the card body SDF even outside the card AABB).
   - `BackdropBlurCards` (`19.379 ms` 1T): `Blur::run` uses `[u64; 4]` accumulators and per-pixel clamped `get()` indexing inside both horizontal and vertical loops, blocking LLVM auto-vectorization.
   - `LayerGaussianDropShadow` (`22.009 ms` 1T): `gaussian` runs bounds-checked `load()` per pixel during 2×2 reduction; `convolve` scans all `2r + 1` taps independently without exploiting Gaussian symmetry (`w[r-k] == w[r+k]`); `Filtered::expand` recomputes horizontal `axis(x, w)` float division/clamp/floor for every pixel of every row (`2M+` redundant evaluations at 1080p); and `LayerFilters::apply` composites `0.0`-alpha shadow pixels unconditionally.
2. **Cross-OS persistent CPU presentation symmetry on Windows and Linux X11**:
   - macOS uses `fret_platform_macos::IosurfacePresenter` (`Bgrx8Srgb`, exact `buffer_age`, zero shadow copy). Wayland via `softbuffer` already uses `wl_shm` ring buffers with `buffer.age()` and `present_with_damage`.
   - Windows (`Win32`) and Linux X11 (`Xlib`/`Xcb`) currently fall back to `softbuffer` with `retained: Some(Vec::new())` in `fret-host`, allocating a second full-frame `Vec<u32>`, copying dirty rows every frame, and issuing a full-window blit on every redraw.

## Architecture & First-Principles Design

### Track `112-W1A`: `fret-cpu` Heavy Shadow & Blur Acceleration (`#![forbid(unsafe_code)]`, 100% GPU Parity)
- **Precomputed `PreparedShadow` + `ShadowedCardEdge` (`crates/fret-cpu/src/quad/shadow.rs`, `quad/mod.rs`, `raster.rs`)**:
  - Precompute per-shadow constants (`offset`, `half_adj`, `min_edge`, `inv_s`, per-corner `r1`/`exponent`/`inv_exponent`/`half_erf_peak`, premultiplied color, sharp `RoundBox`) once in `QuadStyle` during `Quad::new` (zero per-pixel `exp()`, `sqrt()`, `erf7(peak)`, or `premultiply()`).
  - Add a specialized `ShadowedCardEdge` path (extending `CardEdge`) for unclipped axis-aligned circular cards with outer blurred shadows: short-circuit card SDF evaluation completely outside the card AABB (`|x| > half_x + aa || |y| > half_y + aa`), short-circuit outer shadow evaluation when the pixel is strictly inside an opaque card (`inner == 1.0 && fill_opaque`), and avoid generic `paint_clipped` branches.
  - Preserve exact GPU-parity output (`pixel_tests`, `pixel_goldens`, `quad::tests`).
- **Branchless 3-Segment `u32` `Blur::run` (`crates/fret-cpu/src/blur.rs`)**:
  - Split horizontal sliding-window blur into `[left_clamp, interior_unclamped, right_clamp]` segments so the interior loop has zero `min`/`max` clamping.
  - Use `[u32; 4]` accumulators whenever `kernel <= 65535` (exact because `u16::MAX * 65535 < u32::MAX`), keeping 4 channels in one 128-bit SIMD vector register.
  - Hoist `leaving_row` and `entering_row` slice indexing outside the inner vertical `x` loop for contiguous auto-vectorized column updates.
- **Fast 2×2 Reduction, Symmetric Paired `convolve`, Precomputed `expand` X-Table & Zero-Alpha Skip (`crates/fret-cpu/src/blur.rs`)**:
  - Fast contiguous interior 2×2 average in `gaussian` for `simple` (SDR/`f32`) inputs.
  - Exploit Gaussian kernel symmetry (`weights[r - k] == weights[r + k]`) in `convolve` (pairing `-k` and `+k` into `(a + b) * w`), halving tap passes and multiplies while preserving exact normalization order.
  - Precompute the `width` entries of `(i, j, u)` into a reusable `LayerFilters` scratch `Vec` once per `Filtered::expand` call.
  - Skip zero-alpha pixels/rows in `LayerFilters::apply` drop-shadow compositing.
- **Benchmarks (`benches/fret-bench/src/bin/cpu_bench.rs`)**:
  - Add `BackdropBlurCards_MT4` and `LayerGaussianDropShadow_MT4` alongside all 16 existing workloads to verify both single-threaded algorithmic gains and 4-thread scaling at `0 B` caller allocation.

### Track `112-W1B`: Windows Persistent `DibPresenter` (`platform/fret-platform-windows`)
- Add safe, non-reentrant `DibPresenter` and `#[non_exhaustive]` `DibFrameMeta` (`width`, `height`, `bytes_per_row`, `buffer_age`) in `platform/fret-platform-windows/src/dib.rs` using existing `windows` GDI bindings (`Win32_Graphics_Gdi`, `Win32_UI_WindowsAndMessaging`; zero new dependencies).
- Backing store: top-down 32-bit `BI_RGB` `CreateDIBSection` (`biHeight = -(height as i32)`) selected into a persistent `CreateCompatibleDC` memory DC, compatible with `CpuPixelFormat::Bgrx8Srgb`.
- Safety & lifecycle invariants:
  - Validate `width`/`height` (`1..=i32::MAX`, `width * 4 <= i32::MAX`, `bytes <= isize::MAX`), `IsWindow(hwnd)`, and non-null `DIBSection` bits pointer.
  - Enforce thread-local non-reentrant `PresentGuard`.
  - Call `GdiFlush()` before exposing `&mut [u8]` to the paint callback; reset `buffer_age = 0` on panic, resize, invalidate, or declined commit.
  - On commit, acquire window DC with RAII `ReleaseDC` guard and issue per-damage-rect `BitBlt(SRCCOPY)` (or full rect when `buffer_age == 0`), advancing `buffer_age = 1`.
  - Expose `reblit(&mut self)` to repaint exposed windows directly from the intact DIB without re-rendering when `buffer_age == 1`.
  - Clean RAII `Drop` restores the previous bitmap before `DeleteObject` and `DeleteDC` (zero GDI handle leaks).

### Track `112-W1C`: Linux X11 Persistent `X11ShmPresenter` (`platform/fret-platform-linux`)
- Add safe, non-reentrant `X11ShmPresenter` and `#[non_exhaustive]` `X11FrameMeta` (`width`, `height`, `bytes_per_row`, `buffer_age`) in `platform/fret-platform-linux/src/shm.rs` using existing `x11rb` (`features = ["shm"]`) and `libc` (already in `Cargo.lock`), registering `fret-platform-linux` in `tools/check_boundaries.py`'s `AUDITED_FFI_ADAPTERS` with `unsafe_op_in_unsafe_fn = "deny"` and isolating all `unsafe` strictly inside `shm.rs`'s RAII SHM buffer.
- Dedicated `x11rb::rust_connection::RustConnection` (zero Xlib/XCB thread contention with `winit`), validating 24/32-bit true-color BGRX/XRGB visual geometry (returning `Err` on exotic visuals so `fret-host` falls back cleanly to `softbuffer`).
- Zero-copy `MIT-SHM` primary path (`memfd_create` + `mmap` + `shm::attach_fd`, or SysV `shmget(IPC_PRIVATE)` + `shmat` + immediate `shmctl(IPC_RMID)` + `shm::attach`) with async `ShmPutImage(..., send_event = true)` and completion sync before the next frame write (`buffer_age = 1` persistent single buffer).
- Automatic `PutImage` fallback over a persistent `Vec<u8>` (`buffer_age = 1`), chunked to stay within `maximum_request_length` when `MIT-SHM` is unavailable (e.g., remote X11).
- Per-damage-rect `ShmPutImage` / `PutImage` commit, `reblit(&mut self)` for exposure redraws, non-reentrant `PresentGuard`, panic-safe `buffer_age = 0` invalidation, and clean RAII detach/unmap/free.

### Track `112-W2`: `fret-host` Integration, Dual-Model Audit & Cross-OS Verification
- Wire `DibPresenter` (`#[cfg(target_os = "windows")]`) and `X11ShmPresenter` (`#[cfg(target_os = "linux")]` on `RawWindowHandle::Xlib | Xcb`) into `crates/fret-host/src/cpu/native.rs`, preserving `Softbuffer` for Wayland (which already has `wl_shm` `buffer.age()` + `damage_buffer`) and lazy fallback on all OSes.
- Handle pure exposure redraws (`reblit` with empty logical damage) without re-rendering or allocating a shadow `Vec<u32>`.
- Run dual-model audit (Codex + Gemini), fix confirmed findings, benchmark before/after on Apple M4 Pro, verify Windows `DibPresenter` & `fret-host` natively on Windows (`ssh win`) and Linux `X11ShmPresenter` & `fret-host` in Linux (`WSL`), update [docs/benchmarks.md](../benchmarks.md), and pass full CI gates (`check_boundaries.py`, `check_docs.py`, `fmt`, `clippy`, `nextest`, WASM gzip budgets).

## Acceptance Criteria
- `CpuiShadowedCards6K_2x_MT4`, `BackdropBlurCards`, and `LayerGaussianDropShadow` achieve substantial measured speedups at `0 B` steady-state caller allocation with 100% `pixel_tests` & `pixel_goldens` parity.
- `DibPresenter` (Windows) and `X11ShmPresenter` (Linux X11) provide safe, non-reentrant, leak-free persistent `Bgrx8Srgb` (`buffer_age = 1`) presentation with per-damage-rect blit, exposure `reblit`, and lazy `Softbuffer` fallback in `fret-host`.
- `crates/` and `kits/` remain `#![forbid(unsafe_code)]`; `platform/fret-platform-windows` and `platform/fret-platform-linux` pass `unsafe_op_in_unsafe_fn = "deny"` and `tools/check_boundaries.py`.
- All local, Windows, Linux, and WASM verification gates pass cleanly.

## Outcome
- **Completed & merged to `main`**:
  - `112-W1A`: `CpuiShadowedCards6K_2x_MT4` `21.897 → 12.517 ms` (`-42.8%`), `BackdropBlurCards` `19.384 → 17.303 ms` (`-10.7%`), `BackdropBlurCards_MT4` `7.399 → 6.483 ms` (`-12.4%`), `LayerGaussianDropShadow` `22.720 → 18.494 ms` (`-18.6%`), `CpuiShadowedCardsScroll6K_2x` `2.932 → 2.716 ms` (`-7.4%`), all `18/18` workloads at `0 B (0)` steady-state caller allocation with identical FNV64 checksums and Metal parity (`292/292` `pixel_tests`, `77/77` `gpu_regressions`, `16/16` `vello_layer`).
  - `112-W1B` & `112-W1C`: Safe persistent `DibPresenter` (`DibError`) on Windows and `X11ShmPresenter` (`X11PresentError`, MIT-SHM + chunked `PutImage`, capped at `i16::MAX` Xorg `MAXSHORT`) on Linux, wired into `crates/fret-host/src/cpu/native.rs` with typed backing-only fallback, coalesced winit exposure recovery, and zero-raster `reblit`.
  - Dual-model audit (Codex + Gemini) findings (coalesced exposure + partial app damage blit, `GdiFlush` benign `FALSE` handling, typed backing vs. reentrancy/dimension error classification, `X11` `i16::MAX` dimension cap, and immediate DIB release on resize) all resolved and verified across macOS, Windows, Linux (WSL), and `wasm32`.
