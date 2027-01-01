# Plan 109 — Core SemVer Zero (`191 → 0` Across `fret-wgpu`, `fret-core`, `fret-data`) & Post-Wave-6B Apple Metal Verification

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Clean Sequential Dependency Waves (`109-W0` Post-Wave-6B real Apple M4 Pro Metal GPU regression + `109-W1A` `crates/fret-wgpu` 3 structs `191 → 188` → `109-W1B` `crates/fret-core` non-input 63 structs `188 → 125` → `109-W1C` `crates/fret-core` input 35 structs `125 → 90` → `109-W2A` `crates/fret-data` schema/descriptor 37 structs `90 → 53` → `109-W2B` `crates/fret-data` remaining 53 structs `53 → 0` → `109-W3` dual-model Gemini+Codex adversarial audit, `tools/smoke_packaged_crates.py`, all 13 CI `fmt` manifests, real Metal GPU re-check & CI green)
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md), [Plan 105](./105-os-isolation-semver-hardening-and-docs.md), [Plan 107](./107-incremental-a11y-apple-metal-tbdr-and-semver.md), [Plan 108](./108-kits-semver-zero-shared-viewport-and-live-hud-apphost.md)

## 1. Objective

With Perf Wave 6B merged to `main` (`da3897f2c`), the core runtime lock set is lifted. Plan 109 retires the final **191** entries in `EXISTING_LITERAL_SEAMS` across `fret-wgpu` (3), `fret-core` (98), and `fret-data` (90) so **all 44 publishable Fret crates reach `0` SemVer literal-seam exceptions** ahead of `v0.1.0`, while verifying the combined Wave 6B + Plan 107 + Plan 108 tree on real Apple M4 Pro Metal hardware.

## 2. Classification & Ergonomics Rules

1. **Config / options / budget / policy structs with meaningful defaults**: mark `#[non_exhaustive]` + `Default`, keep fields `pub`, and register in `DEFAULT_SEAMS` in `tools/check_boundaries.py`. Never fabricate bogus `Default`s for structs with required IDs, nodes, paths, spans, errors, or handles.
2. **Snapshots, telemetry, descriptors, events, and domain records**: make fields private (or `pub(crate)`), expose `const fn new(...)` / `const fn with_*(...)` where `static`/`const` tables exist (especially `fret-data::schema` descriptors used in `fret-base::CONTROL_TAGS`), read-only accessors, `into_*` consumers where ownership moves, and `#[must_use]` on every value-returning builder.
3. **Strict invariants**: keep `#![forbid(unsafe_code)]`, 100% `#![warn(missing_docs)]`, zero serde wire-format regressions, `FIXED_RECORDS <= 118`, `NON_DEFAULTABLE <= 2`, and zero weakened assertions across all callers (`crates/*`, `kits/*`, `ffi/*`, `bridges/*`, `site/wasm-demos`, `benches/*`, `examples/*`, `fuzz/*`, `tools/packaged_smoke`).

## 3. Wave Breakdown

- **`109-W0` (Post-Wave-6B Real Apple M4 Pro Metal Verification)**:
  - Run `fret-wgpu` real-GPU suites (`pixel_tests`, `gpu_regressions`, `vello_layer`, `small_text_calibration`, `worldspace_dolly`, `vector_backend_calibration`) and `live_hud --release --headless` (`< 16 ms` reload gate) on `da3897f2c`, plus check cross-platform CI run `53123395017`.
- **`109-W1A` (`crates/fret-wgpu`, 3 structs: `191 → 188`)**:
  - Harden `InstanceUpload`, `RenderSlotCall`, and `FrameRingUpload` (`fret-wgpu` → `0` remaining).
- **`109-W1B` (`crates/fret-core` non-input, 63 structs: `188 → 125`)**:
  - Harden all 63 structs across `behaviors/`, `diagnostics.rs`, `layout*`, `observe.rs`, `resource.rs`, `runtime/`, `semantics*`, `state.rs`, `text/`, and `tree/`.
- **`109-W1C` (`crates/fret-core` input, 35 structs: `125 → 90`)**:
  - Hardened all 35 input structs. `DropTarget` keeps its default admission policy with `#[non_exhaustive]`. The other 34 expose constructors and read accessors. `fret-core` has no remaining literal exceptions. This left 90 exceptions in `fret-data`.
- **`109-W2A` (`crates/fret-data` schema & descriptors, 37 structs: `90 → 53`)**:
  - Hardened all 37 structs across `schema.rs` (10), `schema/descriptor.rs` (24), and `schema/manifest.rs` (3). `ControlMetadata` keeps its empty default with `#[non_exhaustive]`. The other 36 expose private fields through read accessors. Static `CONTROL_TAGS` construction remains const. All 53 remaining exceptions are outside the schema module.
- **`109-W2B` (`crates/fret-data` remaining, 53 structs: `53 → 0`)**:
  - Hardened the final 53 structs in 24 files. `LocalizationProfile` and `GpuAdmissionBudget` retain meaningful defaults with `#[non_exhaustive]`. The other 51 use private or crate-visible fields. The frame API splits simultaneous mutable borrows without allocating. `fret_schema!`, `fret-derive` and `fret-bindgen` now emit calls to the public constructors and builders.
  - `EXISTING_LITERAL_SEAMS` is empty across all 44 publishable crates. A zero ceiling and a regression test guard the empty table. The fixed ABI and non-defaultable ceilings remain 118 and 2.
- **`109-W3` (Dual-Model Audit, Packaged Smoke & Full Ship)**:
  - Fresh-context Codex `audit` (`astra + high`, JSON) + independent Gemini `research` auditor verified the complete Plan 109 diff (`ecc7ab854..446f05a0a`) and surfaced 10 P1s (feature-gated private fields on `UiBlueprint`/`SurfaceRuntime`, macro-emitted `ResolvedTextStyle<'a>`, and non-default feature/WASM/doctest/bench/GPU-golden callers) plus 6 high-value P2s (removing unused 4–8-tuple `into_parts`, exact-match `DEFAULT_SEAMS` hygiene, `ViewportMetrics` builder sanitization, `SurfaceFrame::with_render_targets` cache invalidation, `SurfaceFrameResult` `motion_busy`/`wake` invariant, and `#[must_use]`/`docs/engine-integration.md` updates); all 16 items plus 5 additional matrix-discovered callers were resolved and locked into `tools/check_boundaries.py` and `tools/test_check_boundaries.py` (`210/210` passing).
  - Verified 144/144 CI non-default feature/WASM/Clippy/Rustdoc/doctest/bench/fmt checks, all 13 CI `fmt --check` manifests, `fuzz` (49/49), `ffi`, `bevy`, `parity`, `check_docs.py` (247 files), `generate_cldr.py --check`, and real Apple M4 Pro Metal GPU suites (`fret-wgpu` with `vello` + `live_hud --release --headless` `< 16 ms` + `engine_embedding_contract` + `ffi` GPU packet).
