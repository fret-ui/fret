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
Idle, within-row pixel steps and whole-row recycling have separate samples from sorting, filtering and group toggles.
Use an even `--rebuilds` count to end each toggle series in its initial state. Small samples make P95 and P99 coincide.
Resident bytes estimate the current thread's live table, source and projection heap at the end of each workload. Peak bytes track the high-water mark since construction, excluding window outputs, UI nodes and benchmark storage.

## License

Dual-licensed under Apache-2.0 or MIT.
