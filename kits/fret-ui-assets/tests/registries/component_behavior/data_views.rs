use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, PseudoState, UiValue, semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_grid::{GridItem, GridMounts, GridSection};
use fret_table::{ColumnDef, Row, TableRowKey, Tables, WindowRequest};
use fret_test::{Finder, FretTester};

use super::{key, mount, records};
use crate::{
    craft_harness::{keyed, only, record},
    package_fixtures::part,
    palette::registry_palette,
    visual_qa::quad,
};

#[test]
fn datagrid_tiles_keep_selected_fill_and_border_on_hover() {
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/components/data_grid.fret"
"#,
        r#"
DataGrid() {
    fill tile {
        frame &tile(key: "tile", w: 92px, h: 54px, skin: GridTileSkin) as part tile
    }
}
"#,
        DataStore::new(),
    );
    tester.pump(Duration::ZERO).unwrap();
    let tile = keyed(&tester, "tile");
    tester
        .tree
        .set_pseudo_state(tile, PseudoState::SELECTED, true);
    tester.pump(Duration::from_millis(120)).unwrap();
    let palette = registry_palette("app", "light");
    let assert_selected_paint = |tester: &FretTester| {
        let (fill, _, paint) = quad(tester, tester.tree.visual_bounds(tile).unwrap());
        assert_eq!(fill, palette("$accent.selection_subtle"));
        assert_eq!(paint.unwrap().border_color, palette("$accent.selection"));
    };
    assert_selected_paint(&tester);

    tester.hover(&Finder::Key("tile"), true).unwrap();
    tester.pump(Duration::from_millis(120)).unwrap();
    let state = tester.tree.pseudo_state(tile);
    assert!(state.contains(PseudoState::SELECTED | PseudoState::HOVERED));
    assert_selected_paint(&tester);
}

#[test]
fn datagrid_viewport_is_a_tab_stop_and_routes_arrow_navigation() {
    let mut tester = mount(
        "app",
        "light",
        r#"@fret(1)

import "@fret_ui/app/components/data_grid.fret"
"#,
        r#"
button &before(key: "before", w: 70px, h: 28px, a11y_label: "Before")
DataGrid()
button &after(key: "after", w: 70px, h: 28px, a11y_label: "After")
"#,
        DataStore::new(),
    );
    let mut grids = GridMounts::default();
    tester
        .pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
            assert!(
                grids
                    .apply_delta(tree, store, Some(mount), delta, |_, _| {})
                    .is_empty()
            );
        })
        .unwrap();
    let viewport = keyed(&tester, "data_grid_viewport");
    let grid = grids.get_mut(viewport).unwrap();
    grid.set_sections(vec![GridSection {
        category: None,
        items: vec![GridItem {
            key: "atlas".into(),
            value: "Atlas".into(),
        }],
    }])
    .unwrap();
    let bounds = tester.tree.bounds(viewport).unwrap();
    grid.set_viewport([f64::from(bounds.width), f64::from(bounds.height)])
        .unwrap();
    grid.sync_nodes(&mut tester.tree, viewport, &[], |_, _| {})
        .unwrap();
    tester.pump(Duration::ZERO).unwrap();

    key(&mut tester, KeyCode::Tab);
    assert_eq!(tester.tree.focused(), Some(keyed(&tester, "before")));
    key(&mut tester, KeyCode::Tab);
    assert_eq!(tester.tree.focused(), Some(viewport));
    let response = tester.dispatch_with(
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Default::default()),
            repeat: false,
        },
        |tree, event, response| assert!(grid.handle_selection_input(tree, event, response)),
    );
    assert!(response.consumed);
    assert_eq!(
        grid.selection_cursor().and_then(fret_grid::RowKey::as_str),
        Some("atlas")
    );
    key(&mut tester, KeyCode::Tab);
    assert_eq!(tester.tree.focused(), Some(keyed(&tester, "after")));
}

#[test]
fn datatable_keeps_its_fixed_header_in_the_same_semantic_table_as_its_rows() {
    let mut store = DataStore::new();
    let columns = store.path("host.columns");
    let rows = store.path("host.rows");
    assert!(store.set(columns, records(&[(1, "File"), (2, "Status")])));
    assert!(
        store.set(
            rows,
            UiValue::List(
                [record([
                    ("id", 1u64.into()),
                    ("cells", records(&[(1, "atlas.png"), (2, "Ready")])),
                ])]
                .into()
            )
        )
    );
    let mut tester = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/components/data_table.fret"
        extern readonly columns: List<DataTableColumn> = "host.columns"
        extern readonly rows: List<DataTableRow> = "host.rows""#,
        r#"DataTable(label: "Exports", columns: columns, rows: rows, viewport_height: 48)"#,
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let table = Finder::Role(SemanticsRole::Table);
    let table_node = only(&tester, &table);
    let header = keyed(&tester, "data_table_columns");
    let viewport = keyed(&tester, "data_table_viewport");
    let row = part(&tester, "row");
    assert_eq!(
        tester
            .tree
            .semantic_node(table_node)
            .unwrap()
            .label
            .as_deref(),
        Some("Exports")
    );
    assert_eq!(
        Finder::Role(SemanticsRole::Row)
            .within(table)
            .find(&tester.snapshot()),
        [header, row]
    );
    let columns = Finder::Role(SemanticsRole::ColumnHeader)
        .within(Finder::Id(header))
        .find(&tester.snapshot());
    let cells = Finder::Role(SemanticsRole::Cell)
        .within(Finder::Id(row))
        .find(&tester.snapshot());
    assert_eq!(columns.len(), 2);
    assert_eq!(cells.len(), 2);
    let header = tester.tree.bounds(header).unwrap();
    let viewport = tester.tree.bounds(viewport).unwrap();
    assert_eq!(viewport.height, 48.0);
    assert!(header.y + header.height <= viewport.y);
}

#[test]
fn datatable_publishes_the_virtual_row_count_on_the_table_with_the_fixed_header() {
    let mut store = DataStore::new();
    let columns = store.path("host.columns");
    assert!(store.set(columns, records(&[(1, "File")])));
    let mut tester = mount(
        "app",
        "light",
        r#"import "@fret_ui/app/components/data_table.fret"
        extern readonly columns: List<DataTableColumn> = "host.columns""#,
        r#"DataTable(label: "Exports", columns: columns, viewport_height: 30)"#,
        store,
    );
    let mut tables = Tables::default();
    tester
        .pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
            tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
        })
        .unwrap();
    let viewport = keyed(&tester, "data_table_viewport");
    let bounds = tester.tree.bounds(viewport).unwrap();
    let runtime = tables.get_mut(viewport).unwrap();
    runtime
        .table
        .set_rows(["atlas", "forest", "river"].map(Row::new).into())
        .unwrap();
    runtime
        .table
        .set_columns(vec![ColumnDef::new(
            fret_base::RowKey::Uint(1).focus_key(),
            bounds.width,
        )])
        .unwrap();
    let window = runtime.table.window(WindowRequest {
        viewport: [f64::from(bounds.width), f64::from(bounds.height)],
        ..Default::default()
    });
    runtime
        .reconcile_nodes(&mut tester.tree, &window, |_, _| {})
        .unwrap();
    tester.pump(Duration::ZERO).unwrap();

    let header = keyed(&tester, "data_table_columns");
    let row = runtime
        .row_node(&TableRowKey::Data("atlas".into()))
        .unwrap();
    let table = Finder::Role(SemanticsRole::Table);
    let node = only(&tester, &table);
    assert_eq!(
        tester.tree.semantic_node(node).unwrap().size_of_set,
        Some(4)
    );
    assert_eq!(
        Finder::Role(SemanticsRole::Row)
            .within(table)
            .find(&tester.snapshot()),
        [header, row]
    );
}
