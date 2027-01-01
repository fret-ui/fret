# Rendering calibration

The reference runs used Windows, Vulkan, an NVIDIA GeForce RTX 4090 (driver
621.47), and the locked renderer dependencies. Set `FRET_RENDER_CALIBRATION_DIR`
to an artifact directory to write the comparison PNGs. The test assertions run
with or without the export.

## Small text at 96 DPI

The fixture uses bundled Inter Regular, one physical pixel per logical pixel,
and four horizontal raster phases from 0 to 0.75 px in 0.25 px increments. It
renders `H O I l 1 0 8 e` at 11, 12, 13, and 14 px on the three surfaces below.
For an alpha parity control it renders the same glyphs over transparent black.
CPU output starts as straight sRGB RGBA. The parity check converts it to the
GPU's premultiplied-linear RGB encoded in sRGB before comparing the bytes.

| Surface (foreground) | Weakest `H` stem contrast at 11 / 12 / 13 / 14 px (CPU / GPU when different) | Weakest `O` stem contrast | Narrowest `O` counter | Maximum alpha / RGB error |
| --- | --- | --- | --- | --- |
| Light `#FAFAFA` (`#18181B`) | 101 / 117 / 117 / 131 | 101 / 118 / 117 / 133–132 | 4 px | 1 / 2 LSB |
| Dark `#09090B` (`#F4F4F5`) | 166 / 179 / 179 / 189 | 166 / 180 / 179 / 190 | 4 px | 1 / 1 LSB |
| Translucent `#18181BCC` (`#F4F4F5`) | 155 / 168 / 168 / 177–178 | 155 / 168 / 168 / 178 | 4 px | 1 / 2 LSB |

Contrast is the weakest sampled 8-bit luma difference from paper across the
four phases. The fixture gates alpha at 1 LSB, the dark RGB path at 1 LSB, and
light and translucent RGB at 2 LSB to account for the blend and output
quantization delta. The worst 11–14 px light row had 69 pixels over 1 RGB LSB
out of 8,448. The worst translucent row had 4. The counter and stem probes
gate the small-size geometry as well as the pixel agreement.

Keep the existing Windows grayscale parameters (gamma 1.8, contrast 0.5).
Relative to the neutral curve, the maximum coverage changes were 18 alpha
LSB for light and 52–53 alpha LSB for dark or translucent. The existing curve
preserved both stems and the counter at all measured sizes and phases.

`small-text-100dpi.png` places CPU on the left and GPU on the right. Surface
bands run light, dark, translucent. Within each band the smallest size is on
top and phases increase left to right. [Calibration test](../crates/fret-wgpu/tests/pixel_tests/small_text_calibration.rs)

### Native Windows reference

DirectWrite and Direct2D 10.0.26100.9949 drew the same bundled Inter glyphs at
the fixture's positions and phases on a 96 DPI WIC target. The opaque surfaces
used the default RGB ClearType mode (gamma 1.8, enhanced contrast 0.5), and
the translucent surface used grayscale (default grayscale contrast 1.0).
Light and dark each had 4,873 pixels with unequal red and green channels.
The translucent sample had zero. Two runs produced byte-identical PNGs.

| Surface | DirectWrite weakest `H` stem at 11 / 12 / 13 / 14 px | Weakest `O` stem | Narrowest `O` counter at 11 / 12 / 13 / 14 px |
| --- | --- | --- | --- |
| Light | 110 / 125 / 125 / 148 | 110 / 129 / 123 / 136 | 4 / 4 / 4 / 4 px |
| Dark | 164 / 176 / 176 / 192 | 164 / 179 / 175 / 185 | 3 / 4 / 4 / 4 px |
| Translucent | 158 / 158 / 158 / 192 | 158 / 175 / 175 / 183 | 4 / 4 / 4 / 5 px |

For the native comparison, straight RGBA PNGs from both renderers were
converted to premultiplied linear RGB encoded in sRGB before taking luma.
The conversion includes quantization from Direct2D's byte-space PBGRA
target. Light ClearType stems were 3–17 LSB stronger than Fret's.
The dark 11 px native counter was 3 px wide, and the translucent 14 px
native counter was 5 px wide. Fret measured 4 px in both samples. The
combined measurements favor retaining the current grayscale calibration.

## World-space camera dolly

The fixture renders 48 ppem Inter `T` and `H` through the same perspective
`WorldSpace3D` pass using a fixed grayscale bitmap strike, SDF, or MTSDF. At
each checkpoint it compares coverage with an 8× raster-density CPU outline
reference. The scale in the table is the projected pixel density at panel
center before yaw. Each representation renders 49 camera poses, with eight
increments per transition. The last transition animates yaw to 45° at 6×.

| Scale / yaw | Bitmap corner MAE (T / H) | SDF corner MAE (T / H) | MTSDF corner MAE (T / H) | Worst stem IoU (bitmap / SDF / MTSDF) |
| --- | ---: | ---: | ---: | ---: |
| 0.35× | 5.65 / 11.02 | 7.92 / 11.52 | 3.10 / 9.59 | 0.500 / 0.500 / 0.500 |
| 0.75× | 13.28 / 11.66 | 11.02 / 12.01 | 11.19 / 8.62 | 0.875 / 0.750 / 0.750 |
| 1.0× | 10.29 / 7.70 | 12.13 / 8.72 | 7.57 / 4.89 | 0.800 / 0.800 / 0.800 |
| 2.0× | 18.17 / 16.69 | 11.05 / 10.57 | 5.30 / 5.86 | 0.833 / 0.944 / 0.944 |
| 4.0× | 39.03 / 37.77 | 22.92 / 22.98 | 3.51 / 2.20 | 0.833 / 0.944 / 0.972 |
| 6.0× | 35.81 / 32.48 | 32.15 / 30.36 | 6.29 / 7.60 | 0.849 / 0.926 / 0.963 |
| 6.0× / 45° | 37.79 / 37.68 | 30.58 / 28.34 | 4.48 / 4.70 | 0.844 / 0.955 / 0.969 |

Corner MAE measures absolute alpha error in LSB around outline vertices. Stem
IoU compares the thresholded stem footprint with the reference. At 6× / 45°,
the lowest solid-stem recall was 0.900 for bitmap, 0.955 for SDF, and 1.000
for MTSDF.

| Representation | Cold atlas payload (bytes) | Resident atlas texture (bytes) | Upload bytes across 49 dolly poses |
| --- | ---: | ---: | ---: |
| Bitmap | 2,183 | 1,048,576 | 0 |
| SDF | 4,067 | 1,048,576 | 0 |
| MTSDF | 16,268 | 4,194,304 | 0 |

Select a representation from the panel's expected maximum magnification and
prewarm it before moving the camera. At up to 1×, use a bitmap when a native
strike is available. At more than 1× through less than 4×, use SDF. At 4× and
above, opt in to MTSDF when crisp corners justify 3 MiB more atlas residency
on the reference device. The 4× MTSDF corner error was 2.20–3.51 LSB versus
22.92–22.98 LSB in SDF, and its minimum stem IoU also improved. Default to
SDF for unclassified panels. Keep raster scale and field mode fixed during a
dolly. The zero-upload result covers camera motion over already-resident
glyphs with zero rerasterizations and zero instance uploads.

`worldspace-dolly-tiers.png` places representations top to bottom and
checkpoints left to right in table order. [Dolly test](../crates/fret-wgpu/tests/pixel_tests/worldspace_dolly.rs)

## Vector backend evaluation

The Windows reference uses a 512 × 256 transparent target and a fixed
`DrawList` of 32 fills across two distinct paths. `fret-cpu` redraws the full
surface on one CPU thread. The Vello path encodes the same fills into a sparse-
strip layer, publishes its texture, and composites it in one Fret draw. The
median uses 21 full redraws after four warm-up frames. Vello timing includes
scene encoding, composition, submission, and queue completion. SVG parsing
and pixel readback are outside the timed interval.

| Backend | Median full redraw | Deterministic work |
| --- | ---: | --- |
| `fret-cpu` | 6,275.30 µs | 32 commands, 131,072 target pixels |
| `vello_gpu` Sparse Strips | 994.90 µs | 32 path fills, 1 composite draw, 524,288-byte layer texture |

Both renderers produced identical repeat frames within their own backend.
All 64 interior and hole probes were within 2 LSB of expected values. Mean
absolute alpha error between the backends was 0.3474 LSB over the full image.
These timings describe the full vector redraw at this resolution and device.
[Vector backend test](../crates/fret-wgpu/tests/vello_layer/vector_backend_calibration.rs)

The root lockfile resolves `vello_gpu 0.5.0` and `wgpu 30.0.2`. Its
`wgpu ^30` requirement resolves to the same crate as Fret, so the sparse-strip
layer uses Fret's device and queue. `vello_cpu 0.5.0` uses the same
`vello_common ^0.5.0` types, supports Rust 1.89 and up, and rasterizes through a
CPU `RenderContext` to a software pixel target. It has no `wgpu` handle
dependency. It is a candidate for a software vector layer. Adopting it as
the software renderer would require coverage for Fret's `DrawList` primitives,
damage regions, and color and alpha compositing. Keep `fret-cpu` for the
software path and the existing optional sparse-strip GPU layer. The Cargo
lockfiles remain identical.
[GPU manifest](https://docs.rs/crate/vello_gpu/0.5.0/source/Cargo.toml) · [CPU manifest](https://docs.rs/crate/vello_cpu/0.5.0/source/Cargo.toml) · [CPU API](https://docs.rs/vello_cpu/0.5.0/vello_cpu/)

## Apple Silicon Metal cross-architecture calibration

The same calibration suites were measured on macOS with an **Apple M4 Pro**
(`IntegratedGpu`, Metal backend, `transient_saves_memory = Some(true)`, quiet
host, Rust `1.100.0`).

- **Small text at 96 DPI (matched `gamma = 1.8, contrast = 0.5`)**: across all
  12 surface × size cases (`Light`, `Dark`, `Translucent` × `11–14 px`), Metal
  achieved **`0 LSB`** maximum alpha parity error against `fret-cpu`,
  **`1 LSB`** maximum premultiplied RGB error, and **`0`** pixels above 1 LSB
  (matching every stem contrast and 4 px `O` counter probe).
- **World-space camera dolly**: MTSDF, SDF, and bitmap metrics matched the
  Windows Vulkan reference closely (`4×` MTSDF corner MAE `3.51 / 2.20 LSB`,
  `6× / 45°` MTSDF `4.58 / 4.69 LSB` vs. `4.48 / 4.70 LSB` on RTX 4090) with
  `0 B` atlas uploads across all 49 poses.
- **Vector backend (`vello_gpu` Sparse Strips on Metal)**: on the identical
  `512 × 256` 32-path benchmark (`21` samples after `4` warm-up frames),
  `fret-cpu` measured **`4,019.62 µs`** median and `vello_gpu` Sparse Strips
  measured **`843.00 µs`** median (**4.77×** faster than CPU), with the exact
  same **`0.3474 LSB`** full-image alpha MAE.
- **Cross-OS App golden tolerance (`170 / 174` pass on macOS)**: when running
  `kits/fret-ui-assets --features registry-goldens --test gpu_goldens` on macOS
  against Windows RTX 4090 fixtures, 170 of 174 tests pass unchanged (including
  all dark, high-contrast, pine-light, Studio, Game HUD, and CPU/GPU parity
  tests). Five light-surface App captures (`app-light`, `app-rtl`,
  `app-export-preview`, `app-list-detail`, `app-preferences-workbench`) exceed
  `GoldenTolerance { max_channel_delta: 3, max_differing_pixels: 96 }` by
  `112–409` anti-aliased glyph-edge pixels (`0.021%–0.039%` of frame area,
  `max_delta = 6 LSB`). Because `GoldenRenderer::new` fixes `gamma = 1.8,
  contrast = 1.0` and `ColorTransfer::Srgb` on both OSes, these edge deltas are
  not explained by `GammaParams::platform_default()`; isolating the remaining
  cross-platform difference requires a paired capture from the same revision on
  Windows and macOS. Keep Windows baselines authoritative and do not overwrite
  them from macOS runs.

## Reproduction

```sh
cargo nextest run --locked -p fret-wgpu --test pixel_tests -E 'test(/^(small_text_calibration|worldspace_dolly)::/)' --no-capture
cargo nextest run --locked -p fret-wgpu --features vello --test vello_layer -E 'test(/^vector_backend_calibration::/)' --no-capture
```
