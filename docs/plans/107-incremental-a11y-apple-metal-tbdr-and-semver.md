# Plan 107 — Incremental Budgeted Accessibility, Apple Silicon Metal/TBDR Benchmarks & Non-Locked Ecosystem SemVer Hardening

- **Status**: In Progress
- **Priority**: P1
- **Execution Mode**: Parallel Disjoint Waves (`107-W0` `arch-design-gate` Codex `plan-review` (`astra + max`) → `107-W1A` `crates/fret-a11y/` + `cursor.rs` + non-locked host wakeups ‖ `107-W1B` 45 SemVer structs across 8 foundation/standalone crates ‖ `107-W1C` 84 SemVer structs across `fret-canvas` + `grid`/`table`/`timeline`/`game` → `107-W2` Apple M4 Pro Metal `tbdr-bench` + `a11y-bench` + `editor-bench` + `fret-platform-macos` `max_fps` + real-GPU calibration → `107-W3` dual-model Gemini+Codex audit & full CI green)
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0017](../adr/0017-semantic-projection.md), [ADR-0026](../adr/0026-platform-adapter-layer-and-windows-tsf-ime.md), [Benchmarks](../benchmarks.md), [Rendering Calibration](../rendering-calibration.md), [Roadmap](../roadmap.md)

## 1. Cross-Machine Zero-Conflict Boundary

Plan 107 executes orthogonally to core runtime Perf Wave 6A/6B and **never modifies** any file inside the core runtime hot-zone lock set:
- `crates/fret-core/src/{layout/,text/cache/,tree.rs,spatial.rs}`
- `crates/fret-data/src/runtime/mount/`, `crates/fret-data/src/patch/virtual_adapter*`
- `crates/fret-base/src/runtime*`, `crates/fret-base/src/mounted_parts.rs`
- `crates/fret-host/src/shell/{fonts.rs,window/lifecycle.rs,driver/redraw/frame.rs}`
- `crates/fret-driver/src/surface/gpu.rs`
- `crates/fret-wgpu/src/renderer/`

## 2. Track A — Accessibility Performance, `flow_grid + scroll` Bug Fix & Two-Phase Budgeted Projection (`107-W1A`)

### Deliverables
1. **Fix Pre-Existing `flow_grid + scroll` Synthetic ID Cycle Bug (P0)**:
   - Store synthetic row IDs explicitly on `PublishedNode` instead of inferring them from `old.shell.children()`, eliminating the `C -> S -> C` synthetic ID collision when a scrollable `Role::Grid` with direct `GridCell` children undergoes repeated Full projections.
   - Add regression tests covering scrollable `flow_grid` double-Full, row reorder, `Overflow::Scroll <-> Overflow::Visible` transitions, and budgeted recovery.
2. **Hot-Path Acceleration & Unchanged-Node Diff Elision (`crates/fret-a11y/`)**:
   - Permit `rustc-hash` in `crates/fret-a11y` (updating `tools/check_boundaries.py` allowlist and Cargo lockfiles) and switch trusted internal `NodeId`/`AccessId` maps/sets to `FxHashMap`/`FxHashSet` while preserving SipHash `HashMap` for external string keys (`virtual_viewport.rs`).
   - Retain reusable `ProjectionScratch` buffers on `Accessibility` and eliminate duplicate `flags()`/`presented_root()` lookups and `nodes.remove` + re-insert churn.
   - Elide unchanged shell re-emission on `!initial && !rotated && previous.shell == node` (post-scheduler value throttling), while preserving independent diffing for `contents`/`scroll` wrappers, `PublishedText` runs, synthetic rows, virtual stubs, reverse links, and focus-only/empty updates.
3. **Adaptive `A11yCursor` Change Log (`crates/fret-core/src/semantics/cursor.rs`)**:
   - Keep `A11yChanges` internal method signatures unchanged (zero edits to `tree.rs`) and 0 bytes allocated when unsubscribed.
   - Grow the append-only active-subscriber history cap lazily up to `65_536` entries (eliminating false `A11yLagged` cliffs on 5k–30k tab switches while preserving raw publication order for `changes()` and `Removed > Full > Transform` merging in `pull()`).
   - Update lag tests (`crates/fret-a11y`, `ffi/fret-ffi`) to cover both 10k non-overflow bursts and exact `cap`/`cap + 1` real lag recovery, fast/slow dual cursors, and FFI 0-allocation steady-state.
4. **Two-Phase Budgeted Post-Activation Projection (`crates/fret-a11y/` + non-locked host pacing)**:
   - Respect native AccessKit's complete initial-tree activation contract (`initial == true` always emits the full initial tree synchronously, accelerated by Track A1).
   - Add opt-in post-activation frame node budgeting on `Accessibility` (`set_frame_node_budget`, `frame_node_budget`, `has_pending_projection`, `ensure_node_projected`), preserved across `reset()`.
   - Implement unified two-phase admission + commit with:
     - Priority-0 immediate closure (roots, focus + full ancestor path + focus links, modals/menus/submenu anchors, live announcements, removals/occlusions/reparents, and explicit `ensure_node_projected` targets),
     - FIFO `deferred_frontier` with per-container progress cursors (`O(budget)` per frame even on 2,000-child containers),
     - Atomic handling for `flow_grid`, `table_like`, `virtual_window` (container + branch path + pinned/visible items/stubs + active_descendant), and `custom_text` (staged vs committed slots),
     - Strict relation closure (`labelled_by`, `described_by`, `controls`, `active_descendant`, `owns`, `member_of`, `error_message`, column headers) emitting only IDs present in `published ∪ admitted_this_frame`, with unresolved `link_users` waking referrers on the next frame once targets materialize,
     - Non-locked host wakeup plumbing (`crates/fret-host/src/shell/window.rs`, `docking/accessibility.rs`, `driver/redraw/pacing.rs`) that schedules the next frame while `has_pending_projection()` is true without busy-spinning when a native update factory declines.
   - Lock with an intermediate-frame invariant validator + deterministic `SplitMix64` stateful sequence fuzzer (checking unique IDs, acyclicity, unique parent, root reachability, valid focus path, zero dangling relations/text selections, and ID-normalized convergence equivalence against fresh unbounded projection).

## 3. Track B — Apple Silicon Metal / ProMotion & TBDR Offscreen Benchmark Suite (`107-W2`)

1. **macOS Display Refresh Capability (`platform/fret-platform-macos/src/{screen.rs,window.rs}`)**:
   - Add `pub max_fps: Option<u32>` on `MacOsScreenArea` (`#[non_exhaustive]`) and `pub fn screen_max_fps_for_window(handle: WindowHandle<'_>) -> Option<u32>` guarded by `objc2::available!(macos = 12.0)`, main-thread check, and positive integer conversion, documented accurately as display hardware maximum refresh rate.
2. **Real Apple Silicon Metal Benchmarks (`benches/fret-bench`)**:
   - Register `a11y-bench` and `tbdr-bench` explicitly in `benches/fret-bench/Cargo.toml` (`required-features = ["fret"]`).
   - `a11y-bench`: measure 39k-node activation, tab switch, 10k burst (non-overflow), real `>65_536` overflow, steady scroll, and budgeted post-activation convergence frame latency + node counts.
   - `tbdr-bench`: run real `prepare_layers` prepass on Apple M4 Pro Metal across `1.0×`, `1.5×`, and `2.0×` scales reading `UiPassState::last_stats()` (`draw_calls`, `instance_upload_bytes`, `atlas_upload_bytes`, `peak_offscreen_attachment_bytes`, `backdrop_copy_bytes`, `filter_pass_count`, `peak_vram_estimate_bytes`, `pass_pixel_traffic`, `glyph_evictions`, `atlas_rasterizations`) and submit-to-completion GPU time across inline draws, external `rt://` textures, 1/4/8/16 frosted backdrop glass cards, and high-DPI Latin+CJK glyph atlas pressure across `Compact`/`Balanced`/`Desktop` `set_glyph_atlas_budget(...)` tiers.
   - Run `editor-bench` (`--features editor`) and real Metal `fret-wgpu` (`pixel_tests`, `vello_layer`, `gpu_regressions`) + `fret-ui-assets` (`gpu_goldens`).
   - Record measured results and cross-GPU Metal vs RTX 4090 AA calibration in [docs/benchmarks.md](../benchmarks.md), [docs/rendering-calibration.md](../rendering-calibration.md), and [docs/roadmap.md](../roadmap.md) (keeping mobile TBDR explicitly tracked as remaining).

## 4. Track C — Non-Locked Ecosystem SemVer Burn-Down (`107-W1B` ‖ `107-W1C`)

Burn down **129** `EXISTING_LITERAL_SEAMS` structs (`430 → 301`, `FIXED_RECORDS <= 118`, `NON_DEFAULTABLE <= 2`) across two zero-conflict dependency-closed waves, with zero bogus `Default` impls:
- **`107-W1B` (45 structs across 8 foundation & standalone crates)**: `crates/fret-syntax` (5), `crates/fret-cpu` (2), `kits/fret-datetime` (13), `kits/fret-fluent` (5), `kits/fret-bindgen` (7), `kits/fret-dockspace` (7), `kits/fret-cli` (3), `kits/fret-ui-assets` (3).
- **`107-W1C` (84 structs across canvas + interactive kits)**: `crates/fret-canvas` (7), `kits/fret-grid` (6), `kits/fret-table` (17), `kits/fret-timeline` (15), `kits/fret-game` (39).
- **WASM Bundle Audit**: Confirmed via `wasm-tools objdump`/`twiggy` that `node_graph_web`/`dopesheet_web`/`table_web` code size comes from reachable retained runtime (`fret_core`/`fret_base`/`fret_data`/`fret_loader`), with zero accidental compiler/font bloat; preserve existing strict gzip gates in `site/verify_site.py`.

## 5. Verification & Dual-Model Audit Gate (`107-W3`)

- Fresh-context **Codex `audit`** (`astra + high`, structured JSON) + independent **Gemini `research`** auditor across the entire Plan 107 diff; fix all confirmed P0/P1 and high-value P2 findings.
- Mechanical lock-zone audit (`git diff --name-only`) verifying zero overlap with core runtime Wave 6A/6B locked directories.
- Full workspace verification (`cargo nextest`, `kits/Cargo.toml`, `fuzz/Cargo.toml`, `ffi/fret-ffi`, `site/wasm-demos`, `check_boundaries.py`, `test_check_boundaries.py`, `check_docs.py`, `cargo fmt --check`, Clippy `-D warnings`, Rustdoc `-D warnings`, `wasm32`, real M4 Pro Metal GPU tests, and green GitHub Actions CI).
