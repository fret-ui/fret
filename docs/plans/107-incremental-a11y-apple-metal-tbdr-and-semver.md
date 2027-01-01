# Plan 107 — Incremental Budgeted Accessibility, Apple Silicon Metal/TBDR Benchmarks & Non-Locked Ecosystem SemVer Hardening

- **Status**: Completed (Merged to `main`)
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
   - Grow the append-only active-subscriber history cap lazily up to `65_536` entries while reclaiming already-read prefixes via `AtomicU64` cursor read watermarks and lock-free `Mutex::get_mut()` compaction before any reallocation or eviction — eliminating false `A11yLagged` cliffs on 5k–65k tab switches while preserving 0 steady-state allocations and tiny steady-state memory for 120 Hz consumers.
   - Update lag tests (`crates/fret-core`, `crates/fret-a11y`, `ffi/fret-ffi`) to cover steady-state read-prefix reclamation, 10k non-overflow bursts, exact `cap`/`cap + 1` real lag recovery, fast/slow dual cursors (ensuring lagged slow cursors do not pin history), and FFI 0-allocation steady-state.
4. **Two-Phase Budgeted Post-Activation Projection (`crates/fret-a11y/` + non-locked host pacing)**:
   - Respect native AccessKit's complete initial-tree activation contract (`initial == true` always emits the full initial tree synchronously, accelerated by Track A1).
   - Add opt-in post-activation frame node budgeting on `Accessibility` (`set_frame_node_budget`, `frame_node_budget`, `has_pending_projection`, `ensure_node_projected`), preserved across `reset()` (with `ensure_node_projected` ignored while inactive).
   - Implement unified two-phase admission + commit with:
     - Priority-0 immediate closure (roots, focus + full ancestor path + focus links, modals/menus/submenu anchors with virtual-filtered anchor fallback, live announcements, removals/occlusions/reparents, and explicit `ensure_node_projected` targets),
     - FIFO `deferred_frontier` with generation-stamped tickets, bounded compaction, and per-container progress cursors capping newly admitted nodes per tick while preserving AccessKit's required children list on parent updates,
     - Atomic handling for `flow_grid`, `table_like` (with enclosing `Table`/`Grid`/`TreeGrid` ancestor invalidation on deferred row deletion/hiding/reparenting and `GridCell` `Transform` position changes), `virtual_window` (container + branch path + pinned/visible items/stubs + reverse invalidation on pinned/overscan exposure changes + `active_descendant`), and `custom_text` (staged vs committed slots),
     - Strict relation closure (`labelled_by`, `described_by`, `controls`, `active_descendant`, `owns`, `member_of`, `error_message`, column headers) emitting only IDs present in `published ∪ admitted_this_frame`, with unresolved `link_users` waking referrers on the next frame once targets materialize (excluding `work.queue.full` from empty retries and preserving pre-privacy relation targets when `AGENT_HIDDEN` clears),
     - Value-throttling hygiene skipping unmaterialized deferred nodes and retiring stale scheduler entries so pending throttled values never trigger 0 ms wakeup spin-loops,
     - Non-locked host wakeup plumbing (`crates/fret-host/src/shell/window.rs`, `docking/accessibility.rs`, `driver/redraw/pacing.rs`) that schedules the next frame while `has_pending_projection()` is true, with per-publish-transaction declined tracking scoped inside `DockAccessibility` so accepted dock trees are never wiped and redraw declines never double-publish.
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
- Full workspace verification (`cargo nextest`, `kits/Cargo.toml`, `fuzz/Cargo.toml`, `ffi/fret-ffi`, `bridges/fret-bevy`, `site/wasm-demos`, `check_boundaries.py`, `test_check_boundaries.py`, `check_docs.py`, `generate_cldr.py --check`, `cargo fmt --check`, Clippy `-D warnings`, Rustdoc `-D warnings`, `wasm32`, real M4 Pro Metal GPU tests, and green GitHub Actions CI).

## 6. Outcomes & Dual-Model Audit Summary

- **Track A (`a11y-bench`, isolated projection + consumer ticks)**: `TabSwitch-6k` improved **10.96×** (`161.677 → 14.757 ms`, `8.76×` fewer allocations, `10.0×` fewer emitted nodes); `Burst-10k` improved **7.65×** (`180.737 → 23.637 ms`, `9.55×` fewer allocations); `TabSwitch-6k-Budget512` capped peak update tick latency at **`5.648 ms`** across 6 ticks (**28.6×** lower peak tick, `max_upd = 1,024`, `live = 52,041`); `Overflow-70k` elided **75.0%** of live nodes (`13,001 / 52,041` emitted); steady-state `A11yChanges` read-prefix reclamation keeps 120 Hz consumers at `0` steady-state allocations.
- **Track B (Apple M4 Pro Metal)**: Verified `screen_max_fps_for_window` live against real AppKit `NSWindow` + child `NSView` (`winit-appkit` subview hierarchy); captured quiet-host `tbdr-bench` baseline (`TBDR-Backdrop-0` `0.755 ms` vs `TBDR-Backdrop-16` `5.211 ms` = `+4.41 ms` incremental GPU cost, `59.06 MiB` offscreen, `72.54 Mpx` = `19.7×` at 2.0×; `Balanced` packs all `904` Latin+CJK strikes into `1` page / `1.00 MiB` / `1` draw call with `0` evictions); passed real Metal `pixel_tests`, `gpu_regressions`, `vello_layer`, `small_text_calibration` (`0 LSB` alpha parity), `worldspace_dolly` (`0 B` upload across 49 poses), and `vector_backend_calibration` (`vello_gpu` `843 µs` vs `fret-cpu` `4,020 µs`, **4.77×** faster).
- **Track C (SemVer Burn-Down)**: Hardened all **129** targeted structs (`430 → 301` remaining in `EXISTING_LITERAL_SEAMS`, `FIXED_RECORDS = 118`, `NON_DEFAULTABLE = 2`, zero bogus `Default`s), synced `generate_cldr.py --check`, and ratcheted 15 newly hardened config structs into `DEFAULT_SEAMS` in `tools/check_boundaries.py`.
- **Dual-Model Adversarial Audit (`107-W3`)**: Fresh-context Codex `audit` (`astra + high`) and independent Gemini `research` audit caught and drove fixes for 2 AccessKit P0 panics (virtual pinned-item identity switch & virtual-filtered submenu anchor), `winit-appkit` child `WinitView` lookup in `find_window`, `ValueState` 0 ms wakeup spin-loop on unmaterialized deferred nodes, deferred table-row removal ancestor convergence, sticky `WindowAdapter` dock-decline state, `generate_cldr.py` template drift, `DEFAULT_SEAMS` enforcement, `tbdr_bench` matched no-blur control + phase split, and `docs/rendering-calibration.md` `GoldenRenderer` attribution.
- **Zero Lock-Set Overlap**: Mechanical diff audit confirmed `0` files touched in the Wave 6A/6B core runtime lock set.
