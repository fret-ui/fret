# Plan 101 — Unified Text Pipeline, Shared GPU Glyph Cache, and Custom Glyph Materials

**Status:** Planned (Track A pure-render waves `101-W1A`/`101-W1B`/`101-W2A`/`101-W2B` are 100% disjoint from `crates/fret-core/src/text/` and queued after [Plan 100](./100-fearless-architecture-subtraction-and-modernization.md); Track B `text/`-coupled waves `101-W3A`/`101-W3B` serialize after `crates/fret-core/src/text/` unlocks)
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0009](../adr/0009-asset-resolution.md), [ADR-0016](../adr/0016-retained-text-editing.md), [ADR-0021](../adr/0021-shared-drawlist.md), [ADR-0022](../adr/0022-caller-owned-gpu-pass.md), [ADR-0023](../adr/0023-measured-cache-admission.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md)

## Goal

Eliminate the need for host engines (3D scene text, 500+ world-space UI panels, HD-2D mixed pixel/vector UI, offline font cookers, and WebGPU multi-language apps) to maintain a parallel text shaping or glyph atlas stack alongside Fret, while keeping Fret strictly hostless, `#![forbid(unsafe_code)]`, `wgpu = "=30.0.2"`, and WebGPU 4-bind-group compliant:

1. **Content-Addressed Shared GPU Glyph Cache (`SharedGlyphCache`)**: Replace document-local `FontScope` atlas keys and destructive global `set_distance_field_mode()` switches with `FontInstanceKey` (16 B SHA-256-128), 4-family `PageKind` coexistence (`Coverage` / `DistanceSdf` / `DistanceMtsdf` / `ColorBitmap`), cross-surface frame budgets with watermarked priority tiers, `UiPassState::release_prepared_atlas_pins()`, and strict structural exclusion of `PrivateText` and `SandboxPass`.
2. **High-Survival CJK MTSDF + Cook-Parity Static Pages**: Eliminate both the `MAX_SAMPLE_WORK` (`O(W·H·E)`) and `MAX_PREP_WORK` (`6 * E^2` at `E >= 209` clean edges) silent EDT fallback cliffs in `msdf.rs` via reusable zero-alloc `8x8` uniform grids and 32 Y-buckets, surface detailed `MtsdfFallbackCounts` telemetry in `FrameStats`, unify CPU rasterization behind one versioned `GlyphRasterizer::bake_glyph(GlyphBakeRecipe)` SSOT, and support `PinnedStatic` cooked pages alongside budgeted `prewarm_glyphs`.
3. **Zero-ABI-Growth Per-Run Raster Modes, GPU Distance Upgrades & Custom Glyph Materials**: Fit closed `TextRenderMode` (`Auto | Coverage | Sdf | Mtsdf | PixelCrisp`), `GlyphPaintId` / `GLYPH_AUX`, GPU `raw.a` rounded stroke, Far-LOD `smoothstep`, 4-tap grazing coverage AA, WebGPU optical gamma calibration, HDR `ColorTransfer::Linear`, and managed `GLYPH_SHADER_PRELUDE` (`@group(2..=3)` ONLY) inside the existing `DrawCmd <= 64 B`, `GlyphInstance == 48 B`, `Globals == 192 B`, and 5-file `BUILTIN_WGSL_MANIFEST` budgets.
4. **Tree-Free `ShapedParagraph`, Unloadable `FontDatabase` & Single-Face TTC**: Extend the existing `crates/fret-core/src/text/paragraph.rs` in place (no duplicate type, no premature `fret-text` crate), add `FontDatabase` set mount/replace/unmount with lock-free `FontSnapshot`, add pure-Rust SFNT single-face TTC extraction + compiler `.ttc` `face_index`, and fix `bind_rich_inline_slot` `slot_id` alt-text rebinding plus atomic `JOINED_SLOT` typewriter stepping (`RevealLimit`).

## Execution Waves & Track Disjointness

Plan 101 splits cleanly into **Track A** (100% disjoint from `crates/fret-core/src/text/`) and **Track B** (`crates/fret-core/src/text/`-coupled, serialized after the parallel editor track releases `text/`):

| Wave | Track | Scope | Primary Owned Paths | Status |
| --- | --- | --- | --- | --- |
| **101-W1A** | **Track A (Render SSOT)** | `FontInstanceKey` + `FontResolver::resolve_font_key`; pure-Rust `extract_ttc_face`; `msdf.rs` reusable `8x8` uniform grid + 32 Y-bucket `PrepBudget` fix + `MtsdfFallbackReason`; single `GlyphRasterizer::bake_glyph(GlyphBakeRecipe)` SSOT; `TextRenderMode` + `GlyphRunFlags` + `GlyphPaintId` + `GlyphMaskMeta` bits (`0 B` ABI growth); `GammaParams` WebGPU preset; `GLYPH_SHADER_PRELUDE` + parameterized `reserved_groups = 2` WGSL/WESL admission. | `crates/fret-render/src/` | **Planned** |
| **101-W1B** | **Track A (Compiler/Loader TTC, parallel w/ W1A)** | Compiler `.ttc` support (`asset_kind`, zero-alloc `font_metrics_at`), optional `face_index` in `fret.toml` and `0x03 AssetAndFontTable` (deduplicating shared `.ttc` asset bytes). | `crates/fret-compiler/src/{manifest.rs, model/resources.rs, hir_emit/resources.rs, emit/}`, `crates/fret-loader/src/` | **Planned** |
| **101-W2A** | **Track A (Shared GPU Cache, after W1A)** | Device-scoped `SharedGlyphCache` + `WgpuUiRenderer::with_glyph_cache`; 4-family `PageKind` coexistence (delete `set_distance_field_mode` / `invalidate_distance_fields`); `SharedGlyphCache::begin_frame(FrameGlyphBudget)` with watermarked `GlyphPriority` + provisional Coverage->MTSDF fallback; `UiPassState::release_prepared_atlas_pins()` (`AtlasPinsReleased` guard); `FrameStats` Vector/EDT/hit/pin telemetry + `trim_idle_glyph_pages` + coalesced reclaim wake; dedicated `PinnedStatic` pool + budgeted `prewarm_glyphs`. | `crates/fret-wgpu/src/{atlas*, renderer/{mod.rs, prepare.rs, geometry.rs, record.rs, admission.rs}, lib.rs}` | **Planned** |
| **101-W2B** | **Track A (Shaders, Materials & CPU Parity, after W2A)** | `PixelCrisp` 2D forced-nearest + 3D sharp-pixel `fwidth` AA; GPU `raw.a` analytic ring stroke (preserving `shadow -> stroke -> fill` order), Far-LOD `smoothstep`, tile-clamped 4-tap grazing coverage AA, `GLYPH_AUX` soft shadow blur & outer glow; `GlyphMaterialDesc` (`@group(2..=3)`, managed wrapper, `Globals::reserved[0]` injected time, `PrivateText`/`Sandbox` rejection); WebGPU gamma & `Rgba16Float` Linear HDR tests; `fret-cpu` parity on `GlyphRasterizer::bake_glyph`. | `crates/fret-wgpu/src/{shaders/glyph.wgsl, renderer/{pipeline.rs, registry.rs, instances.rs, uniforms.rs, geometry.rs, record.rs}}`, `crates/fret-cpu/src/` | **Planned** |
| **101-W3A** | **Track B (`text/` Core, after `text/` unlock)** | Extend existing `fret_core::text::ShapedParagraph` (`glyphs`, `runs`, `clusters`, `logical_bounds`, `ink_bounds`, `missing_glyphs`, `font_snapshot`, `emit_draw_list`); precomputed `FontInstanceKey` on `GlyphFont`; `register_font_face` single-face TTC; `FontDatabase` (`mount`/`replace`/`unmount_font_set`) + lock-free `FontSnapshot` RAM reclamation without invalidating surviving GPU atlas keys. | `crates/fret-core/src/text/{cache.rs, paragraph.rs, mod.rs, font_db.rs}` | **Planned** |
| **101-W3B** | **Track B (`text/` Effects & Rich Slots, after W3A)** | `TextStyle::render_mode`; sparse `0 B/node` `TextGlyphModifier` + `ShapedParagraph::emit_draw_list_with_modifier`; key `RichInlineAlt` by `slot_id: u64` so `bind_rich_inline_slot` updates `alt_text` across localized/reordered prompts + export `RichToken::JOINED_SLOT`; atomic `JOINED_SLOT` grapheme stepping in `reveal.rs` + single `RevealLimit::{All, Chars, Ratio}` typewriter guard. | `crates/fret-core/src/text/{rich.rs, reveal.rs, effect.rs, mod.rs, cache/run_paint.rs}`, `crates/fret-data/src/runtime/mount/paint.rs` | **Planned** |

## First-Principles Deletions & Anti-Over-Abstraction Guardrails

**Delete outright during Plan 101:**
- `WgpuUiRenderer::set_distance_field_mode()`, `distance_field_mode()`, `GlyphAtlas::invalidate_distance_fields()`, `ClippedInk::distance_field_mode`, and `PageKind::FAMILIES = 3` distance aliasing.
- Duplicated CPU raster waterfalls in `crates/fret-wgpu/src/atlas.rs` and `crates/fret-cpu/src/glyph.rs` (collapsed into `fret_render::raster::GlyphRasterizer::bake_glyph`).
- Unbounded `max_new_glyphs = u32::MAX` / hardcoded `stroke_width = 0.0` in `prewarm_glyphs`.
- Linear `48.0 * raster.scale.clamp(1.0, 4.0)` 192-ppem distance-tile inflation in `GlyphDistance::World`.
- Positional `slot as usize` alt-text indexing in `UiTree::bind_rich_inline_slot` and unindexed flat `SmolStr` alt writes in `fret-data/src/runtime/mount/paint.rs`.

**Explicitly do NOT introduce:**
- No premature `fret-text` crate split (`fret-core` is already `wgpu`-free) and no second `ShapedParagraph` type alongside `paragraph.rs`.
- No 4-knob combinatorial raster matrix exposed in `.fret` / `TextStyle` (author-facing closed `TextRenderMode` enum only; orthogonal fields remain inside `GlyphBakeRecipe` for offline Cook).
- No BVH/KD-tree or external spatial crate in `msdf.rs` (flat reusable `8x8` CSR grid + 32 Y-buckets).
- No global deferred multi-surface render-graph scheduler (watermarked `GlyphPriority` ceilings inside `SharedGlyphCache::begin_frame`).
- No raw atlas texture access in custom glyph shaders, no duplicate WGSL reflection engine, and no per-glyph 2x2 matrix bloating `GlyphInstance` past `48 B`.

## Invariants & Acceptance Gates

- **ABI ceilings**: `size_of::<DrawCmd>() <= 64`, `size_of::<GlyphInstance>() == 48`, `size_of::<Globals>() == 192`, `size_of::<FontInstanceKey>() == 16`, `BUILTIN_WGSL_MANIFEST` stays at 5 `.wgsl` files.
- **WebGPU 4-bind-group floor**: Built-in glyph passes bind `@group(0)` + `@group(1)`; `GlyphMaterialDesc::extra_layouts` is strictly `[Option<&BindGroupLayout>; 2]` (`@group(2)` and `@group(3)` only).
- **Lock hierarchy**: `record()` takes zero atlas locks; `SharedGlyphCache` mutex is acquired at most once per glyph-bearing `prepare_frame`, never per glyph, never nested with `uniforms` or `TextureRegistry`, never held across callbacks.
- **Privacy & sandbox firewall**: `PrivateText` and `SandboxPass` never touch `SharedGlyphCache`, never enter `prewarm_glyphs`, never bind custom glyph materials, and emit aggregate counters only in `FrameStats`.
- **Verification**: 500-surface `WorldUi3d` stress test (`0` `PinnedByPeer`, `>= 99%` cross-surface hit rate), CJK vector MTSDF survival `>= 98%` at 64/144 ppem, language-swap `Weak::strong_count == 0` RAM reclamation proof, TTC slicer fuzz corpus, DX12 FXC + Naga + RTX 4090 GPU goldens with visual PNG inspection, `0 B` steady-state allocations, and symmetric cross-model adversarial audits per wave.
