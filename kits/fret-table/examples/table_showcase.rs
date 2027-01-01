#![forbid(unsafe_code)]
//! Standalone headless showcase for `fret-table` (backed by `gridloom-core`).
//!
//! Run from the repository root:
//! ```sh
//! cargo run --manifest-path kits/Cargo.toml -p fret-table --example table_showcase
//! ```

use std::collections::BTreeMap;

use fret_core::UiValue;
use fret_table::{
    Aggregation, ColumnDef, ColumnGroup, ColumnGroupChild, ColumnPin, Filter, HeaderKind, Row,
    ScrollAnchor, SelectionMode, SortColumn, SortDirection, Table, TableRowKey, WindowRequest,
    gridloom_core::{BoundedStringSink, CellRange, PinDemotionPolicy, TsvDialect},
};

fn make_row(
    key: &str,
    parent: Option<&str>,
    asset: &str,
    category: &str,
    size_kb: i64,
    triangles: i64,
    status: &str,
) -> Row {
    let mut row = Row::new(key);
    row.set_parent(parent.map(Into::into));
    row.set_cell("asset".into(), UiValue::Str(asset.into()));
    row.set_cell("category".into(), UiValue::Str(category.into()));
    row.set_cell("size_kb".into(), UiValue::I64(size_kb));
    row.set_cell("triangles".into(), UiValue::I64(triangles));
    row.set_cell("status".into(), UiValue::Str(status.into()));
    row
}

fn build_asset_table() -> Table {
    let mut asset = ColumnDef::new("asset", 140.0);
    asset.set_pin(ColumnPin::Left);
    let category = ColumnDef::new("category", 96.0);
    let size_kb = ColumnDef::new("size_kb", 88.0);
    let triangles = ColumnDef::new("triangles", 96.0);
    let mut status = ColumnDef::new("status", 96.0);
    status.set_pin(ColumnPin::Right);

    let mut table = Table::new(vec![asset, category, size_kb, triangles, status])
        .expect("valid column definitions");
    table
        .set_column_groups(vec![ColumnGroup::new(
            "metrics".into(),
            "Geometry & Memory".into(),
            vec![
                ColumnGroupChild::Leaf("size_kb".into()),
                ColumnGroupChild::Leaf("triangles".into()),
            ],
        )])
        .expect("valid header group hierarchy");

    table
        .set_rows(vec![
            make_row(
                "env_pack",
                None,
                "Environment Pack",
                "Environment",
                480,
                12_000,
                "Ready",
            ),
            make_row(
                "env_cliff",
                Some("env_pack"),
                "Cliff Mesh, LOD0",
                "Environment",
                120,
                4_200,
                "Ready",
            ),
            make_row(
                "env_foliage",
                Some("env_pack"),
                "Foliage Atlas",
                "Environment",
                90,
                1_800,
                "Review",
            ),
            make_row(
                "hero_rig",
                None,
                "Hero Rig",
                "Character",
                640,
                28_500,
                "Review",
            ),
            make_row(
                "hero_armor",
                Some("hero_rig"),
                "Hero Armor",
                "Character",
                210,
                9_400,
                "Ready",
            ),
            make_row(
                "hero_cape",
                Some("hero_rig"),
                "Hero Cape",
                "Character",
                65,
                2_100,
                "Draft",
            ),
            make_row("fx_pack", None, "VFX Bundle", "VFX", 150, 600, "Ready"),
            make_row(
                "fx_sparks",
                Some("fx_pack"),
                "Spark Sheet",
                "VFX",
                45,
                200,
                "Ready",
            ),
        ])
        .expect("valid hierarchical dataset");
    table
}

fn format_row_key(key: &TableRowKey) -> String {
    match key {
        TableRowKey::Data(row) => row.to_string(),
        TableRowKey::Group { column, value } => format!("Group({column}={value:?})"),
    }
}

fn main() {
    let mut table = build_asset_table();

    // 1. TreeGrid filtering + sorting + PreserveExpansion policy
    println!("=== 1. TreeGrid + Sort + Filter (PreserveExpansion) ===");
    table.set_sort(vec![SortColumn::new(
        "size_kb".into(),
        SortDirection::Descending,
    )]);
    table.set_filters(vec![Filter::Equals {
        column: "status".into(),
        value: UiValue::Str("Ready".into()),
    }]);

    // `hero_rig` is "Review" itself, yet stays visible as an ancestor because `hero_armor` is "Ready".
    // Under `PreserveExpansion`, collapsed ancestors stay closed until explicitly expanded.
    let collapsed_rows: Vec<_> = table.row_order().to_vec();
    for row in &collapsed_rows {
        println!(
            "  depth={} key={} has_children={} expanded={}",
            row.depth(),
            format_row_key(row.key()),
            row.has_children(),
            row.expanded()
        );
    }
    assert_eq!(collapsed_rows.len(), 3);
    assert_eq!(
        *collapsed_rows[0].key(),
        TableRowKey::Data("hero_rig".into())
    );
    assert!(collapsed_rows[0].has_children() && !collapsed_rows[0].expanded());

    assert!(table.set_expanded(TableRowKey::Data("hero_rig".into()), true));
    let expanded_rows: Vec<_> = table.row_order().to_vec();
    println!("  After expanding hero_rig ({} rows):", expanded_rows.len());
    for row in &expanded_rows {
        println!(
            "    {}depth={} key={}",
            "  ".repeat(row.depth()),
            row.depth(),
            format_row_key(row.key())
        );
    }
    assert_eq!(expanded_rows.len(), 4);
    assert_eq!(
        *expanded_rows[1].key(),
        TableRowKey::Data("hero_armor".into())
    );
    assert_eq!(expanded_rows[1].depth(), 1);

    // 2. Root grouping + column facets + collapsed group & footer aggregates
    println!("\n=== 2. Grouping + Column Facets + Aggregates ===");
    table.set_filters(Vec::new());
    table.set_expanded(TableRowKey::Data("env_pack".into()), true);
    table.set_expanded(TableRowKey::Data("fx_pack".into()), true);
    table.set_group_by(Some("category".into()));

    let status_facets = table.column_facets("status").expect("status column exists");
    let size_facets = table
        .column_facets("size_kb")
        .expect("size_kb column exists");
    println!(
        "  status facets (source order): {:?}",
        status_facets.unique_counts()
    );
    println!("  size_kb min/max: {:?}", size_facets.min_max());
    assert_eq!(
        status_facets.unique_counts(),
        vec![
            (UiValue::Str("Ready".into()), 5),
            (UiValue::Str("Review".into()), 2),
            (UiValue::Str("Draft".into()), 1),
        ]
    );
    assert_eq!(
        size_facets.min_max(),
        Some(&[UiValue::I64(45), UiValue::I64(640)])
    );

    let char_group = table
        .row_order()
        .iter()
        .find(|row| matches!(*row.key(), TableRowKey::Group { .. }))
        .expect("at least one group row")
        .key()
        .clone();

    let agg_specs = BTreeMap::from([
        ("size_kb".into(), Aggregation::Sum),
        ("triangles".into(), Aggregation::Max),
        ("asset".into(), Aggregation::Count),
    ]);
    let group_open = table
        .group_aggregates(&char_group, &agg_specs)
        .expect("group aggregates available");
    // Collapse the group and verify aggregates still include collapsed descendants.
    assert!(table.set_expanded(char_group.clone(), false));
    let group_collapsed = table
        .group_aggregates(&char_group, &agg_specs)
        .expect("collapsed group aggregates available");
    assert_eq!(group_open, group_collapsed);
    assert_eq!(group_collapsed["size_kb"], UiValue::F64(915.0));
    assert_eq!(group_collapsed["triangles"], UiValue::I64(28_500));
    assert_eq!(group_collapsed["asset"], UiValue::U64(3));
    println!(
        "  {} aggregates (preserved when collapsed): {:?}",
        format_row_key(&char_group),
        group_collapsed
    );
    // Re-open the first group for the windowed layout showcase.
    assert!(table.set_expanded(char_group, true));

    let footer_specs = BTreeMap::from([
        ("size_kb".into(), Aggregation::Sum),
        ("triangles".into(), Aggregation::Sum),
        ("asset".into(), Aggregation::Count),
    ]);
    let footer = table.footer_aggregates(&footer_specs);
    println!("  footer aggregates: {:?}", footer);
    assert_eq!(footer["size_kb"], UiValue::F64(1800.0));
    assert_eq!(footer["triangles"], UiValue::F64(58_800.0));
    assert_eq!(footer["asset"], UiValue::U64(8));

    // 3. Variable row height + two-axis windowing + pinned columns + sticky group header
    println!("\n=== 3. Two-Axis Windowing + Multi-Level Headers + Sticky Groups ===");
    assert!(table.set_row_height(28.0));
    assert!(table.resize_row("hero_rig", Some(52.0)));

    let window = table.window(
        WindowRequest::new([320.0, 96.0])
            .with_scroll([32.0, 44.0])
            .with_overscan([0, 0])
            .with_row_anchor(ScrollAnchor::Start)
            .with_sticky_groups(true)
            .with_pinned_rows(&["fx_pack".into()]),
    );
    println!(
        "  total projected rows={}, columns={}, content_size={:?}, scroll={:?}",
        window.row_count(),
        window.column_count(),
        window.content_size,
        window.scroll
    );
    println!(
        "  column clips: left={:?}, center={:?}, right={:?}",
        window.column_clip(ColumnPin::Left),
        window.column_clip(ColumnPin::None),
        window.column_clip(ColumnPin::Right),
    );
    for header_row in &window.header_groups {
        println!("  header row depth={}:", header_row.depth());
        for cell in header_row.cells() {
            if !matches!(*cell.kind(), HeaderKind::Placeholder(_)) {
                println!(
                    "    kind={:?} pin={:?} col={} span={}x{} x={:.1} w={:.1}",
                    *cell.kind(),
                    cell.pin(),
                    cell.first_column(),
                    cell.col_span(),
                    cell.row_span(),
                    cell.x(),
                    cell.width()
                );
            }
        }
    }
    for row in &window.rows {
        println!(
            "  row[{}] key={} y={:.1} h={:.1} sticky={} visible={}",
            row.index(),
            format_row_key(row.row().key()),
            row.y(),
            row.height(),
            row.sticky(),
            row.visible()
        );
    }

    assert_eq!(window.header_groups.len(), 2);
    assert!(window.rows.iter().any(|row| row.sticky() && row.y() == 0.0));
    assert!(window.rows.iter().any(
        |row| *row.row().key() == TableRowKey::Data("hero_rig".into()) && row.height() == 52.0
    ));
    assert!(
        window
            .rows
            .iter()
            .any(|row| *row.row().key() == TableRowKey::Data("fx_pack".into()) && !row.visible()),
        "offscreen pinned row should remain resident in the window"
    );
    assert_eq!(window.column_clip(ColumnPin::Left), 0.0..140.0);
    assert_eq!(window.column_clip(ColumnPin::Right), 224.0..320.0);

    // 4. Selection + direct GridEngine inspection + bounded TSV/CSV clipboard export
    println!("\n=== 4. Selection + Engine Inspection + TSV/CSV Export ===");
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    assert!(table.select_row("hero_rig", false, false));
    assert!(table.select_row("hero_armor", true, false));
    assert!(table.select_cell("env_pack", "asset", false, false));
    assert!(table.select_cell("env_cliff", "size_kb", true, false));
    println!("  selected rows: {}", table.row_selection().len());
    println!("  selected cells: {}", table.selected_cells().count());
    assert_eq!(table.row_selection().len(), 2);
    assert!(table.cell_selected("env_cliff", "asset"));
    assert!(table.cell_selected("env_cliff", "size_kb"));

    let engine = table.engine();
    let prepared = engine.prepared().expect("view prepared by window()");
    println!(
        "  gridloom-core engine: pin_demotion={:?}, view_epoch={}, projected_rows={}",
        engine.pin_demotion_policy(),
        prepared.view_epoch(),
        prepared.row_count(),
    );
    assert_eq!(engine.pin_demotion_policy(), PinDemotionPolicy::Never);
    assert_eq!(prepared.row_count() as usize, window.row_count());

    // Switch back to flat sorted order so exported rows are crisp data rows (including comma quoting).
    table.set_group_by(None);
    let export_range = CellRange::from_corners(0, 0, 4, 2);
    let mut tsv = BoundedStringSink::new(1024);
    table
        .export_tsv(export_range, TsvDialect::Plain, &mut tsv)
        .expect("bounded TSV export succeeds");
    let mut csv = BoundedStringSink::new(1024);
    table
        .export_csv(export_range, false, &mut csv)
        .expect("bounded CSV export succeeds");
    println!("  TSV export (rows 0..=4, cols 0..=2):\n{}", tsv.as_str());
    println!("  CSV export (RFC 4180 quoting):\n{}", csv.as_str());
    assert!(csv.as_str().contains("\"Cliff Mesh, LOD0\""));
}
