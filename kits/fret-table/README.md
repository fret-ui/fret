# fret-table

Headless data tables, tree tables, column management, selection, and two-axis virtualization for Fret.

## Overview

- **`Table`**: Adapts Fret rows and column definitions to `gridloom_core::GridEngine` for sorting, filtering, grouping, analytics, column layout, and two-axis windowing. `Table::engine()` exposes the engine and its last prepared view for inspection.
- **`Tables` & `MountedTable`**: Attaches to `data_table` mounts (`DATA_TABLE_TAG`), follows mount deltas, manages pooled row/cell nodes (`TableNodeChange`), and coordinates header resizing, column drag-drop, and marquee selection (`TableMarquee`) for any external skin.

## Usage

Register `DATA_TABLE_TAG` when compiling and mounting a `data_table` surface, forward mount deltas through `Tables::apply_delta`, and bind visual row/header content in response to `TableNodeChange` callbacks.

Keep a `TableWindowBuffers::default()` per viewport for synchronous rendering.
`Table::window_into(request, &mut buffers)` returns a `&TableWindow` that borrows only the buffers.
You can still read `table.row(key)` while binding the visible cells. Use `window_at_into` for an explicit jump.
`MountedTable::sync_window_into` plans and reconciles the pooled nodes together, including measurement and focus reveals.
The first frame and increases in resident capacity can grow the buffers. Retained rows reuse their records.
Use `window` or `window_at` for an owned snapshot that must outlive the next update.

For separate projection and assembly, pass a reusable `gridloom_core::FrameBuffers` to `Table::project_window`.
`TableProjection::rows()` borrows the projected records directly and includes sticky, pinned and overscanned bands.

## Examples

Run the standalone headless table showcase ([table_showcase.rs](examples/table_showcase.rs)) to see TreeGrid sorting and filtering (`PreserveExpansion`), root grouping, column facets, collapsed group and footer aggregates, multi-level headers, pinned columns, sticky group headers, variable row heights, direct `Table::engine()` inspection, and bounded TSV/CSV export:

```sh
cargo run --manifest-path kits/Cargo.toml -p fret-table --example table_showcase
```

For a full interactive GPU workbench showcasing multi-level headers, pinned columns, TreeGrid disclosure, sticky group headers, live facet chips, variable row heights, 10,000-row virtualization, and TSV/CSV clipboard export, run the [DataTable workbench](../../crates/fret-host/examples/table_showcase.rs) (`cargo run --release -p fret-host --example table_showcase`). For a lighter skin combining `Tables` and `GridMounts`, see the [component gallery](../../crates/fret-host/examples/gallery.rs).

## Benchmark

Run the [four-stage benchmark](examples/table_bench.rs) in release mode. The default smoke run uses 10,000 rows, 100 steady frames and six structural changes per operation.

```sh
cargo run --release --manifest-path kits/Cargo.toml -p fret-table --example table_bench -- --rows 10000,100000,1000000 --frames 1000 --rebuilds 6
```

Each CSV row reports nearest-rank percentiles in microseconds and mean allocation counts and bytes per frame.
Projection includes query changes, preparation and Gridloom projection. Owned and reusable assembly share that frame and are checked for equality outside the timers. Binding reconciles the reusable window. Layout runs on the mounted tree.
Idle, one-pixel scrolling and whole-row recycling have separate samples from sorting, filtering and group toggles. The pixel offset follows a triangle wave from 0 to 22 and back, moving exactly one pixel per frame.
Use an even `--rebuilds` count to end each toggle series in its initial state. Small samples make P95 and P99 coincide.

The CSV repeats two current-thread heap estimates across the stages of each workload. Projection includes source rows, the table and Gridloom buffers. The full pipeline also includes the mounted UI, both window assembly paths, binding and layout. The owned comparison window contributes to peak usage and is released each frame. Both estimates exclude sample storage. Resident bytes reflect the end of the workload. Each peak starts from the live heap after that workload's warmup, so retained capacity carries forward while earlier peaks do not.

### Measured release run

The command above ran on Windows x86-64 with 1,000 steady frames and six rebuilds per operation. Times are per-stage P95 values. The pixel column lists projection, reusable assembly, binding and layout in order. The rebuild column lists projection for sort, filter and group toggles. Each heap column gives resident and peak MiB during sorting.

| Rows | Shape | Idle bind (µs) | Pixel stages (µs) | Row bind (µs) | Rebuilds (ms) | Projection (MiB) | Pipeline (MiB) |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | flat | 47.5 | 0.9 / 0.3 / 53.1 / 0.2 | 58.5 | 7.75 / 0.51 / - | 7.35 / 7.89 | 7.59 / 8.14 |
| 10,000 | tree | 53.4 | 1.0 / 0.3 / 49.0 / 0.2 | 59.0 | 11.82 / 4.35 / 5.00 | 11.71 / 17.07 | 11.98 / 17.34 |
| 100,000 | flat | 47.8 | 1.0 / 0.3 / 48.6 / 0.3 | 57.7 | 193.35 / 10.55 / - | 71.87 / 77.06 | 72.11 / 77.31 |
| 100,000 | tree | 48.8 | 1.1 / 0.3 / 51.6 / 0.3 | 64.9 | 248.29 / 61.44 / 59.44 | 109.93 / 155.11 | 110.21 / 155.38 |
| 1,000,000 | flat | 49.9 | 1.0 / 0.3 / 49.9 / 0.3 | 62.9 | 3761.15 / 240.41 / - | 756.13 / 806.09 | 756.38 / 806.34 |
| 1,000,000 | tree | 50.3 | 1.4 / 0.3 / 52.4 / 0.4 | 63.8 | 5215.37 / 939.14 / 771.32 | 1093.21 / 1500.85 | 1093.49 / 1501.12 |

Across all six cases, each 1 px step used **0 allocations, 0 bytes and 0 additional layout solves** in the layout stage. The previous layout baseline was 86 allocations and 8,512 bytes per step. Projection, reusable assembly and binding also allocated zero bytes. The benchmark checks both allocation totals and the solver counter on each sampled pixel frame.

The mount publishes the position of each absolute slot relative to its solved origin. Resident rows and cells keep their layout constraints while scrolling. Each reconciliation batches virtual offsets so each affected surface publishes geometry and refreshes sticky positions once. Resize observers see the final positions of rows and their descendants when the batch ends. Changes to row height, column width, viewport size or mounted children still enter layout. Whole-row recycling is measured separately. Binding averaged 3.001 allocations (158.192 bytes) per flat frame and 3.057–3.058 allocations (180.276–188.612 bytes) per grouped tree frame.

## License

Dual-licensed under Apache-2.0 or MIT.
