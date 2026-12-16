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
| 10,000 | flat | 53.2 | 1.7 / 0.4 / 57.2 / 26.1 | 70.5 | 9.33 / 0.53 / - | 7.35 / 7.89 | 7.60 / 8.15 |
| 10,000 | tree | 50.0 | 1.8 / 0.4 / 57.9 / 25.0 | 70.2 | 14.73 / 4.90 / 5.54 | 11.70 / 17.07 | 11.99 / 17.35 |
| 100,000 | flat | 51.6 | 1.5 / 0.4 / 57.1 / 25.2 | 65.0 | 236.33 / 14.07 / - | 71.87 / 77.06 | 72.12 / 77.32 |
| 100,000 | tree | 47.8 | 1.7 / 0.4 / 56.5 / 24.9 | 63.7 | 341.82 / 79.25 / 67.09 | 109.94 / 155.11 | 110.22 / 155.39 |
| 1,000,000 | flat | 92.5 | 2.7 / 0.5 / 97.2 / 45.7 | 115.5 | 5518.55 / 324.25 / - | 756.13 / 806.09 | 756.39 / 806.35 |
| 1,000,000 | tree | 51.3 | 4.0 / 0.7 / 136.6 / 56.6 | 156.6 | 5677.86 / 825.96 / 807.87 | 1093.21 / 1500.84 | 1093.50 / 1501.13 |

Across all six cases, pixel scrolling allocated zero bytes in projection, reusable assembly and binding. Layout averaged 86 allocations (8,512 bytes) per pixel step. Whole-row binding averaged 3 allocations (156 bytes) for flat rows and 3.056 (178.084 bytes) for grouped trees.

## License

Dual-licensed under Apache-2.0 or MIT.
