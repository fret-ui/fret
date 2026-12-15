# fret-table

Headless data tables, tree tables, column management, selection, and two-axis virtualization for Fret.

## Overview

- **`Table`**: Adapts Fret rows and column definitions to `gridloom_core::GridEngine` for sorting, filtering, grouping, analytics, column layout, and two-axis windowing. `Table::engine()` exposes the engine and its last prepared view for inspection.
- **`Tables` & `MountedTable`**: Attaches to `data_table` mounts (`DATA_TABLE_TAG`), follows mount deltas, manages pooled row/cell nodes (`TableNodeChange`), and coordinates header resizing, column drag-drop, and marquee selection (`TableMarquee`) for any external skin.

## Usage

Register `DATA_TABLE_TAG` when compiling and mounting a `data_table` surface, forward mount deltas through `Tables::apply_delta`, and bind visual row/header content in response to `TableNodeChange` callbacks.

## License

Dual-licensed under Apache-2.0 or MIT.
