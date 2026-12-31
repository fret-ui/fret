# Plan 102: Lifecycle Separation, Bounded Invalidation & Runtime Performance Phase II

Status: **In Progress (`102-W1A` || `102-W1B` || `102-W1C` Active)**

## 1. Objective & First-Principles Diagnosis

Post-Plan 97/100/101 benchmarks ([`docs/benchmarks.md`](../benchmarks.md), RTX 4090 `--release`) meet all 120/144 Hz frame deadlines, but forensic trace + source audits across `fret-data`, `fret-core`, and `fret-wgpu` surfaced four remaining structural bottlenecks that all trace back to **accidental lifecycle coupling**:

1. **Collection Logical Membership ↔ Physical Node Lifecycle (`fret-data`)**:
   - **`ParityList10k` / `1m` (`vm_flush` p95 `1.69 ms`, CPU max alloc `744 KB`)**: When an 800 px viewport over 24 px rows alternates between 38 and 39 visible occupants (`800 / 24 = 33.33`), `reload/window.rs` requires strict 1-to-1 `departing <-> incoming` pairing and bails out to a full bundle reconciliation (`prepare_structure_rebuild` + `Staging::new` + `mount_candidate`) on all 18 cardinality-change frames. In addition, `VirtualWindowSnapshot::new` sets `order_revision: None`, preventing `GeometryUpdate::ReuseInPlace` and lease reuse.
   - **`ParityApp3000.key_type` (`vm_flush` `106 ms`, `77,248` allocs / `31.4 MB`) & `click_filter` restore (`140 ms` VM / `48.2 MB` peak)**: Entering keyed rows construct a full temporary staging `UiTree`, then spawn a second set of live nodes via `spawn -> append_child -> apply_reparent`, then destroy the staging tree (`26,488` node lifecycles per keystroke on 946 leaving + 946 entering rows), without recycling eligible leaving row subtrees in-place.
   - **Hot Flush Overhead**: `ValueStep::refresh` lacks early-cutoff equality and takes `RwLock::write()` per slot inside the flush loop; `style/pass.rs` loops all 4 cascade layers and re-evaluates skin DAGs/params even for tier-0-only skins; `MountCommitEnvelope::Full` invokes `bind_invalidation` twice; `Invalidation::build` runs 4 separate whole-tree walks.
2. **Pure Computation Cache ↔ `NodeId` / Frame-Call Lifecycle (`fret-core`)**:
   - **`ParityApp3000.click_filter` restore (`layout_text` `134 ms`) & `key_type` (`81 ms`)**: `TextLayoutCache::prune_removed` drops all measurements/layouts on row exit, and `measure_plain` passes `shared: resident` (`false` for new/remounted nodes), completely bypassing `ShortLayouts` (itself a 128-slot 1-way direct-mapped 64 B table). Restoring 1,500 rows triggers 6,000 cold Parley shapings.
   - **`ColdTextSpike.warm` (`wgpu_prepare` `0.37 ms` despite `0 B` upload)**: `extract_draw_list` calls `out.recycle_frame()` unconditionally, bumping `DrawList::revision` every frame and defeating `WgpuUiRenderer::prepare_fallback` reuse.
3. **Layout Containment & Flex Scratch ↔ Paint-Only / Fixed-Box Updates (`fret-core`)**:
   - **`ParityApp3000.resize` (`9.86 ms`, exact `allocs = 2N + 119`, `bytes = 984N + 20,001`) & `Hud120Hz` (`layout_text` `0.50 ms`, `534` allocs)**: Every non-wrapping single-line Flex container calls upstream Taffy `compute_flexbox_layout`, heap-allocating `Vec<FlexItem>` + `Vec<FlexLine>` per container; `is_boundary` excludes `1fr`/`%`/`Stack`/`Frame`/`Grid` containers; compiled fixed-box clipped non-wrapping text (`text(..., w: 76px, h: 20px)`) unconditionally sets `DirtyFlags::LAYOUT`.
   - **Global Cache Wipes**: Any single-node layout edit bumps `surface_geometry_revision` and wipes every `SubtreeCache`/`RichCache` entry on the surface; open overlay layers disable root `SubtreeCache`; `write_transform` invalidates all affines and re-sorts all sticky nodes globally.
4. **Redundant Command Multi-Scans & Discarded Double-`collect` (`fret-render`, `fret-wgpu`)**:
   - `WgpuUiRenderer::prepare_frame` performs 4–5 separate `O(commands)` pre-scans of `list.commands()`, allocates `Faces` per frame when >= 2 fonts appear, binary-searches monotonic `pass.runs` per glyph run, and discards a complete `self.collect(...)` in `preflight_compositing` when glyphs/icons are present.

## 2. Wave Plan & Disjoint File Ownership

Design benchmarks incorporate proven runtime patterns from mature retained engines (including Longbridge `nsh`'s spare-cell retention, `SharedPrepared` equal-text deduplication, greedy `SameLines`/`Measured::fits` width-range reuse, `measures_as_before` single-line fixed-height relayout skipping, per-parent local cache invalidation, and `O(released)` cleanup; Flutter's dynamic tight-constraint relayout boundaries; and Xilem/Masonry's per-subtree paint retention).

All waves stay strictly disjoint from Plan 99 (`kits/fret-rich-*`, `kits/fret-editor*`, `crates/fret-host/src/shell/window/ime.rs`, `crates/fret-core/src/text/ime.rs`) and `registries/fret-ui-app/`.

### Wave 102-W1 (3 Parallel Disjoint Worktree Tracks)

| Track | Scope | Owned Paths |
| --- | --- | --- |
| **102-W1A** (`fret-data`) | Incremental virtual window slot `Activate`/`Deactivate` (decoupled warmed physical capacity up to `capacity` vs active occupants) + stable `order_revision` reuse; same-frame eager keyed `for` leaving→entering row subtree recycling; `ValueStep` early-cutoff + coalesced event-env/value locking; tier-masked single-pass skin cascade; fix duplicate `bind_invalidation` in `MountCommitEnvelope::Full` & fuse `AdmissionInputs` into single `Link` walk. | `crates/fret-data/src/runtime/mount.rs`, `crates/fret-data/src/runtime/mount/{ports.rs,dirty.rs,events.rs,lifecycle.rs,paint.rs,style/,reload/}`, `crates/fret-data/src/patch/virtual_adapter*`, `crates/fret-data/tests/` |
| **102-W1B** (`fret-core`) | Content-addressed bounded pure text measure/shape cache decoupled from `NodeId` (fixing `measure_plain` `!resident` bypass & upgrading `ShortLayouts`, strictly excluding Secret/editable/IME text); zero-alloc single-line non-wrapping simple Flex fast path (bit-exact against Taffy) + broadened Flutter-style tight-constraint `is_boundary`; proven fixed-box non-layout-invalidating text updates in `set_node_text_from_str_ref`; preserve `SubtreeCache`/`RichCache` across local layout edits & open overlays; subtree-scoped affine/sticky invalidation; static `DrawList` reuse when tree/inputs are clean. | `crates/fret-core/src/{layout.rs,layout/solve.rs,layout/presentation.rs,layout/cache.rs,paint.rs,paint/subtree_cache/,spatial.rs,tree.rs,tree/text_scratch.rs,text/cache.rs,text/cache/short.rs,text/cache/measured.rs}`, `crates/fret-core/tests/` |
| **102-W1C** (`fret-render`, `fret-wgpu`) | O(1) push-time `DrawList` summary flags/texture tables eliminating 4 `list.commands()` pre-scans in `prepare_frame`; reusable zero-alloc `Faces` scratch; O(1) monotonic `pass.runs` cursor; eliminate discarded double-`collect` in `preflight_compositing`; preserve `274c42b974`'s zero-font WASM dead-code elimination. | `crates/fret-render/src/draw_list.rs`, `crates/fret-wgpu/src/{atlas.rs,renderer/}`, `crates/fret-wgpu/tests/` |

### Wave 102-W2 (Integration, Benchmarks & Ratchets — After W1 Merge & Cross-Model Audit)

- Cross-model adversarial audit (Gemini + Codex) across merged W1A + W1B + W1C.
- Stage-level allocation/metric telemetry extensions in `benches/fret-bench` (filter direction split, reshape/layout-solve/window-plan counters, stable `order_revision` in sparse virtual bench, and clean RTX 4090 `--release` benchmark refresh in [`docs/benchmarks.md`](../benchmarks.md)).
- Full CI-parity gates: `cargo fmt --check`, Clippy (`-D warnings`), Rustdoc (`-D warnings`), `check_boundaries.py`, `check_docs.py`, `fret-core`/`fret-data`/`fret-wgpu`/`fret-host` tests, real-GPU `pixel_tests`, and Release WASM budget verification.

## 3. Target Acceptance Criteria & Invariants

- **Virtual Window Cardinality**: `38 <-> 39` occupant transitions use incremental `Window` updates with `0` full reconciliation fallbacks, preserve survivor `NodeId`s, bump occupant generation on rebind/activate, exclude deactivated physical slots from layout/hit/paint/a11y, and roll back atomically on admission failure.
- **Keyed Loop Recycling**: Same-frame leaving+entering keyed rows recycle eligible subtrees in place (`0` staging nodes created when `entering <= eligible_leaving`), preserve survivor identity, bump occupant/generation state, and safely exclude focused/editing/IME/incompatible rows.
- **Text Cache Safety & Reuse**: Remounting or filter-restoring plain labels hits content-keyed measurement/shaping with minimal/zero redundant Parley shapings; Secret, editable, and IME text NEVER enter cross-node shared caches; font revision, locale, direction, scale, wrap, and `max_lines` remain sound key inputs.
- **Layout Parity**: Simple Flex fast path and broadened `is_boundary` produce bit-for-bit identical geometry to clean full Taffy solves across RTL, fractional DPI, padding, gap, flex grow/shrink, min/max, and alignment matrices, eliminating `2N` per-row Flex `Vec` allocations on resize.
- **Paint & Prepare Reuse**: Local layout changes preserve unrelated `SubtreeCache` entries; open overlays preserve root `SubtreeCache`; clean re-extraction preserves `DrawList::cache_key()` so `WgpuUiRenderer::prepare` hits `PrepareReuseOutcome::Hit` with `0` geometry rebuild.
- **Zero Public API Regressions & Zero Privacy/Sandbox Weakening**: `#![forbid(unsafe_code)]`, Mod admission/rollback, `PrivateText` isolation, and `studio_web_bg.wasm <= 560,000 B` gzip all remain intact.
