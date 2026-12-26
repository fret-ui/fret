use std::{path::Path, sync::OnceLock, time::Duration};

use fret_base::RowKey;
use fret_core::{
    CursorIcon, InputDeviceId, InputEvent, KeyCode, KeyStroke, NodeId, PointerButton,
    PointerDispatchOptions, PointerId, PseudoState, UiValue,
    input::PointerPhase,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole, SortDirection},
};
use fret_data::{DataStore, patch::MountOptions};
use fret_table::{
    CellKey, ColumnDef, ColumnPin, DATA_TABLE_TAG, Row, SelectionMode, Tables, WindowRequest,
};
use fret_test::{FretTester, matrix::MemoryFixtureAssets};
use fret_tooling::project::EmbeddedPackages;
use fret_ui_assets::BuiltinAssetProvider;

const APP_MANIFEST: &str = r#"
[package]
name = "fixture"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registry/@fret_ui/app" }
"@fret_ui/game" = { path = "../registry/@fret_ui/game" }
"@fret_ui/hud_recipes" = { path = "../registry/@fret_ui/hud_recipes" }
"@fret_ui/icons" = { path = "../registry/@fret_ui/icons" }
"@fret_ui/stories" = { path = "../registry/@fret_ui/stories" }
"@fret_ui/studio" = { path = "../registry/@fret_ui/studio" }
"#;

fn packages() -> &'static EmbeddedPackages {
    static PACKAGES: OnceLock<EmbeddedPackages> = OnceLock::new();
    PACKAGES.get_or_init(|| {
        let mut provider = BuiltinAssetProvider::new();
        let paths = provider
            .manifest()
            .packages
            .iter()
            .flat_map(|package| &package.assets)
            .map(|entry| entry.uri.as_str());
        EmbeddedPackages::new(Path::new("registry"), &mut provider, paths).unwrap()
    })
}

fn mount(theme: &str, body: &str) -> (FretTester, Tables) {
    let source = format!(
        r#"@fret(1)
import {{ {theme} }} from "@fret_ui/app"
import {{ DataTable }} from "@fret_ui/app"
export component Main() {{
    col(w: 100%, h: 100%) @theme(apply: {theme}) {{
        {body}
    }}
}}
"#
    );
    let blueprint =
        MemoryFixtureAssets::new(&[("fret.toml", APP_MANIFEST), ("src/main.fret", &source)])
            .with_packages(packages())
            .load("src/main.fret")
            .unwrap();
    let mut ui = FretTester::mount_with_options(
        blueprint,
        "Main",
        (200.0, 160.0),
        &[DATA_TABLE_TAG],
        DataStore::new(),
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut tables = Tables::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
    })
    .unwrap();
    (ui, tables)
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree.find_by_key(ui.root(), key).unwrap()
}

fn column_key(id: u64) -> fret_table::ColumnKey {
    RowKey::Uint(id).focus_key()
}

fn heading(ui: &FretTester, id: u64) -> NodeId {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .find(|&node| {
            ui.tree
                .authored_semantics(node)
                .is_some_and(|sem| sem.role == SemanticsRole::ColumnHeader)
                && mount.active_prop(&ui.store, node, "item_key") == Some(UiValue::U64(id))
        })
        .unwrap()
}

#[test]
fn table_reorder_and_marquee_keep_the_starting_physical_pointer() {
    let (mut ui, mut tables) = mount(
        "light",
        r#"
        DataTable(w: 180px, columns: [{ id: 1, label: "Name" }, { id: 2, label: "Qty" }])
        "#,
    );
    let node = keyed(&ui, "data_table_viewport");
    let [name_key, qty_key] = [1, 2].map(column_key);
    let [name, qty] = [1, 2].map(|id| heading(&ui, id));
    let table = tables.get_mut(node).unwrap();
    table
        .table
        .set_columns(
            [
                ColumnDef::new(name_key.clone(), 64.0),
                ColumnDef::new(qty_key.clone(), 64.0),
            ]
            .into(),
        )
        .unwrap();
    table
        .table
        .set_rows([Row::new("a"), Row::new("b")].into())
        .unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let bounds = ui.tree.bounds(node).unwrap();
    let request = WindowRequest {
        viewport: [f64::from(bounds.width), f64::from(bounds.height)],
        ..Default::default()
    };
    let reconcile = |ui: &mut FretTester, table: &mut fret_table::MountedTable| {
        let window = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
            .unwrap();
        ui.layout();
    };
    reconcile(&mut ui, table);
    let center = |ui: &FretTester, node| {
        let bounds = ui.tree.bounds(node).unwrap();
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ]
    };
    let a = InputDeviceId(11);
    let b = InputDeviceId::DEFAULT;
    let id = PointerId::Mouse;
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    let motion = PointerPhase::Move([30.0, 0.0]);
    let surface = ui.root();
    let send =
        |ui: &mut FretTester, table: &mut fret_table::MountedTable, device, event: InputEvent| {
            let mut response = ui.tree.dispatch_with_pointer_options(
                surface,
                event.clone(),
                Default::default(),
                PointerDispatchOptions {
                    device: Some(device),
                    ..Default::default()
                },
            );
            table.handle_input(&mut ui.tree, &event, &mut response)
        };
    let [start, mut end] = [name, qty].map(|node| center(&ui, node));
    end[0] += 10.0;
    assert_eq!(ui.tree.hit_test(surface, start), Some(name));
    assert!(!send(&mut ui, table, a, down.at(id, start)));
    assert!(!send(&mut ui, table, b, motion.at(id, end)));
    assert!(table.column_drop_slot().is_none());
    assert!(send(&mut ui, table, a, motion.at(id, end)));
    let slot = table.column_drop_slot().unwrap().clone();
    for event in [
        motion.at(id, start),
        up.at(id, start),
        InputEvent::PointerCancel { id },
    ] {
        assert!(!send(&mut ui, table, b, event));
        assert_eq!(table.column_drop_slot(), Some(&slot));
        assert!(table.take_column_order_change().is_none());
    }
    let token = ui.tree.controller_capture_token_for_device(a, id).unwrap();
    assert!(ui.tree.transfer_pointer_capture_for_device(a, id, node));
    assert!(ui.tree.transfer_pointer_capture_for_device(a, id, name));
    assert_ne!(
        ui.tree.controller_capture_token_for_device(a, id),
        Some(token)
    );
    assert!(send(&mut ui, table, a, up.at(id, end)));
    assert!(table.take_column_order_change().is_none());
    assert!(table.column_drop_slot().is_none());

    assert!(!send(&mut ui, table, a, down.at(id, start)));
    assert!(send(&mut ui, table, a, motion.at(id, end)));
    assert!(send(&mut ui, table, a, up.at(id, end)));
    assert!(table.take_column_order_change().is_some());
    assert!(table.column_drop_slot().is_none());
    assert!(ui.tree.pointer_capture_for_device(a, id).is_none());

    reconcile(&mut ui, table);
    let cell = |ui: &FretTester, row: &str, column: &str| {
        center(
            ui,
            table
                .cell_node(&CellKey {
                    row: row.into(),
                    column: column.into(),
                })
                .unwrap(),
        )
    };
    let (start, end) = (cell(&ui, "a", &qty_key), cell(&ui, "b", &name_key));
    assert!(!send(&mut ui, table, a, down.at(id, start)));
    assert!(send(&mut ui, table, a, motion.at(id, end)));
    let marquee = table.marquee().unwrap();
    for event in [
        motion.at(id, start),
        up.at(id, start),
        InputEvent::PointerCancel { id },
    ] {
        assert!(!send(&mut ui, table, b, event));
        assert_eq!(table.marquee(), Some(marquee));
        assert_eq!(table.table.selected_cells().count(), 4);
    }
    assert!(send(&mut ui, table, a, up.at(id, end)));
    assert!(table.marquee().is_none());
    assert_eq!(table.table.selected_cells().count(), 4);
    assert!(ui.tree.pointer_capture_for_device(a, id).is_none());
}

#[test]
fn default_header_aligns_clips_sorts_and_resizes_through_dispatch() {
    let (mut ui, mut tables) = mount(
        "light",
        r#"
        DataTable(w: 142px, columns: [
            { id: 2, label: "Price" }, { id: 1, label: "Name" },
            { id: 3, label: "Qty" }, { id: 4, label: "Total" },
        ])
    "#,
    );
    let viewport = keyed(&ui, "data_table_viewport");
    let [name_key, price_key, qty_key, total_key] = [1, 2, 3, 4].map(column_key);
    let [name, price, qty, total] = [1, 2, 3, 4].map(|id| heading(&ui, id));
    let divider = |ui: &FretTester, heading| {
        ui.tree
            .children(ui.tree.parent(heading).unwrap())
            .iter()
            .copied()
            .find(|&id| ui.tree.key(id) == Some("data_table_resize"))
            .unwrap()
    };
    let name_divider = divider(&ui, name);
    let table = tables.get_mut(viewport).unwrap();
    let mut left = ColumnDef::new(name_key.clone(), 34.0);
    left.pin = ColumnPin::Left;
    let mut right = ColumnDef::new(total_key.clone(), 34.0);
    right.pin = ColumnPin::Right;
    table
        .table
        .set_columns(vec![
            ColumnDef::new(price_key.clone(), 64.0),
            left,
            ColumnDef::new(qty_key.clone(), 80.0),
            right,
        ])
        .unwrap();
    table
        .table
        .set_rows(
            [("high", 10), ("low", 1)]
                .map(|(key, value)| {
                    let mut row = Row::new(key);
                    row.cells.insert(price_key.clone(), UiValue::I64(value));
                    row
                })
                .into(),
        )
        .unwrap();
    let bounds = ui.tree.bounds(viewport).unwrap();
    let request = WindowRequest {
        viewport: [f64::from(bounds.width), f64::from(bounds.height)],
        scroll: [30.0, 0.0],
        overscan: [1, 0],
        ..Default::default()
    };
    let reconcile = |ui: &mut FretTester, table: &mut fret_table::MountedTable, request| {
        let window = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
            .unwrap();
        ui.layout();
        window
    };
    reconcile(&mut ui, table, request);
    assert!(ui.tree.eligibility(price).is_painted());
    for (key, heading) in [
        (&name_key, name),
        (&price_key, price),
        (&qty_key, qty),
        (&total_key, total),
    ] {
        let cell = table
            .cell_node(&CellKey {
                row: "high".into(),
                column: key.clone(),
            })
            .unwrap();
        let heading = ui.tree.bounds(heading).unwrap();
        let cell = ui.tree.bounds(cell).unwrap();
        assert_eq!((heading.x, heading.width), (cell.x, cell.width), "{key}");
    }
    let event_at = |phase: PointerPhase, point| phase.at(PointerId::Mouse, point);
    let dispatch = |ui: &mut FretTester, table: &mut fret_table::MountedTable, event| {
        let mut handled = false;
        ui.dispatch_with(event, |tree, event, response| {
            handled = table.handle_input(tree, event, response)
        });
        handled
    };
    let name_bounds = ui.tree.bounds(name).unwrap();
    let price_bounds = ui.tree.bounds(price).unwrap();
    let y = name_bounds.y + 10.0;
    let visible_price = [name_bounds.x + name_bounds.width + 4.0, y];
    let surface = ui.root();
    assert!(price_bounds.x < name_bounds.x + name_bounds.width);
    assert_eq!(
        ui.tree.hit_test(surface, [name_bounds.x + 8.0, y]),
        Some(name)
    );
    assert_eq!(ui.tree.hit_test(surface, visible_price), Some(price));
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    assert!(!dispatch(&mut ui, table, event_at(down, visible_price)));
    assert!(dispatch(&mut ui, table, event_at(up, visible_price)));
    let check_sort =
        |ui: &mut FretTester, table: &mut fret_table::MountedTable, direction, first: &str| {
            let window = reconcile(ui, table, request);
            let sem = ui.tree.semantic_node(price).unwrap();
            assert_eq!(sem.role, SemanticsRole::ColumnHeader);
            assert_eq!(sem.label.as_deref(), Some("Price"));
            assert_eq!(sem.properties.unwrap().sort_direction, Some(direction));
            assert_eq!(
                window.rows[0].row.key,
                fret_table::TableRowKey::Data(first.into())
            );
        };
    check_sort(&mut ui, table, SortDirection::Ascending, "low");
    for (key, direction, first) in [
        (KeyCode::Enter, SortDirection::Descending, "high"),
        (KeyCode::Space, SortDirection::Ascending, "low"),
    ] {
        assert!(ui.tree.set_focus_in(surface, price));
        assert!(dispatch(
            &mut ui,
            table,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(key, Default::default()),
                repeat: false
            }
        ));
        check_sort(&mut ui, table, direction, first);
    }
    let action = SemanticActionRequest {
        target: price,
        action: SemanticsActions::ACTIVATE,
        semantics_id: ui.tree.semantics_id(price),
        numeric: None,
    };
    assert!(table.handle_row_action(&ui.tree, surface, action));
    check_sort(&mut ui, table, SortDirection::Descending, "high");

    let bounds = ui.tree.bounds(name_divider).unwrap();
    let grip = [bounds.x + bounds.width * 0.5, y];
    assert_eq!(ui.tree.hit_test(surface, grip), Some(name_divider));
    assert_eq!(
        ui.tree.style(name_divider).unwrap().cursor,
        Some(CursorIcon::ColResize)
    );
    assert!(!dispatch(
        &mut ui,
        table,
        event_at(PointerPhase::Move([0.0; 2]), grip)
    ));
    assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::ColResize);
    assert!(dispatch(&mut ui, table, event_at(down, grip)));
    let end = [grip[0] + 10.0, y + 45.0];
    assert!(dispatch(
        &mut ui,
        table,
        event_at(PointerPhase::Move([10.0, 45.0]), end)
    ));
    assert!(dispatch(&mut ui, table, event_at(up, end)));
    check_sort(&mut ui, table, SortDirection::Descending, "high");
    assert_eq!(table.table.column(&name_key).unwrap().size, 44.0);
    assert_eq!(ui.tree.bounds(name).unwrap().width, 44.0);
    assert_eq!(
        ui.tree.bounds(total).unwrap().x,
        name_bounds.x + request.viewport[0] as f32 - 34.0
    );
    let end = reconcile(
        &mut ui,
        table,
        WindowRequest {
            scroll: [200.0, 0.0],
            ..request
        },
    );
    assert!(
        !end.columns
            .iter()
            .find(|col| col.key == price_key)
            .unwrap()
            .visible
    );
    assert!(ui.tree.bounds(price).is_none() || !ui.tree.is_available(price));
}

#[test]
fn row_and_cell_selection_remain_distinct_from_hover_and_focus_in_each_palette() {
    for theme in ["light", "dark", "high_contrast"] {
        let (mut ui, _) = mount(
            theme,
            r#"
            DataTable(rows: [{ id: 1, cells: [{ id: 2, label: "Cell" }] }])
        "#,
        );
        let mount = ui.mounted().unwrap();
        let [row, cell] = [SemanticsRole::Row, SemanticsRole::Cell].map(|role| {
            mount
                .live_nodes()
                .find(|&node| {
                    ui.tree
                        .authored_semantics(node)
                        .is_some_and(|sem| sem.role == role)
                        && mount.active_prop(&ui.store, node, "item_key").is_some()
                })
                .unwrap()
        });
        for node in [row, cell] {
            let mut state = |state| {
                ui.with_mount(|tree, store, _, mount| {
                    assert!(mount.force_pseudo(tree, store, node, Some(state)).unwrap());
                    let mut values = [None, None];
                    for (name, value, _, _) in mount.style_trace(tree, store, node).unwrap() {
                        match name {
                            "bg" => values[0] = value.cloned(),
                            "outline" => values[1] = value.cloned(),
                            _ => {}
                        }
                    }
                    values
                })
                .unwrap()
            };
            let [hover, _] = state(PseudoState::HOVERED);
            let [selected, outline] = state(PseudoState::SELECTED);
            let [selected_hover, hovered_outline] =
                state(PseudoState::SELECTED | PseudoState::HOVERED);
            let [selected_focus, focused_outline] =
                state(PseudoState::SELECTED | PseudoState::FOCUS_VISIBLE);
            assert!(matches!(selected, Some(UiValue::Color(_))));
            assert_ne!(selected, hover);
            assert_eq!(selected, selected_hover);
            assert_eq!(selected, selected_focus);
            assert_eq!(outline, hovered_outline);
            assert!(matches!(focused_outline, Some(UiValue::Object(_))));
            assert_ne!(outline, focused_outline);
        }
    }
}

#[test]
fn elastic_header_reserves_the_full_hit_area_at_one_and_two_times_in_both_directions() {
    use fret_core::layout::{Direction, ViewportMetrics};

    for direction in [Direction::Ltr, Direction::Rtl] {
        let (mut ui, mut tables) = mount(
            "high_contrast",
            r#"DataTable(w: 180px, columns: [{ id: 1u64, label: "Name" }, { id: 2u64, label: "Qty" }])"#,
        );
        ui.tree.set_root_language(direction, None);
        let viewport = keyed(&ui, "data_table_viewport");
        let header = keyed(&ui, "data_table_columns");
        let table = tables.get_mut(viewport).unwrap();
        table
            .table
            .set_columns([1, 2].map(|id| ColumnDef::new(column_key(id), 80.0)).into())
            .unwrap();
        table.table.set_rows([Row::new("first")].into()).unwrap();
        let mut normal = 0.0;
        for scale in [1.0, 2.0] {
            let mut metrics = ViewportMetrics::new([200.0, 160.0]);
            metrics.root_font_size *= scale;
            ui.set_viewport(metrics);
            ui.pump(Duration::ZERO).unwrap();
            let bounds = ui.tree.bounds(viewport).unwrap();
            let window = table.window(
                &ui.tree,
                WindowRequest {
                    viewport: [f64::from(bounds.width), f64::from(bounds.height)],
                    ..Default::default()
                },
            );
            table
                .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
                .unwrap();
            ui.layout();
            let reserved = ui.tree.bounds(header).unwrap();
            if scale == 1.0 {
                normal = reserved.height;
                assert!(normal >= 30.0);
            } else {
                assert!(reserved.height > normal, "{direction:?}: {reserved:?}");
            }
            for id in [1, 2] {
                let head_node = heading(&ui, id);
                let clip = ui.tree.parent(head_node).unwrap();
                let divider = ui.tree.find_by_key(clip, "data_table_resize").unwrap();
                let grip = ui.tree.bounds(divider).unwrap();
                let header_content = ui.tree.content_bounds(header).unwrap();
                assert_eq!(grip.height, header_content.height, "{direction:?}/{scale}");
                let center = [grip.x + grip.width / 2.0, grip.y + grip.height / 2.0];
                assert_eq!(
                    ui.tree.hit_test(ui.root(), center),
                    Some(divider),
                    "{direction:?}/{scale}"
                );
                let cell = table
                    .cell_node(&CellKey {
                        row: "first".into(),
                        column: column_key(id),
                    })
                    .unwrap();
                let head = ui.tree.bounds(head_node).unwrap();
                let cell = ui.tree.bounds(cell).unwrap();
                assert_eq!((head.x, head.width), (cell.x, cell.width));
                assert_eq!(
                    head.height, header_content.height,
                    "header label should span full header height ({direction:?}/{scale})"
                );
                assert_eq!(
                    ui.tree.text_vertical_align(head_node),
                    fret_core::text::TextVerticalAlign::Center,
                    "header label should mirror clip align_y: .center ({direction:?}/{scale})"
                );
                assert_eq!(
                    ui.tree.hit_test(
                        ui.root(),
                        [head.x + head.width / 2.0, head.y + head.height - 2.0]
                    ),
                    Some(head_node),
                    "bottom edge of header label must remain hittable ({direction:?}/{scale})"
                );
                assert!(head.y + head.height <= cell.y);
            }
        }
    }
}

#[test]
fn studio_inline_rows_emit_typed_selection_and_expose_header_sort_order() {
    use fret_test::Finder;
    let source = r#"@fret(1)
import { DataTable } from "@fret_ui/studio"
action choose(RowKey) = "choose"
export component Main() {
    DataTable(
        columns: [{ id: 1u64, label: "Keys", numeric: true, sortable: true, sort_direction: .Descending }],
        rows: [{ id: 9u64, cells: [{ id: 1u64, label: "14", numeric: true }] }],
    ) {
        on select(id) => emit choose(id)
    }
}
"#;
    let blueprint =
        MemoryFixtureAssets::new(&[("fret.toml", APP_MANIFEST), ("src/main.fret", source)])
            .with_packages(packages())
            .load("src/main.fret")
            .unwrap();
    let mut ui = FretTester::mount(blueprint, "Main", (300.0, 180.0), &[DATA_TABLE_TAG]).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let header = Finder::Role(SemanticsRole::ColumnHeader).find(&ui.snapshot())[0];
    assert_eq!(
        ui.tree
            .semantic_node(header)
            .unwrap()
            .properties
            .unwrap()
            .sort_direction,
        Some(SortDirection::Descending)
    );
    let row = *Finder::Role(SemanticsRole::Row)
        .find(&ui.snapshot())
        .last()
        .unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), row));
    ui.click(&Finder::Id(row), true).unwrap();
    let actions = ui.take_output().actions;
    assert!(
        matches!(
            actions.as_slice(),
            [fret_core::UiAction::Trigger {
                payload: Some(UiValue::U64(9)),
                ..
            }]
        ),
        "{actions:?}"
    );
}

fn studio_fixture(source: &str, size: (f32, f32)) -> FretTester {
    let blueprint =
        MemoryFixtureAssets::new(&[("fret.toml", APP_MANIFEST), ("src/main.fret", source)])
            .with_packages(packages())
            .load("src/main.fret")
            .unwrap();
    let mut ui =
        FretTester::mount(blueprint, "Main", size, &fret_tooling::standard_tags()).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui
}

#[test]
fn studio_compact_track_actions_are_revealed_by_tab() {
    let mut ui = studio_fixture(
        r#"@fret(1)
import { DopeSheet, compact } from "@fret_ui/studio"
export component Main() {
    col(w: 1fr, h: 1fr) @theme(apply: compact) {
        DopeSheet(show_ruler: false, rows: [{ id: "x", label: "Position", top: 0dp, height: 20dp }])
    }
}
"#,
        (360.0, 120.0),
    );
    for label in ["Mute Position", "Lock Position"] {
        let action = fret_test::Finder::Label(label).find(&ui.snapshot())[0];
        let cluster = ui.tree.parent(action).unwrap();
        if label == "Mute Position" {
            assert_eq!(ui.tree.style(cluster).unwrap().opacity, 0.0);
        }
        let stroke = KeyStroke::logical(KeyCode::Tab, Default::default());
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(action), "{label}");
        assert_eq!(ui.tree.style(cluster).unwrap().opacity, 1.0);
        assert!(ui.tree.bounds(action).unwrap().width > 0.0);
    }
}

#[test]
fn studio_split_can_shrink_both_canvases_below_the_scaled_minimum() {
    let source = |height| {
        format!(
            r#"@fret(1)
import {{ TimelineEditor }} from "@fret_ui/studio"
export component Main() {{ TimelineEditor(mode: "Split", w: 1100px, h: {height}px) }}
"#
        )
    };
    let mut ui = studio_fixture(&source(190), (1100.0, 190.0));
    ui.set_environment(
        fret_data::SurfaceEnvironment::new(ui.viewport(), 2.0, 2.0).with_hud_scale(2.0),
    );
    ui.pump_until_settled().unwrap();
    let divider = fret_test::Finder::Role(SemanticsRole::Splitter).find(&ui.snapshot())[0];
    let tight = ui.tree.semantic_node(divider).unwrap().numeric.unwrap();
    assert_eq!(tight.min, tight.max);
    for key in ["timeline-dope-sheet", "timeline-curve-editor"] {
        let canvas = keyed(&ui, key);
        let rect = ui.tree.bounds(canvas).unwrap();
        assert!(rect.height > 0.0 && rect.height < 128.0, "{rect:?}");
        assert!(rect.y + rect.height <= 190.0, "{rect:?}");
    }
    let mut ui = studio_fixture(&source(650), (1100.0, 650.0));
    for (hud, minimum) in [(1.0, 64.0), (2.0, 128.0)] {
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), 2.0, 2.0).with_hud_scale(hud),
        );
        ui.pump_until_settled().unwrap();
        let divider = fret_test::Finder::Role(SemanticsRole::Splitter).find(&ui.snapshot())[0];
        let range = ui.tree.semantic_node(divider).unwrap().numeric.unwrap();
        let panel = ui.tree.bounds(ui.tree.parent(divider).unwrap()).unwrap();
        let available = f64::from(panel.height - ui.tree.bounds(divider).unwrap().height);
        assert!(
            (range.min * available - minimum).abs() < 0.01,
            "{range:?} {available}"
        );
        assert!(((1.0 - range.max) * available - minimum).abs() < 0.01);
    }
}

#[test]
fn studio_auto_empty_grid_forwards_pointer_to_custom_action() {
    let mut ui = studio_fixture(
        r#"@fret(1)
import { AssetGrid } from "@fret_ui/studio"
action retry() = "retry"
export component Main() {
    AssetGrid(view_height: 100dp) {
        fill empty {
            row(key: "retry", w: 80dp, h: 24dp, a11y_role: .button, a11y_label: "Retry") {
                on click => emit retry()
            }
        }
    }
}
"#,
        (300.0, 180.0),
    );
    let button = keyed(&ui, "retry");
    ui.click(&fret_test::Finder::Id(button), true).unwrap();
    assert!(matches!(
        ui.take_output().actions.as_slice(),
        [fret_core::UiAction::Trigger { .. }]
    ));
}

#[test]
fn header_offsets_release_on_reparent_reload_and_table_removal() {
    use fret_data::patch::MountDelta;
    let (mut ui, mut tables) = mount(
        "light",
        r#"DataTable(w: 180px, columns: [{ id: 1u64, label: "Name" }, { id: 2u64, label: "Qty" }])"#,
    );
    let viewport = keyed(&ui, "data_table_viewport");
    let column = heading(&ui, 2);
    let clip = ui.tree.parent(column).unwrap();
    let divider = ui.tree.find_by_key(clip, "data_table_resize").unwrap();
    let table = tables.get_mut(viewport).unwrap();
    table
        .table
        .set_columns([1, 2].map(|id| ColumnDef::new(column_key(id), 100.)).into())
        .unwrap();
    let window = table.window(
        &ui.tree,
        WindowRequest {
            viewport: [180., 100.],
            scroll: [10., 0.],
            ..Default::default()
        },
    );
    for phase in 0..3 {
        let table = tables.get_mut(viewport).unwrap();
        table
            .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
            .unwrap();
        ui.layout();
        assert!(ui.tree.local_bounds(clip).unwrap().x > 0.);
        assert!(ui.tree.local_bounds(divider).unwrap().x > 0.);
        if phase == 0 {
            let root = ui.root();
            ui.tree.append_child(root, divider).unwrap();
            table
                .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
                .unwrap();
        } else {
            let mut delta = MountDelta::default();
            if phase == 1 {
                delta.sessions_reset.push(viewport);
            } else {
                delta.removed.push(viewport);
            }
            tables.apply_delta(&mut ui.tree, &ui.store, None, &delta, |_, _| {});
        }
        for part in [clip, column, divider] {
            assert!(ui.tree.kind(part).is_some());
            assert!(
                !ui.tree.set_virtual_offset(part, [0.; 2]),
                "phase={phase} {part:?}"
            );
        }
        if phase == 0 {
            ui.tree.append_child(clip, divider).unwrap();
        }
    }
    assert!(tables.get(viewport).is_none());
}

#[test]
fn mounted_table_resize_divider_keeps_density_width_edge_alignment_and_pressed_state() {
    use fret_core::layout::{Direction, ViewportMetrics};

    for direction in [Direction::Ltr, Direction::Rtl] {
        for hud_scale in [1.0_f32, 1.5_f32] {
            let (mut ui, mut tables) = mount(
                "dark",
                r#"
                DataTable(w: 280px, columns: [
                    { id: 1u64, label: "Left" },
                    { id: 2u64, label: "Main" },
                    { id: 3u64, label: "Right" },
                ])
                "#,
            );
            ui.tree.set_root_language(direction, None);
            ui.set_viewport(ViewportMetrics::new([300.0, 180.0]));
            ui.set_environment(
                fret_data::SurfaceEnvironment::new(ui.viewport(), 1.0, 1.0)
                    .with_hud_scale(hud_scale),
            );
            ui.pump(Duration::ZERO).unwrap();

            let viewport = keyed(&ui, "data_table_viewport");
            let [left_key, main_key, right_key] = [1, 2, 3].map(column_key);
            let [left_head, main_head, right_head] = [1, 2, 3].map(|id| heading(&ui, id));
            let divider_of = |ui: &FretTester, head: NodeId| {
                ui.tree
                    .find_by_key(ui.tree.parent(head).unwrap(), "data_table_resize")
                    .unwrap()
            };
            let [left_div, main_div, right_div] =
                [left_head, main_head, right_head].map(|h| divider_of(&ui, h));

            let table = tables.get_mut(viewport).unwrap();
            let mut left = ColumnDef::new(left_key.clone(), 64.0);
            left.pin = ColumnPin::Left;
            let mut main = ColumnDef::new(main_key.clone(), 96.0);
            main.min_size = 4.0;
            let mut right = ColumnDef::new(right_key.clone(), 64.0);
            right.pin = ColumnPin::Right;
            table.table.set_columns(vec![left, main, right]).unwrap();
            table.table.set_rows(vec![Row::new("r1")]).unwrap();

            let request = WindowRequest {
                viewport: [280.0, 140.0],
                ..Default::default()
            };
            let reconcile = |ui: &mut FretTester, table: &mut fret_table::MountedTable| {
                let window = table.window(&ui.tree, request);
                table
                    .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
                    .unwrap();
                ui.layout();
            };
            reconcile(&mut ui, table);

            let expected_w = 12.0 * hud_scale;
            for (label, head, div, from_left) in [
                ("left_pin", left_head, left_div, false),
                ("main", main_head, main_div, direction.is_rtl()),
                ("right_pin", right_head, right_div, true),
            ] {
                let hb = ui.tree.bounds(head).unwrap();
                let db = ui.tree.bounds(div).unwrap();
                assert!(
                    (db.width - expected_w).abs() <= 0.5,
                    "{direction:?}/{hud_scale}/{label}: expected divider width {expected_w}, got {db:?}"
                );
                let expected_x = if from_left {
                    hb.x
                } else {
                    hb.x + hb.width - db.width
                };
                assert!(
                    (db.x - expected_x).abs() <= 0.5,
                    "{direction:?}/{hud_scale}/{label}: expected divider x={expected_x}, got {db:?} (header {hb:?})"
                );
            }

            // Narrowing a column temporarily clamps the divider width, and widening restores full authored width.
            assert!(table.table.set_column_size(&main_key, 8.0));
            reconcile(&mut ui, table);
            assert!(
                (ui.tree.bounds(main_div).unwrap().width - 8.0).abs() <= 0.5,
                "{direction:?}/{hud_scale}: narrow column should clamp divider to 8px"
            );
            assert!(table.table.set_column_size(&main_key, 96.0));
            reconcile(&mut ui, table);
            assert!(
                (ui.tree.bounds(main_div).unwrap().width - expected_w).abs() <= 0.5,
                "{direction:?}/{hud_scale}: widening column must restore authored {expected_w}px divider"
            );

            let dispatch = |ui: &mut FretTester, table: &mut fret_table::MountedTable, event| {
                let mut handled = false;
                ui.dispatch_with(event, |tree, event, response| {
                    handled = table.handle_input(tree, event, response);
                });
                handled
            };

            // Exercise hover -> press (ACTIVE preserved!) -> drag -> cancel (rollback + ACTIVE clear) -> drag -> release on both main and right-pinned dividers.
            for (label, key, div, delta_x, expected_sign) in [
                (
                    "main",
                    &main_key,
                    main_div,
                    if direction.is_rtl() { -18.0 } else { 18.0 },
                    1.0_f32,
                ),
                ("right_pin", &right_key, right_div, -14.0, 1.0_f32),
            ] {
                let initial_w = table.table.column(key).unwrap().size;
                let db = ui.tree.bounds(div).unwrap();
                let center = [db.x + db.width * 0.5, db.y + db.height * 0.5];
                assert_eq!(ui.tree.hit_test(ui.root(), center), Some(div));

                dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, center),
                );
                assert!(
                    ui.tree.pseudo_state(div).contains(PseudoState::HOVERED),
                    "{direction:?}/{hud_scale}/{label}: expected HOVERED"
                );
                assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::ColResize);

                assert!(dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center),
                ));
                assert!(
                    ui.tree.pseudo_state(div).contains(PseudoState::ACTIVE),
                    "{direction:?}/{hud_scale}/{label}: expected ACTIVE (.pressed) immediately after claim_pressed"
                );

                let dragged = [center[0] + delta_x, center[1]];
                assert!(dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Move([delta_x, 0.0]).at(PointerId::Mouse, dragged),
                ));
                assert!(
                    ui.tree.pseudo_state(div).contains(PseudoState::ACTIVE),
                    "{direction:?}/{hud_scale}/{label}: expected ACTIVE to persist during drag"
                );
                assert!(
                    (table.table.column(key).unwrap().size
                        - (initial_w + delta_x.abs() * expected_sign))
                        .abs()
                        <= 0.5,
                    "{direction:?}/{hud_scale}/{label}: expected resized width"
                );

                // Cancel rolls back width and clears ACTIVE.
                assert!(dispatch(
                    &mut ui,
                    table,
                    InputEvent::PointerCancel {
                        id: PointerId::Mouse
                    },
                ));
                assert!(
                    !ui.tree.pseudo_state(div).contains(PseudoState::ACTIVE),
                    "{direction:?}/{hud_scale}/{label}: expected ACTIVE cleared on cancel"
                );
                assert!(
                    (table.table.column(key).unwrap().size - initial_w).abs() <= 0.5,
                    "{direction:?}/{hud_scale}/{label}: expected width rolled back on cancel"
                );

                // Second drag commits width on PointerUp and clears ACTIVE.
                assert!(dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center),
                ));
                assert!(ui.tree.pseudo_state(div).contains(PseudoState::ACTIVE));
                assert!(dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Move([delta_x, 0.0]).at(PointerId::Mouse, dragged),
                ));
                assert!(dispatch(
                    &mut ui,
                    table,
                    PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, dragged),
                ));
                assert!(
                    !ui.tree.pseudo_state(div).contains(PseudoState::ACTIVE),
                    "{direction:?}/{hud_scale}/{label}: expected ACTIVE cleared on release"
                );
                assert!(
                    (table.table.column(key).unwrap().size
                        - (initial_w + delta_x.abs() * expected_sign))
                        .abs()
                        <= 0.5,
                    "{direction:?}/{hud_scale}/{label}: expected committed width on release"
                );
                reconcile(&mut ui, table);
            }
        }
    }
}

fn compound_table(root_props: &str, viewport_props: &str) -> (FretTester, Tables) {
    let source = format!(
        r#"@fret(1)
import {{ light, TableRoot, TableHeader, TableRow, TableHead, TableBody, TableViewport, TableFooter }} from "@fret_ui/app"
extern hide: Bool
action sorted() = "sorted"
export component Main() {{
    col(w: 100%, h: 100%) @theme(apply: light) {{
        TableRoot(key: "outer", {root_props}) {{
            TableHeader() {{ TableRow(key: "header") {{
                TableHead(key: "name", label: "Name", column_key: "name", sortable: true, resizable: true) {{ on sort => emit sorted() }}
                TableHead(key: "size", label: "Size", column_key: "size", resizable: true)
                TableHead(key: "state", label: "State", column_key: "state", sortable: true) {{ on sort => emit sorted() }}
            }} }}
            data_table(key: "independent", w: 100%, h: 40px) {{
                row(role: .row) {{ text("Inner", role: .columnheader, item_key: "name", key: "inner_name") }}
            }}
            TableBody(key: "body") {{
                if !hide {{ TableViewport(key: "viewport", viewport_height: 80, {viewport_props}) }}
            }}
            TableFooter(key: "footer") {{ TableRow {{ TableHead(key: "total", label: "Total", column_key: "name") }} }}
        }}
    }}
}}"#
    );
    let blueprint =
        MemoryFixtureAssets::new(&[("fret.toml", APP_MANIFEST), ("src/main.fret", &source)])
            .with_packages(packages())
            .load("src/main.fret")
            .unwrap();
    let mut store = DataStore::new();
    let hide = store.path("hide");
    let _ = store.set(hide, UiValue::Bool(false));
    let mut ui = FretTester::mount_with_options(
        blueprint,
        "Main",
        (630., 510.),
        &fret_tooling::standard_tags(),
        store,
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut tables = Tables::default();
    pump_tables(&mut ui, &mut tables);
    (ui, tables)
}

fn pump_tables(ui: &mut FretTester, tables: &mut Tables) {
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
    })
    .unwrap();
}

fn place_table(ui: &mut FretTester, table: &mut fret_table::MountedTable) {
    let window = table.table.window(WindowRequest {
        viewport: [620., 80.],
        ..Default::default()
    });
    table
        .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
        .unwrap();
    ui.layout();
}

#[test]
fn compound_table_sort_button_owns_focus_and_all_activation_paths_across_remount() {
    use fret_core::FocusMode;
    let (mut ui, mut tables) = compound_table("", "");
    let surface = ui.root();
    let name = keyed(&ui, "name");
    let primary = keyed(&ui, "data_table_sortable_header");
    let static_header = keyed(&ui, "data_table_static_header");
    let initial = keyed(&ui, "viewport");
    let hide = ui.store.path("hide");
    for remount in [false, true] {
        if remount {
            for hidden in [true, false] {
                let _ = ui.store.set(hide, UiValue::Bool(hidden));
                pump_tables(&mut ui, &mut tables);
            }
            assert_ne!(keyed(&ui, "viewport"), initial);
            assert_eq!(keyed(&ui, "name"), name);
            assert_eq!(keyed(&ui, "data_table_sortable_header"), primary);
        }
        let table = tables.get_mut(keyed(&ui, "viewport")).unwrap();
        table
            .table
            .set_columns(
                ["name", "size", "state"]
                    .map(|k| ColumnDef::new(k, 200.))
                    .into(),
            )
            .unwrap();
        place_table(&mut ui, table);
        let trigger = ui.tree.find_by_key(name, "data_table_sort").unwrap();
        assert_eq!(ui.tree.focus_mode(trigger), FocusMode::All);
        for node in [primary, static_header, keyed(&ui, "total")] {
            assert_eq!(ui.tree.focus_mode(node), FocusMode::None);
            assert!(
                !ui.tree
                    .semantic_node(node)
                    .unwrap()
                    .actions
                    .contains(SemanticsActions::ACTIVATE)
            );
        }
        assert!(
            ui.tree.bounds(keyed(&ui, "footer")).unwrap().y
                >= ui.tree.bounds(keyed(&ui, "body")).unwrap().y + 79.
        );
        let divider = ui.tree.find_by_key(name, "data_table_resize").unwrap();
        assert_eq!(ui.tree.bounds(divider).unwrap().width, 12.);
        let _ = ui.take_output();
        for (path, direction) in [
            SortDirection::Ascending,
            SortDirection::Descending,
            SortDirection::Ascending,
        ]
        .into_iter()
        .enumerate()
        {
            let mut handled = 0;
            let mut dispatch = |ui: &mut FretTester, event| {
                ui.dispatch_with(event, |tree, event, response| {
                    handled += usize::from(table.handle_input(tree, event, response));
                });
            };
            match path {
                0 => {
                    let bounds = ui.tree.bounds(trigger).unwrap();
                    let point = [bounds.x + 20., bounds.y + 12.];
                    for phase in [
                        PointerPhase::Down(PointerButton::Primary),
                        PointerPhase::Up(PointerButton::Primary),
                    ] {
                        dispatch(&mut ui, phase.at(PointerId::Mouse, point));
                    }
                }
                1 => {
                    let _ = ui.tree.set_focus_in(surface, trigger);
                    let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
                    dispatch(
                        &mut ui,
                        InputEvent::KeyDown {
                            stroke: stroke.clone(),
                            repeat: false,
                        },
                    );
                    dispatch(&mut ui, InputEvent::KeyUp { stroke });
                }
                _ => {
                    let request = SemanticActionRequest {
                        target: trigger,
                        semantics_id: ui.tree.semantics_id(trigger),
                        action: SemanticsActions::ACTIVATE,
                        numeric: None,
                    };
                    assert!(ui.run_semantic_action(request));
                    handled += usize::from(table.handle_row_action(&ui.tree, surface, request));
                }
            }
            assert_eq!(handled, 1, "path {path}");
            ui.pump(Duration::ZERO).unwrap();
            let actions = ui.take_output().actions;
            assert_eq!(actions.iter().filter(|a| matches!(a, fret_core::UiAction::Trigger{action,..} if ui.store.action_interner().resolve(*action) == Some("sorted"))).count(),1,"path {path}: {actions:?}");
            place_table(&mut ui, table);
            assert_eq!(table.table.sort_spec().len(), 1);
            assert_eq!(table.table.sort_spec()[0].column.as_str(), "name");
            assert_eq!(
                ui.tree
                    .semantic_node(primary)
                    .unwrap()
                    .properties
                    .unwrap()
                    .sort_direction,
                Some(direction)
            );
            assert_eq!(
                ui.tree
                    .semantic_node(keyed(&ui, "total"))
                    .unwrap()
                    .properties
                    .and_then(|p| p.sort_direction),
                Some(SortDirection::None)
            );
        }
        let state = ui
            .tree
            .find_by_key(keyed(&ui, "state"), "data_table_sort")
            .unwrap();
        assert!(table.handle_row_action(
            &ui.tree,
            surface,
            SemanticActionRequest {
                target: state,
                semantics_id: ui.tree.semantics_id(state),
                action: SemanticsActions::ACTIVATE,
                numeric: None
            }
        ));
        assert_eq!(table.table.sort_spec()[0].column.as_str(), "state");
    }
    assert!(
        tables
            .get(keyed(&ui, "independent"))
            .unwrap()
            .table
            .sort_spec()
            .is_empty()
    );
}

#[test]
fn compound_viewport_inherits_density_and_restores_scaled_grip_width() {
    for (root, viewport, height) in [
        ("", "", 40.),
        ("row_height: 56", "", 56.),
        ("row_height: 56", "row_height: 48dp", 48.),
    ] {
        let (mut ui, mut tables) = compound_table(root, viewport);
        let id = keyed(&ui, "viewport");
        assert_eq!(tables.get(id).unwrap().table.row_height(), height);
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), 1., 1.).with(|e| e.font_scale = 2.),
        );
        pump_tables(&mut ui, &mut tables);
        let h = tables.get(id).unwrap().table.row_height();
        assert!(h >= height && h > 40., "{h}");
        if !root.is_empty() {
            continue;
        }
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), 1., 1.).with_hud_scale(2.),
        );
        pump_tables(&mut ui, &mut tables);
        let table = tables.get_mut(id).unwrap();
        let divider = ui
            .tree
            .find_by_key(keyed(&ui, "name"), "data_table_resize")
            .unwrap();
        for width in [160., 10., 160.] {
            let mut col = ColumnDef::new("name", width);
            col.min_size = 4.;
            table.table.set_columns(vec![col]).unwrap();
            place_table(&mut ui, table);
            assert_eq!(ui.tree.bounds(divider).unwrap().width, width.min(24.));
        }
    }
}
