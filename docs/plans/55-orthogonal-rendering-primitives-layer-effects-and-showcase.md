# Plan 55: Orthogonal Rendering Primitives, Unified `LayerEffect`, Scroll Progress & Expressive Showcase

- **Priority**: P1
- **Status**: Completed (Merged to `main`; `P55-W1`..`P55-W4`, independent Codex adversarial audit, and 14 P2 closure fixes complete)
- **Execution Mode**: Tier A (`P55-W1` || `P55-W2`) -> Tier B (`P55-W3` || `P55-W4` + Audit Closure), strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [UI Semantics Matrix](../ui-semantics-matrix.md), [Language Spec](../fret-language-spec.md), [Component Craft Standards](../component-craft-standards.md)

## Motivation

Fret's `DrawList` already ships analytical multi-shadow & Oklab-gradient `SdfQuad`, `GlyphRun`, `Sprite` (`sampling: .nearest` / 9-slice / radial sweep), `ExternalTexture`, `CustomMaterial` WGSL shaders, `BackdropBlur`, 2.5D transforms, `RenderSlot`, and subtree `BlendMode::DstIn` alpha masking with CPU/GPU parity. Before v1.0 release, a horizontal audit reveals a small set of **strictly orthogonal, high-leverage rendering primitives** that unify App, Studio, and Game HUD needs without breaking `size_of::<DrawCmd>() <= 64`, `BUILTIN_WGSL_MANIFEST` (`<= 5` built-in `.wgsl` files), or zero steady-state frame allocations:

1. **Symmetric Masking & Contrast Blending (`DstOut`, `SrcIn`, `Difference`, `Exclusion`) + Mask Ergonomics**:
   - `DstIn` handles positive alpha cut-ins, while symmetric `DstOut` unlocks cutouts/spotlights/badge notches and exact dual-tone waterline splits without inverted textures; `Difference` and `Exclusion` enable contrast-adaptive reticles, rulers, and inverted overlays.
   - Declarative mask ergonomics (`mask: .clip | .invert` / semantic shorthand over isolated `DstIn`/`DstOut` layers) avoid forcing authors to memorize raw Porter-Duff algebra while keeping one canonical `PushLayer` ABI.
2. **Unified `LayerEffect` Fearless Refactor (`color_matrix` + foreground `blur` + contour `drop_shadow`)**:
   - Replacing `DrawCmd::PushLayer`'s standalone `color_matrix: Option<ColorMatrixId>` with an orthogonal `effect: Option<LayerEffectId>` side-table cleanly adds foreground subtree Gaussian/Kawase blur (`filter: blur(...)`) and true alpha-contour `drop_shadow` (essential for non-rectangular badges, icons, and Game HUD outer glow) while reusing the existing scratch-layer and blur pipelines across `fret-wgpu` and `fret-cpu`.
3. **Continuous-Curvature Squircle Corners (`corner_smoothing`), Single-Pass Gradient Text & Gradient Borders**:
   - `corner_smoothing: Ratio` (`0.0` exact circular arc, `0.6` G2 squircle) upgrades `SdfQuad` and `ClipBox` visual craft with zero extra passes.
   - Single-pass gradient fills on `GlyphRun` and `border_gradient` on `SdfQuad` reuse existing `Gradient` aux buffers with zero offscreen-layer cost.
4. **Scroll-Driven Progress Binding (`scroll.progress_x` / `scroll.progress_y`)**:
   - Closes the [UI Semantics Matrix](../ui-semantics-matrix.md) backlog item: normalized `0.0..=1.0` scroll progress evaluated at paint/transform time (0 layout passes), pairing directly with `DstIn` scroll-edge fade masks and sticky chrome.
5. **Expressive Showcase & Attributed Reference Examples**:
   - Proves the entire stack end-to-end with interactive examples and CPU/GPU parity goldens, including an interactive **Pixel Art Water Tracker** showcase inspired by Aadi Chowdhury's design (`https://x.com/AadiChowdhury7/status/2134355586468684206`), with clear source attribution preserved in example code and documentation.

## Non-Goals (Guardrails)

- Keep stylized procedural effects (fluid simulation, Bayer dithering, holographic/ink shaders) strictly in host-supplied `@material` (`CustomMaterial` WGSL), `ExternalTextureDesc` (`sampling: .nearest`), `VelloLayer`, or `Painter2D` — never add bespoke effect shaders to `BUILTIN_WGSL_MANIFEST`.
- Never introduce cross-node DAG mask references (`mask_ref: &other`) that break tree paint order or dirty-rect invalidation.
- Preserve `size_of::<DrawCmd>() <= 64`, `unsafe_code = "forbid"`, zero steady-state frame allocations, and strict CPU (`fret-cpu`) / GPU (`fret-wgpu`) pixel parity.

## Wave Plan

### `P55-W1`: Symmetric Porter-Duff / Contrast `BlendMode`, Mask Ergonomics & Unified `LayerEffect` (`fret-render`, `fret-core`, `fret-wgpu`, `fret-cpu`, `fret-compiler`, `fret-data`)
- Extend `BlendMode` with `DstOut`, `SrcIn`, `Difference`, and `Exclusion` (full CPU/GPU parity, backdrop-layer underlay restore parity for `DstOut`, damage tracking, and DSL keyword plumbing).
- Add ergonomic declarative mask authoring syntax over the single canonical `PushLayer` ABI (zero legacy compat shims).
- Fearlessly refactor `DrawCmd::PushLayer` from `color_matrix: Option<ColorMatrixId>` to `effect: Option<LayerEffectId>` backed by a reusable `DrawList` side-table carrying `color_matrix`, foreground `blur_radius`, and alpha-contour `drop_shadow` (`offset`, `blur`, `color`); reuse the existing `BackdropBlur` separable/Kawase blur pipeline and scratch target pool in `fret-wgpu` and matching software pass in `fret-cpu`.
- Add CPU/GPU parity pixel tests and zero-allocation steady-state assertions covering nested layers, empty/zero-opacity masks, backdrop interaction, and `DrawCmd <= 64B` static assertion.

### `P55-W2`: Squircle `corner_smoothing`, Single-Pass Gradient Text & `border_gradient` (`fret-render`, `fret-core`, `fret-wgpu`, `fret-cpu`, `fret-compiler`, `fret-data`)
- Add `corner_smoothing: f32` (`0.0..=1.0`, default `0.0`) to `SdfQuad` and `ClipBox` in both `sdf_quad.wgsl` and `fret-cpu`, preserving exact circular arc output at `0.0` and smooth G2 superellipse transitions up to `1.0`.
- Add optional `GradientId` text fill on `GlyphRun` (`glyph.wgsl` + `fret-cpu`), sampling the existing `Gradient` aux buffer in a single pass with zero offscreen layers (preserving `color` fast path and outline/shadow composition).
- Add optional `border_gradient` on `SdfQuad` (`sdf_quad.wgsl` + `fret-cpu`), reusing the existing gradient aux buffer for metallic/glowing/accent borders in the same single draw call.
- Plumb all three properties cleanly through `fret-compiler`, `fret-loader`, `fret-data`, and `fret-core`, plus CPU/GPU parity tests.

### `P55-W3`: Scroll-Driven Progress Binding (`scroll.progress_x` / `scroll.progress_y`) (`fret-core`, `fret-data`, `fret-compiler`)
- Expose bounded, read-only normalized `0.0..=1.0` scroll progress projections for scroll viewports evaluated without triggering layout re-runs.
- Verify 120Hz paint-only updates with zero layout passes and zero steady-state allocations; wire an example/recipe demonstrating auto-hiding `DstIn` top/bottom scroll-edge fade masks.

### `P55-W4`: Expressive Rendering Showcase Examples, Reference Attribution & GPU Goldens (`crates/fret-host/examples/`, `registries/stories/`, `kits/fret-ui-assets/`)
- Build a runnable interactive **Pixel Art Water Tracker** example (`crates/fret-host/examples/water_tracker/`) demonstrating:
  - Squircle card (`corner_smoothing: 0.6`), crisp typography, circular undo & pill `+ 250 ml` action buttons;
  - Host 1D heightfield wave simulation + pouring jet + Bayer-dithered water + koi sprite rendered via low-res RGBA texture (`ExternalTextureDesc` + `sampling: .nearest`) or `@material` WGSL shader;
  - Tilting/bobbing odometer readout (`1.25 L` -> `2.00 L`) and right-side scale ticks split cleanly along the exact pixelated waterline via `isolation: .isolate` + `DstIn`/`DstOut` masking;
  - Explicit inspiration & attribution credit to Aadi Chowdhury (`https://x.com/AadiChowdhury7/status/2134355586468684206`) in the example source header, README/doc entry, and story description.
- Add concise rendering-primitive showcase stories & real-GPU golden regressions covering `DstOut`, `Difference`/`Exclusion`, foreground `blur` & `drop_shadow`, `corner_smoothing`, gradient text, `border_gradient`, and `scroll_progress`-driven edge fade.
- Update [UI Semantics Matrix](../ui-semantics-matrix.md) and [Core Contracts](../contracts.md) to reflect all completed primitives.

## Acceptance Gates
- `size_of::<DrawCmd>() <= 64` and `BUILTIN_WGSL_MANIFEST` (`<= 5` files) preserved and verified by `tools/check_boundaries.py`.
- Real-GPU `pixel_tests`, `pixel_goldens`, and CPU/GPU parity tests green with visual inspection of every new rendered PNG via `read_file`.
- Interactive `water_tracker` example builds, runs headless verification frames with 0 steady-state allocations, and preserves explicit attribution (`https://x.com/AadiChowdhury7/status/2134355586468684206`).
- Full CI-parity workspace gates (`fmt`, `clippy`, `rustdoc`, `nextest`, `wasm32`, `ffi`/`bevy`/`wasm-demos`, `check_boundaries.py`, `check_docs.py`) and independent fresh-context adversarial audit closed before push.
