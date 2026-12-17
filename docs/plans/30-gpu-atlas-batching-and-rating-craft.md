# Plan 30: GPU Atlas/Batch Craft, Official Rating Control & Narrow Rich-Editor Seam

> **Status**: In Progress (`P30-A` and `P30-C` Completed & merged; `P30-B` closing audit findings)
> **Scope**: Close the remaining OSS-benchmarked P1/P2 opportunities from the Plan 29 architecture scouts — reducing multi-script/HiDPI glyph atlas page thrashing & GPU batch/bind-group breaks in `fret-wgpu`/`fret-render`, adding an official Zag-benchmarked `Rating` headless control & App registry component plus native Dock splitter AccessKit action dispatch, and establishing the optional host-owned `kits/fret-editor` narrow rich-text geometry bridge.

---

## Operating Principles

1. **Measure Real GPU Workloads Before & After.** Benchmark CJK + Emoji + Latin + RTL multi-scale (`100%` / `125%` / `150%` / `200%`) glyph working-set switches and multi-sprite-atlas scenes on real GPU hardware (`fret-wgpu`), separating `BatchBreakReason` counts (`PipelineKind`, `TextureOrAtlasPage`, `HardwareScissor`, `TransformChange`), bind-group updates, atlas evictions, and deferred rasterizations while preserving 100% pixel-identical goldens.
2. **Zero Steady-State Churn & Strict Budget Monotonicity.** Keep atlas eviction deterministic, free of stale tile references, bounded by ADR-0023 memory budgets, and safe under sandbox limits (4 pages / 4 MiB default).
3. **Host-Owned Document Models, Skin-Agnostic Controls.** Keep `Rating` purely headless in `fret-base` (hover preview vs committed value, RTL half-step, keyboard/gamepad, host veto recovery) with an official mirrored App registry skin, and keep rich-text document/styling/undo ownership in the host across `kits/fret-editor` with zero resident node cost for non-editor apps.
4. **Fix Once, Ratchet Forever.** Lock every improvement into GPU regression tests, pixel parity oracles, `parity` + `fret check --builtin --deny-warnings` gates, and `check_boundaries.py`.

---

## Wave Roadmap (`P30-A` || `P29-D` → `P30-B` || `P30-C`)

| Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- |
| **P30-A** | GPU Glyph Atlas Sub-Page Reclamation & Batch-Break Reduction | `crates/fret-wgpu/src/{atlas.rs,renderer/**}`, `crates/fret-wgpu/tests/**`, `crates/fret-render/src/{batch.rs,batching.rs}` | Sub-page epoch-tracked glyph/icon tile reclamation with best-fit waste-ratio guard, same-frame speculative reclamation, `append_pages` gating, cross-page tile ownership sync & ADR-0023 shrink-back (-93.8% alternating draw calls, -80% upload bytes, -75% rasterizations on RTX 4090); safe hardware scissor elision + `UiRenderPass::stats()` + `pixel_goldens` GPU nextest group (163/163 PNGs byte-identical) | Completed |
| **P30-B** | Official `Rating` Control & Native Dock Splitter AccessKit Action Dispatch | `crates/fret-base/src/{registry.rs,controls/rating.rs}`, `crates/fret-compiler/src/typecheck/**`, `registries/fret-ui-app/**`, `kits/fret-ui-assets/**`, `kits/fret-test/**`, `crates/fret-host/src/shell/driver/mod.rs` | Zag-benchmarked headless `Rating` (`count`, `value`, `allow_half`, `allow_clear`, `read_only`, `disabled`, hover preview vs committed, RTL half-star hit-test, Arrow/Home/End/Space/Clear/Gamepad, host veto recovery) + mirrored App registry `Rating` component & visual PNG verification; end-to-end native AccessKit splitter action dispatch in `fret-host` | In Progress |
| **P30-C** | Optional `kits/fret-editor` Narrow Rich-Text Geometry Seam | `kits/fret-editor/**`, `crates/fret-core/src/text/**`, `kits/{Cargo.toml,README.md}`, `tools/check_{boundaries,package}.py` | Narrow host-owned rich-text geometry bridge (`EditorLeafKey`, `EditorPosition`, `EditorRange`, `EditorAffinity`, `EditorGeometry`, `EditorHit`, `EditorLayoutRevision`, `CaretPlacement`) with single-pass `O(n)` Parley cluster scan (`10,000`-char line in `0.076s`), RTL hard-break & real line tracking, masked/truncated/ellipsized/partial-reveal guard, `f64` extreme-coordinate hit-testing, `replace_reusing` + ADR-0023 shrink-back (`0 allocs / 0 B` over 32 warmed rebuilds), 2-leaf + inline-object example & 23 conformance tests, dual-licensed & verified in 32-crate archive check (`NodeKind = 48 B`, `authored_live_bytes = 4,959,256 B`, 12/12 audit findings closed) | Completed |

---

## Verification & Acceptance Gates

- **GPU Atlas & Batching (`P30-A`)**: Multi-script (`CJK` + `Emoji` + `Latin` + `RTL`) × `100%`/`125%`/`150%`/`200%` scale benchmark reporting page count, rasterizations, uploads, evictions, and deferred glyphs; alternating over-budget working-set switch without continuous frame thrashing; zero stale tile references after reclamation/reset; separated `BatchBreakReason` & bind-group update regression budgets; 100% passing RTX 4090 `pixel_tests`, `pixel_goldens`, and `vello_layer`.
- **Rating & Dock A11y (`P30-B`)**: Hover preview non-mutating + leave restores committed; RTL half-star hit-test; Arrow/Home/End/Space/Clear/Gamepad; host veto syncs focus/preview/checked; read-only semantics; byte-for-byte `parity` + `fret check --builtin --deny-warnings` + RTX 4090 visual PNG check across Light/Dark/HC; live AccessKit Increment/Decrement/Focus actions moving native Dock splitters end-to-end.
- **Rich-Editor Bridge (`P30-C`)**: Two-leaf + inline-object conformance test covering insert, delete, cross-leaf selection, IME composition, Undo/Redo, and soft-wrap dual-affinity `document → display → document` parity; zero extra dependency or `NodeKind` / `authored_tree_heap` impact on `fret-core`.
