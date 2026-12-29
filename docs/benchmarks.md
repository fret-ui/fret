# End-to-end frame benchmarks

On the RTX 4090, the 3,000-row app spent **462.6883 ms at p95 in VM flush during filtering**. The 1,000,000-row virtual list finished a fling frame in **2.3602 ms at p95** with 41 retained nodes. The HUD met its 120 Hz frame deadline throughout the run but exceeded its 1 ms CPU budget.

These are Fret measurements for the app and list workloads modeled on [gui-bench](https://github.com/zortax/gui-bench), plus native stress cases from the [profiling plan](plans/97-end-to-end-profiling-and-120hz-performance-hardening.md). Comparing frameworks requires matching fixtures, fonts, input sequences, completion fences and hardware. This run measures one implementation.

## Reproduce the release run

Run in PowerShell 7 at the repository root with the locked dependencies cached. The relative paths below place the dedicated build directory, report and trace beside the checkout. Use a fresh shell with no workload or capture filter set.

```powershell
$env:CARGO_TARGET_DIR = '../target-p97-w1'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_NET_OFFLINE = 'true'
$env:FRET_BENCH_WARMUP = '16'
$env:FRET_BENCH_SAMPLES = '64'
$env:FRET_BENCH_TRACE_PATH = '../plan97-w1-trace.json'
cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features fret --bin profile-bench > ../plan97-w1-report.json
if ($LASTEXITCODE -ne 0) { throw 'profile-bench failed' }
$report = Get-Content -Raw ../plan97-w1-report.json | ConvertFrom-Json
$trace = Get-Content -Raw $env:FRET_BENCH_TRACE_PATH | ConvertFrom-Json
$report.workloads | Select-Object id, samples, median_ms, p95_ms, p99_ms
$trace.traceEvents.Count
```

Set `FRET_BENCH_WORKLOAD` before running to select `ParityStartupIdle`, `ParityApp`, one size such as `ParityApp3000`, one interaction such as `ParityApp3000.click_sort`, `ParityList`, `ParityList10k`, `ParityList1m`, `Hud120Hz`, `StudioDcc` or the paired `ColdTextSpike`. Omit `FRET_BENCH_TRACE_PATH` to disable tracing. The [runner](../benches/fret-bench/src/bin/profile_bench.rs) writes JSON to stdout and a separate Chrome trace for Perfetto or a Chrome trace viewer.

## Baseline and measurement contract

| Property | Recorded configuration |
| --- | --- |
| Date and code | 2026-12-29, base revision `b3611fcd7a` with the profiling changes in this checkout |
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
- The exported events were checked for order, nonnegative duration and containment within each frame. Recomputing p50, p95, p99 and maxima from the trace matched the report for both frame totals and individual stages.

## Three priorities for the next optimization pass

Rank distinct stages by the highest p95 observed in the 33 repeated cases. The two cold cases each have a single observation and are reported separately. The three largest individual stage p95 values all occurred in VM flush on the 3,000-row app.

1. **VM flush and keyed reconciliation.** Filter reached 462.6883 ms, sort 439.0989 ms and typing 257.5247 ms. The corresponding full-frame p95 values were 612.8223, 448.9129 and 347.9554 ms. Host controls took just 0.1079 ms at p95 for filtering. Sorting allocated a median 176,449,959 bytes per frame. Profile publication and reconciliation across the two directions of each operation.
2. **Layout, text and controller feedback.** Filter reached 141.1589 ms, typing 87.6661 ms and resize 59.3304 ms. Resize has only 0.0324 ms of VM flush at p95. Use its two viewport sizes to separate layout visits, text remeasurement and controller feedback passes.
3. **Wheel input.** Input p95 grew from 0.1401 ms at 30 rows to 0.9153, 2.8676 and 8.5321 ms at 300, 1,000 and 3,000 rows. At the largest size this stage alone exceeded the 6.9444 ms frame interval at 144 Hz. The workload missed all 64 deadlines. Compare dispatch and hit-testing costs across sizes while holding pointer position and wheel deltas fixed.

Paint extraction ranked fourth at 6.9504 ms during filtering. The largest first-use costs were cold text preparation at 934.1436 ms and startup preparation at 916.9065 ms. These stage timings identify where to investigate. Attributing them to individual functions requires finer instrumentation.

## Scenario results and budgets

- **Startup and idle.** The in-process 30-row first frame took 1,549.0614 ms. Setup took 628.5902 ms including 5.8783 ms for bundle loading, model and mount creation and font setup. The remaining setup included offscreen initialization. The tree reported `WakeDemand::Parked` before and after a 1.000324 s sleep. The process CPU clock recorded 0 ms and idle RSS was 186,417,152 bytes. OS wake counts and dedicated or shared GPU memory were not sampled.
- **Eager app.** Hover traverses six navigation entries or six live rows. Clicks alternate open/all or descending/ascending ID order. Search replaces a selected digit and filters IDs using the committed text. Wheel input reverses every 16 frames at 144 Hz. Other interactions run unpaced. All four app sizes passed the alternating 640 × 480 and 1280 × 800 resize checks. Search widths were 385.1055 and 1025.1055 px respectively. All eight KPI text nodes fit on one line within their four cards, including `$84,120`. Every order row filled the table viewport at both widths.
- **Virtual lists.** Both use 24 px rows, capacity 48 and two overscan rows. The touch drag releases on frame 13. Both reported 64 inertial frames, 36 window revisions including initialization, 41 final nodes and zero missed 144 Hz deadlines. The inertia tick allocated **0 B** on every moving frame. The **whole-frame 0 B target failed** on both lists. Each had zero allocation-free frames out of 64, median 51,520 bytes per frame and a maximum of 882,092 bytes through CPU extraction. The full measurement retains window publication and wgpu submission.
- **HUD.** All 40 status-colored bars matched their named telemetry channels. All 128 projected damage slots stayed within the caller's color and depth viewport. At 120 Hz the run missed zero deadlines. CPU through extraction measured 1.3143 / 1.5976 / 2.4518 ms. CPU through prepare measured 1.6973 / 2.1859 / 2.9062 ms, exceeding the 1.0000 ms p95 target by 1.1859 ms. These CPU estimates subtract both GPU stages or only the render stage from each frame total before ranking. Render and completion measured 0.1645 / 0.2066 / 0.3862 ms. The renderer reported 128 transform boundaries and two pipeline boundaries.
- **Studio.** Simultaneous mouse and touch drags on DragNumber and SplitPane produced 80 scrub updates including warmup. The first drag exceeded the touch recognition threshold. Each frame checked the 10,000-row virtual outliner's width against the drag, the adjoining viewport, the floating inspector's overlap with the canvas and the preview width against the scrub value. The final split was 275.32 px. The run missed zero 120 Hz deadlines and peaked at five draws, three pipeline boundaries, one overlap boundary, 4,672 instance upload bytes and 120 atlas upload bytes.
- **Cold text.** Four non-overlapping columns of wrapping paragraphs mix Latin, Greek and Unicode symbols. Both the cold and warm draw lists contained visible glyphs in every column at 12, 14, 18 and 22 px. The first frame took 935.9921 ms against a warm median of 0.4879 ms, a 935.5042 ms difference. Atlas uploads fell from 48,709 bytes to zero. Cold layout and text took 1.1647 ms. Cold prepare includes first-use pipeline work on a fresh renderer, so the trace cannot isolate glyph rasterization cost within that stage.

## Frame times

All times are milliseconds. The tables use nearest ranks rounded to four decimals. With 64 observations p99 is the maximum. Single-frame rows repeat one observation across the three columns. Quantiles are computed independently for each stage and for the total, so adding stage quantiles will generally give a different result. A dash indicates an unpaced case.

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 1 | 1549.0614 | 1549.0614 | 1549.0614 | — | — |
| `ParityApp30.hover_nav` | 64 | 0.3811 | 0.6063 | 0.8214 | — | — |
| `ParityApp30.hover_row` | 64 | 0.3994 | 0.5129 | 0.6808 | — | — |
| `ParityApp30.click_filter` | 64 | 3.6295 | 6.5369 | 6.6458 | — | — |
| `ParityApp30.click_sort` | 64 | 5.0215 | 5.7473 | 7.4726 | — | — |
| `ParityApp30.key_type` | 64 | 3.5218 | 3.9944 | 4.1977 | — | — |
| `ParityApp30.scroll_wheel` | 64 | 1.0437 | 1.2767 | 1.7080 | 144 | 0 |
| `ParityApp30.resize` | 64 | 0.8239 | 1.1726 | 2.4335 | — | — |
| `ParityApp300.hover_nav` | 64 | 0.9244 | 1.4464 | 2.1905 | — | — |
| `ParityApp300.hover_row` | 64 | 1.0562 | 1.4017 | 1.6364 | — | — |
| `ParityApp300.click_filter` | 64 | 28.4222 | 57.0332 | 59.0394 | — | — |
| `ParityApp300.click_sort` | 64 | 44.1712 | 46.3405 | 47.9539 | — | — |
| `ParityApp300.key_type` | 64 | 29.1227 | 31.7580 | 32.4145 | — | — |
| `ParityApp300.scroll_wheel` | 64 | 2.5372 | 4.4373 | 7.7194 | 144 | 1 |
| `ParityApp300.resize` | 64 | 5.0196 | 8.7699 | 9.7888 | — | — |
| `ParityApp1000.hover_nav` | 64 | 2.5848 | 4.9241 | 5.3978 | — | — |
| `ParityApp1000.hover_row` | 64 | 2.9943 | 5.4313 | 6.4662 | — | — |
| `ParityApp1000.click_filter` | 64 | 90.3101 | 185.4817 | 188.2600 | — | — |
| `ParityApp1000.click_sort` | 64 | 144.6229 | 148.0782 | 148.3294 | — | — |
| `ParityApp1000.key_type` | 64 | 59.6427 | 61.2519 | 65.5566 | — | — |
| `ParityApp1000.scroll_wheel` | 64 | 5.5191 | 7.4439 | 10.0537 | 144 | 12 |
| `ParityApp1000.resize` | 64 | 8.5144 | 22.6119 | 24.8173 | — | — |
| `ParityApp3000.hover_nav` | 64 | 5.9781 | 8.4318 | 10.1082 | — | — |
| `ParityApp3000.hover_row` | 64 | 8.9948 | 11.2231 | 12.8983 | — | — |
| `ParityApp3000.click_filter` | 64 | 267.3189 | 612.8223 | 617.6546 | — | — |
| `ParityApp3000.click_sort` | 64 | 444.7843 | 448.9129 | 452.1464 | — | — |
| `ParityApp3000.key_type` | 64 | 341.6502 | 347.9554 | 353.7225 | — | — |
| `ParityApp3000.scroll_wheel` | 64 | 15.6746 | 18.2866 | 19.0656 | 144 | 64 |
| `ParityApp3000.resize` | 64 | 59.4740 | 66.9033 | 68.5390 | — | — |
| `ParityList10k` | 64 | 0.5053 | 2.3493 | 2.6231 | 144 | 0 |
| `ParityList1m` | 64 | 0.5985 | 2.3602 | 2.8730 | 144 | 0 |
| `Hud120Hz` | 64 | 1.8512 | 2.3552 | 3.1219 | 120 | 0 |
| `ColdTextSpike.cold` | 1 | 935.9921 | 935.9921 | 935.9921 | — | — |
| `ColdTextSpike.warm` | 64 | 0.4879 | 0.6838 | 0.8557 | — | — |
| `StudioDcc` | 64 | 1.0775 | 1.1874 | 1.6329 | 120 | 0 |

## Input, controls and publication

Each cell shows p50 / p95 / p99 in ms. Only `ParityStartupIdle` has a separate setup stage, recorded above and included in its total.

| Scenario | `input` | `controls` | `vm_flush` |
| --- | ---: | ---: | ---: |
| `ParityStartupIdle` | 0.0000 / 0.0000 / 0.0000 | 0.0000 / 0.0000 / 0.0000 | 0.2510 / 0.2510 / 0.2510 |
| `ParityApp30.hover_nav` | 0.0204 / 0.0446 / 0.0511 | 0.0000 / 0.0001 / 0.0001 | 0.0400 / 0.0464 / 0.0757 |
| `ParityApp30.hover_row` | 0.0374 / 0.0424 / 0.0432 | 0.0000 / 0.0001 / 0.0001 | 0.0424 / 0.0509 / 0.0675 |
| `ParityApp30.click_filter` | 0.0328 / 0.0443 / 0.0532 | 0.0173 / 0.0251 / 0.0320 | 2.6989 / 4.5535 / 4.7498 |
| `ParityApp30.click_sort` | 0.0374 / 0.0706 / 0.1298 | 0.0209 / 0.0412 / 0.0535 | 4.1059 / 4.5512 / 5.3485 |
| `ParityApp30.key_type` | 0.0213 / 0.0415 / 0.0439 | 0.0134 / 0.0275 / 0.0287 | 1.9957 / 2.2322 / 2.3986 |
| `ParityApp30.scroll_wheel` | 0.0951 / 0.1401 / 0.4058 | 0.0034 / 0.0052 / 0.0057 | 0.0709 / 0.0953 / 0.1194 |
| `ParityApp30.resize` | 0.0000 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0076 / 0.0088 / 0.0180 |
| `ParityApp300.hover_nav` | 0.0228 / 0.2657 / 0.3308 | 0.0000 / 0.0001 / 0.0001 | 0.0447 / 0.0560 / 0.0861 |
| `ParityApp300.hover_row` | 0.2334 / 0.2910 / 0.2971 | 0.0000 / 0.0001 / 0.0001 | 0.0450 / 0.0828 / 0.1781 |
| `ParityApp300.click_filter` | 0.0599 / 0.0722 / 0.1083 | 0.0433 / 0.0520 / 0.1334 | 25.2232 / 45.5108 / 45.7414 |
| `ParityApp300.click_sort` | 0.0590 / 0.0648 / 0.0888 | 0.0379 / 0.0440 / 0.0570 | 41.9389 / 43.1240 / 43.3822 |
| `ParityApp300.key_type` | 0.0395 / 0.0491 / 0.1204 | 0.0370 / 0.0426 / 0.0826 | 21.3029 / 22.4274 / 23.4238 |
| `ParityApp300.scroll_wheel` | 0.7850 / 0.9153 / 0.9391 | 0.0030 / 0.0050 / 0.0056 | 0.0685 / 0.0934 / 0.2261 |
| `ParityApp300.resize` | 0.0001 / 0.0001 / 0.0002 | 0.0000 / 0.0001 / 0.0003 | 0.0096 / 0.0168 / 0.0214 |
| `ParityApp1000.hover_nav` | 0.0251 / 0.8576 / 1.0764 | 0.0000 / 0.0001 / 0.0001 | 0.0479 / 0.0589 / 0.0676 |
| `ParityApp1000.hover_row` | 0.7523 / 0.8782 / 1.2152 | 0.0001 / 0.0002 / 0.0003 | 0.0533 / 0.0751 / 0.1759 |
| `ParityApp1000.click_filter` | 0.0645 / 0.0785 / 0.0995 | 0.0551 / 0.0744 / 0.1085 | 86.9100 / 149.6406 / 152.6119 |
| `ParityApp1000.click_sort` | 0.0632 / 0.0836 / 0.1550 | 0.0494 / 0.0695 / 0.1922 | 140.2215 / 143.4651 / 144.1867 |
| `ParityApp1000.key_type` | 0.0413 / 0.0494 / 0.1348 | 0.0643 / 0.0779 / 0.1149 | 43.9571 / 45.8479 / 46.6100 |
| `ParityApp1000.scroll_wheel` | 2.6012 / 2.8676 / 3.0036 | 0.0029 / 0.0048 / 0.0056 | 0.0645 / 0.0940 / 0.0996 |
| `ParityApp1000.resize` | 0.0001 / 0.0002 / 0.0003 | 0.0001 / 0.0001 / 0.0044 | 0.0218 / 0.0291 / 0.0342 |
| `ParityApp3000.hover_nav` | 0.0361 / 2.5950 / 2.7533 | 0.0001 / 0.0001 / 0.0003 | 0.0622 / 0.0789 / 0.1458 |
| `ParityApp3000.hover_row` | 2.6202 / 2.9517 / 3.7237 | 0.0002 / 0.0003 / 0.0006 | 0.1024 / 0.1145 / 0.2126 |
| `ParityApp3000.click_filter` | 0.0684 / 0.0836 / 0.1717 | 0.0855 / 0.1079 / 0.1524 | 260.2982 / 462.6883 / 470.2403 |
| `ParityApp3000.click_sort` | 0.0671 / 0.0949 / 0.1755 | 0.0766 / 0.0857 / 0.1128 | 435.2795 / 439.0989 / 440.9398 |
| `ParityApp3000.key_type` | 0.0445 / 0.0516 / 0.0574 | 0.1464 / 0.1653 / 0.4444 | 252.2254 / 257.5247 / 260.1581 |
| `ParityApp3000.scroll_wheel` | 8.1249 / 8.5321 / 8.6324 | 0.0056 / 0.0064 / 0.0126 | 0.1016 / 0.1124 / 0.1173 |
| `ParityApp3000.resize` | 0.0002 / 0.0003 / 0.0045 | 0.0001 / 0.0002 / 0.0003 | 0.0282 / 0.0324 / 0.0344 |
| `ParityList10k` | 0.0001 / 0.0004 / 0.0004 | 0.0105 / 0.0401 / 0.0579 | 0.0231 / 1.6575 / 2.0571 |
| `ParityList1m` | 0.0002 / 0.0004 / 0.0005 | 0.0177 / 0.0490 / 0.0744 | 0.0369 / 1.6207 / 2.1292 |
| `Hud120Hz` | 0.0077 / 0.0335 / 0.0476 | 0.0376 / 0.0541 / 0.1391 | 0.6298 / 0.7774 / 1.3575 |
| `ColdTextSpike.cold` | 0.0001 / 0.0001 / 0.0001 | 0.0000 / 0.0000 / 0.0000 | 0.0442 / 0.0442 / 0.0442 |
| `ColdTextSpike.warm` | 0.0000 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0064 / 0.0081 / 0.0287 |
| `StudioDcc` | 0.1301 / 0.1463 / 0.1717 | 0.0300 / 0.0339 / 0.0600 | 0.1059 / 0.1154 / 0.1962 |

## Layout, extraction and rendering

Each cell shows p50 / p95 / p99 in ms.

| Scenario | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 2.5239 / 2.5239 / 2.5239 | 0.4588 / 0.4588 / 0.4588 | 916.9065 / 916.9065 / 916.9065 | 0.3055 / 0.3055 / 0.3055 |
| `ParityApp30.hover_nav` | 0.0036 / 0.0043 / 0.0117 | 0.0746 / 0.1277 / 0.1395 | 0.1272 / 0.1538 / 0.2620 | 0.1060 / 0.1776 / 0.5469 |
| `ParityApp30.hover_row` | 0.0036 / 0.0043 / 0.0046 | 0.0768 / 0.0965 / 0.1230 | 0.1307 / 0.1715 / 0.2581 | 0.1071 / 0.1720 / 0.3581 |
| `ParityApp30.click_filter` | 0.0831 / 1.0516 / 1.2661 | 0.1552 / 0.1918 / 0.2382 | 0.4708 / 0.5278 / 0.5971 | 0.1341 / 0.2019 / 0.3668 |
| `ParityApp30.click_sort` | 0.0631 / 0.1132 / 0.1252 | 0.0962 / 0.1225 / 0.2498 | 0.4926 / 0.5631 / 2.1863 | 0.1764 / 0.5391 / 0.6064 |
| `ParityApp30.key_type` | 0.6287 / 0.7519 / 0.8373 | 0.1932 / 0.2259 / 0.2370 | 0.4863 / 0.5880 / 0.6319 | 0.1505 / 0.2826 / 0.4691 |
| `ParityApp30.scroll_wheel` | 0.0101 / 0.0144 / 0.0161 | 0.1092 / 0.1226 / 0.2816 | 0.5234 / 0.5895 / 0.6930 | 0.1845 / 0.4030 / 0.5814 |
| `ParityApp30.resize` | 0.1514 / 0.1986 / 0.4331 | 0.0859 / 0.1128 / 0.1730 | 0.4119 / 0.5339 / 0.7540 | 0.1374 / 0.3969 / 1.7309 |
| `ParityApp300.hover_nav` | 0.0041 / 0.0047 / 0.0148 | 0.4734 / 0.5494 / 0.6135 | 0.1387 / 0.1567 / 0.2178 | 0.1479 / 0.7016 / 1.1975 |
| `ParityApp300.hover_row` | 0.0039 / 0.0047 / 0.0050 | 0.4707 / 0.5489 / 0.6416 | 0.1397 / 0.1654 / 0.2030 | 0.1517 / 0.4748 / 0.6635 |
| `ParityApp300.click_filter` | 0.5853 / 9.4374 / 9.5807 | 0.4510 / 0.8479 / 0.8768 | 0.5598 / 0.6314 / 0.8260 | 0.5485 / 3.1598 / 3.9163 |
| `ParityApp300.click_sort` | 0.2315 / 0.2803 / 0.3569 | 0.5952 / 0.7006 / 0.7862 | 0.5770 / 0.6340 / 0.6938 | 0.6505 / 1.7549 / 4.0865 |
| `ParityApp300.key_type` | 5.7641 / 6.3978 / 6.7919 | 0.4497 / 0.6177 / 0.6388 | 0.5706 / 0.7698 / 0.8371 | 0.6050 / 2.7320 / 3.9476 |
| `ParityApp300.scroll_wheel` | 0.0095 / 0.0135 / 0.0241 | 0.5502 / 0.6677 / 0.9934 | 0.5425 / 0.6605 / 0.7397 | 0.5407 / 2.4433 / 5.1361 |
| `ParityApp300.resize` | 1.1850 / 5.8789 / 6.2566 | 0.6170 / 0.7304 / 0.8384 | 0.4787 / 0.5447 / 0.5967 | 0.4575 / 2.2876 / 3.2354 |
| `ParityApp1000.hover_nav` | 0.0045 / 0.0072 / 0.0102 | 1.5448 / 1.6910 / 1.7843 | 0.1527 / 0.2137 / 0.2561 | 0.4357 / 2.8025 / 3.2242 |
| `ParityApp1000.hover_row` | 0.0052 / 0.0083 / 0.0112 | 1.5279 / 1.6400 / 1.7170 | 0.1612 / 0.2034 / 0.3367 | 0.4458 / 3.0403 / 3.9933 |
| `ParityApp1000.click_filter` | 1.4756 / 32.4611 / 33.2620 | 1.2917 / 2.3438 / 2.3878 | 0.5653 / 0.6285 / 0.7693 | 0.6905 / 2.3269 / 3.8733 |
| `ParityApp1000.click_sort` | 0.5800 / 0.7677 / 1.0808 | 2.0331 / 2.3067 / 2.4892 | 0.5898 / 0.7198 / 0.8623 | 0.7428 / 2.7089 / 3.7854 |
| `ParityApp1000.key_type` | 12.9382 / 13.8307 / 17.1946 | 0.7492 / 0.8783 / 0.9849 | 0.5759 / 0.7167 / 0.7418 | 0.7099 / 2.8088 / 3.8408 |
| `ParityApp1000.scroll_wheel` | 0.0082 / 0.0148 / 0.0350 | 1.7145 / 1.8877 / 2.0855 | 0.5368 / 0.6061 / 0.8104 | 0.4835 / 2.4347 / 4.2965 |
| `ParityApp1000.resize` | 3.6312 / 19.3061 / 19.5703 | 1.8456 / 1.9600 / 2.2564 | 0.5045 / 0.6186 / 1.0401 | 0.6241 / 2.4239 / 3.8184 |
| `ParityApp3000.hover_nav` | 0.0065 / 0.0092 / 0.0096 | 4.8601 / 5.1194 / 5.3092 | 0.1710 / 0.2113 / 0.2696 | 0.4599 / 2.6310 / 3.3882 |
| `ParityApp3000.hover_row` | 0.0130 / 0.0146 / 0.0467 | 5.2101 / 6.2927 / 7.9261 | 0.2426 / 0.2680 / 0.4278 | 0.5821 / 2.7994 / 3.5143 |
| `ParityApp3000.click_filter` | 1.9827 / 141.1589 / 143.0449 | 3.8756 / 6.9504 / 7.7299 | 0.5796 / 0.6462 / 0.7672 | 0.7601 / 2.3855 / 3.4327 |
| `ParityApp3000.click_sort` | 1.5703 / 2.0144 / 2.0976 | 6.2300 / 6.7666 / 6.8356 | 0.6005 / 0.6673 / 0.8029 | 0.7187 / 2.6091 / 3.4703 |
| `ParityApp3000.key_type` | 83.7866 / 87.6661 / 91.3379 | 3.7038 / 3.9655 / 4.1291 | 0.5877 / 0.6954 / 0.7544 | 0.7454 / 2.1477 / 2.8497 |
| `ParityApp3000.scroll_wheel` | 0.0160 / 0.0176 / 0.0300 | 5.6361 / 6.0624 / 6.3717 | 0.5931 / 0.6539 / 1.0138 | 0.8077 / 3.6382 / 4.3979 |
| `ParityApp3000.resize` | 49.9097 / 59.3304 / 60.0560 | 5.5405 / 5.8503 / 5.9330 | 0.4731 / 0.6415 / 0.7897 | 0.7339 / 2.6067 / 3.7781 |
| `ParityList10k` | 0.0071 / 0.1451 / 0.1713 | 0.0419 / 0.0848 / 0.1207 | 0.1973 / 0.2487 / 0.3225 | 0.1943 / 0.3398 / 0.5562 |
| `ParityList1m` | 0.0132 / 0.1726 / 0.2513 | 0.0538 / 0.1111 / 0.2744 | 0.2349 / 0.2936 / 0.7138 | 0.1872 / 0.3371 / 0.6840 |
| `Hud120Hz` | 0.4297 / 0.5459 / 0.6445 | 0.1996 / 0.2720 / 0.3908 | 0.3747 / 0.4381 / 0.7822 | 0.1645 / 0.2066 / 0.3862 |
| `ColdTextSpike.cold` | 1.1647 / 1.1647 / 1.1647 | 0.1153 / 0.1153 / 0.1153 | 934.1436 / 934.1436 / 934.1436 | 0.5229 / 0.5229 / 0.5229 |
| `ColdTextSpike.warm` | 0.0035 / 0.0046 / 0.0444 | 0.0199 / 0.0275 / 0.0346 | 0.3646 / 0.4535 / 0.6458 | 0.0813 / 0.1626 / 0.3196 |
| `StudioDcc` | 0.2043 / 0.2222 / 0.4022 | 0.0519 / 0.0629 / 0.0763 | 0.3624 / 0.4030 / 0.7733 | 0.1869 / 0.2323 / 0.2963 |

## Memory and renderer counters

Nodes are the final retained count after the last interaction. Search can leave a filtered subset. Allocations and allocated bytes are per-frame medians on the measuring thread, including the renderer. RSS is process physical memory sampled after the measured window, including allocations retained from earlier workloads. The startup RSS here precedes the idle interval. GPU counters are independent per-field maxima across measured frames. The six `batch_breaks` entries appear in order of `pipeline_kind` / `texture_or_atlas_page` / `overlap_order` / `transform_change` / `barrier` / `hardware_scissor`. Upload columns are bytes.

| Scenario | Nodes | Allocations | Allocated bytes | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 250 | 102159 | 31147649 | 186318848 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 12087 |
| `ParityApp30.hover_nav` | 250 | 87 | 17696 | 199176192 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.hover_row` | 250 | 87 | 17696 | 199294976 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.click_filter` | 250 | 1373 | 1061700 | 201814016 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp30.click_sort` | 250 | 1952 | 1701653 | 202334208 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 41584 | 0 |
| `ParityApp30.key_type` | 124 | 1949 | 1145103 | 201560064 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp30.scroll_wheel` | 250 | 93 | 19864 | 201269248 | 5 | 3 / 0 / 0 / 1 / 0 / 0 | 48592 | 0 |
| `ParityApp30.resize` | 250 | 203 | 56641 | 201240576 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp300.hover_nav` | 2140 | 88 | 17772 | 209883136 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.hover_row` | 2140 | 88 | 17772 | 208076800 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.click_filter` | 2140 | 9088 | 13830651 | 215638016 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp300.click_sort` | 2140 | 14633 | 20302379 | 214294528 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp300.key_type` | 1006 | 13794 | 9728705 | 205635584 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp300.scroll_wheel` | 2140 | 94 | 19928 | 203702272 | 5 | 3 / 0 / 0 / 1 / 0 / 0 | 48592 | 0 |
| `ParityApp300.resize` | 2140 | 880 | 380198 | 205373440 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp1000.hover_nav` | 7040 | 88 | 17772 | 226304000 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.hover_row` | 7040 | 88 | 17772 | 227717120 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.click_filter` | 7040 | 28527 | 33054509 | 249896960 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp1000.click_sort` | 7040 | 46995 | 51011687 | 258097152 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp1000.key_type` | 1937 | 27849 | 19355456 | 226390016 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp1000.scroll_wheel` | 7040 | 94 | 19928 | 229310464 | 5 | 3 / 0 / 0 / 1 / 0 / 0 | 48592 | 0 |
| `ParityApp1000.resize` | 7040 | 2280 | 1068998 | 230260736 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp3000.hover_nav` | 21040 | 87 | 17708 | 289636352 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.hover_row` | 21040 | 87 | 17708 | 288919552 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.click_filter` | 21040 | 83908 | 92582201 | 354844672 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp3000.click_sort` | 21040 | 139377 | 176449959 | 377884672 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 43408 | 0 |
| `ParityApp3000.key_type` | 10834 | 147527 | 111807959 | 285687808 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp3000.scroll_wheel` | 21040 | 93 | 19864 | 272797696 | 5 | 3 / 0 / 0 / 1 / 0 / 0 | 48592 | 0 |
| `ParityApp3000.resize` | 21040 | 15352 | 3492195 | 277458944 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityList10k` | 41 | 103 | 51520 | 217550848 | 70 | 34 / 0 / 34 / 1 / 0 / 0 | 26112 | 0 |
| `ParityList1m` | 41 | 103 | 51520 | 225099776 | 70 | 34 / 0 / 34 / 1 / 0 / 0 | 26112 | 0 |
| `Hud120Hz` | 259 | 575 | 201572 | 235950080 | 131 | 2 / 0 / 0 / 128 / 0 / 0 | 69504 | 154 |
| `ColdTextSpike.cold` | 38 | 53478 | 14448348 | 231993344 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 156912 | 48709 |
| `ColdTextSpike.warm` | 38 | 71 | 15684 | 232062976 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 0 | 0 |
| `StudioDcc` | 54 | 159 | 37296 | 238809088 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 4672 | 120 |
