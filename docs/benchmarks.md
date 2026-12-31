# End-to-end frame benchmarks

At `e56825fff3`, all eight paced RTX 4090 workloads met every deadline. The 3,000-row app scrolled at **2.3326 ms p95** at 144 Hz. Filtering the same eager list took **37.8393 ms p50** and **284.7180 ms p95**. The million-row virtual list used 41 retained nodes and two draw calls at **2.2280 ms p95**.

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

## Post-Foundations & Plan 100 (`e56825fff3`) vs Plan 97 (`12c058dc5b`)

The two RTX 4090 `--release` sweeps used the same frame contract. The [Plan 100](plans/100-fearless-architecture-subtraction-and-modernization.md) revision includes the core foundation changes through F4 and the virtualization work through 100-W2C.

| Scenario | Metric | Plan 97 | Post-foundations | Change |
| --- | --- | ---: | ---: | ---: |
| `ParityApp3000.click_filter` | Total p50 | 64.4215 ms | 37.8393 ms | -41.3% |
| `ParityApp3000.click_filter` | Total p95 | 340.9808 ms | 284.7180 ms | -16.5% |
| `ParityApp3000.click_filter` | Median allocated bytes | 1,650,804 | 1,055,836 | -36.0% |
| `ParityApp3000.click_filter` | Median allocation count | 1,937 | 157 | -91.9% |
| `ParityApp3000.key_type` | Total p95 | 222.3391 ms | 193.6865 ms | -12.9% |
| `ParityApp3000.scroll_wheel` | Total p95 | 2.0455 ms | 2.3326 ms | +14.0% |
| `ParityApp3000.hover_row` | Total p50 / p95 | 0.3518 / 0.4689 ms | 0.6999 / 2.7389 ms | See recheck below |
| Six 144 Hz and two 120 Hz workloads | Missed deadlines | 7 / 512 | 0 / 512 | 0 / 64 in each case |

`ParityApp3000.hover_row` showed a single-run spike in GPU completion time. The full trace puts `wgpu_render` at **2.5099 ms p95** and **8.7862 ms max**, including the host wait. An isolated recheck measured **0.3163 / 0.3726 ms** total p50 / p95. The tables retain the full sweep. The trace alone cannot identify the cause of the jitter.

## Reproduce the release run

Run in PowerShell 7 at the repository root with the locked dependencies cached. The relative paths below place the dedicated build directory, report and trace beside the checkout. Use a fresh shell with no workload or capture filter set.

```powershell
$env:CARGO_TARGET_DIR = '../target-post-foundations'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_NET_OFFLINE = 'true'
$env:FRET_BENCH_WARMUP = '16'
$env:FRET_BENCH_SAMPLES = '64'
$env:FRET_BENCH_TRACE_PATH = '../post-foundations-trace.json'
cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features fret --bin profile-bench > ../post-foundations-report.json
if ($LASTEXITCODE -ne 0) { throw 'profile-bench failed' }
$report = Get-Content -Raw ../post-foundations-report.json | ConvertFrom-Json
$trace = Get-Content -Raw $env:FRET_BENCH_TRACE_PATH | ConvertFrom-Json
$report.workloads | Select-Object id, samples, median_ms, p95_ms, p99_ms
$trace.traceEvents.Count
```

Set `FRET_BENCH_WORKLOAD` before running to select `ParityStartupIdle`, `ParityApp`, one size such as `ParityApp3000`, one interaction such as `ParityApp3000.click_sort`, `ParityList`, `ParityList10k`, `ParityList1m`, `Hud120Hz`, `StudioDcc` or the paired `ColdTextSpike`. Omit `FRET_BENCH_TRACE_PATH` to disable tracing. The [runner](../benches/fret-bench/src/bin/profile_bench.rs) writes JSON to stdout and a separate Chrome trace for Perfetto or a Chrome trace viewer.

## Measurement contract

| Property | Recorded configuration |
| --- | --- |
| Date and code | 2026-12-30, revision `e56825fff3` (post-foundations, Plan 100 in progress) |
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

- **Startup and idle.** The 819.9097 ms first frame included 788.4076 ms of setup, of which 7.4597 ms covered bundle loading, mounting and fonts. The parked tree used 0 ms of process CPU over 1.000155 s, with idle RSS of 130,273,280 bytes.
- **Eager app.** At 3,000 rows and 21,040 nodes, filtering and typing still dominated. Filter p95 reached 142.4264 ms in `vm_flush` and 137.6598 ms in `layout_text`. Sorting finished in 9.4862 ms total at p95.
- **Virtual lists.** Both sizes retained 41 nodes over 64 inertial frames and 36 window revisions. Inertia ticks allocated 0 B. Whole-frame median allocation was 10,652 B, above the zero-allocation goal.
- **HUD and Studio.** The HUD rendered 40 bars and 128 damage numbers in three draws. CPU time through prepare reached 1.8346 ms p95, above the 1 ms goal. Studio used five draws and took 1.0008 ms p95 through prepare.
- **Cold text.** The first frame took 25.8758 ms, including 23.6536 ms in `wgpu_prepare`. Warm frames took 0.4753 ms at p50 with zero CPU allocation through extraction and zero atlas upload.

## Frame times

All times are milliseconds. The tables use nearest ranks rounded to four decimals. With 64 observations p99 is the maximum. Single-frame rows repeat one observation across the three columns. Quantiles are computed independently for each stage and for the total, so adding stage quantiles will generally give a different result. A dash indicates an unpaced case.

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 1 | 819.9097 | 819.9097 | 819.9097 | — | — |
| `ParityApp30.hover_nav` | 64 | 0.3305 | 0.3655 | 0.4094 | — | — |
| `ParityApp30.hover_row` | 64 | 0.3332 | 0.4091 | 0.4729 | — | — |
| `ParityApp30.click_filter` | 64 | 1.3524 | 3.5290 | 4.2305 | — | — |
| `ParityApp30.click_sort` | 64 | 0.8463 | 1.0110 | 1.6829 | — | — |
| `ParityApp30.key_type` | 64 | 2.6229 | 2.9277 | 3.0615 | — | — |
| `ParityApp30.scroll_wheel` | 64 | 0.9314 | 1.2374 | 2.1339 | 144 | 0 |
| `ParityApp30.resize` | 64 | 0.7899 | 0.9316 | 1.6461 | — | — |
| `ParityApp300.hover_nav` | 64 | 0.3080 | 0.3602 | 0.5093 | — | — |
| `ParityApp300.hover_row` | 64 | 0.3037 | 0.3627 | 0.6223 | — | — |
| `ParityApp300.click_filter` | 64 | 4.8338 | 24.7312 | 25.7429 | — | — |
| `ParityApp300.click_sort` | 64 | 1.3305 | 1.6328 | 2.3449 | — | — |
| `ParityApp300.key_type` | 64 | 17.3119 | 19.5499 | 20.5701 | — | — |
| `ParityApp300.scroll_wheel` | 64 | 1.3778 | 2.7130 | 3.3295 | 144 | 0 |
| `ParityApp300.resize` | 64 | 2.1521 | 3.0631 | 4.2586 | — | — |
| `ParityApp1000.hover_nav` | 64 | 0.4516 | 0.8750 | 0.9987 | — | — |
| `ParityApp1000.hover_row` | 64 | 0.4447 | 0.7313 | 1.5176 | — | — |
| `ParityApp1000.click_filter` | 64 | 12.3609 | 81.5806 | 83.6181 | — | — |
| `ParityApp1000.click_sort` | 64 | 3.0775 | 4.9263 | 6.3542 | — | — |
| `ParityApp1000.key_type` | 64 | 36.9727 | 39.0478 | 39.8139 | — | — |
| `ParityApp1000.scroll_wheel` | 64 | 1.4051 | 2.7281 | 3.7042 | 144 | 0 |
| `ParityApp1000.resize` | 64 | 4.8568 | 7.3079 | 7.7551 | — | — |
| `ParityApp3000.hover_nav` | 64 | 0.4660 | 0.7235 | 1.0817 | — | — |
| `ParityApp3000.hover_row` | 64 | 0.6999 | 2.7389 | 9.1561 | — | — |
| `ParityApp3000.click_filter` | 64 | 37.8393 | 284.7180 | 291.4672 | — | — |
| `ParityApp3000.click_sort` | 64 | 7.4801 | 9.4862 | 12.7299 | — | — |
| `ParityApp3000.key_type` | 64 | 188.0796 | 193.6865 | 202.1671 | — | — |
| `ParityApp3000.scroll_wheel` | 64 | 1.3955 | 2.3326 | 5.6677 | 144 | 0 |
| `ParityApp3000.resize` | 64 | 13.2381 | 14.8554 | 15.6607 | — | — |
| `ParityList10k` | 64 | 0.5055 | 2.2081 | 2.3260 | 144 | 0 |
| `ParityList1m` | 64 | 0.5372 | 2.2280 | 2.9392 | 144 | 0 |
| `Hud120Hz` | 64 | 1.7490 | 2.1542 | 6.2306 | 120 | 0 |
| `ColdTextSpike.cold` | 1 | 25.8758 | 25.8758 | 25.8758 | — | — |
| `ColdTextSpike.warm` | 64 | 0.4753 | 0.5355 | 0.6319 | — | — |
| `StudioDcc` | 64 | 0.9301 | 1.2798 | 1.5354 | 120 | 0 |

## Input, controls and publication

Each cell shows p50 / p95 / p99 in ms. Only `ParityStartupIdle` has a separate setup stage, recorded above and included in its total.

| Scenario | `input` | `controls` | `vm_flush` |
| --- | ---: | ---: | ---: |
| `ParityStartupIdle` | 0.0000 / 0.0000 / 0.0000 | 0.0000 / 0.0000 / 0.0000 | 0.3745 / 0.3745 / 0.3745 |
| `ParityApp30.hover_nav` | 0.0170 / 0.0352 / 0.0400 | 0.0000 / 0.0001 / 0.0001 | 0.0356 / 0.0421 / 0.0907 |
| `ParityApp30.hover_row` | 0.0292 / 0.0371 / 0.1222 | 0.0000 / 0.0001 / 0.0001 | 0.0357 / 0.0479 / 0.0569 |
| `ParityApp30.click_filter` | 0.0318 / 0.0376 / 0.0729 | 0.0149 / 0.0190 / 0.0736 | 0.3109 / 1.5692 / 2.3069 |
| `ParityApp30.click_sort` | 0.0288 / 0.0347 / 0.1317 | 0.0127 / 0.0194 / 0.0298 | 0.0469 / 0.0612 / 0.2796 |
| `ParityApp30.key_type` | 0.0181 / 0.0240 / 0.0363 | 0.0106 / 0.0147 / 0.0575 | 1.0894 / 1.2292 / 1.3332 |
| `ParityApp30.scroll_wheel` | 0.0694 / 0.4033 / 0.4492 | 0.0017 / 0.0103 / 0.0117 | 0.0530 / 0.1098 / 0.1612 |
| `ParityApp30.resize` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0080 / 0.0087 / 0.0407 |
| `ParityApp300.hover_nav` | 0.0169 / 0.0225 / 0.0302 | 0.0000 / 0.0001 / 0.0001 | 0.0373 / 0.0468 / 0.0495 |
| `ParityApp300.hover_row` | 0.0153 / 0.0207 / 0.0226 | 0.0000 / 0.0001 / 0.0001 | 0.0379 / 0.0481 / 0.0512 |
| `ParityApp300.click_filter` | 0.0518 / 0.0752 / 0.0834 | 0.0310 / 0.0501 / 0.0542 | 2.7145 / 14.0439 / 14.3577 |
| `ParityApp300.click_sort` | 0.0299 / 0.0451 / 0.0796 | 0.0155 / 0.0199 / 0.0509 | 0.0889 / 0.1242 / 0.2353 |
| `ParityApp300.key_type` | 0.0307 / 0.0377 / 0.0450 | 0.0302 / 0.0425 / 0.1189 | 9.7136 / 10.4042 / 10.5101 |
| `ParityApp300.scroll_wheel` | 0.0379 / 0.1747 / 0.3718 | 0.0016 / 0.0104 / 0.0138 | 0.0530 / 0.2401 / 0.3990 |
| `ParityApp300.resize` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0002 | 0.0085 / 0.0109 / 0.0118 |
| `ParityApp1000.hover_nav` | 0.0181 / 0.0233 / 0.0237 | 0.0000 / 0.0001 / 0.0001 | 0.0390 / 0.0477 / 0.1132 |
| `ParityApp1000.hover_row` | 0.0143 / 0.0200 / 0.0308 | 0.0000 / 0.0001 / 0.0001 | 0.0367 / 0.0503 / 0.0591 |
| `ParityApp1000.click_filter` | 0.0615 / 0.0735 / 0.0869 | 0.0486 / 0.0561 / 0.0732 | 9.4095 / 45.7153 / 46.4198 |
| `ParityApp1000.click_sort` | 0.0298 / 0.0445 / 0.0682 | 0.0198 / 0.0304 / 0.0359 | 0.1956 / 0.2508 / 0.2708 |
| `ParityApp1000.key_type` | 0.0395 / 0.0508 / 0.1627 | 0.0600 / 0.0675 / 0.0831 | 22.0810 / 23.1577 / 24.4937 |
| `ParityApp1000.scroll_wheel` | 0.0379 / 0.1790 / 0.2104 | 0.0016 / 0.0100 / 0.0111 | 0.0573 / 0.2211 / 0.2846 |
| `ParityApp1000.resize` | 0.0001 / 0.0002 / 0.0005 | 0.0000 / 0.0001 / 0.0003 | 0.0096 / 0.0168 / 0.0251 |
| `ParityApp3000.hover_nav` | 0.0172 / 0.0307 / 0.0546 | 0.0000 / 0.0001 / 0.0001 | 0.0365 / 0.0499 / 0.0919 |
| `ParityApp3000.hover_row` | 0.0196 / 0.0421 / 0.0679 | 0.0000 / 0.0001 / 0.0001 | 0.0479 / 0.0797 / 0.1445 |
| `ParityApp3000.click_filter` | 0.0675 / 0.0943 / 0.1676 | 0.0786 / 0.0900 / 0.2123 | 30.8188 / 142.4264 / 144.5291 |
| `ParityApp3000.click_sort` | 0.0532 / 0.0721 / 0.0811 | 0.0506 / 0.0708 / 0.0723 | 0.7018 / 0.8400 / 0.9272 |
| `ParityApp3000.key_type` | 0.0429 / 0.0580 / 0.0857 | 0.1429 / 0.1608 / 0.5614 | 103.4069 / 106.2743 / 109.6697 |
| `ParityApp3000.scroll_wheel` | 0.0402 / 0.1800 / 0.3865 | 0.0016 / 0.0101 / 0.0202 | 0.0582 / 0.2612 / 0.3148 |
| `ParityApp3000.resize` | 0.0001 / 0.0003 / 0.0003 | 0.0001 / 0.0002 / 0.0003 | 0.0276 / 0.0355 / 0.0406 |
| `ParityList10k` | 0.0002 / 0.0004 / 0.0005 | 0.0130 / 0.0518 / 0.0564 | 0.0497 / 1.6944 / 1.8386 |
| `ParityList1m` | 0.0002 / 0.0005 / 0.0005 | 0.0126 / 0.0566 / 0.0980 | 0.0818 / 1.6420 / 2.2212 |
| `Hud120Hz` | 0.0072 / 0.0321 / 0.0377 | 0.0413 / 0.0909 / 0.2566 | 0.6011 / 0.7017 / 2.2658 |
| `ColdTextSpike.cold` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0000 / 0.0000 | 0.0441 / 0.0441 / 0.0441 |
| `ColdTextSpike.warm` | 0.0000 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0048 / 0.0081 / 0.0092 |
| `StudioDcc` | 0.1138 / 0.4447 / 0.4528 | 0.0136 / 0.0212 / 0.0265 | 0.0632 / 0.0916 / 0.1438 |

## Layout, extraction and rendering

Each cell shows p50 / p95 / p99 in ms.

| Scenario | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 3.4840 / 3.4840 / 3.4840 | 0.5542 / 0.5542 / 0.5542 | 26.2629 / 26.2629 / 26.2629 | 0.8093 / 0.8093 / 0.8093 |
| `ParityApp30.hover_nav` | 0.0031 / 0.0036 / 0.0042 | 0.0630 / 0.0723 / 0.0763 | 0.1026 / 0.1088 / 0.1222 | 0.1016 / 0.1120 / 0.1374 |
| `ParityApp30.hover_row` | 0.0029 / 0.0043 / 0.0083 | 0.0621 / 0.0746 / 0.0961 | 0.1033 / 0.1107 / 0.1189 | 0.0976 / 0.1245 / 0.1870 |
| `ParityApp30.click_filter` | 0.0743 / 1.0851 / 1.1807 | 0.0776 / 0.1975 / 0.2867 | 0.4743 / 0.5355 / 0.6419 | 0.1333 / 0.2544 / 0.4467 |
| `ParityApp30.click_sort` | 0.0489 / 0.0546 / 0.0969 | 0.0964 / 0.1170 / 0.5276 | 0.4818 / 0.5744 / 0.6262 | 0.1275 / 0.2245 / 0.2822 |
| `ParityApp30.key_type` | 0.6771 / 0.7621 / 0.8442 | 0.1965 / 0.2168 / 0.3556 | 0.4822 / 0.5187 / 0.5805 | 0.1383 / 0.2617 / 0.3325 |
| `ParityApp30.scroll_wheel` | 0.0055 / 0.0089 / 0.0228 | 0.0803 / 0.0993 / 0.1020 | 0.4975 / 0.5414 / 1.2360 | 0.1408 / 0.3100 / 0.7164 |
| `ParityApp30.resize` | 0.1267 / 0.1416 / 0.2941 | 0.0917 / 0.1114 / 0.1656 | 0.4500 / 0.5386 / 0.9038 | 0.1161 / 0.2215 / 0.5031 |
| `ParityApp300.hover_nav` | 0.0032 / 0.0045 / 0.0060 | 0.0355 / 0.0432 / 0.0546 | 0.1066 / 0.1232 / 0.2067 | 0.1039 / 0.1251 / 0.2208 |
| `ParityApp300.hover_row` | 0.0033 / 0.0045 / 0.0051 | 0.0311 / 0.0381 / 0.0407 | 0.1065 / 0.1346 / 0.2071 | 0.1059 / 0.1339 / 0.4154 |
| `ParityApp300.click_filter` | 0.3355 / 10.0029 / 10.1082 | 0.2503 / 0.4727 / 0.5149 | 0.5029 / 0.5478 / 0.7662 | 0.2824 / 0.4692 / 1.0621 |
| `ParityApp300.click_sort` | 0.2447 / 0.2786 / 0.3489 | 0.2740 / 0.3469 / 0.4216 | 0.4892 / 0.5905 / 0.6769 | 0.1775 / 0.3936 / 1.0035 |
| `ParityApp300.key_type` | 5.9709 / 6.8004 / 7.0068 | 0.3259 / 0.5471 / 0.6316 | 0.5010 / 0.5644 / 0.7436 | 0.5990 / 2.8854 / 3.4208 |
| `ParityApp300.scroll_wheel` | 0.0059 / 0.0160 / 0.0323 | 0.0460 / 0.0697 / 0.1731 | 0.6647 / 0.7730 / 1.0875 | 0.5094 / 1.7778 / 2.6967 |
| `ParityApp300.resize` | 0.8835 / 1.0438 / 1.1297 | 0.2444 / 0.3206 / 0.6239 | 0.4932 / 0.7116 / 0.7653 | 0.4708 / 1.0012 / 2.8623 |
| `ParityApp1000.hover_nav` | 0.0036 / 0.0044 / 0.0048 | 0.0372 / 0.0432 / 0.0650 | 0.1075 / 0.1320 / 0.1787 | 0.2575 / 0.6411 / 0.8058 |
| `ParityApp1000.hover_row` | 0.0032 / 0.0042 / 0.0048 | 0.0308 / 0.0388 / 0.0403 | 0.1048 / 0.1126 / 0.2055 | 0.2561 / 0.4910 / 1.2878 |
| `ParityApp1000.click_filter` | 0.9968 / 33.3423 / 36.8278 | 1.0065 / 1.3981 / 1.8517 | 0.7136 / 0.8169 / 0.9017 | 0.6459 / 0.8223 / 1.4493 |
| `ParityApp1000.click_sort` | 0.7646 / 0.8535 / 1.0894 | 0.8695 / 1.0691 / 1.3354 | 0.6846 / 0.7937 / 0.8144 | 0.5026 / 2.5463 / 3.7028 |
| `ParityApp1000.key_type` | 12.9376 / 13.6762 / 14.3427 | 0.4875 / 0.5938 / 0.8334 | 0.5119 / 0.5391 / 0.6291 | 0.7971 / 1.7229 / 3.5856 |
| `ParityApp1000.scroll_wheel` | 0.0059 / 0.0103 / 0.0316 | 0.0469 / 0.0642 / 1.1503 | 0.6473 / 0.8125 / 0.9470 | 0.5293 / 1.8190 / 3.0392 |
| `ParityApp1000.resize` | 2.8559 / 3.2201 / 3.9219 | 0.7514 / 1.0315 / 1.2426 | 0.5017 / 0.7242 / 0.7856 | 0.5059 / 3.4198 / 3.8047 |
| `ParityApp3000.hover_nav` | 0.0032 / 0.0045 / 0.0070 | 0.0382 / 0.0472 / 0.0589 | 0.1053 / 0.1123 / 0.1837 | 0.2653 / 0.4936 / 0.8564 |
| `ParityApp3000.hover_row` | 0.0042 / 0.0099 / 0.0160 | 0.0439 / 0.0905 / 0.1190 | 0.1112 / 0.1436 / 0.1608 | 0.4754 / 2.5099 / 8.7862 |
| `ParityApp3000.click_filter` | 2.5253 / 137.6598 / 141.5947 | 2.6076 / 4.5048 / 6.5686 | 0.7076 / 0.7423 / 0.8711 | 0.7067 / 1.1204 / 3.9010 |
| `ParityApp3000.click_sort` | 2.2730 / 2.9033 / 5.9455 | 3.1032 / 4.4080 / 5.1655 | 0.6959 / 0.7716 / 0.8035 | 0.5764 / 0.9114 / 6.3784 |
| `ParityApp3000.key_type` | 81.0265 / 84.0837 / 92.9236 | 2.3315 / 3.1262 / 3.6693 | 0.5163 / 0.6543 / 0.8637 | 0.8044 / 1.0115 / 2.4209 |
| `ParityApp3000.scroll_wheel` | 0.0058 / 0.0157 / 0.0183 | 0.0572 / 0.0927 / 0.1131 | 0.6769 / 0.7588 / 0.8651 | 0.5095 / 1.6638 / 4.6251 |
| `ParityApp3000.resize` | 9.1335 / 9.8616 / 10.5543 | 2.8652 / 3.7236 / 4.1207 | 0.5493 / 0.7599 / 0.8012 | 0.5593 / 0.9272 / 2.2839 |
| `ParityList10k` | 0.0096 / 0.1354 / 0.1571 | 0.0382 / 0.2122 / 0.2821 | 0.1563 / 0.2000 / 0.2434 | 0.1375 / 0.2667 / 0.7412 |
| `ParityList1m` | 0.0196 / 0.1330 / 0.1590 | 0.0401 / 0.2181 / 0.2786 | 0.1601 / 0.1888 / 0.2118 | 0.1456 / 0.2786 / 0.4492 |
| `Hud120Hz` | 0.4276 / 0.5038 / 2.1610 | 0.1845 / 0.2076 / 0.7014 | 0.2850 / 0.3217 / 0.6437 | 0.1483 / 0.3601 / 0.7749 |
| `ColdTextSpike.cold` | 1.1692 / 1.1692 / 1.1692 | 0.1607 / 0.1607 / 0.1607 | 23.6536 / 23.6536 / 23.6536 | 0.8470 / 0.8470 / 0.8470 |
| `ColdTextSpike.warm` | 0.0024 / 0.0042 / 0.0053 | 0.0188 / 0.0238 / 0.0292 | 0.3705 / 0.3947 / 0.4849 | 0.0755 / 0.1033 / 0.2008 |
| `StudioDcc` | 0.1455 / 0.2121 / 0.3131 | 0.0391 / 0.0475 / 0.0586 | 0.2814 / 0.3037 / 0.5223 | 0.1650 / 0.3387 / 0.7853 |

## Memory and renderer counters

Nodes are the final retained count after the last interaction. Search can leave a filtered subset. Allocations and allocated bytes are per-frame medians on the measuring thread, including the renderer. RSS is process physical memory sampled after the measured window, including allocations retained from earlier workloads. The startup RSS here precedes the idle interval. GPU counters are independent per-field maxima across measured frames. The six `batch_breaks` entries appear in order of `pipeline_kind` / `texture_or_atlas_page` / `overlap_order` / `transform_change` / `barrier` / `hardware_scissor`. Upload columns are bytes.

| Scenario | Nodes | Allocations | Allocated bytes | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 250 | 60053 | 19086672 | 130154496 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 12087 |
| `ParityApp30.hover_nav` | 250 | 66 | 10684 | 141713408 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.hover_row` | 250 | 66 | 10684 | 143716352 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.click_filter` | 250 | 121 | 36880 | 145149952 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp30.click_sort` | 250 | 99 | 32336 | 145158144 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 41584 | 0 |
| `ParityApp30.key_type` | 124 | 1141 | 490341 | 145575936 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp30.scroll_wheel` | 250 | 67 | 10708 | 145678336 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp30.resize` | 250 | 179 | 49521 | 145715200 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp300.hover_nav` | 2140 | 66 | 10684 | 155803648 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.hover_row` | 2140 | 66 | 10684 | 156205056 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.click_filter` | 2140 | 141 | 143352 | 157687808 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp300.click_sort` | 2140 | 103 | 117776 | 156807168 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp300.key_type` | 1006 | 7611 | 3130283 | 155045888 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp300.scroll_wheel` | 2140 | 67 | 10708 | 155049984 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp300.resize` | 2140 | 719 | 315201 | 156766208 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp1000.hover_nav` | 7040 | 66 | 10684 | 176545792 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.hover_row` | 7040 | 66 | 10684 | 176066560 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.click_filter` | 7040 | 146 | 326504 | 175357952 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp1000.click_sort` | 7040 | 104 | 327568 | 170029056 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp1000.key_type` | 1937 | 16402 | 6503447 | 172822528 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp1000.scroll_wheel` | 7040 | 67 | 10708 | 171577344 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp1000.resize` | 7040 | 2119 | 1004001 | 172519424 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp3000.hover_nav` | 21040 | 66 | 10684 | 229289984 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.hover_row` | 21040 | 66 | 10684 | 229531648 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.click_filter` | 21040 | 157 | 1055836 | 245211136 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp3000.click_sort` | 21040 | 106 | 952720 | 230592512 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 43408 | 0 |
| `ParityApp3000.key_type` | 10834 | 77248 | 31439864 | 239661056 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp3000.scroll_wheel` | 21040 | 67 | 10708 | 228999168 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp3000.resize` | 21040 | 6119 | 2972001 | 232980480 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityList10k` | 41 | 65 | 10652 | 146878464 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `ParityList1m` | 41 | 65 | 10652 | 149098496 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `Hud120Hz` | 259 | 534 | 135876 | 156131328 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47280 | 154 |
| `ColdTextSpike.cold` | 38 | 41288 | 15449629 | 155738112 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 156912 | 48709 |
| `ColdTextSpike.warm` | 38 | 51 | 9724 | 155971584 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 0 | 0 |
| `StudioDcc` | 54 | 136 | 30220 | 161886208 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 4672 | 120 |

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

## Rich block-document stress benchmarks (`RichDoc10k`, Plan 99-W4)

The [rich document workload](../benches/fret-bench/src/fret/rich_doc.rs) in [editor-bench](../benches/fret-bench/src/bin/editor_bench.rs) uses the [native survey notebook](../crates/fret-host/examples/rich_document/document.rs). Its 10,000 heterogeneous blocks occupy 9,400 visible virtual rows because table cells share a row and collapsed toggles hide their children. The benchmark injects a real `TreeSitterGrammar` for Rust and serves 50 embedded `CodeBlock`s from a bounded `K = 16` pool.

On an Apple M4 Pro (macOS, Metal offscreen `1280 × 800`, `Rgba8Unorm`, `1×`, scale `1.0`, Rust `1.100.0` `--release`, `FRET_BENCH_WARMUP=16`, `FRET_BENCH_SAMPLES=64`), **all four paced scenarios recorded 0 missed deadlines**. Resident scrolling used **0 B** of CPU allocations and **0 B** of atlas uploads. Sweeping across all 50 sections filled the pool (`16 / 16` live code-editor slots) and took **3.5762 ms** at p99. Rust uses Tree-sitter and Fret uses the built-in syntax provider. The Markdown stream ended at 10,015 blocks, 9,408 virtual rows, and 51 code blocks.

### Reproduce the rich document stress run

Run from the repository root in a POSIX shell.

```bash
FRET_BENCH_WORKLOAD=RichDoc10k FRET_BENCH_WARMUP=16 FRET_BENCH_SAMPLES=64 cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features editor --bin editor-bench
```

### Rich document frame times & stage breakdown (Apple M4 Pro, Metal, ms)

All times are milliseconds (`p50 / p95 / p99`). With 64 measured frames, `p99` equals the maximum. The single cold frame includes `21.9294 ms` of setup for 10,000 blocks and `11.1018 ms` of `wgpu_prepare` (with warm Metal pipeline cache).

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed | `controls` | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `RichDoc10k.cold` | 1 | 45.8943 | 45.8943 | 45.8943 | — | — | 0.0003 / 0.0003 / 0.0003 | 5.6029 / 5.6029 / 5.6029 | 0.0775 / 0.0775 / 0.0775 | 11.1018 / 11.1018 / 11.1018 | 7.1732 / 7.1732 / 7.1732 |
| `RichDoc10k.resident_scroll_120hz` | 64 | 1.4237 | 2.3615 | 2.4523 | 120 | 0 | 0.0000 / 0.0003 / 0.0004 | 0.0517 / 0.1703 / 0.1915 | 0.0414 / 0.1218 / 0.1327 | 0.2989 / 0.8350 / 0.8795 | 1.0393 / 1.2810 / 1.3945 |
| `RichDoc10k.sweep_scroll_120hz` | 64 | 2.4064 | 2.9772 | 3.5762 | 120 | 0 | 0.0000 / 0.0001 / 0.0008 | 1.2134 / 1.5597 / 1.7016 | 0.0378 / 0.0538 / 0.0762 | 0.3433 / 0.4638 / 0.5396 | 0.8220 / 1.1335 / 1.5913 |
| `RichDoc10k.type_and_undo_120hz` | 64 | 1.5673 | 2.9510 | 3.4544 | 120 | 0 | 0.0645 / 0.2260 / 0.3043 | 0.2238 / 0.5675 / 1.0163 | 0.0466 / 0.1245 / 0.1520 | 0.3299 / 0.7796 / 1.0846 | 0.8454 / 1.6867 / 1.7848 |
| `RichDoc10k.stream_60hz` | 64 | 1.8870 | 2.8164 | 3.4627 | 60 | 0 | 0.0032 / 0.2653 / 0.4147 | 0.1652 / 0.6193 / 1.2435 | 0.0325 / 0.0506 / 0.0637 | 0.7320 / 1.0249 / 1.9903 | 0.8885 / 1.2808 / 1.5253 |

### Rich document memory, allocation & GPU counters (Apple M4 Pro, Metal)

`CPU max alloc` is the peak allocation on the measuring thread through paint extraction. `Median alloc` includes the renderer. `batch_breaks` follows `pipeline_kind / texture_or_atlas_page / overlap_order / transform_change / barrier / hardware_scissor`.

| Scenario | Blocks / Rows (peak code slots) | `CPU max alloc` | `Median alloc` | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload | Glyphs / Quads |
| --- | --- | ---: | ---: | ---: | ---: | --- | ---: | ---: | --- |
| `RichDoc10k.cold` | 10,000 / 9,400 (1/16) | 19,206,237 B | 34,258,555 B | 49,102,848 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 46,016 B | 41,009 B | 736 / 71 |
| `RichDoc10k.resident_scroll_120hz` | 10,000 / 9,400 (1/16) | **0 B** | 13,580 B | 52,314,112 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 45,968 B | **0 B** | 737 / 72 |
| `RichDoc10k.sweep_scroll_120hz` | 10,000 / 9,400 (16/16) | 2,743,209 B | 530,962 B | 58,867,712 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 66,752 B | 8,909 B | 1,179 / 70 |
| `RichDoc10k.type_and_undo_120hz` | 10,000 / 9,400 (1/16) | 127,140 B | 91,627 B | 58,671,104 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 47,696 B | 2,347 B | 774 / 71 |
| `RichDoc10k.stream_60hz` | 10,015 / 9,408 (2/16) | 789,524 B | 12,924 B | 58,966,016 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 68,992 B | 8,872 B | 1,218 / 47 |

## Node graph stress benchmarks (`NodeGraph500`)

The [graph-bench](../benches/fret-bench/src/bin/graph_bench.rs) harness (`--features graph`) stresses `fret-graph` and `fret-wgpu` on a deterministic **500-node, 1,000-wire shader graph** (stable `NodeId`/`PortId`/`EdgeId` assignments so paired workloads execute the exact same crossing order and Halo gaps) with 10 container groups, gradient shader noodles, explicit `EdgeCrossingPolicy::Halo { width_px: 14.0, max_crossings: 256 }` crossing fades, live minimap projection, and offscreen indicators (`1280 × 800`, `Rgba8Unorm`, `1×`, scale `1.0`).

**Both paths render on the same Apple M4 Pro Metal GPU through `Offscreen::render_stamped()` and `WgpuUiRenderer`.** The benchmark isolates the primitive-generation and material path: GPU custom procedural materials — single-quad procedural dot grid (`GRAPH_GRID_MATERIAL`), transform-free oriented-quad analytical SDF wires (`GRAPH_WIRE_MATERIAL`) with independent `Butt`/`Round`/`Miter` caps, `fret-wgpu` custom-material caching, and exact-member homogeneous R-tree run coalescing — versus the portable primitive fallback (`grid_material: None`, `wire_material: None`, per-dot `SdfQuad`s + per-segment `PushTransform` wires) on `Rust 1.100.0`, `--release`, `FRET_BENCH_WARMUP=16`, `FRET_BENCH_SAMPLES=64`.

### GPU materials vs. portable primitive fallback on Metal (`--release`)

| Workload | Metric | Portable primitive fallback (`SdfQuad` dots + transform wires on Metal) | GPU materials (`GRAPH_GRID_MATERIAL` + `GRAPH_WIRE_MATERIAL` on Metal) | Improvement |
| --- | --- | ---: | ---: | --- |
| `NodeGraph500.pan_120hz` (`235` peak Halo gaps) | Draw calls / `transform_change` breaks | 11,711 / 11,705 | **10 / 0** | **1,171× fewer draw calls**; `0` transform breaks |
| `NodeGraph500.pan_120hz` | Total p50 / p95 / p99 (120 Hz missed) | 15.3613 / 16.7712 / 17.9895 ms (64/64) | **4.7407 / 6.1489 / 6.3487 ms (0/64)** | **2.83× faster p99**; `64 -> 0` missed deadlines |
| `NodeGraph500.pan_120hz` | `wgpu_prepare` p95 / median full-frame alloc | 8.1521 ms / 4,073,816 B | **1.2633 ms / 16,512 B** | **6.45× faster prepare**; **247× less alloc** |
| `NodeGraph500.zoom_120hz` (`133` peak Halo gaps, Full → Compact → Overview) | Draw calls / Total p99 (120 Hz missed) | 38,489 / 56.6782 ms (64/64) | **13 / 7.7392 ms (1/64)** | **2,961× fewer draws**; **7.32× faster p99**; `64 -> 1` missed |
| `NodeGraph500.zoom_120hz` | `wgpu_prepare` p95 / `wgpu_render` p95 | 29.2187 ms / 20.8202 ms | **2.5275 ms / 2.1673 ms** | **11.6× faster prepare**; **9.61× faster render** |
| `NodeGraph500.drag_node_120hz` (`121` peak Halo gaps) | Draw calls / Total p99 (`CPU max alloc`, missed) | 10,043 / 15.2953 ms (`0 B`, 64/64) | **9 / 6.3540 ms (`0 B`, 0/64)** | **1,116× fewer draws**; **2.41× faster p99**; `64 -> 0` missed |

### Reproduce the node graph stress run

Run from the repository root in a POSIX shell:

```bash
FRET_BENCH_WARMUP=16 FRET_BENCH_SAMPLES=64 cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features graph --bin graph-bench
```

### Node graph frame times & stage breakdown (Apple M4 Pro, Metal, ms)

All times are milliseconds (`p50 / p95 / p99`). With 64 measured frames, `p99` equals the maximum. In this headless stress scene, `layout_text` measures Jellyflow frame planning (`bridge.update_frame` on fixed-size nodes with an empty measurement callback, excluding retained Fret card widgets and Parley text layout). Uniform Halo-crossing wires emit `0` polygon clips across every workload.

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `NodeGraph500.cold` | 1 | 17.3833 | 17.3833 | 17.3833 | — | — | 1.4043 / 1.4043 / 1.4043 | 0.5707 / 0.5707 / 0.5707 | 7.6079 / 7.6079 / 7.6079 | 7.7714 / 7.7714 / 7.7714 |
| `NodeGraph500.pan_120hz` | 64 | 4.7407 | 6.1489 | 6.3487 | 120 | 0 | 1.0470 / 1.2152 / 1.4222 | 0.4649 / 0.5427 / 0.5545 | 1.0470 / 1.2633 / 1.2991 | 2.0576 / 3.4849 / 3.6311 |
| `NodeGraph500.pan_cpu_fallback_120hz` | 64 | 15.3613 | 16.7712 | 17.9895 | 120 | 64 | 0.7236 / 0.8270 / 0.8554 | 0.7110 / 0.7710 / 0.7869 | 7.8219 / 8.1521 / 8.2408 | 6.0668 / 7.4659 / 8.6621 |
| `NodeGraph500.zoom_120hz` | 64 | 4.6554 | 7.2830 | 7.7392 | 120 | 1 | 1.1305 / 1.6707 / 1.6923 | 0.6513 / 1.4155 / 1.4631 | 1.2442 / 2.5275 / 2.7541 | 1.7046 / 2.1673 / 2.3856 |
| `NodeGraph500.zoom_cpu_fallback_120hz` | 64 | 25.9633 | 53.5825 | 56.6782 | 120 | 64 | 0.8701 / 1.5949 / 1.6243 | 1.1479 / 2.5592 / 2.6093 | 14.3158 / 29.2187 / 29.6656 | 10.0102 / 20.8202 / 23.1588 |
| `NodeGraph500.drag_node_120hz` | 64 | 4.9879 | 5.9062 | 6.3540 | 120 | 0 | 0.9190 / 1.0880 / 1.1300 | 0.5192 / 0.6311 / 0.6380 | 0.9043 / 1.0729 / 1.1027 | 2.4489 / 3.3967 / 3.4211 |
| `NodeGraph500.drag_node_cpu_fallback_120hz` | 64 | 13.5909 | 14.9460 | 15.2953 | 120 | 64 | 0.6210 / 0.6727 / 0.7398 | 0.6967 / 0.7305 / 0.7601 | 6.6100 / 6.8673 / 7.0428 | 5.5138 / 6.6601 / 6.9509 |

### Node graph memory, allocation & GPU counters (Apple M4 Pro, Metal)

`Paint max alloc` tracks peak CPU allocations during `extract_draw_list_with_overlay` (grid, wires, cards, minimap, and indicators). `Median full-frame alloc` includes input, frame planning, paint extraction, and GPU prepare/render. Each GPU counter (`draw_calls`, `batch_breaks`, `Instance upload`, `Quads`, `Custom materials`) reports the independent maximum observed across measured samples (`profile.rs`), so peak counters on dynamic LOD sweeps need not come from the same single frame. `batch_breaks` follows `pipeline_kind / texture_or_atlas_page / overlap_order / transform_change / barrier / hardware_scissor`.

| Scenario | Material path (Metal) | `Paint max alloc` | `CPU max alloc` | `Median full-frame alloc` | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Quads / Custom materials |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| `NodeGraph500.cold` | GPU materials | 2,619,308 B | 4,068,328 B | 16,585,403 B | 58,916,864 | 10 | 5 / 0 / 3 / 0 / 3 / 0 | 550,192 B | 609 / 5,004 |
| `NodeGraph500.pan_120hz` | GPU materials | **0 B** | 1,280 B | 16,512 B | 60,391,424 | **10** | 5 / 0 / 3 / **0** / 3 / 0 | 560,528 B | 622 / 5,173 |
| `NodeGraph500.pan_cpu_fallback_120hz` | Primitive fallback | **0 B** | 1,280 B | 4,073,816 B | 108,167,168 | 11,711 | 2 / 0 / 2 / 11,705 / 3 / 0 | 1,060,016 B | 14,470 / 0 |
| `NodeGraph500.zoom_120hz` | GPU materials | 4,063,232 B | 4,199,800 B | 17,896 B | 86,343,680 | **13** | 7 / 0 / 4 / **0** / 3 / 0 | 2,507,952 B | 1,044 / 24,896 |
| `NodeGraph500.zoom_cpu_fallback_120hz` | Primitive fallback | 7,864,320 B | 7,951,240 B | 8,137,112 B | 226,803,712 | 38,489 | 3 / 0 / 3 / 38,481 / 3 / 0 | 2,822,128 B | 41,613 / 0 |
| `NodeGraph500.drag_node_120hz` | GPU materials | **0 B** | **0 B** | 15,080 B | 158,810,112 | **9** | 4 / 0 / 3 / **0** / 3 / 0 | 474,848 B | 597 / 4,531 |
| `NodeGraph500.drag_node_cpu_fallback_120hz` | Primitive fallback | **0 B** | **0 B** | 4,074,712 B | 181,305,344 | 10,043 | 2 / 0 / 2 / 10,037 / 3 / 0 | 752,544 B | 12,416 / 0 |
