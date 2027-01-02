# End-to-end frame benchmarks

At `3759c6ea06` ([Plan 102](plans/102-lifecycle-separation-and-runtime-performance.md)), all eight paced RTX 4090 workloads met every deadline (`0` missed across all 512 paced frames). The 3,000-row app scrolled at **2.0015 ms p95** (`1.0635 ms` CPU through prepare) at 144 Hz, typed at **29.5123 ms p95** (**6.56×** faster than `e56825fff3`), and hovered at **0.4261 ms p95** with `0 B` CPU allocation. The million-row virtual list ran sub-millisecond at **0.3996 / 0.6143 ms** p50 / p95 using 41 retained nodes and 2 draw calls. `Hud120Hz` reached **0.9271 ms p95** CPU through prepare (under the 1 ms goal), and `ColdTextSpike.warm` hit **0.0689 / 0.1062 ms** with `0 B` CPU allocation (`0.0021 ms` `wgpu_prepare`).

These are Fret measurements for the app and list workloads modeled on [gui-bench](https://github.com/zortax/gui-bench), plus native stress cases from the [profiling plan](plans/97-end-to-end-profiling-and-120hz-performance-hardening.md). Comparing frameworks requires matching fixtures, fonts, input sequences, completion fences and hardware. This run measures one implementation.

## Plan 102 (`3759c6ea06`) vs Pre-Plan 102 (`e56825fff3`) highlights (RTX 4090 `--release`)

Comparison between the pre-Plan 102 baseline (`e56825fff3`) and completed [Plan 102](plans/102-lifecycle-separation-and-runtime-performance.md) (`3759c6ea06`, quiet host CPU 7–19%) on the same host, GPU, driver, and measurement contract:

| Scenario | Metric | Pre-Plan 102 (`e56825fff3`) | Plan 102 (`3759c6ea06`) | Improvement |
| --- | --- | ---: | ---: | ---: |
| `Hud120Hz` | CPU through prepare p95 | 1.8346 ms | **0.9271 ms** | **1.98×** (meets `<= 1.0 ms` goal) |
| `Hud120Hz` | Total p50 / p95 / median alloc | 1.7490 / 2.1542 ms / 534 (135.9 KB) | **0.8782 / 1.2805 ms / 113 (40.7 KB)** | **1.68× p95**; **4.7×** fewer allocs (`paint_extract` 0 B) |
| `ParityApp3000.key_type` | Total p50 / p95 | 188.0796 / 193.6865 ms | **27.2987 / 29.5123 ms** | **6.56× p95** (`vm_flush` 5.55×, `layout_text` **12.14×**) |
| `ParityApp3000.key_type` | Median allocs / bytes | 77,248 / 31.44 MB | **5,191 / 2.89 MB** | **14.9×** fewer allocs; **10.4×** less bytes |
| `ParityApp3000.click_filter` | Total p95 (shrink / restore p95) | 284.7180 ms | **138.6108 ms** (48.1 / 144.2 ms) | **2.05× p95** (`layout_text` 2.30×, `vm_flush` 1.91×) |
| `ParityApp3000.click_sort` | `paint_extract` p95 / Total p95 | 4.4080 ms / 9.4862 ms | **0.8965 ms / 7.0492 ms** | **4.92×** `paint_extract`; **4.14×** less alloc bytes |
| `ParityApp3000.resize` | Median allocs / bytes / CPU max | 6,119 / 2.97 MB / 2.96 MB | **99 / 13.2 KB / 1,330 B** | **61.8×** allocs; **220×** bytes; **2,225×** CPU max |
| `ParityList10k` / `1m` | `vm_flush` p95 | 1.6944 / 1.6420 ms | **0.1576 / 0.1406 ms** | **10.8× / 11.7×** (0 rebuilds across 38↔39) |
| `ParityList10k` / `1m` | Total p50 / p95 / CPU max alloc | 0.5055 / 2.2081 & 0.5372 / 2.2280 ms (744 KB) | **0.3458 / 0.7176 & 0.3996 / 0.6143 ms** (25.6 KB) | **3.08× / 3.63× p95**; **28.4×** less CPU peak |
| `ColdTextSpike.warm` | `wgpu_prepare` p95 / Total p95 | 0.3947 ms / 0.5355 ms | **0.0021 ms / 0.1062 ms** | **188×** `wgpu_prepare`; **5.04×** total (`15.4 µs` CPU thru prepare) |
| `StudioDcc` | CPU through prepare p95 / Total p95 | 1.0008 ms / 1.2798 ms | **0.8404 ms / 1.1939 ms** | **1.19×** CPU thru prepare (`0` missed 120 Hz) |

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
| Date and code | 2026-12-31, revision `3759c6ea06` (Plan 102 completed) |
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

- **Startup and idle.** The 816.4051 ms first frame included 783.6028 ms of setup, of which 5.2700 ms covered bundle loading, mounting and fonts. The parked tree used 0.0 ms of process CPU over 1.000157 s, with idle RSS of 123,465,728 bytes.
- **Eager app.** At 3,000 rows and 21,040 nodes, key typing dropped from 193.69 ms to **29.5123 ms p95** (`layout_text` 6.9271 ms via digit-equivalent measurement reuse; `vm_flush` 19.1499 ms via same-frame keyed recycle + direct projection). Filtering dropped from 284.72 ms to **138.6108 ms p95** (directional split: shrink `48.0546 ms` p95, restore `144.1842 ms` p95 via direct cold row admission). Sorting finished in **7.0492 ms p95** (`paint_extract` 0.8965 ms via dual-slot local band envelopes), and resize used **99 allocations (13,521 B)** with `1,330 B` CPU peak (exact `0` Flex allocations per row).
- **Virtual lists.** Both 10k and 1M sizes retained 41 nodes over 64 inertial frames and 36 window revisions with `0` full reconciliations across `38 <-> 39` occupant cardinality transitions, running at **0.7176 / 0.6143 ms p95** (`vm_flush` 0.1576 / 0.1406 ms, median `0 B` CPU allocation, peak `26,178 B`).
- **HUD and Studio.** The HUD rendered 40 bars and 128 damage numbers in three draws at **0.9271 ms p95** CPU through prepare (under the 1 ms goal, `0 B` median `paint_extract` allocation, `0` missed 120 Hz deadlines). Studio ran at **0.8404 ms p95** CPU through prepare (`0` missed 120 Hz deadlines).
- **Cold text.** The first frame took 26.4224 ms, including 23.4183 ms in `wgpu_prepare`. Warm frames took **0.0689 ms at p50** and **0.1062 ms at p95** (`0.0154 ms` CPU through prepare, `0 B` CPU allocation, and `0 B` GPU upload via retained `DrawList` and `PrepareReuseOutcome::Hit`).

## Frame times

All times are milliseconds. The tables use nearest ranks rounded to four decimals. With 64 observations p99 is the maximum. Single-frame rows repeat one observation across the three columns. Quantiles are computed independently for each stage and for the total, so adding stage quantiles will generally give a different result. A dash indicates an unpaced case.

| Scenario | Frames | Total p50 | Total p95 | Total p99 | Target Hz | Missed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 1 | 816.4051 | 816.4051 | 816.4051 | — | — |
| `ParityApp30.hover_nav` | 64 | 0.3324 | 0.4004 | 0.4424 | — | — |
| `ParityApp30.hover_row` | 64 | 0.3406 | 0.4174 | 1.4858 | — | — |
| `ParityApp30.click_filter` | 64 | 1.8389 | 5.0331 | 12.6952 | — | — |
| `ParityApp30.click_sort` | 64 | 0.8110 | 0.8558 | 1.2113 | — | — |
| `ParityApp30.key_type` | 64 | 1.0110 | 1.0858 | 1.2160 | — | — |
| `ParityApp30.scroll_wheel` | 64 | 0.8676 | 1.1517 | 1.2605 | 144 | 0 |
| `ParityApp30.resize` | 64 | 0.6147 | 0.9251 | 0.9926 | — | — |
| `ParityApp300.hover_nav` | 64 | 0.2904 | 0.3567 | 0.5167 | — | — |
| `ParityApp300.hover_row` | 64 | 0.2952 | 0.4120 | 0.6035 | — | — |
| `ParityApp300.click_filter` | 64 | 4.1920 | 12.3142 | 24.1818 | — | — |
| `ParityApp300.click_sort` | 64 | 1.0347 | 1.2220 | 1.4934 | — | — |
| `ParityApp300.key_type` | 64 | 2.9179 | 3.3195 | 3.7840 | — | — |
| `ParityApp300.scroll_wheel` | 64 | 1.1649 | 2.2008 | 4.9277 | 144 | 0 |
| `ParityApp300.resize` | 64 | 1.5848 | 1.8671 | 1.9667 | — | — |
| `ParityApp1000.hover_nav` | 64 | 0.3567 | 0.4326 | 1.1043 | — | — |
| `ParityApp1000.hover_row` | 64 | 0.3658 | 0.4085 | 0.4814 | — | — |
| `ParityApp1000.click_filter` | 64 | 13.7873 | 44.8124 | 50.8670 | — | — |
| `ParityApp1000.click_sort` | 64 | 2.3239 | 4.1049 | 4.9745 | — | — |
| `ParityApp1000.key_type` | 64 | 6.7834 | 7.3672 | 18.1096 | — | — |
| `ParityApp1000.scroll_wheel` | 64 | 1.4267 | 2.5359 | 4.8864 | 144 | 0 |
| `ParityApp1000.resize` | 64 | 4.4074 | 6.9025 | 7.0470 | — | — |
| `ParityApp3000.hover_nav` | 64 | 0.6915 | 0.7972 | 2.1627 | — | — |
| `ParityApp3000.hover_row` | 64 | 0.3642 | 0.4261 | 0.4574 | — | — |
| `ParityApp3000.click_filter` | 64 | 92.4716 | 138.6108 | 170.4451 | — | — |
| `ParityApp3000.click_sort` | 64 | 4.5931 | 7.0492 | 7.1955 | — | — |
| `ParityApp3000.key_type` | 64 | 27.2987 | 29.5123 | 32.8352 | — | — |
| `ParityApp3000.scroll_wheel` | 64 | 1.5297 | 2.0015 | 2.8396 | 144 | 0 |
| `ParityApp3000.resize` | 64 | 12.4377 | 13.9170 | 15.8373 | — | — |
| `ParityList10k` | 64 | 0.3458 | 0.7176 | 1.8767 | 144 | 0 |
| `ParityList1m` | 64 | 0.3996 | 0.6143 | 0.6785 | 144 | 0 |
| `Hud120Hz` | 64 | 0.8782 | 1.2805 | 4.7884 | 120 | 0 |
| `ColdTextSpike.cold` | 1 | 26.4224 | 26.4224 | 26.4224 | — | — |
| `ColdTextSpike.warm` | 64 | 0.0689 | 0.1062 | 0.1255 | — | — |
| `StudioDcc` | 64 | 0.9023 | 1.1939 | 1.9172 | 120 | 0 |

## Input, controls and publication

Each cell shows p50 / p95 / p99 in ms. Only `ParityStartupIdle` has a separate setup stage, recorded above and included in its total.

| Scenario | `input` | `controls` | `vm_flush` |
| --- | ---: | ---: | ---: |
| `ParityStartupIdle` | 0.0003 / 0.0003 / 0.0003 | 0.0000 / 0.0000 / 0.0000 | 0.2563 / 0.2563 / 0.2563 |
| `ParityApp30.hover_nav` | 0.0163 / 0.0364 / 0.0429 | 0.0001 / 0.0001 / 0.0001 | 0.0204 / 0.0348 / 0.0383 |
| `ParityApp30.hover_row` | 0.0303 / 0.0394 / 0.0409 | 0.0000 / 0.0001 / 0.0001 | 0.0220 / 0.0365 / 0.0392 |
| `ParityApp30.click_filter` | 0.0324 / 0.1395 / 0.5883 | 0.0149 / 0.0749 / 0.2550 | 0.6327 / 1.3783 / 3.1572 |
| `ParityApp30.click_sort` | 0.0289 / 0.0332 / 0.0346 | 0.0135 / 0.0144 / 0.0147 | 0.0398 / 0.0423 / 0.0442 |
| `ParityApp30.key_type` | 0.0187 / 0.0225 / 0.0350 | 0.0103 / 0.0111 / 0.0174 | 0.1998 / 0.2186 / 0.2650 |
| `ParityApp30.scroll_wheel` | 0.0641 / 0.1021 / 0.1655 | 0.0018 / 0.0029 / 0.0044 | 0.0390 / 0.0595 / 0.0640 |
| `ParityApp30.resize` | 0.0001 / 0.0001 / 0.0001 | 0.0001 / 0.0001 / 0.0001 | 0.0073 / 0.0082 / 0.0340 |
| `ParityApp300.hover_nav` | 0.0154 / 0.0219 / 0.1286 | 0.0001 / 0.0001 / 0.0001 | 0.0201 / 0.0330 / 0.0599 |
| `ParityApp300.hover_row` | 0.0135 / 0.0195 / 0.0208 | 0.0001 / 0.0001 / 0.0001 | 0.0219 / 0.0336 / 0.0746 |
| `ParityApp300.click_filter` | 0.0385 / 0.0686 / 0.0778 | 0.0242 / 0.0443 / 0.0494 | 2.7655 / 6.3007 / 6.4938 |
| `ParityApp300.click_sort` | 0.0293 / 0.0348 / 0.0702 | 0.0154 / 0.0247 / 0.0978 | 0.0802 / 0.0877 / 0.1087 |
| `ParityApp300.key_type` | 0.0210 / 0.0340 / 0.0370 | 0.0225 / 0.0303 / 0.0312 | 1.5272 / 1.7566 / 1.9263 |
| `ParityApp300.scroll_wheel` | 0.0644 / 0.1683 / 0.4039 | 0.0030 / 0.0073 / 0.0524 | 0.0556 / 0.1515 / 1.0673 |
| `ParityApp300.resize` | 0.0001 / 0.0001 / 0.0002 | 0.0001 / 0.0001 / 0.0001 | 0.0075 / 0.0081 / 0.0094 |
| `ParityApp1000.hover_nav` | 0.0174 / 0.0237 / 0.0333 | 0.0001 / 0.0001 / 0.0001 | 0.0238 / 0.0342 / 0.0380 |
| `ParityApp1000.hover_row` | 0.0162 / 0.0206 / 0.0249 | 0.0001 / 0.0001 / 0.0001 | 0.0255 / 0.0382 / 0.0446 |
| `ParityApp1000.click_filter` | 0.0658 / 0.0900 / 0.0923 | 0.0509 / 0.0687 / 0.1348 | 10.5142 / 23.1377 / 26.2225 |
| `ParityApp1000.click_sort` | 0.0363 / 0.0831 / 0.1196 | 0.0250 / 0.0557 / 0.0961 | 0.2237 / 0.3614 / 0.4257 |
| `ParityApp1000.key_type` | 0.0322 / 0.0442 / 0.0624 | 0.0523 / 0.0563 / 0.1186 | 3.5962 / 3.8564 / 4.0665 |
| `ParityApp1000.scroll_wheel` | 0.0422 / 0.0877 / 0.3031 | 0.0021 / 0.0038 / 0.0071 | 0.0442 / 0.0675 / 0.2146 |
| `ParityApp1000.resize` | 0.0001 / 0.0003 / 0.0005 | 0.0001 / 0.0002 / 0.0002 | 0.0113 / 0.0241 / 0.0270 |
| `ParityApp3000.hover_nav` | 0.0188 / 0.0241 / 0.0415 | 0.0001 / 0.0001 / 0.0001 | 0.0270 / 0.0355 / 0.0365 |
| `ParityApp3000.hover_row` | 0.0141 / 0.0198 / 0.0232 | 0.0000 / 0.0001 / 0.0001 | 0.0231 / 0.0328 / 0.0381 |
| `ParityApp3000.click_filter` | 0.0707 / 0.0938 / 0.4538 | 0.0778 / 0.0995 / 0.1652 | 65.0234 / 74.4454 / 76.0158 |
| `ParityApp3000.click_sort` | 0.0458 / 0.0602 / 0.0651 | 0.0465 / 0.0597 / 0.0755 | 0.6779 / 0.7874 / 0.9314 |
| `ParityApp3000.key_type` | 0.0439 / 0.0531 / 0.1075 | 0.1386 / 0.1512 / 0.1812 | 17.6485 / 19.1499 / 20.3432 |
| `ParityApp3000.scroll_wheel` | 0.0698 / 0.1238 / 0.1859 | 0.0035 / 0.0077 / 0.0144 | 0.0607 / 0.1161 / 0.2074 |
| `ParityApp3000.resize` | 0.0003 / 0.0004 / 0.0005 | 0.0001 / 0.0002 / 0.0003 | 0.0253 / 0.0298 / 0.0359 |
| `ParityList10k` | 0.0002 / 0.0009 / 0.0012 | 0.0113 / 0.0433 / 0.4346 | 0.0201 / 0.1576 / 0.4493 |
| `ParityList1m` | 0.0005 / 0.0010 / 0.0013 | 0.0179 / 0.0492 / 0.0668 | 0.0229 / 0.1406 / 0.1696 |
| `Hud120Hz` | 0.0060 / 0.0286 / 0.0962 | 0.0371 / 0.0907 / 0.8076 | 0.1050 / 0.1511 / 0.4882 |
| `ColdTextSpike.cold` | 0.0005 / 0.0005 / 0.0005 | 0.0000 / 0.0000 / 0.0000 | 0.0371 / 0.0371 / 0.0371 |
| `ColdTextSpike.warm` | 0.0000 / 0.0001 / 0.0001 | 0.0000 / 0.0001 / 0.0001 | 0.0023 / 0.0074 / 0.0113 |
| `StudioDcc` | 0.1067 / 0.1546 / 0.1971 | 0.0197 / 0.0304 / 0.0371 | 0.0704 / 0.0933 / 0.1046 |

## Layout, extraction and rendering

Each cell shows p50 / p95 / p99 in ms.

| Scenario | `layout_text` | `paint_extract` | `wgpu_prepare` | `wgpu_render` |
| --- | ---: | ---: | ---: | ---: |
| `ParityStartupIdle` | 3.9186 / 3.9186 / 3.9186 | 0.4916 / 0.4916 / 0.4916 | 27.3000 / 27.3000 / 27.3000 | 0.8330 / 0.8330 / 0.8330 |
| `ParityApp30.hover_nav` | 0.0030 / 0.0046 / 0.0050 | 0.0626 / 0.0728 / 0.0835 | 0.1266 / 0.1356 / 0.1394 | 0.0927 / 0.1290 / 0.1405 |
| `ParityApp30.hover_row` | 0.0032 / 0.0048 / 0.0054 | 0.0631 / 0.0803 / 0.9012 | 0.1271 / 0.1449 / 0.3725 | 0.0926 / 0.1237 / 0.1421 |
| `ParityApp30.click_filter` | 0.4418 / 0.8080 / 1.8337 | 0.1076 / 0.2912 / 0.6392 | 0.4750 / 0.8430 / 11.3340 | 0.1353 / 0.4382 / 4.0472 |
| `ParityApp30.click_sort` | 0.0319 / 0.0335 / 0.0802 | 0.0937 / 0.1058 / 0.1201 | 0.4856 / 0.4911 / 0.4992 | 0.1184 / 0.1433 / 0.4725 |
| `ParityApp30.key_type` | 0.0959 / 0.0985 / 0.1063 | 0.0736 / 0.0847 / 0.1439 | 0.4659 / 0.5094 / 0.6251 | 0.1383 / 0.1862 / 0.2466 |
| `ParityApp30.scroll_wheel` | 0.0063 / 0.0096 / 0.0107 | 0.0870 / 0.0994 / 0.1172 | 0.5180 / 0.6804 / 0.7794 | 0.1405 / 0.2942 / 0.3748 |
| `ParityApp30.resize` | 0.1088 / 0.1232 / 0.1680 | 0.1081 / 0.1118 / 0.2360 | 0.1271 / 0.5189 / 0.6533 | 0.1114 / 0.1480 / 0.2667 |
| `ParityApp300.hover_nav` | 0.0029 / 0.0043 / 0.0045 | 0.0346 / 0.0439 / 0.0457 | 0.1254 / 0.1342 / 0.3130 | 0.0896 / 0.1250 / 0.1333 |
| `ParityApp300.hover_row` | 0.0030 / 0.0041 / 0.0044 | 0.0309 / 0.0389 / 0.1227 | 0.1270 / 0.1720 / 0.2373 | 0.0942 / 0.1466 / 0.3804 |
| `ParityApp300.click_filter` | 0.2086 / 4.7143 / 5.1163 | 0.2282 / 0.3729 / 0.5909 | 0.4887 / 0.5642 / 0.6812 | 0.1969 / 0.3435 / 13.2799 |
| `ParityApp300.click_sort` | 0.1740 / 0.1894 / 0.2293 | 0.1116 / 0.1634 / 0.2558 | 0.4891 / 0.5276 / 0.5798 | 0.1305 / 0.2353 / 0.4731 |
| `ParityApp300.key_type` | 0.5196 / 0.5984 / 0.6878 | 0.1586 / 0.1884 / 0.2792 | 0.4704 / 0.5070 / 0.6451 | 0.1776 / 0.3094 / 0.8302 |
| `ParityApp300.scroll_wheel` | 0.0097 / 0.0286 / 0.1385 | 0.0610 / 0.1847 / 0.2226 | 0.5394 / 1.0529 / 1.5243 | 0.3178 / 0.6538 / 3.3667 |
| `ParityApp300.resize` | 0.7325 / 0.8008 / 0.8608 | 0.2263 / 0.2430 / 0.3300 | 0.1270 / 0.4997 / 0.6959 | 0.1631 / 0.4262 / 0.7463 |
| `ParityApp1000.hover_nav` | 0.0033 / 0.0045 / 0.0048 | 0.0370 / 0.0444 / 0.0567 | 0.1273 / 0.1348 / 0.1725 | 0.1450 / 0.1761 / 0.8647 |
| `ParityApp1000.hover_row` | 0.0035 / 0.0044 / 0.0051 | 0.0339 / 0.0418 / 0.1194 | 0.1291 / 0.1423 / 0.1713 | 0.1524 / 0.1812 / 0.1965 |
| `ParityApp1000.click_filter` | 0.7470 / 18.7979 / 20.7133 | 0.9779 / 1.5595 / 2.5176 | 0.7124 / 0.7589 / 0.7958 | 0.6675 / 0.9673 / 3.6960 |
| `ParityApp1000.click_sort` | 0.5493 / 0.7623 / 0.8943 | 0.2941 / 0.3519 / 0.4021 | 0.5949 / 0.7515 / 0.7768 | 0.5590 / 2.3931 / 3.1299 |
| `ParityApp1000.key_type` | 1.4437 / 1.6034 / 1.9704 | 0.3165 / 0.3543 / 0.4057 | 0.4876 / 0.5684 / 10.4785 | 0.7439 / 1.2942 / 2.2815 |
| `ParityApp1000.scroll_wheel` | 0.0072 / 0.0121 / 0.0163 | 0.0554 / 0.0784 / 0.2200 | 0.6407 / 0.7537 / 0.7868 | 0.5438 / 1.6897 / 4.2011 |
| `ParityApp1000.resize` | 2.4689 / 2.7650 / 2.9548 | 0.7905 / 1.1876 / 1.3197 | 0.3826 / 0.7471 / 0.8916 | 0.5379 / 2.9644 / 3.4956 |
| `ParityApp3000.hover_nav` | 0.0035 / 0.0044 / 0.0271 | 0.0414 / 0.0469 / 0.0483 | 0.1283 / 0.1485 / 0.1840 | 0.4639 / 0.5330 / 1.9271 |
| `ParityApp3000.hover_row` | 0.0032 / 0.0043 / 0.0046 | 0.0381 / 0.0448 / 0.0479 | 0.1260 / 0.1353 / 0.1790 | 0.1583 / 0.1927 / 0.2075 |
| `ParityApp3000.click_filter` | 3.0390 / 59.9596 / 95.5247 | 3.7052 / 5.0734 / 21.6591 | 0.7163 / 0.7764 / 1.6795 | 0.6953 / 0.9166 / 2.7119 |
| `ParityApp3000.click_sort` | 1.6982 / 1.9154 / 2.2235 | 0.7887 / 0.8965 / 1.0122 | 0.6998 / 0.7521 / 0.7812 | 0.5553 / 3.2955 / 3.4824 |
| `ParityApp3000.key_type` | 6.3605 / 6.9271 / 7.6451 | 1.6578 / 1.8595 / 2.4229 | 0.4997 / 0.5221 / 0.6185 | 0.7950 / 1.0495 / 3.4247 |
| `ParityApp3000.scroll_wheel` | 0.0113 / 0.0197 / 0.0426 | 0.0789 / 0.1178 / 0.1979 | 0.6428 / 0.7721 / 0.8228 | 0.5878 / 1.2199 / 2.1038 |
| `ParityApp3000.resize` | 8.0723 / 8.8533 / 9.2904 | 3.1880 / 3.7088 / 4.2425 | 0.4704 / 0.7947 / 0.8410 | 0.5907 / 1.5351 / 3.3929 |
| `ParityList10k` | 0.0066 / 0.0736 / 0.7958 | 0.0391 / 0.0593 / 0.1025 | 0.0715 / 0.0928 / 0.1190 | 0.1497 / 0.3328 / 0.8526 |
| `ParityList1m` | 0.0079 / 0.0701 / 0.0800 | 0.0402 / 0.0624 / 0.1205 | 0.0742 / 0.0895 / 0.0954 | 0.1447 / 0.2880 / 0.3509 |
| `Hud120Hz` | 0.2056 / 0.2867 / 1.2585 | 0.1897 / 0.2238 / 1.1658 | 0.1528 / 0.1777 / 0.8006 | 0.1610 / 0.3889 / 0.6821 |
| `ColdTextSpike.cold` | 1.3582 / 1.3582 / 1.3582 | 0.7462 / 0.7462 / 0.7462 | 23.4183 / 23.4183 / 23.4183 | 0.8613 / 0.8613 / 0.8613 |
| `ColdTextSpike.warm` | 0.0015 / 0.0031 / 0.0042 | 0.0004 / 0.0011 / 0.0062 | 0.0010 / 0.0021 / 0.0033 | 0.0627 / 0.0915 / 0.1201 |
| `StudioDcc` | 0.1484 / 0.1829 / 0.2010 | 0.0508 / 0.0586 / 0.0882 | 0.3044 / 0.3304 / 0.3574 | 0.1999 / 0.3547 / 1.1421 |

## Memory and renderer counters

Nodes are the final retained count after the last interaction. Search can leave a filtered subset. Allocations and allocated bytes are per-frame medians on the measuring thread, including the renderer. RSS is process physical memory sampled after the measured window, including allocations retained from earlier workloads. The startup RSS here precedes the idle interval. GPU counters are independent per-field maxima across measured frames. The six `batch_breaks` entries appear in order of `pipeline_kind` / `texture_or_atlas_page` / `overlap_order` / `transform_change` / `barrier` / `hardware_scissor`. Upload columns are bytes.

| Scenario | Nodes | Allocations | Allocated bytes | `rss_bytes` | `draw_calls` | `batch_breaks` | Instance upload | Atlas upload |
| --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| `ParityStartupIdle` | 250 | 60032 | 19644705 | 123318272 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 12087 |
| `ParityApp30.hover_nav` | 250 | 65 | 10652 | 135528448 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.hover_row` | 250 | 65 | 10652 | 137805824 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp30.click_filter` | 250 | 98 | 29392 | 139001856 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp30.click_sort` | 250 | 80 | 22312 | 139112448 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 41584 | 0 |
| `ParityApp30.key_type` | 124 | 149 | 23712 | 139624448 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp30.scroll_wheel` | 250 | 66 | 10676 | 139587584 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp30.resize` | 250 | 99 | 13521 | 139587584 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp300.hover_nav` | 2140 | 65 | 10652 | 148533248 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.hover_row` | 2140 | 65 | 10652 | 148713472 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp300.click_filter` | 2140 | 114 | 92064 | 150212608 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp300.click_sort` | 2140 | 84 | 42952 | 149602304 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp300.key_type` | 1006 | 637 | 271428 | 149815296 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp300.scroll_wheel` | 2140 | 66 | 10676 | 149848064 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp300.resize` | 2140 | 99 | 13521 | 150716416 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp1000.hover_nav` | 7040 | 65 | 10652 | 169504768 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.hover_row` | 7040 | 65 | 10652 | 169066496 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp1000.click_filter` | 7040 | 118 | 167520 | 173232128 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp1000.click_sort` | 7040 | 85 | 84744 | 169840640 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 42400 | 0 |
| `ParityApp1000.key_type` | 1937 | 1648 | 860216 | 162066432 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp1000.scroll_wheel` | 7040 | 66 | 10676 | 159997952 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp1000.resize` | 7040 | 99 | 13521 | 160800768 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityApp3000.hover_nav` | 21040 | 65 | 10652 | 215326720 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.hover_row` | 21040 | 65 | 10652 | 215732224 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 336 | 0 |
| `ParityApp3000.click_filter` | 21040 | 127 | 576276 | 224198656 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 22016 | 0 |
| `ParityApp3000.click_sort` | 21040 | 87 | 229896 | 216989696 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 43408 | 0 |
| `ParityApp3000.key_type` | 10834 | 5191 | 3029672 | 219926528 | 4 | 2 / 0 / 1 / 0 / 0 / 0 | 9904 | 0 |
| `ParityApp3000.scroll_wheel` | 21040 | 66 | 10676 | 217473024 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47504 | 0 |
| `ParityApp3000.resize` | 21040 | 99 | 13521 | 219320320 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 49408 | 0 |
| `ParityList10k` | 41 | 65 | 10652 | 147046400 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `ParityList1m` | 41 | 65 | 10652 | 152047616 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 18800 | 0 |
| `Hud120Hz` | 259 | 113 | 41661 | 153133056 | 3 | 2 / 0 / 0 / 0 / 0 / 0 | 47280 | 154 |
| `ColdTextSpike.cold` | 38 | 42972 | 16563385 | 154316800 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 156912 | 48709 |
| `ColdTextSpike.warm` | 38 | 51 | 9724 | 154558464 | 2 | 1 / 0 / 0 / 0 / 0 / 0 | 0 | 0 |
| `StudioDcc` | 54 | 114 | 27422 | 157175808 | 5 | 3 / 0 / 1 / 0 / 0 / 0 | 4672 | 120 |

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

## Dopesheet & F-curve stress benchmarks (`DopesheetDenseCurves` / `DopesheetScrubReplay`)

The [dopesheet-bench](../benches/fret-bench/src/bin/dopesheet_bench.rs) harness (`--features dopesheet`) stresses `fret-dopesheet`, `fret-canvas::gpu`, and `fret-wgpu` on a dense split-view animation scene (`1280 × 720` logical, `2560 × 1440` physical @ DPR `2.0`, `Rgba8Unorm`, `Rust 1.100.0`, `--release`, `64` samples) combining **9,392 (`DopesheetDenseCurves`) and 10,322 (`DopesheetScrubReplay`) last-frame visible `CubicBezier` F-curves**, `Line` & `Step` tracks, high-density zoomed-out `m4_strips` with `envelope()` column coalescing (`231–255` coalesced columns on the last frame), and modifier-attached `Polyline` envelopes.

**Both paths render on the same Apple M4 Pro Metal GPU.** The GPU materials path registers `fret_canvas::gpu::{CANVAS_CURVE_MATERIAL, CANVAS_SEGMENT_MATERIAL}` (`SdfCurveInstance` with exact derivative-root tight bounds + physical-area overdraw guard, and transform-free oriented-quad `SegmentInstance`), keeping adaptive ruler ticks, value grid, and numeric labels on standard 64 B `SimpleQuad` batching; the stock fallback uses `CanvasMaterials::default()` (per-chord `PushTransform` + `SdfQuad` + `Icon` joins).

### GPU materials vs. stock fallback on Metal (`--release`, 2560 × 1440 @ DPR 2.0)

| Workload | Material path (Metal) | Peak draw calls | Last-frame cmds | `PushTransform` | `paint` p50 | `wgpu_prepare` p50 | `submit` p50 | `wait` p50 | **Total p50** | Speedup |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `DopesheetDenseCurves` | Stock fallback | 59,085 | 196,363 | 51,209 | 5.663 ms | 90.255 ms | 18.647 ms | 14.568 ms | 136.048 ms | 1.00× |
| `DopesheetDenseCurves` | **GPU materials** | **7** (**8,440× fewer**) | **36,861** | **1** | **1.868 ms** | **9.626 ms** | **0.130 ms** | **4.143 ms** | **17.847 ms** | **7.62×** |
| `DopesheetScrubReplay` | Stock fallback | 59,085 | 211,388 | 55,309 | 1.638 ms | 88.742 ms | 19.235 ms | 12.796 ms | 122.189 ms | 1.00× |
| `DopesheetScrubReplay` | **GPU materials** | **7** (**8,440× fewer**) | **39,539** | **1** | **0.366 ms** | **9.971 ms** | **0.138 ms** | **3.711 ms** | **14.220 ms** | **8.59×** |

During `DopesheetScrubReplay.gpu`, warmed session projection + paint/replay extraction allocates **`0 B`** on the measuring thread (`cpu_max_allocated_bytes = 0`, excluding `wgpu` driver/prepare overhead), cached-layer replay including material payload copy drops **4.48×** (`1.638 -> 0.366 ms`), and incremental GPU instance upload is **`272 B`**. Tight cubic extrema bounds reduce last-frame shaded cubic bounding-box area from `3.29M px²` (control hull) to `2.90M px²`.

### Reproduce the dopesheet stress run

```bash
cargo run --manifest-path benches/fret-bench/Cargo.toml --release --features dopesheet --bin dopesheet-bench
```

## Data table & spatial grid benchmarks (`table-bench`)

The [table-bench](../benches/fret-bench/src/bin/table_bench.rs) harness (`--features table`) measures real-GPU (`Offscreen`, `1280 × 720` logical, `2560 × 1440` physical @ DPR `2.0`, `Rgba8Unorm`, Rust `1.100.0`, `--release`, `128` samples, Noto Sans text shaping) throughput across `fret-table` (relational data table powered by `gridloom-core`) and `fret-grid` (zero-external-engine 2D spatial tile & matrix grid):

1. **`TableVirtualScroll100k`**: 100,000 flat rows × 16 columns (2 pinned left + 12 scrollable center + 2 pinned right), pre-sorted by descending order number, with status facets verified during setup. Measured frames scroll both axes.
2. **`TableCellMarquee100M`**: 100,000 rows × 1,000 columns (**100,000,000 cells**) driving dual-seat bounded rectangular cell-marquee expansion, overlap, shrinkage, and union `selected_cell_count()` queries every frame. The second seat sweeps the visible cells so the selected fills change on each frame.
3. **`GridAssetCatalog50k`**: 50,000 categorized assets across 625 sections in `GridLayout::Responsive` with sticky headers, continuous vertical scroll, periodic width reflow, and lazy `AllExcept` `selected_view().len()` counting.
4. **`GridSparseInventoryMatrix`**: 200 × 200 sparse `GridLayout::Matrix` populated with 11,429 inventory items, scrolling diagonally with live hover, selection, and bidirectional cell lookups.

### Table & grid frame times on Metal (`--release`, Apple M4 Pro, 2560 × 1440 @ DPR 2.0)

`CPU max alloc` measures peak host-thread allocations from input through draw-list extraction (`cpu_max_allocated_bytes`, excluding `wgpu` driver overhead); `Input max alloc` covers the input/query stage alone. Measurements use `FRET_BENCH_WARMUP=16` (plus initial scene warmup) and `128` measured samples per workload.

| Workload | `input` p50 | `layout` p50 | `paint` p50 | `wgpu_prepare` p50 | `wgpu_render` p50 | **Total p50 / p95** | Peak draw calls | Instance upload | `Input` / `CPU` max alloc |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `TableVirtualScroll100k` | 0.0004 ms | 1.968 ms | 0.332 ms | 0.956 ms | 1.372 ms | **4.604 / 5.806 ms** | **4** | 103,152 B | **0 B** / 263,361 B |
| `TableCellMarquee100M` | 0.0018 ms | 0.306 ms | 0.165 ms | 0.172 ms | 1.695 ms | **2.335 / 2.559 ms** | **2** | 12,432 B | **0 B** / **0 B** |
| `GridAssetCatalog50k` | 0.0010 ms | 0.277 ms | 0.054 ms | 0.671 ms | 0.839 ms | **1.876 / 2.776 ms** | **5** | 88,160 B | 76,352 B / 420,196 B |
| `GridSparseInventoryMatrix` | 0.0018 ms | 0.470 ms | 0.128 ms | 0.624 ms | 0.830 ms | **2.064 / 2.285 ms** | **3** | 68,672 B | **0 B** / 554,289 B |

In `TableCellMarquee100M`, every measured frame updates dual-seat bounded cell-marquee regions across 100,000,000 cells, computes exact union cell counts (`0.0018 ms` p50 / `0.0043 ms` p95), and repaints changed visible cell selection fills with **`0 B`** host-thread allocation across the entire input-to-draw-list frame.

### Reproduce the table & grid benchmark run

```bash
FRET_BENCH_WARMUP=16 cargo +1.100.0 run --manifest-path benches/fret-bench/Cargo.toml --release --features table --bin table-bench
```

## Apple Silicon Metal TBDR offscreen VRAM and tile bandwidth (`tbdr-bench`, Plan 107)

The [tbdr-bench](../benches/fret-bench/src/bin/tbdr_bench.rs) harness (`--features fret`) measures synchronous offscreen CPU prepare/encode (`prepare_encode_median_ms`), GPU submit-to-completion (`submit_wait_median_ms`), offscreen attachment memory, backdrop copy bytes, and glyph-atlas residency on real Apple Silicon Metal hardware (`Apple M4 Pro`, `IntegratedGpu`, `Metal`, `Rgba8Unorm`, quiet host, Rust `1.100.0`, `--release`, `8` warm-up frames, `32` measured samples, `1280 × 720` logical viewport across `1.0×`, `1.5×`, and `2.0×` scale factors):

- **`TBDR-Inline`**: 2,000 rounded bordered cards (`0` offscreen layers, `0` backdrop copies) plus 256 short labels (`"Item 042"`).
- **`TBDR-External`**: 1 full-screen caller-owned `Rgba8Unorm` external render-target texture (`3.52 / 7.91 / 14.06 MiB` at `1.0× / 1.5× / 2.0×`; texture production is outside the UI pass) composited beneath 128 translucent HUD cards and 128 `"HUD Panel"` labels (`0` extra renderer offscreen layers).
- **`TBDR-Backdrop-0` (matched control)** vs **`TBDR-Backdrop-{1,4,8,16}`**: 64 background cards plus translucent foreground cards using identical geometry and text; `TBDR-Backdrop-0` draws 16 translucent cards with **no** `BackdropBlur`, while `TBDR-Backdrop-{1,4,8,16}` add `1, 4, 8, or 16` `BackdropBlur` commands (`radius = 16 dp`, initial logical `sigma = 8 dp`, `opacity = 0.92`, `saturation = 1.2`).
- **`TBDR-CJK-Atlas-{Compact,Balanced,Desktop}`**: 30 mixed CJK + ASCII text rows across 6 font sizes (`11–26 px`) shaped with the system CJK font (`Hiragino Sans GB`) at `1.5×` (`1920 × 1080`) and `2.0×` (`2560 × 1440`) under each `RenderBudgetPreset` (`Compact` 512 px pages, `Balanced` 1024 px pages, `Desktop` 1024 px pages), summing warm-up rasterizations across all 8 warm-up frames until steady-state `rasterizations = 0` and `deferred = 0`.

### Offscreen attachment & backdrop scaling (Apple M4 Pro, Metal, `--release`, 32 samples)

| Workload | Scale (physical px) | Total p50 / p95 | Prep / Submit-wait p50 | `draw_calls` | Layer / filter passes | Peak offscreen | Ext. tex / Backdrop copy | Pass pixel traffic |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `TBDR-Inline` | 1.0× (`1280×720`) | 0.755 / 0.816 ms | 0.005 / 0.749 ms | 2 | 0 / 0 | 0.00 MiB | 0.00 / 0.00 MiB | 0.92 Mpx |
| `TBDR-External` | 1.0× (`1280×720`) | 0.861 / 0.911 ms | 0.006 / 0.859 ms | 3 | 0 / 0 | 0.00 MiB | 3.52 / 0.00 MiB | 0.92 Mpx |
| `TBDR-Backdrop-0` | 1.0× (`1280×720`) | 0.926 / 0.979 ms | 0.006 / 0.924 ms | 2 | 0 / 0 | 0.00 MiB | 0.00 / 0.00 MiB | 0.92 Mpx |
| `TBDR-Backdrop-1` | 1.0× (`1280×720`) | 0.916 / 1.343 ms | 0.006 / 0.910 ms | 5 | 1 / 3 | 4.45 MiB | 0.00 / 3.77 MiB | 2.88 Mpx |
| `TBDR-Backdrop-4` | 1.0× (`1280×720`) | 1.102 / 1.401 ms | 0.013 / 1.089 ms | 17 | 4 / 12 | 7.27 MiB | 0.00 / 4.54 MiB | 6.00 Mpx |
| `TBDR-Backdrop-8` | 1.0× (`1280×720`) | 2.143 / 2.381 ms | 0.025 / 2.115 ms | 33 | 8 / 24 | 11.02 MiB | 0.00 / 5.57 MiB | 10.16 Mpx |
| `TBDR-Backdrop-16` | 1.0× (`1280×720`) | 4.071 / 4.544 ms | 0.037 / 4.023 ms | 65 | 16 / 48 | 18.52 MiB | 0.00 / 7.62 MiB | 18.47 Mpx |
| `TBDR-Inline` | 1.5× (`1920×1080`) | 0.548 / 0.767 ms | 0.002 / 0.546 ms | 2 | 0 / 0 | 0.00 MiB | 0.00 / 0.00 MiB | 2.07 Mpx |
| `TBDR-External` | 1.5× (`1920×1080`) | 0.450 / 0.547 ms | 0.002 / 0.448 ms | 3 | 0 / 0 | 0.00 MiB | 7.91 / 0.00 MiB | 2.07 Mpx |
| `TBDR-Backdrop-0` | 1.5× (`1920×1080`) | 0.487 / 0.575 ms | 0.002 / 0.485 ms | 2 | 0 / 0 | 0.00 MiB | 0.00 / 0.00 MiB | 2.07 Mpx |
| `TBDR-Backdrop-1` | 1.5× (`1920×1080`) | 0.652 / 0.689 ms | 0.005 / 0.647 ms | 5 | 1 / 4 | 9.32 MiB | 0.00 / 8.51 MiB | 6.45 Mpx |
| `TBDR-Backdrop-8` | 1.5× (`1920×1080`) | 2.787 / 3.507 ms | 0.028 / 2.751 ms | 33 | 8 / 32 | 19.16 MiB | 0.00 / 12.65 MiB | 22.53 Mpx |
| `TBDR-Backdrop-16` | 1.5× (`1920×1080`) | 5.407 / 5.942 ms | 0.069 / 5.346 ms | 65 | 16 / 64 | 30.41 MiB | 0.00 / 17.39 MiB | 40.90 Mpx |
| `TBDR-Inline` | 2.0× (`2560×1440`) | **0.701 / 0.807 ms** | 0.002 / 0.699 ms | **2** | 0 / 0 | **0.00 MiB** | 0.00 / 0.00 MiB | 3.69 Mpx |
| `TBDR-External` | 2.0× (`2560×1440`) | **0.708 / 0.775 ms** | 0.005 / 0.701 ms | **3** | 0 / 0 | **0.00 MiB** | **14.06** / 0.00 MiB | 3.69 Mpx |
| `TBDR-Backdrop-0` | 2.0× (`2560×1440`) | **0.755 / 0.838 ms** | 0.004 / 0.753 ms | **2** | 0 / 0 | **0.00 MiB** | 0.00 / 0.00 MiB | 3.69 Mpx |
| `TBDR-Backdrop-1` | 2.0× (`2560×1440`) | 0.949 / 1.064 ms | 0.005 / 0.942 ms | 5 | 1 / 4 | 16.88 MiB | 0.00 / 15.09 MiB | 11.44 Mpx |
| `TBDR-Backdrop-4` | 2.0× (`2560×1440`) | 1.650 / 1.799 ms | 0.015 / 1.636 ms | 17 | 4 / 16 | 25.31 MiB | 0.00 / 18.16 MiB | 23.66 Mpx |
| `TBDR-Backdrop-8` | 2.0× (`2560×1440`) | 2.810 / 3.721 ms | 0.026 / 2.783 ms | 33 | 8 / 32 | 36.56 MiB | 0.00 / 22.26 MiB | 39.95 Mpx |
| `TBDR-Backdrop-16` | 2.0× (`2560×1440`) | **5.211 / 5.486 ms** | 0.056 / **5.159 ms** | 65 | 16 / 64 | **59.06 MiB** | 0.00 / **30.46 MiB** | **72.54 Mpx** |

### High-DPI CJK+ASCII glyph-atlas presets (`Hiragino Sans GB`, Apple M4 Pro Metal)

Warm-up rasterizations sum all `(glyph, size)` strikes rasterized during the 8 warm-up frames before steady-state reaches `0` rasterizations and `0` deferred glyphs (`0` cumulative evictions and `0` budget-dropped glyphs across every row).

| `RenderBudgetPreset` | Scale (physical px) | Total p50 / p95 | `draw_calls` | Atlas pages | Atlas bytes | Warm-up rasterizations | Total evictions / deferred |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `Compact` | 1.5× (`1920×1080`) | 0.235 / 0.789 ms | 4 | 3 | 0.75 MiB | 849 | 0 / 0 |
| `Balanced` | 1.5× (`1920×1080`) | 0.364 / 0.679 ms | **1** | **1** | 1.00 MiB | 849 | 0 / 0 |
| `Desktop` | 1.5× (`1920×1080`) | 0.357 / 0.703 ms | **1** | **1** | 1.00 MiB | 849 | 0 / 0 |
| `Compact` | 2.0× (`2560×1440`) | 0.320 / 0.784 ms | 3 | 3 | 0.75 MiB | 904 | 0 / 0 |
| `Balanced` | 2.0× (`2560×1440`) | **0.410 / 0.446 ms** | **1** | **1** | 1.00 MiB | 904 | 0 / 0 |
| `Desktop` | 2.0× (`2560×1440`) | 0.418 / 0.786 ms | **1** | **1** | 1.00 MiB | 904 | 0 / 0 |

### TBDR budget & fallback guidance

- **Inline draws and external-texture sampling stay sub-millisecond**: even at 2× Retina (`2560 × 1440`), `TBDR-Inline` (`2,000` cards + `256` labels) and `TBDR-External` (`128` HUD cards over a `14.06 MiB` caller-owned texture) complete submit-to-wait in `0.70 ms` p50 with `0 MiB` extra renderer offscreen layers (the caller still budgets the external texture's own VRAM and producer pass).
- **Cap concurrent `BackdropBlur` surfaces against the matched control**: comparing `TBDR-Backdrop-0` (`0.753 ms` submit-wait, `0 MiB` offscreen, `3.69 Mpx`) to `TBDR-Backdrop-16` (`5.159 ms` submit-wait, `59.06 MiB` offscreen, `30.46 MiB` backdrop copies, `72.54 Mpx`) isolates a **`+4.41 ms`** incremental GPU submit-wait cost and **`19.7×`** pixel traffic for 16 concurrent `radius = 16 dp` blurs at 2× Retina (`CPU prepare/encode` is only `0.056 ms`). Keep active blurred surfaces at `<= 4` on 120 Hz ProMotion/Retina displays (`+0.88 ms` over control, `25.31 MiB` offscreen) or `<= 8` at 60 Hz (`+2.03 ms`, `36.56 MiB`), and fall back to tinted translucent fills on dense card grids without adding built-in shaders.
- **Default to `RenderBudgetPreset::Balanced` on Apple Silicon**: 849–904 high-DPI CJK+ASCII `(glyph, size)` strikes settle into a single `1.00 MiB` page with `1` draw call and `0` evictions (`Compact` saves `256 KiB` at the cost of splitting into 3 pages / 3–4 draws).

### Reproduce the TBDR benchmark run

```bash
cargo +1.100.0 run --manifest-path benches/fret-bench/Cargo.toml --release --features fret --bin tbdr-bench
```

## Accessibility incremental projection benchmarks (`a11y-bench`, Plan 107)

The [a11y-bench](../benches/fret-bench/src/bin/a11y_bench.rs) harness (`--features fret`) measures isolated **projection + `accesskit_consumer::Tree` update ticks** (excluding tree setup and layout) on a 39,014-node UI tree (13 scrollable sections × 1,000 composite rows = 52,043 initial AccessKit nodes) before and after [Plan 107](plans/107-incremental-a11y-apple-metal-tbdr-and-semver.md) Track A (`FxHash` internal maps, reusable `ProjectionScratch`, unchanged-node shell diff elision, `65,536`-entry lazy `A11yCursor` history, and opt-in two-phase budgeted post-activation subtree admission).

### 39k-node accessibility projection ticks before vs. after (Apple M4 Pro, `--release`, quiet host)

| Scenario | Pre-Plan 107 (`4,096` cursor) | Post-Plan 107 (`65,536` cursor + Track A) | Outcome |
| --- | ---: | ---: | --- |
| `A11y-39k-IdleOff` | 0.042 ms (`0` allocs, `0` emitted) | **0.056 ms** (`0` allocs, `0` emitted) | Zero idle allocation preserved |
| `A11y-39k-InitialActivate` (`52,043` live) | 149.223 ms (`958,859` allocs) | **136.058 ms** (`958,784` allocs) | **1.10×** faster; complete synchronous initial tree |
| `A11y-39k-ScrollSteady` (`52,043` live) | 0.030 ms (`24` allocs, `2` emitted) | **0.030 ms** (`24` allocs, `2` emitted) | Sub-35 µs steady incremental tick |
| `A11y-39k-TabSwitch-6k` (6,000 ops) | 161.677 ms (`684,661` allocs, `40,042` emitted) | **14.757 ms** (`78,201` allocs, `4,003` emitted) | **10.96× faster**; **8.76×** fewer allocs; **10.0×** fewer emitted nodes |
| `A11y-39k-Burst-10k` (10,000 mutations) | 180.737 ms (`669,602` allocs, `39,041` emitted) | **23.637 ms** (`70,085` allocs, `10,000` emitted) | **7.65× faster**; **9.55×** fewer allocs; **3.90×** fewer emitted nodes |
| `A11y-39k-TabSwitch-6k-Budget512` | — (161.677 ms unbudgeted tick) | **5.648 ms max tick** (`6` ticks, `19.625 ms` total, `max_upd = 1,024`, `5,002` emitted) | **28.6× lower peak projection tick** (leaves headroom inside 120 Hz frame pacing) |
| `A11y-39k-Overflow-70k` (`> 65,536` fallback) | — | **131.119 ms** (`570,842` allocs, **`13,001` emitted** / `52,041` live) | **75.0%** of live nodes elided on true overflow rebuild via unchanged-shell diffing |

### Reproduce the accessibility benchmark run

```bash
cargo +1.100.0 run --manifest-path benches/fret-bench/Cargo.toml --release --features fret --bin a11y-bench
```

## Software rasterizer benchmarks (`cpu-bench`, Plan 110)

The [cpu-bench](../benches/fret-bench/src/bin/cpu_bench.rs) harness (`--features cpu`, zero GPU dependencies) measures Fret's `#![forbid(unsafe_code)]` software rasterizer (`fret-cpu`) across 9 workloads (6 warm-up frames, 24 measured frames) before and after [Plan 110](plans/110-fret-cpu-fearless-refactor-and-optimization.md) (compile-time 3 KiB IEEE-754 `f32 -> sRGB8` LUT, pre-resolved clip chains with strict `inner_rect` fast-skip, compact `<= 96 B` `Quad` side-table storage, bounded localized spatial-layer damage expansion, true `MtsdfRgba8` `median3` GPU parity, dense-slot glyph LRU, 9-slice axis-aligned quad span rasterizer with precomputed IGN dither amplitude, 256-entry snapped monochrome glyph LUT row blitting, stack-allocated `[f32; 25]` Gaussian weights with SDR fast paths, division-free `u128` reciprocal backdrop blur, world-space screen-AABB + LUT compositing, opaque root clear elision, and a safe persistent `BandPool`).

### Before vs. after software rasterization (Apple M4 Pro, `--release`, quiet host)

`Caller Alloc` measures caller-thread steady-state allocations via `allocation-counter` (worker-thread zero allocation on warmed `BandPool` frames is verified independently in `crates/fret-cpu/src/threads/tests.rs`).

| Workload | Physical px | Scale | T | Pre-Plan 110 p50 | Post-Plan 110 p50 / p95 | Speedup | Throughput (Mpx/s) | Caller Alloc |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `SolidCards200` | `1920×1080` | 1.0× | 1 | 143.751 ms | **11.154 / 11.661 ms** | **12.89×** | `14.4 → 185.9` | **0 B (0)** |
| `SolidCards200_MT4` | `1920×1080` | 1.0× | 4 | 38.225 ms (`680 B`) | **3.146 / 3.194 ms** | **12.15×** | `54.2 → 659.1` | **0 B (0)** |
| `DenseTextPage` | `1920×1080` | 1.0× | 1 | 53.438 ms | **6.497 / 6.564 ms** | **8.22×** | `38.8 → 319.2` | **0 B (0)** |
| `SolidCards200_2x` | `1920×1080` | 2.0× | 1 | — | **32.142 / 32.792 ms** | — | `64.5` | **0 B (0)** |
| `DenseTextPage_2x` | `1920×1080` | 2.0× | 1 | — | **6.657 / 6.853 ms** | — | `311.5` | **0 B (0)** |
| `CursorDamageWithShadow` (`36 px`) | `1920×1080` | 1.0× | 1 | 117.845 ms | **0.028 / 0.028 ms** | **4,209×** | 36 px untouched halo | **0 B (0)** |
| `BackdropBlurCards` | `1920×1080` | 1.0× | 1 | 188.106 ms | **19.931 / 20.312 ms** | **9.44×** | `11.0 → 104.0` | **0 B (0)** |
| `LayerGaussianDropShadow` | `1920×1080` | 1.0× | 1 | 134.001 ms | **27.246 / 27.464 ms** | **4.92×** | `15.5 → 76.1` | **0 B (0)** |
| `WorldSpacePanel3D` | `1280×720` | 1.0× | 1 | 36.943 ms (`200 B`) | **3.482 / 3.556 ms** | **10.61×** | `24.9 → 264.7` | **0 B (0)** |

### Reproduce the CPU rasterizer benchmark run

```bash
cargo +1.100.0 run --manifest-path benches/fret-bench/Cargo.toml --release --no-default-features --features cpu --bin cpu-bench
```

### Second-wave software rasterization & `cpui`-parity workloads (`cpu-bench`, Plan 111)

[Plan 111](plans/111-fret-cpu-v2-cpui-parity-and-native-present.md) added L2-resident horizontal strip tiling (`~1.98 MiB/thread` linear strip canvas at 6K vs. `~280 MiB` full-frame float; worker packed band output remains sized to the active band to keep single-wakeup 4T throughput), zero-alloc CSR strip command binning, a per-strip SDR linear premultiplied `[u16; 4]` fast path with a 65,536-entry exact `LINEAR16_TO_SRGB8` LUT, no-op IGN dithering elision on exact opaque `from_srgb8` fills (preserving IGN under destination-reading blends), horizontal constant-peak spans for both opaque and translucent outer-shadow `SdfQuad`s, alpha-only single-channel `LayerEffect` drop-shadow Gaussian convolution, root opaque occlusion skipping, safe zero-copy `CpuTarget::from_xrgb32` and `CpuPixelFormat::Bgrx8Srgb`, `CpuUiRenderer::set_auto_threads()`, and `fret_cpu::scroll_pixels` (plus zero-copy macOS `IOSurface` + `CALayer` + `PurgeableVolatile` presentation in `platform/fret-platform-macos` and `fret-host`).

Measured on the same quiet Apple M4 Pro (`--release`, 6 warm-up / 24 sampled frames, `<= 1 LSB` Metal GPU parity verified across `382/382` `pixel_tests` + `gpu_regressions` + `vello_layer`, all 16 workloads asserted `0 B (0)` steady-state caller allocation; scroll rows measure pre-built raster-only scroll blit + exposed 14-px strip repaint):

| Workload | Physical px | Scale | T | Plan 110 p50 | Post-Plan 111 p50 / p95 | Wave-2 Speedup | Throughput (Mpx/s) | Caller Alloc |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `SolidCards200` | `1920×1080` | 1.0× | 1 | 11.282 ms | **4.946 / 5.410 ms** | **2.28×** (`29.1×` vs Pre-110) | `183.8 → 419.2` | **0 B (0)** |
| `SolidCards200_MT4` | `1920×1080` | 1.0× | 4 | 3.158 ms | **1.449 / 1.531 ms** | **2.18×** (`26.4×` vs Pre-110) | `656.6 → 1,430.8` | **0 B (0)** |
| `DenseTextPage` | `1920×1080` | 1.0× | 1 | 6.644 ms | **2.014 / 2.143 ms** | **3.30×** (`26.5×` vs Pre-110) | `312.1 → 1,029.5` | **0 B (0)** |
| `SolidCards200_2x` | `1920×1080` | 2.0× | 1 | 34.279 ms | **6.005 / 6.123 ms** | **5.71×** | `60.5 → 345.3` | **0 B (0)** |
| `DenseTextPage_2x` | `1920×1080` | 2.0× | 1 | 7.019 ms | **1.900 / 2.024 ms** | **3.69×** | `295.4 → 1,091.6` | **0 B (0)** |
| `CursorDamageWithShadow` (`36 px`) | `1920×1080` | 1.0× | 1 | 0.029 ms | **0.035 / 0.044 ms** | — (`3,367×` vs Pre-110) | 36 px untouched halo | **0 B (0)** |
| `BackdropBlurCards` | `1920×1080` | 1.0× | 1 | 20.450 ms | **19.379 / 19.673 ms** | **1.06×** (`9.7×` vs Pre-110) | `101.4 → 107.0` | **0 B (0)** |
| `LayerGaussianDropShadow` | `1920×1080` | 1.0× | 1 | 27.484 ms | **22.009 / 22.206 ms** | **1.25×** (`6.1×` vs Pre-110) | `75.4 → 94.2` | **0 B (0)** |
| `WorldSpacePanel3D` | `1280×720` | 1.0× | 1 | 3.601 ms | **4.138 / 4.233 ms** | — (`8.9×` vs Pre-110) | `222.7` | **0 B (0)** |
| `CpuiHello800x600_2x` | `1600×1200` | 2.0× | 1 | 6.577 ms | **0.693 / 0.764 ms** | **9.49×** | `291.9 → 2,771.6` | **0 B (0)** |
| `CpuiHello800x600_2x_Xrgb32` | `1600×1200` | 2.0× | 1 | — | **0.639 / 0.686 ms** | — | **`3,005.7`** | **0 B (0)** |
| `CpuiList6K_2x` | `5528×3320` | 2.0× | 1 | 73.376 ms | **12.818 / 13.063 ms** | **5.72×** | `250.1 → 1,431.8` | **0 B (0)** |
| `CpuiList6K_2x_MT4` | `5528×3320` | 2.0× | 4 | 20.655 ms | **4.439 / 4.727 ms** | **4.65×** | `888.5 → 4,134.8` | **0 B (0)** |
| `CpuiShadowedCards6K_2x_MT4` | `5528×3320` | 2.0× | 4 | 270.308 ms | **21.919 / 22.187 ms** | **12.33×** | `67.9 → 837.3` | **0 B (0)** |
| `CpuiListScroll6K_2x` (`14 px` strip) | `5528×3320` | 2.0× | 1 | — | **2.406 / 2.709 ms** | — | 77,392 repainted + ~18.28M copied | **0 B (0)** |
| `CpuiShadowedCardsScroll6K_2x` (`14 px` strip) | `5528×3320` | 2.0× | 1 | — | **2.671 / 3.131 ms** | — | 77,392 repainted + ~18.28M copied | **0 B (0)** |

### Heavy blur/shadow acceleration & cross-OS persistent presentation (`cpu-bench`, Plan 112)

[Plan 112](plans/112-fret-cpu-blur-shadow-and-cross-os-present.md) accelerated the remaining `19–22 ms` blur and outer-shadow workloads in `fret-cpu` (`PreparedShadow` precomputation in `QuadStyle`, `CardEdge` outer-shadow fast path skipping card SDF on shadow-only fringes and outer shadow evaluation inside opaque cards, branchless 3-segment `[u32; 4]` `Blur::run` with `u64` fallback for `kernel > 65535`, contiguous 2×2 reduction, symmetric paired Gaussian `convolve`, reusable `expand` X-table scratch, and zero-alpha drop-shadow row/pixel skipping) and added safe, non-reentrant persistent native `Bgrx8Srgb` (`buffer_age = 1`) presenters for Windows (`platform/fret-platform-windows::DibPresenter`) and Linux X11 (`platform/fret-platform-linux::X11ShmPresenter` with MIT-SHM + chunked `PutImage` fallback) wired into `fret-host`.

Measured on the same Apple M4 Pro (`--release`, Rust `1.100.0`, 6 warm-up / 24 sampled frames; all 18 workloads matched FNV64 checksums before/after at `0 B (0)` steady-state caller allocation; Metal parity verified across `292/292` `pixel_tests`, `77/77` `gpu_regressions`, and `16/16` `vello_layer`):

| Workload | Physical px | Scale | T | Plan 111 p50 | Post-Plan 112 p50 / p95 | Change | Caller Alloc |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `CpuiShadowedCards6K_2x_MT4` | `5528×3320` | 2.0× | 4 | 21.897 ms | **12.517 / 12.607 ms** | **-42.8%** (`21.6×` vs Plan 110) | **0 B (0)** |
| `BackdropBlurCards` | `1920×1080` | 1.0× | 1 | 19.384 ms | **17.303 / 17.435 ms** | **-10.7%** (`10.9×` vs Pre-110) | **0 B (0)** |
| `BackdropBlurCards_MT4` | `1920×1080` | 1.0× | 4 | 7.399 ms | **6.483 / 6.612 ms** | **-12.4%** (sub-120 Hz) | **0 B (0)** |
| `LayerGaussianDropShadow` | `1920×1080` | 1.0× | 1 | 22.720 ms | **18.494 / 18.736 ms** | **-18.6%** (`7.2×` vs Pre-110) | **0 B (0)** |
| `LayerGaussianDropShadow_MT4` | `1920×1080` | 1.0× | 4 | 22.641 ms | **18.685 / 19.609 ms** | **-17.5%** | **0 B (0)** |
| `CpuiShadowedCardsScroll6K_2x` | `5528×3320` | 2.0× | 1 | 2.932 ms | **2.716 / 3.245 ms** | **-7.4%** | **0 B (0)** |
