# Plan 97 — End-to-End Frame-Time Profiling, Cross-Framework Benchmark Parity, and 120 Hz Performance Hardening

**Status:** Completed (Merged to `main` — `97-W1` unified stage-breakdown harness & Chrome Trace exporter; `97-W2A` in-place keyed-`for` reconciler, paged stable slots, batched subtree removal & oversized-row reveal parity; `97-W2B` Core/Base spatial `ClipChildBands` hit-testing & resize optimization; `97-W2C` Render/WGPU 2D-translation folding & lazy pipelines; `97-W3` cached `MeasuredTextEnvelope` for `ClipChildBands` culling + hardware-independent complexity & GPU batching CI ratchets; verified RTX 4090 `--release` before/after comparison recorded in [docs/benchmarks.md](../benchmarks.md))
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0021](../adr/0021-shared-drawlist.md), [ADR-0023](../adr/0023-measured-cache-admission.md), [ADR-0028](../adr/0028-arena-ir-compiler-and-query-engine.md), [ADR-0032](../adr/0032-intrinsic-schema-emit-firewall-and-pso-cache-abi.md)

## Goal

Fret already enforces strict structural memory, ABI, and allocation invariants in CI (`<= 8.60 MB`
for 10,000 authored nodes, `DrawCmd <= 64 B`, `0 B` warmed steady-state allocations, `0 B` GPU
prepare cache-hit uploads). However, the repository still lacks a unified end-to-end wall-clock
frame-time benchmark harness and cross-framework comparison baseline.

Once [Plan 96](./96-compiler-schema-worklist-and-pso-abi-hardening.md) seals the compiler schema,
worklists, dynamic `%` paint invalidation, `.fretb` PSO caching, and 64-bit Keyed Table masks (and
as [Plan 95](./95-editor-ecosystem-fearless-refactor.md) stabilizes the standalone text/editor
pipeline), execute a **measure-first, zero-guesswork** performance hardening track benchmarked
against both community Rust UI harnesses and Fret's own 120 Hz game/DCC targets:

1. **Community Cross-Framework Parity Scenarios** (modeled after
   [`zortax/gui-bench`](https://github.com/zortax/gui-bench) and
   [`kkRelation/rust-ui-benchmark-windows`](https://github.com/kkRelation/rust-ui-benchmark-windows)):
   - **`app` Scaling Workbench (`30 / 300 / 1,000 / 3,000` live rows, ~558 to 33,000+ nodes)**:
     sidebar, search bar, KPI cards, bar chart, filter toggles, sortable orders table, and
     wrapping-text message feed — measuring:
     - **Cold Startup**: process launch / blueprint load to first complete rendered frame;
     - **Idle Footprint (3 s settled)**: RSS / Process Working Set, dedicated & shared VRAM,
       CPU%, and thread wakeups (verifying true `WakeDemand::Parked` zero-wakeup rest);
     - **Single-Interaction Latency (`p50 / p95 / p99`)**: `hover-nav`, `hover-row`,
       `click-compare`, `click-filter`, `click-sort`, `click-menu`, `key-search`, `key-type`,
       `page-messages`, `page-overview`;
     - **144 Hz Scroll Pacing**: `scroll`, `scroll-wheel`, `scroll-fling` frame times & missed
       refresh count;
     - **Interactive Window Resize**: dynamic `640×480 ↔ 1200×800` relayout + text re-wrap;
     - **Release Binary Size**: size-optimized profile (`opt-level = "z"`, LTO, `panic = "abort"`).
   - **`list` Massive Virtualization (`10,000` to `1,000,000` rows)**:
     verifying constant-time `@virtual` window sliding, `0 B` steady-state allocations, and
     sub-millisecond 144 Hz fling frames regardless of dataset length.
   - **Windows Native Resource Lifecycle**: Process Working Set, dedicated/shared VRAM, idle GPU
     engine silence, warm show/hide latency, and multi-window overhead.
2. **Fret Native Engine & DCC Stress Scenarios**:
   - **120 Hz Game HUD High-Frequency Telemetry**: 30–50 per-frame numeric/bar/text updates +
     single-key `Keyed Table` mutations under tight `<= 1.0 ms` CPU budget (leaving > 7 ms of an
     8.33 ms 120 Hz frame for the host game engine).
   - **Studio DCC Workbench Stress**: 10,000-row Outliner + 120 Hz `DragNumber` scrub + live
     `SplitPanel` resize + overlapping `BackdropBlur`/multi-shadow layers (draw-call count, PSO
     switches, and transient offscreen RT pool reuse).
   - **Cold Text Shaping & Glyph Atlas Spike**: initial CJK / mixed-script page load and atlas
     pressure without mid-frame hitching.
   - **WASM (WebGPU + Canvas2D) 60 fps Margin & Startup**: browser single-threaded frame breakdown
     and cold init latency.

## Execution Waves & Ownership

| Wave | Scope | Primary Owned Paths | Exit Gates |
| --- | --- | --- | --- |
| **97-W1** | **Unified Stage-Breakdown Perf Harness & Baselines**: Build a deterministic, reproducible benchmark runner (`kits/fret-test` / dedicated bench binary) emitting per-stage CPU/GPU timings (`input`, `controls`, `vm_flush`, `taffy_layout`, `text_shape`, `paint_extract`, `wgpu_prepare`, `wgpu_render`, `alloc_bytes`, `draw_calls`, `pso_switches`, `rss_bytes`, `vram_bytes`) in JSON + Chrome Trace format across all `gui-bench`-equivalent (`app` 30..3000, `list` 10k..1M), Windows lifecycle, 120 Hz HUD, and DCC Studio scenarios. Optionally prepare an upstream-ready `fret` entry for `zortax/gui-bench` (Linux/Wayland via WSL/CI or reference implementation). | `crates/fret-wgpu/benches/`, `kits/fret-test/`, `docs/benchmarks.md` | Single command produces reproducible `p50/p95/p99` stage-breakdown JSON + flamegraph/trace for every scenario; zero flaky wall-clock assertions in unit tests; baseline table recorded before any optimization edits. |
| **97-W2** | **Top-3 Structural Bottleneck Optimization Pass**: Driven strictly by `97-W1` flamegraphs (no speculative micro-tuning or premature complexity), fix the highest-leverage structural hotspots — expected candidates include `hover-row` / single-node paint-only fast-path pruning on 33k-node trees, Taffy incremental subtree dirty-boundary tightening during `resize` / `SplitPanel` drag, keyed `for` sort/filter reconciliation overhead (`click-sort` / `key-type`), high-frequency numeric text shaping cache reuse (120 Hz HUD & `DragNumber`), and `DrawList` / `fret-wgpu` batch-break & offscreen RT pool optimization. | Profiling-selected modules across `crates/fret-core/`, `crates/fret-data/`, `crates/fret-base/`, `crates/fret-wgpu/` | Before/after comparison table shows verified p95/p99 improvements on target scenarios with zero semantic regressions, zero allocation-budget regressions, and full `craft_oracle` + `gpu_goldens` green. |
| **97-W3** | **Deterministic Complexity & GPU Batching Ratchets**: Lock structural wins into CI using hardware-independent deterministic counters (not flaky millisecond thresholds): visited-node complexity bounds for single-row hover on 10k+ trees, Taffy layout-node touch caps on localized updates, `DrawCall` & `PSO` switch ceilings on flagship Studio/App/HUD scenes, and `0 B` steady-state + `WakeDemand::Parked` idle-wakeup assertions. | `crates/fret-core/tests/`, `crates/fret-data/tests/`, `crates/fret-wgpu/tests/`, `docs/contracts.md` | All deterministic complexity & batching ratchets pass cleanly on Windows, Linux, and macOS CI with zero wall-clock flakiness. |

## Engineering Principles

- **Measure first, optimize second**: No speculative caches or unsafe shortcuts without a `97-W1`
  stage-breakdown profile showing the bottleneck owns a meaningful fraction of frame time.
- **Keep abstractions clean**: Prefer algorithmic / dirty-boundary / data-layout fixes over layered
  caching hacks that introduce stale-state bugs.
- **Anti-Goodhart benchmarks**: Run full real controls, real `@fret(1)` `.fretb` pipelines, real
  Parley text shaping, and real `wgpu` rendering — never bypass styling, hit-testing, or text
  shaping to inflate synthetic numbers.
