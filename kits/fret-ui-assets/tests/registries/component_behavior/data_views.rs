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

import "@fret_ui/app"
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
    let (selected_fill, _, _) = quad(&tester, tester.tree.visual_bounds(tile).unwrap());
    assert_ne!(selected_fill, palette("$surface.hover"));
    let assert_selected_paint = |tester: &FretTester| {
        let (fill, _, paint) = quad(tester, tester.tree.visual_bounds(tile).unwrap());
        assert_eq!(fill, selected_fill);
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

import "@fret_ui/app"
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
    tester.pump(Duration::ZERO).unwrap();
    assert!(super::ring_width(&tester, viewport) >= 2.);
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
    tester.pump(Duration::ZERO).unwrap();
    assert!(super::ring_width(&tester, viewport) >= 2.);
    key(&mut tester, KeyCode::Tab);
    assert_eq!(tester.tree.focused(), Some(keyed(&tester, "after")));
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(super::ring_width(&tester, viewport), 0.);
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
        r#"import "@fret_ui/app"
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
        r#"import "@fret_ui/app"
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

#[test]
fn hosted_table_rows_match_text_scale_and_reveal_the_last_row() {
    for (registry, theme, viewport_key, body, expected) in [
        (
            "app",
            "light",
            "data_table_viewport",
            "DataTable(viewport_height: 120)",
            // The 30dp DataTable default exceeds the regular 28dp row minimum.
            [30.0, 47.2],
        ),
        (
            "studio",
            "dark",
            "studio_data_table_viewport",
            "DataTable(viewport_height: 120dp)",
            [28.4, 50.8],
        ),
    ] {
        for (font_scale, expected) in [1.0, 2.0].into_iter().zip(expected) {
            let mut tester = mount(
                registry,
                theme,
                &format!(r#"import {{ DataTable }} from "@fret_ui/{registry}""#),
                body,
                DataStore::new(),
            );
            let viewport = fret_core::layout::ViewportMetrics::new([360.0, 420.0]);
            let env =
                fret_data::SurfaceEnvironment::new(viewport, 1.0, 1.0).with_font_scale(font_scale);
            let root = tester.root();
            tester
                .store
                .set_surface_environment(&tester.tree, root, env);
            let mut tables = Tables::default();
            tester
                .pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
                    tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
                })
                .unwrap();
            let host = keyed(&tester, viewport_key);
            let bounds = tester.tree.visual_bounds(host).unwrap();
            let mounted = tables.get_mut(host).unwrap();
            assert!(
                (mounted.table.row_height() - expected).abs() < 0.01,
                "{registry} at {font_scale}: {}",
                mounted.table.row_height()
            );
            mounted
                .table
                .set_columns(vec![ColumnDef::new("Name", bounds.width)])
                .unwrap();
            let key = |index: usize| format!("Row {index:02}");
            mounted
                .table
                .set_rows((0..40).map(|index| Row::new(key(index).as_str())).collect())
                .unwrap();
            let request = WindowRequest {
                viewport: [f64::from(bounds.width), f64::from(bounds.height)],
                ..Default::default()
            };
            let window = mounted.table.window(request);
            mounted
                .reconcile_nodes(&mut tester.tree, &window, |_, _| {})
                .unwrap();
            tester.pump(Duration::ZERO).unwrap();
            let row = |table: &fret_table::MountedTable, index| {
                table.row_node(&TableRowKey::Data(key(index).as_str().into()))
            };
            assert!(row(mounted, 39).is_none());
            let first = row(mounted, 0).unwrap();
            let first_bounds = tester.tree.visual_bounds(first).unwrap();
            let second_bounds = tester.tree.visual_bounds(row(mounted, 1).unwrap()).unwrap();
            assert!(
                (first_bounds.height - expected).abs() < 0.01,
                "{registry}: {first_bounds:?}"
            );
            assert!((second_bounds.y - first_bounds.y - expected).abs() < 0.01);
            assert!(tester.tree.set_focus_in(root, first));
            let navigate = InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::End, Default::default()),
                repeat: false,
            };
            assert!(mounted.handle_row_key(&mut tester.tree, &window, &navigate));
            let scroll = mounted.take_scroll_request_in(&tester.tree).unwrap();
            assert!(scroll > f64::from(bounds.height));
            let tail = mounted.table.window(WindowRequest {
                scroll: [0.0, scroll],
                ..request
            });
            mounted
                .reconcile_nodes(&mut tester.tree, &tail, |_, _| {})
                .unwrap();
            tester.pump(Duration::ZERO).unwrap();
            mounted.settle_focus(&mut tester.tree);
            let last = row(mounted, 39).unwrap();
            assert_eq!(tester.tree.focused(), Some(last));
            let last_bounds = tester.tree.visual_bounds(last).unwrap();
            assert!((last_bounds.height - expected).abs() < 0.01);
            assert!(
                bounds.intersection(last_bounds).unwrap().height >= expected - 0.01,
                "{registry}: {last_bounds:?} inside {bounds:?}"
            );
        }
    }
}

#[test]
fn datatable_empty_rows_uses_empty_slot_and_declarative_select_and_sort() {
    use fret_core::UiAction;

    let mut empty_ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app""#,
        r#"DataTable(rows: [], columns: [{ id: 1u64, label: "Name" }]) {
            fill empty {
                text("Custom empty state", key: "custom_empty")
            }
        }"#,
        DataStore::new(),
    );
    empty_ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        empty_ui
            .tree
            .text_content(keyed(&empty_ui, "custom_empty"))
            .map(|text| text.as_str()),
        Some("Custom empty state")
    );
    let viewport = keyed(&empty_ui, "data_table_viewport");
    assert_eq!(empty_ui.tree.scroll_axes(viewport), [true, true]);

    let mut default_empty = mount(
        "app",
        "light",
        r#"import "@fret_ui/app""#,
        r#"DataTable(rows: [], empty_label: "Nothing queued")"#,
        DataStore::new(),
    );
    default_empty.pump(Duration::ZERO).unwrap();
    let empty_part = part(&default_empty, "empty");
    assert_eq!(
        default_empty
            .tree
            .text_content(empty_part)
            .map(|text| text.as_str()),
        Some("Nothing queued")
    );

    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app"
        action sorted(RowKey)
        action selected(RowKey)"#,
        r#"DataTable(
            columns: [
                { id: 1u64, label: "Name" },
                { id: 2u64, label: "Size" },
            ],
            rows: [
                { id: 10u64, cells: [{ id: 1u64, label: "atlas.png" }, { id: 2u64, label: "4 KB" }] },
            ],
            sortable: true,
            sort_column: 1u64,
            sort_direction: .Ascending,
        ) {
            on sort(col) => emit sorted(col)
            on select(row) => emit selected(row)
        }"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let header_col = only(
        &ui,
        Finder::Label("Name").and(Finder::Role(SemanticsRole::ColumnHeader)),
    );
    let row = part(&ui, "row");
    ui.click(&Finder::Id(header_col), true).unwrap();
    let actions = ui.take_output().actions;
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, payload: Some(UiValue::U64(1)), .. }
                if ui.store.action_interner().resolve(*action) == Some("sorted")
        )),
        "clicking sortable column header must emit sort(1): {actions:?}"
    );
    ui.click(&Finder::Id(row), true).unwrap();
    let row_actions = ui.take_output().actions;
    assert!(
        row_actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, payload: Some(UiValue::U64(10)), .. }
                if ui.store.action_interner().resolve(*action) == Some("selected")
        )),
        "clicking declarative table row must emit select(10): {row_actions:?}"
    );
    let table_viewport = keyed(&ui, "data_table_viewport");
    assert_eq!(ui.tree.scroll_limit(table_viewport)[0], 0.0);
}

#[test]
fn datatable_readonly_sort_preserves_the_indicator_without_activation() {
    use fret_core::{
        UiAction,
        semantics::{SemanticsActions, SemanticsFlags, SortDirection},
    };

    let arrow = fret_render::Icon::from_svg_bytes(include_bytes!(
        "../../../assets/fret-ui-icons/assets/icons/arrow_down.svg"
    ))
    .unwrap();
    let tap = |ui: &mut FretTester, code| {
        let stroke = KeyStroke::logical(code, Default::default());
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
    };
    for sortable in ["false", "can_sort"] {
        let mut store = DataStore::new();
        let can_sort = store.path("can_sort");
        assert!(store.set(can_sort, true.into()));
        let mut ui = mount(
            "app",
            "light",
            r#"import "@fret_ui/app"
            extern readonly can_sort: Bool
            action sorted(RowKey)"#,
            &format!(
                r#"DataTable(
                columns: [{{ id: 1u64, label: "Name" }}, {{ id: 2u64, label: "Size" }}],
                rows: [], sortable: {sortable}, sort_column: 1u64, sort_direction: .Descending,
            ) {{ on sort(col) => emit sorted(col) }}"#
            ),
            store,
        );
        ui.pump(Duration::ZERO).unwrap();
        let header = |ui: &FretTester, label: &str| {
            only(
                ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::ColumnHeader)),
            )
        };
        let sorted = |ui: &mut FretTester| {
            ui.take_output().actions.iter().filter(|event| matches!(event,
                UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("sorted")
            )).count()
        };
        if sortable == "can_sort" {
            let name = header(&ui, "Name");
            ui.hover(&Finder::Id(name), true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            let hover = ui.tree.style(name).unwrap().background;
            let point = super::center(&ui, name);
            let id = fret_core::PointerId::Mouse;
            let button = fret_core::PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { id, point, button });
            ui.pump(Duration::ZERO).unwrap();
            let pressed = ui.tree.style(name).unwrap().background;
            assert_ne!(pressed, hover);
            assert!(pressed.a > 0.);
            ui.dispatch(InputEvent::PointerUp { id, point, button });
            ui.pump(Duration::ZERO).unwrap();
            assert_ne!(ui.tree.style(name).unwrap().background, pressed);
            assert_eq!(sorted(&mut ui), 1);
            assert_eq!(ui.tree.focused(), Some(name));
            for code in [KeyCode::Enter, KeyCode::Space] {
                tap(&mut ui, code);
                assert_eq!(sorted(&mut ui), 1);
            }
            assert!(ui.store.set(can_sort, false.into()));
            ui.pump(Duration::ZERO).unwrap();
            // Check stale keyboard focus before another pointer event can move it.
            tap(&mut ui, KeyCode::Enter);
            tap(&mut ui, KeyCode::Space);
            assert_eq!(sorted(&mut ui), 0);
        }

        let name = header(&ui, "Name");
        assert_eq!(
            ui.tree
                .semantic_node(name)
                .unwrap()
                .properties
                .as_ref()
                .unwrap()
                .sort_direction,
            Some(SortDirection::Descending)
        );
        let [icon] = ui.draw_list().icons() else {
            panic!("expected one sort arrow")
        };
        assert_eq!(icon.paths()[0].data(), arrow.paths()[0].data());
        for column in [name, header(&ui, "Size")] {
            let node = ui.tree.semantic_node(column).unwrap();
            assert!(!node.flags.contains(SemanticsFlags::FOCUSABLE));
            assert!(!node.actions.contains(SemanticsActions::ACTIVATE));
            ui.click(&Finder::Id(column), false).unwrap();
            assert_ne!(ui.tree.focused(), Some(column));
            tap(&mut ui, KeyCode::Enter);
            tap(&mut ui, KeyCode::Space);
            assert_eq!(sorted(&mut ui), 0, "sortable: {sortable}, {column:?}");
        }
    }
}

#[test]
fn datagrid_forwards_multiple_and_scroll_axis() {
    let mut ui = mount(
        "app",
        "light",
        r#"import "@fret_ui/app"
        extern picked: List<RowKey>"#,
        r#"DataGrid(multiple: true, selected_keys <=> picked, scroll_axis: .Both)"#,
        {
            let mut store = DataStore::new();
            let path = store.path("picked");
            assert!(store.set(path, UiValue::List([].into())));
            store
        },
    );
    let mut grids = GridMounts::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        assert!(
            grids
                .apply_delta(tree, store, Some(mount), delta, |_, _| {})
                .is_empty()
        );
    })
    .unwrap();
    let viewport = keyed(&ui, "data_grid_viewport");
    assert_eq!(ui.tree.scroll_axes(viewport), [true, true]);
    assert!(grids.get(viewport).is_some());
}
