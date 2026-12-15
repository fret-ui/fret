# fret-table

Headless data tables, tree tables, column management, selection, and two-axis virtualization for Fret.

## Overview

- **`Table`**: Adapts Fret rows and column definitions to `gridloom_core::GridEngine` for sorting, filtering, grouping, analytics, column layout, and two-axis windowing. `Table::engine()` exposes the engine and its last prepared view for inspection.
- **`Tables` & `MountedTable`**: Attaches to `data_table` mounts (`DATA_TABLE_TAG`), follows mount deltas, manages pooled row/cell nodes (`TableNodeChange`), and coordinates header resizing, column drag-drop, and marquee selection (`TableMarquee`) for any external skin.

## Usage

Register `DATA_TABLE_TAG` when compiling and mounting a `data_table` surface, forward mount deltas through `Tables::apply_delta`, and bind visual row/header content in response to `TableNodeChange` callbacks.

## Examples

Run the standalone headless table showcase ([table_showcase.rs](examples/table_showcase.rs)) to see TreeGrid sorting and filtering (`PreserveExpansion`), root grouping, column facets, collapsed group and footer aggregates, multi-level headers, pinned columns, sticky group headers, variable row heights, direct `Table::engine()` inspection, and bounded TSV/CSV export:

```sh
cargo run --manifest-path kits/Cargo.toml -p fret-table --example table_showcase
```

For a full interactive GPU workbench showcasing multi-level headers, pinned columns, TreeGrid disclosure, sticky group headers, live facet chips, variable row heights, 10,000-row virtualization, and TSV/CSV clipboard export, run the [DataTable workbench](../../crates/fret-host/examples/table_showcase.rs) (`cargo run --release -p fret-host --example table_showcase`). For a lighter skin combining `Tables` and `GridMounts`, see the [component gallery](../../crates/fret-host/examples/gallery.rs).

## License

Dual-licensed under Apache-2.0 or MIT.
