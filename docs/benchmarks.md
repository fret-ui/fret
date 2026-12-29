# End-to-end frame benchmarks

On the RTX 4090 (revision `12c058dc5b`, after completing [Plan 97](plans/97-end-to-end-profiling-and-120hz-performance-hardening.md)), the 3,000-row eager app (21,040 retained nodes) finishes a row hover in **0.4689 ms at p95** (down from 11.2231 ms, **23.9x**) and 144 Hz wheel scrolling in **2.0455 ms at p95** with **0 / 64 missed deadlines** (down from 18.2866 ms and 64 / 64 missed). Sorting 3,000 live rows runs VM flush in **0.9494 ms at p95** (down from 439.0989 ms, **462.5x**), cold text preparation finishes in **21.5191 ms** (down from 934.1436 ms, **43.4x**), and the 1,000,000-row virtual list finishes a 144 Hz fling frame in **2.1463 ms at p95** with **2 draw calls** (down from 70) and 41 retained nodes.

These are Fret measurements for the app and list workloads modeled on [gui-bench](https://github.com/zortax/gui-bench), plus native stress cases from the [profiling plan](plans/97-end-to-end-profiling-and-120hz-performance-hardening.md). Comparing frameworks requires matching fixtures, fonts, input sequences, completion fences and hardware. This run measures one implementation.

## Plan 97 before vs. after highlights (RTX 4090 `--release`)

Comparison between the `97-W1` baseline (`b3611fcd7a`) and the completed `97-W2`/`97-W3` run (`12c058dc5b`) on the same host and measurement contract:

| Scenario | Metric | `97-W1` baseline | `97-W2`/`W3` final | Improvement |
| --- | --- | ---: | ---: | ---: |
| `ParityApp3000.scroll_wheel` | `paint_extract` p95 | 6.0624 ms | 0.0824 ms | 73.6x |
| `ParityApp3000.scroll_wheel` | `input` p95 | 8.5321 ms | 0.0707 ms | 120.7x |
| `ParityApp3000.scroll_wheel` | Total p95 / 144 Hz missed | 18.2866 ms (64/64) | 2.0455 ms (0/64) | 8.9x; 64 -> 0 |
| `ParityApp3000.hover_row` | `paint_extract` p95 | 6.2927 ms | 0.0491 ms | 128.2x |
| `ParityApp3000.hover_row` | Total p95 | 11.2231 ms | 0.4689 ms | 23.9x |
| `ParityApp3000.click_sort` | `vm_flush` p95 | 439.0989 ms | 0.9494 ms | 462.5x |
| `ParityApp3000.click_sort` | Total p95 / median alloc | 448.9129 ms / 176.45 MB | 9.7352 ms / 0.95 MB | 46.1x; 185x less alloc |
| `ParityApp3000.resize` | `layout_text` p95 / Total p95 | 59.3304 ms / 66.9033 ms | 9.8394 ms / 15.2354 ms | 6.0x / 4.4x |
| `ParityApp3000.click_filter` | `vm_flush` p95 / median alloc | 462.6883 ms / 92.58 MB | 179.1656 ms / 1.65 MB | 2.58x; 56x less alloc |
| `ParityApp3000.key_type` | `vm_flush` p95 / Total p95 | 257.5247 ms / 347.9554 ms | 123.5452 ms / 222.3391 ms | 2.08x / 1.56x |
| `ColdTextSpike.cold` | `wgpu_prepare` / Total | 934.1436 ms / 935.9921 ms | 21.5191 ms / 23.5322 ms | 43.4x / 39.8x |
| `ParityStartupIdle` | `wgpu_prepare` / idle RSS | 916.9065 ms / 186.42 MB | 25.7880 ms / 120.59 MB | 35.6x; -35% RSS |
| `ParityList10k` / `1m` | Draw calls / median alloc | 70 / 51,520 B | 2 / 10,652 B | 35x fewer draws; 4.8x less alloc |
| `Hud120Hz` | Draw calls / `transform_change` | 131 / 128 | 3 / 0 | 43.7x fewer draws; 0 transform breaks |
| `StudioDcc` | Total p50 / p95 | 1.0775 / 1.1874 ms | 0.8326 / 1.0977 ms | 0 missed 120 Hz; 0.80 ms CPU thru prepare |

## Reproduce the release run

Run in PowerShell 7 at the repository root with the locked dependencies cached. The relative paths below place the dedicated build directory, report and trace beside the checkout. Use a fresh shell with no workload or capture filter set.

```powershell
$env:CARGO_TARGET_DIR = '../target-p97-final'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_NET_OFFLINE = 'true'
$env:FRET_BENCH_WARMUP = '16'
$env:FRET_BENCH_SAMPLES = '64'
$env:FRET_BENCH_TRACE_PATH = '../plan97-final-trace.json'
cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features fret --bin profile-bench > ../plan97-final-report.json
if ($LASTEXITCODE -ne 0) { throw 'profile-bench failed' }
$report = Get-Content -Raw ../plan97-final-report.json | ConvertFrom-Json
$trace = Get-Content -Raw $env:FRET_BENCH_TRACE_PATH | ConvertFrom-Json
$report.workloads | Select-Object id, samples, median_ms, p95_ms, p99_ms
$trace.traceEvents.Count
```

Set `FRET_BENCH_WORKLOAD` before running to select `ParityStartupIdle`, `ParityApp`, one size such as `ParityApp3000`, one interaction such as `ParityApp3000.click_sort`, `ParityList`, `ParityList10k`, `ParityList1m`, `Hud120Hz`, `StudioDcc` or the paired `ColdTextSpike`. Omit `FRET_BENCH_TRACE_PATH` to disable tracing. The [runner](../benches/fret-bench/src/bin/profile_bench.rs) writes JSON to stdout and a separate Chrome trace for Perfetto or a Chrome trace viewer.

## Measurement contract

| Property | Recorded configuration |
| --- | --- |
| Date and code | 2026-12-29, revision `12c058dc5b` (Plan 97-W1/W2A/W2B/W2C/W3 complete) |
| Host | Windows 11 build 26300, Intel Core i9-13900KF, 64 GB RAM |
| Build | Rust 1.100.0, release, debug assertions disabled |
| Adapter | NVIDIA GeForce RTX 4090, discrete GPU, Vulkan, NVIDIA driver 621.47 |
| Surface | 1280 × 800 offscreen, Rgba8Unorm, 1× sampling, scale 1.0, Depth32Float for the HUD |
| Samples | 16 warmup frames excluded, 64 measured frames per repeated case, one frame each for startup and cold text |
| Trace | 35 reports, 2,114 measured frames, 14,799 complete events, including a separate startup setup event |

All fixtures compile `@fret(1)` in memory, verify the `.fretb` with `FretBundle` and mount it with a real `UiTree`, `DataStore` and `BaseRuntime`. Compilation is outside sampling. Noto Sans Regular goes through `TextLayoutCache`, draw-list extraction and the shared wgpu renderer. App interactions use fresh mounts and share a renderer in the full run. Filtered processes can have different cache and RSS history.

- **Input** includes Core and Base dispatch, hit testing, viewport changes or host telemetry writes. **Controls** includes action handling, host model construction, animation ticks and projections. **VM flush** includes virtual snapshot construction and publication, binding evaluation, controller settlement and keyed reconciliation.
- **Layout and text** (`layout_text`) covers the surface layout, text measurement and `BaseRuntime::sync_layout_with_text` after each solve. If controller geometry makes layout dirty, `SurfaceFrame::settle_layout_with_feedback` runs the correction and sync again within the same interval. The benchmark fails if geometry cannot settle within the production pass limit. Only then does **paint extraction** begin. It covers draw-list extraction, remaining text work and clearing dirty state.
- **wgpu prepare** starts before attachment resize and includes staging, atlas work and upload submission. **wgpu render** covers pass recording, submission, the blocking completion wait and ring recall. These are host wall times. The queue wait can include earlier uploads. There is no swapchain or presentation delay.
- The [profiler](../benches/fret-bench/src/profile.rs) uses the same monotonic `Instant` readings for stage durations and trace boundaries. Each complete event carries the scenario in `cat`, the stage in `name` and a zero-based `frame_index` with `frame_start_us` and `frame_end_us` in `args`. Timestamps use microseconds relative to the first measured frame. Stage intervals are disjoint and preserve gaps such as the allocation counter handoff. The total includes these gaps. Pacing sleeps, post-frame geometry checks, trace recording and JSON serialization run outside the frame timer. Deadline checks use the measured completion timestamp.

## Scenario results and remaining headroom

- **Startup and idle.** The in-process 30-row first frame dropped from 1,549.0614 ms to **841.0226 ms**, with `wgpu_prepare` down from 916.9065 ms to **25.7880 ms** via lazy pipeline specialization. Setup took 810.4241 ms including 6.9452 ms for bundle loading, model/mount creation and font setup (the remainder is Vulkan/wgpu device & offscreen init). The tree reported `WakeDemand::Parked` before and after a 1.000074 s sleep, with 0 ms process CPU and idle RSS of 120,590,336 bytes (down from 186,417,152 bytes).
- **Eager app (30..3,000 rows, up to 21,040 retained nodes).** Hovering any row or nav entry on 3,000 live rows now completes in **0.4689 ms** / **0.9018 ms** at p95 (with `paint_extract` at 0.0491 ms via cached `MeasuredTextEnvelope` + `ClipChildBands` culling and `input` at 0.0207 ms via `ClipChildBands` spatial hit-testing). 144 Hz wheel scrolling on 3,000 live rows hits **2.0455 ms p95** with **0 / 64 missed deadlines** (`paint_extract` 0.0824 ms). Sorting 3,000 live rows uses in-place keyed-`for` reconciliation (`vm_flush` 0.9494 ms, down 462.5x). Full-list filter/type re-mounting of 1,500–3,000 eager nodes (`click_filter` / `key_type`) remains the largest remaining eager-list cost (addressed ergonomically by `@virtual` and structurally by Plan 100's `fret-data` subtraction).
- **Virtual lists (10k / 1M rows).** Both maintain 41 retained nodes, 64 inertial frames, 36 window revisions, **0 B** on every inertia tick, **0 missed 144 Hz deadlines**, and **2 draw calls** (down from 70 via 2D-translation folding). Median per-frame allocation dropped from 51,520 B to **10,652 B** (residual allocations come from host snapshot/wgpu submission; the whole-frame 0 B budget remains an explicit follow-up target).
- **HUD (120 Hz, 40 bars + 128 damage numbers over caller depth scene).** Missed **0 deadlines**, collapsed from 131 draws (`128` transform breaks) to **3 draws (`0` transform breaks)**, and reduced CPU through extraction to 1.2979 / 1.3940 / 1.4509 ms and CPU through prepare to 1.5855 / 1.6963 / 1.8186 ms (still above the 1.0000 ms p95 stretch target by 0.6963 ms; Plan 100-W1A `BundleChanges` lockless queues and W2 host telemetry channels target the remaining `vm_flush` + `layout_text` slice).
- **Studio DCC (10k outliner + simultaneous mouse/touch drag on DragNumber and SplitPane).** Missed **0 120 Hz deadlines**, p50/p95/p99 = **0.8326 / 1.0977 / 1.2885 ms**, CPU through prepare p95 = **0.8046 ms**, 5 draws, 4,672 B instance upload, 120 B atlas upload.
- **Cold text spike.** First-frame total dropped from 935.9921 ms to **23.5322 ms** (`wgpu_prepare` 21.5191 ms, 43.4x faster), against a warm median of **0.4508 ms** (0 B CPU allocations, 0 B atlas upload, 2 draws).

## Frame times

All times are milliseconds. The tables use nearest ranks rounded to four decimals. With 64 observations p99 is the maximum. Single-frame rows repeat one observation across the three columns. Quantiles are computed independently for each stage and for the total, so adding stage quantiles will generally give a different result. A dash indicates an unpaced case.

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 1 | 841.0226 | 841.0226 | 841.0226 | — | — |
| `ParityApp30.hover_nav` | 64 | 0.3749 | 0.5660 | 3.4986 | — | — |
| `ParityApp30.hover_row` | 64 | 0.3770 | 0.4786 | 0.5155 | — | — |
| `ParityApp30.click_filter` | 64 | 1.4174 | 3.4822 | 3.8318 | — | — |
| `ParityApp30.click_sort` | 64 | 0.8164 | 1.0360 | 12.6335 | — | — |
| `ParityApp30.key_type` | 64 | 2.6528 | 3.2116 | 10.9535 | — | — |
| `ParityApp30.scroll_wheel` | 64 | 1.0782 | 1.5392 | 2.5143 | 144 | 5 |
| `ParityApp30.resize` | 64 | 0.7827 | 0.9108 | 1.1597 | — | — |
| `ParityApp300.hover_nav` | 64 | 0.2930 | 0.3638 | 0.4994 | — | — |
| `ParityApp300.hover_row` | 64 | 0.3158 | 0.3905 | 0.7112 | — | — |
| `ParityApp300.click_filter` | 64 | 4.4455 | 25.5653 | 37.7600 | — | — |
| `ParityApp300.click_sort` | 64 | 1.7541 | 4.5161 | 15.8237 | — | — |
| `ParityApp300.key_type` | 64 | 17.7156 | 18.9059 | 21.8069 | — | — |
| `ParityApp300.scroll_wheel` | 64 | 1.6137 | 3.2742 | 6.8357 | 144 | 1 |
| `ParityApp300.resize` | 64 | 2.2493 | 4.7635 | 6.4187 | — | — |
| `ParityApp1000.hover_nav` | 64 | 0.6878 | 0.7640 | 0.8568 | — | — |
| `ParityApp1000.hover_row` | 64 | 0.7075 | 1.3621 | 4.2025 | — | — |
| `ParityApp1000.click_filter` | 64 | 14.1439 | 87.9861 | 97.4564 | — | — |
| `ParityApp1000.click_sort` | 64 | 3.2528 | 4.9463 | 7.0538 | — | — |
| `ParityApp1000.key_type` | 64 | 38.6270 | 40.1353 | 41.2952 | — | — |
| `ParityApp1000.scroll_wheel` | 64 | 1.5180 | 1.9435 | 7.1697 | 144 | 1 |
| `ParityApp1000.resize` | 64 | 5.3343 | 7.2312 | 8.1789 | — | — |
| `ParityApp3000.hover_nav` | 64 | 0.6904 | 0.9018 | 1.6079 | — | — |
| `ParityApp3000.hover_row` | 64 | 0.3518 | 0.4689 | 1.1663 | — | — |
| `ParityApp3000.click_filter` | 64 | 64.4215 | 340.9808 | 431.9819 | — | — |
| `ParityApp3000.click_sort` | 64 | 8.7281 | 9.7352 | 10.1582 | — | — |
| `ParityApp3000.key_type` | 64 | 194.4233 | 222.3391 | 226.4245 | — | — |
| `ParityApp3000.scroll_wheel` | 64 | 1.3957 | 2.0455 | 2.6007 | 144 | 0 |
| `ParityApp3000.resize` | 64 | 14.2485 | 15.2354 | 17.2195 | — | — |
| `ParityList10k` | 64 | 0.5140 | 2.3107 | 2.4317 | 144 | 0 |
| `ParityList1m` | 64 | 0.5375 | 2.1463 | 2.2044 | 144 | 0 |
| `Hud120Hz` | 64 | 1.7825 | 2.0997 | 2.1617 | 120 | 0 |
| `ColdTextSpike.cold` | 1 | 23.5322 | 23.5322 | 23.5322 | — | — |
| `ColdTextSpike.warm` | 64 | 0.4508 | 0.5147 | 0.7092 | — | — |
| `StudioDcc` | 64 | 0.8326 | 1.0977 | 1.2885 | 120 | 0 |

## Input, controls and publication

Each cell shows p50 / p95 / p99 in ms. Only `ParityStartupIdle` has a separate setup stage, recorded above and included in its total.

| Scenario | `input` | `controls` | `vm_flush` |
| --- | ---: | ---: | ---: |
| `ParityStartupIdle` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0000 / 0.0000 | 0.3515 / 0.3515 / 0.3515 |
| `ParityApp30.hover_nav` | 0.0227 / 0.0453 / 0.0518 | 0.0000 / 0.0001 / 0.0001 | 0.0453 / 0.0565 / 0.0872 |
| `ParityApp30.hover_row` | 0.0353 / 0.0394 / 0.0482 | 0.0001 / 0.0001 / 0.0001 | 0.0463 / 0.0561 / 0.0667 |
| `ParityApp30.click_filter` | 0.0332 / 0.0459 / 0.0943 | 0.0172 / 0.0314 / 0.0402 | 0.3691 / 1.6096 / 1.7888 |
| `ParityApp30.click_sort` | 0.0294 / 0.0330 / 0.0684 | 0.0143 / 0.0168 / 0.0364 | 0.0504 / 0.0644 / 0.1042 |
| `ParityApp30.key_type` | 0.0202 / 0.0314 / 0.0336 | 0.0119 / 0.0189 / 0.0205 | 1.1213 / 1.2178 / 1.3395 |
| `ParityApp30.scroll_wheel` | 0.0921 / 0.1273 / 0.6817 | 0.0050 / 0.0065 / 0.0089 | 0.0985 / 0.1230 / 0.8869 |
| `ParityApp30.resize` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0088 / 0.0113 / 0.0178 |
| `ParityApp300.hover_nav` | 0.0169 / 0.0234 / 0.0373 | 0.0000 / 0.0001 / 0.0001 | 0.0356 / 0.0496 / 0.0588 |
| `ParityApp300.hover_row` | 0.0166 / 0.0245 / 0.0337 | 0.0000 / 0.0001 / 0.0001 | 0.0413 / 0.0529 / 0.0625 |
| `ParityApp300.click_filter` | 0.0572 / 0.0707 / 0.0871 | 0.0395 / 0.0481 / 0.0540 | 2.8019 / 14.3192 / 16.0173 |
| `ParityApp300.click_sort` | 0.0287 / 0.0540 / 0.2472 | 0.0155 / 0.0251 / 0.0718 | 0.0909 / 0.1038 / 0.1964 |
| `ParityApp300.key_type` | 0.0371 / 0.0491 / 0.0618 | 0.0352 / 0.0439 / 0.0553 | 10.2751 / 10.9002 / 13.3510 |
| `ParityApp300.scroll_wheel` | 0.0732 / 0.2018 / 0.2977 | 0.0055 / 0.0187 / 0.1275 | 0.1017 / 0.3307 / 0.5217 |
| `ParityApp300.resize` | 0.0001 / 0.0003 / 0.0007 | 0.0001 / 0.0002 / 0.0003 | 0.0151 / 0.0417 / 0.0540 |
| `ParityApp1000.hover_nav` | 0.0206 / 0.0289 / 0.0351 | 0.0000 / 0.0001 / 0.0001 | 0.0426 / 0.0552 / 0.0616 |
| `ParityApp1000.hover_row` | 0.0201 / 0.0401 / 0.0578 | 0.0000 / 0.0001 / 0.0002 | 0.0496 / 0.0867 / 0.1515 |
| `ParityApp1000.click_filter` | 0.0650 / 0.0993 / 0.1070 | 0.0530 / 0.0609 / 0.0885 | 10.9388 / 48.9828 / 52.4132 |
| `ParityApp1000.click_sort` | 0.0382 / 0.0641 / 0.0983 | 0.0282 / 0.0448 / 0.1452 | 0.2518 / 0.3152 / 0.7807 |
| `ParityApp1000.key_type` | 0.0449 / 0.0561 / 0.0614 | 0.0717 / 0.0815 / 0.4771 | 23.5476 / 24.8598 / 26.5196 |
| `ParityApp1000.scroll_wheel` | 0.0646 / 0.0821 / 0.1038 | 0.0042 / 0.0059 / 0.0073 | 0.0873 / 0.1105 / 0.1134 |
| `ParityApp1000.resize` | 0.0002 / 0.0003 / 0.0004 | 0.0001 / 0.0002 / 0.0003 | 0.0266 / 0.0355 / 0.0517 |
| `ParityApp3000.hover_nav` | 0.0192 / 0.0424 / 0.0636 | 0.0001 / 0.0001 / 0.0002 | 0.0406 / 0.0741 / 0.3269 |
| `ParityApp3000.hover_row` | 0.0147 / 0.0207 / 0.0293 | 0.0000 / 0.0001 / 0.0001 | 0.0386 / 0.0512 / 0.0596 |
| `ParityApp3000.click_filter` | 0.0703 / 0.1267 / 0.1376 | 0.0814 / 0.1274 / 0.1530 | 55.0166 / 179.1656 / 234.3819 |
| `ParityApp3000.click_sort` | 0.0713 / 0.0791 / 0.1548 | 0.0724 / 0.0794 / 0.1074 | 0.8372 / 0.9494 / 1.1664 |
| `ParityApp3000.key_type` | 0.0490 / 0.0612 / 0.1230 | 0.1458 / 0.1579 / 0.1648 | 109.1668 / 123.5452 / 137.5268 |
| `ParityApp3000.scroll_wheel` | 0.0442 / 0.0707 / 0.0799 | 0.0017 / 0.0044 / 0.0052 | 0.0541 / 0.0863 / 0.1111 |
| `ParityApp3000.resize` | 0.0002 / 0.0003 / 0.0005 | 0.0002 / 0.0002 / 0.0003 | 0.0330 / 0.0369 / 0.0448 |
| `ParityList10k` | 0.0002 / 0.0005 / 0.0006 | 0.0176 / 0.0495 / 0.0651 | 0.0321 / 1.6225 / 1.7053 |
| `ParityList1m` | 0.0003 / 0.0005 / 0.0005 | 0.0241 / 0.0473 / 0.0555 | 0.0370 / 1.5184 / 1.5700 |
| `Hud120Hz` | 0.0312 / 0.0380 / 0.0739 | 0.0483 / 0.0914 / 0.1258 | 0.6047 / 0.6645 / 0.6752 |
| `ColdTextSpike.cold` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0000 / 0.0000 | 0.0433 / 0.0433 / 0.0433 |
| `ColdTextSpike.warm` | 0.0000 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0033 / 0.0078 / 0.0101 |
| `StudioDcc` | 0.0901 / 0.1542 / 0.1693 | 0.0129 / 0.0241 / 0.0304 | 0.0630 / 0.0932 / 0.1045 |

## Layout, extraction and rendering

Each cell shows p50 / p95 / p99 in ms.

| Scenario | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 3.1083 / 3.1083 / 3.1083 | 0.5323 / 0.5323 / 0.5323 | 25.7880 / 25.7880 / 25.7880 | 0.7973 / 0.7973 / 0.7973 |
| `ParityApp30.hover_nav` | 0.0041 / 0.0052 / 0.0112 | 0.0679 / 0.0789 / 0.0937 | 0.1054 / 0.1157 / 0.1239 | 0.1229 / 0.2626 / 3.2392 |
| `ParityApp30.hover_row` | 0.0040 / 0.0048 / 0.0130 | 0.0671 / 0.0802 / 0.0855 | 0.1049 / 0.1175 / 0.1886 | 0.1169 / 0.1889 / 0.2485 |
| `ParityApp30.click_filter` | 0.0740 / 0.9919 / 1.0839 | 0.1004 / 0.1880 / 0.1969 | 0.4449 / 0.4653 / 0.6100 | 0.1466 / 0.2654 / 0.5104 |
| `ParityApp30.click_sort` | 0.0468 / 0.0542 / 0.0880 | 0.0947 / 0.1030 / 0.1209 | 0.4525 / 0.5300 / 0.7345 | 0.1303 / 0.2382 / 11.8519 |
| `ParityApp30.key_type` | 0.6722 / 0.7820 / 0.8796 | 0.1973 / 0.2196 / 0.3167 | 0.4532 / 0.4984 / 0.7435 | 0.1487 / 0.4164 / 8.3828 |
| `ParityApp30.scroll_wheel` | 0.0161 / 0.0218 / 0.0357 | 0.1069 / 0.1182 / 0.2200 | 0.5044 / 0.6365 / 0.8061 | 0.2418 / 0.4664 / 0.8841 |
| `ParityApp30.resize` | 0.1288 / 0.1417 / 0.1600 | 0.0966 / 0.1085 / 0.1217 | 0.3304 / 0.4736 / 0.7433 | 0.1276 / 0.1899 / 0.2961 |
| `ParityApp300.hover_nav` | 0.0031 / 0.0048 / 0.0055 | 0.0338 / 0.0417 / 0.0445 | 0.1023 / 0.1096 / 0.1119 | 0.0987 / 0.1273 / 0.2899 |
| `ParityApp300.hover_row` | 0.0036 / 0.0045 / 0.0048 | 0.0328 / 0.0381 / 0.0824 | 0.1047 / 0.1091 / 0.1381 | 0.1138 / 0.1742 / 0.5033 |
| `ParityApp300.click_filter` | 0.3664 / 9.4604 / 22.5029 | 0.2285 / 0.4675 / 0.6024 | 0.4732 / 0.4953 / 0.6680 | 0.3105 / 0.5737 / 2.4728 |
| `ParityApp300.click_sort` | 0.2366 / 0.2690 / 0.3006 | 0.2692 / 0.3118 / 0.4867 | 0.4697 / 0.6688 / 0.7122 | 0.4799 / 3.3825 / 14.6849 |
| `ParityApp300.key_type` | 5.7317 / 6.2277 / 6.6886 | 0.3337 / 0.4048 / 0.4252 | 0.4838 / 0.5681 / 0.6057 | 0.7676 / 1.1538 / 2.9695 |
| `ParityApp300.scroll_wheel` | 0.0153 / 0.0321 / 0.0715 | 0.0709 / 0.2186 / 0.3326 | 0.6259 / 0.9379 / 1.4292 | 0.6463 / 2.2601 / 6.0436 |
| `ParityApp300.resize` | 0.8757 / 1.8155 / 3.2127 | 0.2886 / 0.5947 / 0.6640 | 0.4822 / 0.7772 / 1.2893 | 0.5198 / 2.8627 / 4.8148 |
| `ParityApp1000.hover_nav` | 0.0038 / 0.0051 / 0.0059 | 0.0388 / 0.0450 / 0.0469 | 0.1058 / 0.1123 / 0.1159 | 0.4767 / 0.5500 / 0.6080 |
| `ParityApp1000.hover_row` | 0.0042 / 0.0083 / 0.0157 | 0.0371 / 0.0584 / 0.1037 | 0.1085 / 0.1300 / 0.1523 | 0.4853 / 1.0330 / 3.9709 |
| `ParityApp1000.click_filter` | 1.0342 / 35.2081 / 37.2357 | 1.0719 / 1.6386 / 1.7258 | 0.6885 / 0.7641 / 0.9524 | 0.6861 / 2.5066 / 12.7377 |
| `ParityApp1000.click_sort` | 0.7326 / 0.8113 / 1.5159 | 0.9782 / 1.4401 / 2.0498 | 0.6553 / 0.7070 / 0.8146 | 0.5374 / 2.5471 / 3.4927 |
| `ParityApp1000.key_type` | 12.9694 / 13.4808 / 13.8901 | 0.5493 / 0.6426 / 0.7215 | 0.4909 / 0.5405 / 0.6086 | 0.8103 / 0.9329 / 3.4770 |
| `ParityApp1000.scroll_wheel` | 0.0128 / 0.0165 / 0.0174 | 0.0693 / 0.0811 / 0.0883 | 0.6921 / 0.7328 / 0.7448 | 0.6048 / 1.1465 / 6.2180 |
| `ParityApp1000.resize` | 2.8697 / 3.1602 / 3.5827 | 1.1414 / 1.4003 / 2.3768 | 0.5098 / 0.7241 / 0.7472 | 0.6226 / 2.9700 / 3.4616 |
| `ParityApp3000.hover_nav` | 0.0035 / 0.0073 / 0.0105 | 0.0387 / 0.0659 / 0.0768 | 0.1049 / 0.1259 / 0.1382 | 0.4724 / 0.6584 / 1.0330 |
| `ParityApp3000.hover_row` | 0.0032 / 0.0045 / 0.0057 | 0.0376 / 0.0491 / 0.0867 | 0.1036 / 0.1127 / 0.1518 | 0.1517 / 0.1967 / 0.8458 |
| `ParityApp3000.click_filter` | 2.9979 / 154.8049 / 214.6929 | 3.8968 / 5.2696 / 10.0646 | 0.6907 / 0.9950 / 1.1818 | 0.7417 / 3.4616 / 8.9883 |
| `ParityApp3000.click_sort` | 2.3216 / 2.8068 / 3.0184 | 4.0876 / 4.7475 / 5.4476 | 0.7023 / 0.7414 / 0.7542 | 0.6308 / 0.7593 / 1.8286 |
| `ParityApp3000.key_type` | 80.7633 / 84.0554 / 99.7694 | 2.5029 / 2.9468 / 3.7350 | 0.4934 / 0.5214 / 0.5675 | 0.8525 / 3.5386 / 3.8312 |
| `ParityApp3000.scroll_wheel` | 0.0058 / 0.0124 / 0.0166 | 0.0569 / 0.0824 / 0.0960 | 0.6708 / 0.7307 / 0.8826 | 0.5330 / 1.3989 / 2.0110 |
| `ParityApp3000.resize` | 9.1037 / 9.8394 / 9.9883 | 3.6959 / 4.0235 / 4.2748 | 0.5403 / 0.7443 / 0.7587 | 0.6691 / 0.9430 / 3.3160 |
| `ParityList10k` | 0.0098 / 0.1703 / 0.1978 | 0.0468 / 0.1190 / 0.1880 | 0.1568 / 0.1736 / 0.1805 | 0.2063 / 0.3202 / 0.4068 |
| `ParityList1m` | 0.0063 / 0.1469 / 0.1765 | 0.0392 / 0.0814 / 0.0890 | 0.1524 / 0.1702 / 0.2025 | 0.2243 / 0.3778 / 0.4114 |
| `Hud120Hz` | 0.4133 / 0.4666 / 0.4868 | 0.1960 / 0.2325 / 0.2582 | 0.2833 / 0.3080 / 0.4167 | 0.2307 / 0.3806 / 0.4115 |
| `ColdTextSpike.cold` | 1.0854 / 1.0854 / 1.0854 | 0.1434 / 0.1434 / 0.1434 | 21.5191 / 21.5191 / 21.5191 | 0.7395 / 0.7395 / 0.7395 |
| `ColdTextSpike.warm` | 0.0019 / 0.0044 / 0.0055 | 0.0175 / 0.0248 / 0.0271 | 0.3627 / 0.3708 / 0.3753 | 0.0653 / 0.0984 / 0.2945 |
| `StudioDcc` | 0.1422 / 0.2047 / 0.2318 | 0.0396 / 0.0520 / 0.0619 | 0.2753 / 0.3031 / 0.3344 | 0.1992 / 0.3639 / 0.4247 |

## Memory and renderer counters

Nodes are the final retained count after the last interaction. Search can leave a filtered subset. Allocations and allocated bytes are per-frame medians on the measuring thread, including the renderer. RSS is process physical memory sampled after the measured window, including allocations retained from earlier workloads. The startup RSS here precedes the idle interval. GPU counters are independent per-field maxima across measured frames. The six `batch_breaks` entries appear in order of `pipeline_kind` / `texture_or_atlas_page` / `overlap_order` / `transform_change` / `barrier` / `hardware_scissor`. Upload columns are bytes.

| Scenario | Nodes | Allocations | Allocated bytes | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 250 | 60083 | 19079240 | 120479744 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 12087 |
| `ParityApp30.hover_nav` | 250 | 66 | 10684 | 200773632 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.hover_row` | 250 | 66 | 10684 | 202715136 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.click_filter` | 250 | 150 | 44416 | 204337152 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp30.click_sort` | 250 | 102 | 32776 | 204406784 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 41584 | 0 |
| `ParityApp30.key_type` | 124 | 1184 | 500069 | 204771328 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp30.scroll_wheel` | 250 | 67 | 10708 | 204734464 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp30.resize` | 250 | 179 | 49521 | 204816384 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp300.hover_nav` | 2140 | 66 | 10684 | 214560768 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.hover_row` | 2140 | 66 | 10684 | 214405120 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.click_filter` | 2140 | 338 | 212496 | 216576000 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp300.click_sort` | 2140 | 106 | 118216 | 215756800 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp300.key_type` | 1006 | 7888 | 3222183 | 215740416 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp300.scroll_wheel` | 2140 | 67 | 10708 | 215633920 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp300.resize` | 2140 | 719 | 315201 | 217919488 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp1000.hover_nav` | 7040 | 66 | 10684 | 237256704 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.hover_row` | 7040 | 66 | 10684 | 230658048 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.click_filter` | 7040 | 756 | 593560 | 236421120 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp1000.click_sort` | 7040 | 107 | 328008 | 231038976 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp1000.key_type` | 1937 | 16963 | 6692403 | 233299968 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp1000.scroll_wheel` | 7040 | 67 | 10708 | 231239680 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp1000.resize` | 7040 | 2119 | 1004001 | 232845312 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp3000.hover_nav` | 21040 | 66 | 10684 | 290471936 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.hover_row` | 21040 | 66 | 10684 | 290725888 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.click_filter` | 21040 | 1937 | 1650804 | 304500736 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp3000.click_sort` | 21040 | 109 | 953160 | 291332096 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 43408 | 0 |
| `ParityApp3000.key_type` | 10834 | 79531 | 32718553 | 299974656 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp3000.scroll_wheel` | 21040 | 67 | 10708 | 290816000 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp3000.resize` | 21040 | 6119 | 2972001 | 293900288 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityList10k` | 41 | 65 | 10652 | 201658368 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `ParityList1m` | 41 | 65 | 10652 | 201502720 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `Hud120Hz` | 259 | 534 | 135876 | 270520320 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47280 | 154 |
| `ColdTextSpike.cold` | 38 | 41287 | 15449353 | 273711104 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 156912 | 48709 |
| `ColdTextSpike.warm` | 38 | 51 | 9724 | 273944576 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 0 | 0 |
| `StudioDcc` | 54 | 137 | 30252 | 279007232 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 4672 | 120 |

## Editor stress benchmarks (`editor-bench`, Plan 98-W4)

To stress Fret's retained text shaping, `BlockBand` indexing, Tree-sitter background syntax/scopes, side-by-side diff alignment, AI streaming ghost diffs, and real GPU submission under realistic IDE workloads, [Plan 98](plans/98-editor-ide-ecosystem-and-ai-primitives.md) adds the dedicated [editor-bench](../benches/fret-bench/src/bin/editor_bench.rs) harness (`--features editor`).

On an Apple M4 Pro (macOS, Metal offscreen `1280 × 800`, `Rgba8Unorm`, `1×`, scale `1.0`, Rust `1.100.0` `--release`, `FRET_BENCH_WARMUP=16`, `FRET_BENCH_SAMPLES=64`), **all 7 editor stress workloads hit `0` missed deadlines** (`120 Hz` for 2 × 100k diff scroll, 200k wrapped Rust syntax scroll, 200k wrapped Rust burst typing with live Tree-sitter + Sticky Scroll + minimap, and resident ghost-diff scroll; `60 Hz` — and `< 5.1 ms` max — for 60 Hz AI streaming + concurrent edits + 1,000 static hunks):

### Plan 98-W4 hot-path highlights (Apple M4 Pro Metal `--release`)

| Workload | Metric | Before `98-W4` hot-path fixes | Final `98-W4` | Outcome |
| --- | --- | ---: | ---: | --- |
| `EditorSyntaxWrap200k.type_120hz` | Total p50 / p95 / p99 | 12.16 / 206.45 / 218.60 ms | 2.9067 / 4.5471 / 4.8718 ms | **44.9x p99 speedup** (`56 -> 0` missed 120 Hz; incremental `TreeSitterSession` + off-thread tree retirement + chunked lexical checkpoints) |
| `EditorAiStream60Hz.stream_and_scroll` | Total p50 / p95 / p99 | 11.44 / 17.55 / 18.38 ms | 3.7850 / 4.7178 / 5.0888 ms | **3.61x p99 speedup** (`3 -> 0` missed 60 Hz; stays under 120 Hz budget via incremental `GhostDiffSession` + O(log N) disjoint shift + pre-validated atomic bands) |
| `EditorDiff2x100k.resident_scroll_120hz` | CPU max alloc / Atlas upload / p99 | — | **0 B** / **0 B** / **4.5124 ms** | `0` missed 120 Hz, `4` draw calls, `0` alignment rounds, `WakeDemand::Parked` |
| `EditorAiStream60Hz.resident_scroll_120hz` | CPU max alloc / Atlas upload / p99 | — | **0 B** / **0 B** / **3.6955 ms** | `0` missed 120 Hz, `4` draw calls, `64/64` Ready action pills verified, `WakeDemand::Parked` |

### Reproduce the editor stress run

Run in a POSIX shell (`zsh`/`bash`) at the repository root with locked dependencies cached:

```bash
CARGO_TARGET_DIR=../target-p98-bench \
CARGO_INCREMENTAL=0 \
CARGO_NET_OFFLINE=true \
FRET_BENCH_WARMUP=16 \
FRET_BENCH_SAMPLES=64 \
FRET_BENCH_TRACE_PATH=../plan98-editor-trace.json \
cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features editor --bin editor-bench \
  > ../plan98-editor-report.json
```

Set `FRET_BENCH_WORKLOAD` to select a single workload or prefix (for example `EditorDiff2x100k`, `EditorSyntaxWrap200k`, `EditorAiStream60Hz`, or `EditorSyntaxWrap200k.type_120hz`).

### Editor frame times & stage breakdown (Apple M4 Pro, Metal, ms)

All times are milliseconds (`p50 / p95 / p99`). With 64 measured frames, `p99` equals the maximum. `EditorDiff2x100k.cold` measures a single cold frame including `19.2199 ms` setup (2 × 100k-line diff + initial alignment).

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed | `controls` | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `EditorDiff2x100k.cold` | 1 | 43.4581 | 43.4581 | 43.4581 | — | — | 0.0000 / 0.0000 / 0.0000 | 6.1638 / 6.1638 / 6.1638 | 0.2816 / 0.2816 / 0.2816 | 10.8080 / 10.8080 / 10.8080 | 6.9836 / 6.9836 / 6.9836 |
| `EditorDiff2x100k.scroll_120hz` | 64 | 4.3368 | 4.6864 | 5.5951 | 120 | 0 | 0.0000 / 0.0001 / 0.0001 | 0.8843 / 1.0116 / 1.0382 | 0.3778 / 0.4315 / 0.4347 | 2.0275 / 2.2334 / 3.4719 | 1.0265 / 1.1325 / 1.2432 |
| `EditorDiff2x100k.resident_scroll_120hz` | 64 | 4.0172 | 4.3047 | 4.5124 | 120 | 0 | 0.0000 / 0.0001 / 0.0003 | 0.6150 / 0.6787 / 0.6837 | 0.3532 / 0.3870 / 0.4020 | 2.0254 / 2.2187 / 2.2857 | 0.9992 / 1.0988 / 1.1680 |
| `EditorSyntaxWrap200k.scroll_120hz` | 64 | 3.3313 | 3.6896 | 3.8555 | 120 | 0 | 0.2652 / 0.3150 / 0.3432 | 0.5735 / 0.6938 / 0.8092 | 0.2510 / 0.2943 / 0.3350 | 1.3110 / 1.4871 / 1.5662 | 0.8443 / 0.9399 / 1.0973 |
| `EditorSyntaxWrap200k.type_120hz` | 64 | 2.9067 | 4.5471 | 4.8718 | 120 | 0 | 0.4350 / 1.5420 / 1.5537 | 0.3480 / 0.7045 / 0.7974 | 0.0413 / 0.3350 / 0.3802 | 0.6302 / 1.3367 / 1.5125 | 0.8614 / 0.9660 / 1.0324 |
| `EditorAiStream60Hz.stream_and_scroll` | 64 | 3.7850 | 4.7178 | 5.0888 | 60 | 0 | 0.2228 / 0.5361 / 0.7552 | 0.6017 / 0.8253 / 0.9269 | 0.3130 / 0.4206 / 0.5278 | 1.6052 / 2.0621 / 2.0760 | 0.9759 / 1.1162 / 1.2603 |
| `EditorAiStream60Hz.resident_scroll_120hz` | 64 | 2.5982 | 3.5330 | 3.6955 | 120 | 0 | 0.0017 / 0.0033 / 0.0056 | 0.3144 / 0.4666 / 0.4743 | 0.1795 / 0.2737 / 0.2871 | 1.1135 / 1.6265 / 1.7808 | 0.9728 / 1.1756 / 1.2089 |

### Editor memory, allocation & GPU counters (Apple M4 Pro, Metal)

`CPU max alloc` measures peak measuring-thread CPU allocations across input, controls, layout, and paint extraction (excluding GPU command encoding/driver overhead). `Median alloc` is per-frame median total allocations including the renderer. `batch_breaks` follows `pipeline_kind / texture_or_atlas_page / overlap_order / transform_change / barrier / hardware_scissor`.

| Scenario | Lines / Hunks | `CPU max alloc` | `Median alloc` | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload | Glyphs / Quads |
| --- | --- | ---: | ---: | ---: | ---: | --- | ---: | ---: | --- |
| `EditorDiff2x100k.cold` | 2 × 100k / 200 | 71,641,848 B | 89,469,451 B | 139,493,376 | 4 | 1 / 0 / 1 / 1 / 0 / 0 | 272,064 B | 15,435 B | 1,562 / 2,911 |
| `EditorDiff2x100k.scroll_120hz` | 2 × 100k / 200 | 115,146 B | 41,944 B | 145,014,784 | 4 | 1 / 0 / 1 / 1 / 0 / 0 | 283,424 B | 990 B | 1,860 / 2,937 |
| `EditorDiff2x100k.resident_scroll_120hz` | 2 × 100k / 200 | **0 B** | 12,528 B | 144,900,096 | 4 | 1 / 0 / 1 / 1 / 0 / 0 | 287,008 B | **0 B** | 1,884 / 2,906 |
| `EditorSyntaxWrap200k.scroll_120hz` | 200k (3 sticky) | 80,048 B | 30,432 B | 475,529,216 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 141,120 B | 140 B | 1,155 / 1,245 |
| `EditorSyntaxWrap200k.type_120hz` | 200k (3 sticky) | 30,122 B | 23,019 B | 494,567,424 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 132,368 B | **0 B** | 1,120 / 1,246 |
| `EditorAiStream60Hz.stream_and_scroll` | 20k / 1,008 | 479,802 B | 68,916 B | 500,563,968 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 160,848 B | 140 B | 941 / 1,711 |
| `EditorAiStream60Hz.resident_scroll_120hz` | 20k / 1,003 | **0 B** | 10,580 B | 500,678,656 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 154,960 B | **0 B** | 843 / 1,688 |
