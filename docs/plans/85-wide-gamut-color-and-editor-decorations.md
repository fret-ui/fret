# Plan 85: Wide-Gamut Color Pipeline, OKLCH Gradients, Procedural Underlines & CodeMirror-Grade `fret-editor` Decorations

## Status

- **Priority**: P1
- **Status**: Completed (Merged to main)
- **Scope**:
  - **Phase A (`fret-render`, `fret-wgpu`, `fret-cpu`, `fret-core`)**: Wide-gamut D65 color SSOT (`Gamut::{Srgb, DisplayP3, Rec2020}`), exact CIE XYZ / OKLab / OKLCH conversions, generalized analytic cubic + Halley cusp gamut mapping (`gamut_cusp`, `max_chroma`, `map_to_gamut`), WCAG 2.1 + APCA `0.0.98G-4g` contrast engine (`measure_contrast`, `suggest_contrast_lightness`), and inline `GradientColorSpace::Oklch` packed into the free `space_bits = 3` slot with zero ABI growth and CPU/GPU parity across quad fills, border gradients, and glyph gradients.
  - **Phase B (`fret-render`, `fret-wgpu`, `fret-cpu`, `fret-core`)**: Zero-ABI-growth procedural anti-aliased wavy, dotted, and dashed underlines packed into free `QuadInstance::effects[0]` and `effects[1]` bits (`QuadInstance == 64 B`, `DrawCmd <= 64 B`, `QuadPaint == 40 B` unchanged), plus a sparse `0 B/node` paint-only `TextDecorationOverlay` seam on `UiTree` with `O(log L)` viewport line clipping, `0 B` steady-state rendering, zero Parley reshapes, and `RichTokenVisual::Inlay`.
  - **Phase C (`kits/fret-editor`)**: CodeMirror 6-grade `ChangeDesc` / `ChangeSet` / `EditorTransaction` with associative composition and `map_pos` / `map_pos_opt`, chunked `Arc`-backed `RangeSet<D>` (`CHUNK_SIZE = 64`, relative chunk offsets for `O(1)` `Arc` sharing before and after edits, `O(log N + v)` `0 B` viewport queries), `Decoration::{Mark, Line, Widget}`, and `ViewportProjection` wiring directly into `UiTree::update_text_decorations` with `0 B` steady-state allocations.
- **Authoritative References**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0021 (Shared DrawList)](../adr/0021-shared-drawlist.md), [ADR-0022 (Caller-Owned GPU Pass)](../adr/0022-caller-owned-gpu-pass.md)

## Architecture & Exact Bit Layouts

### Phase A: Wide-Gamut Color SSOT & Inline OKLCH Gradients

1. **Color SSOT (`crates/fret-render/src/color.rs`, re-exported via `oklab.rs`)**:
   - **D65 3×3 Matrices**: Exact CSS Color 4 chromaticities for `Gamut::Srgb`, `Gamut::DisplayP3`, and `Gamut::Rec2020` ↔ CIE XYZ (D65) ↔ LMS ↔ OKLab/OKLCH, keeping `linear_srgb_to_oklab`, `oklab_to_linear_srgb`, and `oklch_gradient_stop` bit-compatible with existing tests.
   - **Multi-Root Analytic Cubic + Halley Gamut Solver**:
     - Along a constant hue `(cos h, sin h)`, linear RGB in any gamut $G$ satisfies $R_c(L, C) = L^3 f_c(S)$ where $S = C/L$ and $f_c(S) = w_{c0}(1 + k_l S)^3 + w_{c1}(1 + k_m S)^3 + w_{c2}(1 + k_s S)^3$.
     - Retaining **all** valid non-negative real roots across all 6 channel face cubics ($f_c(S) = 0$ and $f_c(S) = L^{-3}$ via depressed cubic seeding, local-extrema grazing seeds, and Halley/damped-Newton refinement) and evaluating every open interval between consecutive roots distinguishes the neutral-connected boundary from true `max_chroma` (largest feasible `C`) even where non-convex OKLCH slices re-enter the RGB cube (such as near sRGB blue at `L ≈ 0.45, h ≈ 264.1°`), achieving `<= 1e-9` linear RGB boundary residuals across all three gamuts (`Srgb`, `DisplayP3`, `Rec2020`).
     - `map_to_gamut(oklch, gamut)` projects onto the largest feasible chroma `C <= input.c` while preserving `L` and `h` (strictly monotonic across all hues and gamuts, zero black-clipped voids, strictly in-gamut inputs untouched).
   - **Contrast SSOT**: `wcag_contrast_ratio`, `apca_lc` (`0.0.98G-4g`: black on white = `CR 21.0`, `Lc +106.04`; white on black = `CR 21.0`, `Lc -107.88`, sanitizing negative/non-finite inputs), `measure_contrast` (requiring an opaque finite backing surface and preserving extended linear wide-gamut channels during alpha compositing before luminance evaluation), `WcagGrade`, `ApcaLevel`, `ContrastReport`, and `suggest_contrast_lightness` backed by analytic `map_to_gamut`.
2. **Inline `GradientColorSpace::Oklch` (Zero ABI Growth)**:
   - `crates/fret-wgpu/src/renderer/quad_style.rs::write_gradient` packs `GradientColorSpace::Oklch` into the previously unused 2-bit slot `space_bits = 3` (`(packed >> 12) & 3`: `0 = Linear`, `1 = Srgb`, `2 = Oklab`, `3 = Oklch`), storing premultiplied `oklch_gradient_stop` Lab stops with zero extra aux words.
   - `mix_oklch_lab` is promoted into `PRIMITIVE_SHADER_PRELUDE` (`crates/fret-wgpu/src/renderer/primitive_shader.rs`) so inline quad fills (`sdf_quad.wgsl`), border gradients (`sdf_quad.wgsl`), glyph gradients (`glyph.wgsl`), and SSBO `IndexedGradientInterpolation::Oklch` share one identical shortest-arc polar hue interpolation path.
   - `fret-cpu/src/quad.rs` maps `GradientColorSpace::Oklch` directly to `IndexedGradientInterpolation::Oklch`, reusing `oklch_gradient_stop` and `lerp_oklch` for `<= 1–2` LSB CPU/GPU parity.

### Phase B: Procedural Wavy / Dotted / Dashed Underlines & Sparse Text Decorations

1. **Zero-ABI-Growth Bit Layout (`QuadInstance == 64 B`, `DrawCmd <= 64 B`, `QuadPaint == 40 B`)**:
   - `QuadPattern::{Solid, WavyUnderline, DottedUnderline, DashedUnderline}` lives in `DrawList`'s internal `QuadPaintRecord` (alongside `GradientPayloadIndex`) and is exposed via `DrawList::push_underline_quad`, `DrawList::quad_pattern`, and `ResolvedDrawCmd::pattern` — keeping `QuadPaint` strictly at 40 B and `DrawCmd <= 64 B`.
   - `QuadInstance::effects[1]` (`flags: u32`):
     - Bits `0..=3`: existing `SIMPLE_PRIMITIVE_FLAG | OUTSET_AA_FLAG | RING_FLAG | PROJECTED_AA_FLAG`.
     - **Bits `4..=5`**: 2-bit procedural pattern ID (`0 = Solid`, `1 = Wavy`, `2 = Dotted`, `3 = Dashed`).
     - Bits `6..=7`: reserved free (`0`).
     - Bits `8..=31`: existing `corner_exponent_bits(corner_smoothing)` (zero collision).
   - `QuadInstance::effects[0]` (when pattern ID `!= 0`): Q8.8 unsigned fixed-point packing `(period_q8 & 0xffff) | ((thickness_q8 & 0xffff) << 16)`, decoded identically in WGSL and Rust as `bits * (1.0 / 256.0)`.
   - **Scroll-group mutual exclusion**: `prepare.rs::collect_scroll_quads` rejects non-solid patterns with `RenderError::UnsupportedDrawCommand` (matching `paint.decoration.is_some()`), guaranteeing `effects[0]` never collides with `scroll_bounds`'s remainder handle.
   - **Exact Analytic SDF Parity**: Both `sdf_quad.wgsl::underline_pattern_coverage` and `fret-cpu/src/quad.rs::underline_pattern_coverage` evaluate gradient-normalized sine-wave distance `|y - A sin(ku)| / sqrt(1 + (A k cos(ku))^2) - t/2`, repeating circular-dot SDF, and repeating dash SDF with horizontal end-cap AA and `OUTSET_AA_FLAG` (`1.5 px` fringe), achieving `<= 2` LSB CPU/GPU parity across `1.0x`, `1.25x`, `1.5x`, and `2.0x` DPI.
2. **Sparse Paint-Only Overlay Seam (`crates/fret-core/src/text/{decoration.rs, cache/overlay_paint.rs}`)**:
   - Stored in `UiTree::text_decorations: SparseSecondaryMap<NodeId, TextDecorationOverlay>` (`0 B/node` when unused; automatically cleared on node removal; completely isolated from `layers` and `paint.rs`).
   - `UiTree::update_text_decorations(id, |overlay| ...)` preserves internal `Vec` capacities, normalizes via non-allocating `sort_unstable_by_key`, checks an allocation-free `FxHasher` fingerprint, and marks **only `DirtyFlags::PAINT`** (zero Parley reshapes, zero Taffy relayouts).
   - `overlay_paint.rs` caches a lazy `OverlayGlyphMap` directly over retained `entry.glyphs` (`0 B/node` when undecorated), intersects ancestor clip rects into the text plane, binary-searches visible lines in `O(log L)`, resolves `LineDecoration` source byte offsets across soft wraps, paints unified 5-layer editor output (line bg & gutter -> mark/rich bg -> selection -> glyphs/underlines/inlays -> caret & IME) with monotonic `O(G + M)` sweep-line mark scanning, preserves `max_lines`/`Ellipsis`/`MiddleEllipsis`, rich text, `AfterShaping` reveal, and global glyph indices, and anchors `InlayDecoration` ghost chips via Parley BiDi caret/affinity mapping + frame-pinned LRU label caching.
   - `RichTokenVisual::Inlay` extends inline-box rich text with a non-focusable muted pill visual for layout-space-reserving inlay hints.

### Phase C: CodeMirror-Grade `kits/fret-editor` Decorations (Zero New External Deps)

1. **`ChangeDesc` / `ChangeSet` / `EditorTransaction` (`kits/fret-editor/src/change.rs`)**:
   - Canonical alternating `Retain(len)` / `Replace(del, ins)` sections with automatic coalescing, `invert`, `iter_changed_ranges`, `touches_range`, `map_pos`, `map_pos_opt` (`MapAssoc::{Before, After, BeforeReset, AfterReset}`), and two-pointer `compose`.
   - Satisfies strict monoid associativity `(c1 ∘ c2) ∘ c3 == c1 ∘ (c2 ∘ c3)`, exact surviving-position homomorphism, exact pure-insertion associativity, and exact UTF-8/CJK `ChangeSet::apply` / `invert` / `compose` round-trips.
2. **Chunked `Arc`-Backed `RangeSet<D>` (`kits/fret-editor/src/range_set.rs`)**:
   - Immutable `Arc<Chunk<D>>` leaves (`CHUNK_SIZE = 64`) storing offsets **relative to each chunk's base position** plus a monotonic prefix-max array `chunk_max_end`, with long multi-chunk-spanning ranges separated into a dedicated spanning tier so a single doc-spanning range never degrades queries or structural sharing.
   - `between(from, to, visitor)` and `iter_between(from, to)`: `O(log N + v)` binary search + zero-allocation sorted merge across chunked and spanning tiers with **`0 B` heap allocation**.
   - `map(&ChangeDesc)`: uses a monotonic `O(chunks + sections)` cursor over `ChangeDesc::sections` so chunks strictly outside edited spans (both before AND after the edit) share their exact `Arc<Chunk<D>>` allocation in `O(1)` (`0 B` entry copy), updating only outer `chunk_pos`.
   - `update(filter_from, filter_to, keep, add)`: preserves `Arc` sharing independently for every untouched chunk during incremental syntax/diagnostic refreshes.
3. **Zero-Allocation Viewport Pipeline (`kits/fret-editor/src/{decoration.rs, viewport.rs}`)**:
   - `Decoration::{Mark, Line, Widget}`, `UnderlineStyle`, `InlayVisual` (`Arc<str>` label for `0 B` cloning), `LineIndex`, and `ViewportProjection::project_into_tree` / `project_sets_into_tree` / `project_visible_lines`.
   - Verified via `allocation-counter`: repeated viewport slicing, `ViewportProjection` updates, and `UiTree` `DrawList` extraction across a 400-line decorated document allocate **`0 B` (0 allocations)** and trigger **`0` Parley reshapes**.

## Verification Summary

- **Root tests**: `cargo nextest run -p fret-render -p fret-cpu -p fret-core` (1,808 passed, 0 failed) and `cargo nextest run -p fret-wgpu` (399 passed on RTX 4090 GPU, including CPU/GPU pixel parity for OKLCH inline gradients, fractional-DPI wavy/dotted/dashed underlines, scroll-path exclusion, and end-to-end decorated text rendering).
- **Kits tests**: `cargo nextest run --manifest-path kits/Cargo.toml --profile ci -p fret-editor` (30 passed, including 500-triple composition associativity, 10,000-range `Arc` sharing, and `0 B` steady-state allocation ratchet).
- **Static gates**: `cargo fmt --all -- --check`, `cargo clippy` (`-D warnings`) across all modified crates in both workspaces, and `python tools/check_boundaries.py`.
