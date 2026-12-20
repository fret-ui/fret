use std::time::Duration;

use accesskit_consumer::common_filter;
use fret_a11y::{
    ActionResult,
    accesskit::{Action, NodeId as AccessId, Role},
};
use fret_base::RowKey;
use fret_core::{
    FocusMode, InputEvent, KeyCode, PointerButton, PointerId, SeatId, UiValue, input::PointerPhase,
};
use fret_data::DataStore;
use fret_table::{
    CellKey, ColumnDef, ColumnKey, Row, SelectionMode, SortColumn, SortDirection, TableNodeChange,
    TableRowKey, Tables, WindowRequest,
};
use fret_test::FretTester;

#[cfg(feature = "registry-goldens")]
use super::capture_skin;
use super::{BANDS, Consumer, band_key, key, mount_with_store, shift_page_down};
use crate::{craft_harness::keyed, skins::common::record};

pub(super) const TABLE_SKINS: [(&str, &str, &str, &str); 2] = [
    (
        r#"@fret(1)

import { compact } from "@fret_ui/app/themes"

import { DataTable, DataTableColumn } from "@fret_ui/app"

extern headings: List<DataTableColumn>

export component Main() {
    // Both replay skins use three 30px bands. Compact allows the requested row height.
    DataTable(label: "Files", row_height: 30, viewport_height: 90, columns: headings, w: 300px)
        @theme(apply: compact)
}
"#,
        "data_table",
        "data_table_columns",
        "data_table_viewport",
    ),
    (
        r#"@fret(1)

export component Main() {
    col &sheet(key: "sheet", role: .table, a11y_label: "Files", w: 300px, bg: #f4f4f6) {
        text("File inventory", h: 24px)
        row &fixed_header(key: "fixed_header", role: .row, h: 26px) as part columns {
            frame(role: .box) {
                frame &name(key: 1u64, role: .columnheader, a11y_label: "Name", w: 100px) {
                    text("N")
                }
            }
            frame(role: .box) {
                frame &rank(key: 2u64, role: .columnheader, a11y_label: "Rank", w: 100px) {
                    text("R")
                }
            }
        }
        data_table &body(key: "body", role: .box, w: 100%, h: 90px, row_height: 30px, overflow: .clip)
    }
}
"#,
        "sheet",
        "fixed_header",
        "body",
    ),
];

pub(super) fn mount_table(source: &'static str) -> FretTester {
    let mut store = DataStore::new();
    let headings = store.path("headings");
    assert!(
        store.set(
            headings,
            UiValue::List(
                [(1_u64, "Name"), (2_u64, "Rank")]
                    .into_iter()
                    .map(|(key, label)| { record([("id", key.into()), ("label", label.into())]) })
                    .collect()
            )
        )
    );
    mount_with_store(source, store)
}

pub(super) fn bind_table_cell(tree: &mut fret_core::UiTree, change: TableNodeChange<'_>) {
    if let TableNodeChange::Cell(fret_table::PoolChange::Bind { key, node, .. }) = change {
        let row = key.row.as_str();
        let label = if key.column == RowKey::from(1_u64).focus_key() {
            row
        } else {
            match row {
                "alpha" => "1",
                "gamma" => "2",
                "beta" => "3",
                _ => "4",
            }
        };
        tree.node_mut(node).unwrap().set_text(label).unwrap();
    }
}

pub(super) fn column_keys() -> [ColumnKey; 2] {
    [1_u64, 2].map(|id| RowKey::from(id).focus_key())
}

fn assert_row_order(consumer: &Consumer, table: AccessId, rows: &[(AccessId, usize)]) {
    let actual: Vec<_> = consumer
        .node(table)
        .filtered_children(&common_filter)
        .filter(|node| node.role() == Role::Row)
        .map(|node| (node.locate().0, node.data().row_index().unwrap()))
        .collect();
    assert_eq!(actual, rows);
}

#[test]
fn table_skins_replay_fixed_headers_selected_cells_and_sorted_rows() {
    let [name_key, rank_key] = column_keys();
    for (source, table_key, header_key, viewport_key) in TABLE_SKINS {
        let mut ui = mount_table(source);
        let mut tables = Tables::default();
        ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
            tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
        })
        .unwrap();
        let header = keyed(&ui, header_key);
        let viewport = keyed(&ui, viewport_key);
        let table = tables.get_mut(viewport).unwrap();
        table
            .table
            .set_selection_mode(SelectionMode::Single, SelectionMode::Multiple);
        table
            .table
            .set_columns(
                [&name_key, &rank_key]
                    .map(|key| ColumnDef::new(key.clone(), 100.0))
                    .into(),
            )
            .unwrap();
        table
            .table
            .set_rows(
                [("alpha", 1), ("beta", 3), ("gamma", 2), ("delta", 4)]
                    .map(|(key, rank)| {
                        let mut row = Row::new(key);
                        row.cells.insert(rank_key.clone(), UiValue::I64(rank));
                        row
                    })
                    .into(),
            )
            .unwrap();
        let root = ui.root();
        let request = WindowRequest {
            viewport: [300.0, 90.0],
            ..Default::default()
        };
        let window = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();

        let mut consumer = Consumer::new(&ui);
        let table_id = consumer.id(keyed(&ui, table_key));
        let header_id = consumer.id(header);
        let [alpha, beta, gamma] = ["alpha", "beta", "gamma"]
            .map(|key| table.row_node(&TableRowKey::Data(key.into())).unwrap());
        let [alpha_id, beta_id, gamma_id] = [alpha, beta, gamma].map(|node| consumer.id(node));
        let rank_cell = CellKey {
            row: "beta".into(),
            column: rank_key.clone(),
        };
        let rank_id = consumer.id(table.cell_node(&rank_cell).unwrap());
        let data = consumer.node(table_id);
        assert_eq!(data.role(), Role::Table);
        assert_eq!(data.data().row_count(), Some(5));
        assert!(
            consumer
                .node(alpha_id)
                .data()
                .supports_action(Action::Click)
        );
        assert_row_order(
            &consumer,
            table_id,
            &[(header_id, 0), (alpha_id, 1), (beta_id, 2), (gamma_id, 3)],
        );
        let headers: Vec<_> = consumer
            .node(header_id)
            .filtered_children(&common_filter)
            .map(|node| (node.role(), node.data().column_index()))
            .collect();
        assert_eq!(
            headers,
            [(Role::ColumnHeader, Some(0)), (Role::ColumnHeader, Some(1))]
        );

        assert!(ui.tree.set_focus_in(root, beta));
        assert!(table.handle_row_key(&mut ui.tree, &window, &key(KeyCode::Enter)));
        assert!(table.table.select_cell("beta", &rank_key, false, false));
        table.table.set_sort(vec![SortColumn {
            column: rank_key.clone(),
            direction: SortDirection::Ascending,
        }]);
        let window = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        assert_row_order(
            &consumer,
            table_id,
            &[(header_id, 0), (alpha_id, 1), (gamma_id, 2), (beta_id, 3)],
        );
        assert_eq!(consumer.node(beta_id).data().is_selected(), Some(true));
        let rank = consumer.node(rank_id);
        assert_eq!(rank.role(), Role::Cell);
        assert_eq!(rank.data().column_index(), Some(1));
        assert_eq!(rank.data().is_selected(), Some(true));
        let name_header = consumer.id(keyed(&ui, &name_key));
        let rank_header = consumer.id(keyed(&ui, &rank_key));
        #[cfg(feature = "registry-goldens")]
        capture_skin(&ui, table_key);

        let window = table.table.window(WindowRequest {
            scroll: [0.0, 30.0],
            ..request
        });
        table
            .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        let delta = table.row_node(&TableRowKey::Data("delta".into())).unwrap();
        let delta_id = consumer.id(delta);
        assert_row_order(
            &consumer,
            table_id,
            &[(header_id, 0), (gamma_id, 2), (beta_id, 3), (delta_id, 4)],
        );
        assert!(consumer.get(alpha_id).is_none());
        assert!(table.table.move_column(&rank_key, 0));
        let request = WindowRequest {
            scroll: [0.0, 30.0],
            ..request
        };
        let moved = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &moved, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        let headers = |consumer: &Consumer| {
            consumer
                .node(header_id)
                .filtered_children(&common_filter)
                .map(|node| (node.locate().0, node.data().column_index()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            headers(&consumer),
            [(rank_header, Some(0)), (name_header, Some(1))]
        );
        #[cfg(feature = "registry-goldens")]
        capture_skin(&ui, &format!("{table_key}-moved-header"));
        assert!(table.table.set_column_visible(&rank_key, false));
        let hidden = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &hidden, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        assert_eq!(headers(&consumer), [(name_header, Some(0))]);
        #[cfg(feature = "registry-goldens")]
        capture_skin(&ui, &format!("{table_key}-hidden-header"));
        assert_eq!(
            consumer.action(&mut ui, alpha_id, Action::Click),
            ActionResult::Ignored
        );
    }
}

#[test]
fn mounted_table_extends_selection_through_a_row_outside_the_window() {
    let (source, _, _, viewport_key) = TABLE_SKINS[0];
    let mut ui = mount_table(source);
    let mut tables = Tables::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
    })
    .unwrap();
    let viewport = keyed(&ui, viewport_key);
    let table = tables.get_mut(viewport).unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    table
        .table
        .set_columns(vec![ColumnDef::new(column_keys()[0].clone(), 100.0)])
        .unwrap();
    table
        .table
        .set_rows((0..BANDS).map(|i| Row::new(band_key(i))).collect())
        .unwrap();
    let mut request = WindowRequest {
        viewport: [300.0, 90.0],
        ..Default::default()
    };
    let window = table.table.window(request);
    table
        .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let trailing = (0..BANDS)
        .take_while(|&i| {
            table
                .row_node(&TableRowKey::Data(band_key(i).into()))
                .is_some()
        })
        .last()
        .unwrap();
    let anchor = band_key(trailing);
    let anchor_node = table
        .row_node(&TableRowKey::Data(anchor.as_str().into()))
        .unwrap();
    let surface = ui.root();
    assert!(ui.tree.set_focus_in(surface, anchor_node));
    assert!(table.handle_row_key(&mut ui.tree, &window, &shift_page_down()));
    request.scroll[1] = table.take_scroll_request_in(&ui.tree).unwrap();
    assert!(request.scroll[1] > 0.0);
    let window = table.table.window(request);
    table
        .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    table.settle_focus(&mut ui.tree);
    let endpoint = table
        .table
        .row_selection()
        .cursor(SeatId::PRIMARY)
        .unwrap()
        .range_head
        .as_ref()
        .unwrap();
    let endpoint_node = table
        .row_node(&TableRowKey::Data(endpoint.clone()))
        .unwrap();
    assert_eq!(ui.tree.focused(), Some(endpoint_node));
    let selected = table.table.row_selection();
    assert!(selected.len() > 2);
    assert!(selected.contains(anchor.as_str()));
    assert!(selected.contains(band_key(trailing + 1).as_str()));
    let accessibility = Consumer::new(&ui);
    assert_eq!(
        accessibility
            .node(accessibility.id(endpoint_node))
            .data()
            .is_selected(),
        Some(true)
    );
}

#[test]
fn mounted_table_keeps_inline_edit_across_scroll_and_cancels_header_gestures() {
    let (source, _, _, viewport_key) = TABLE_SKINS[0];
    let mut ui = mount_table(source);
    let mut tables = Tables::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
    })
    .unwrap();
    let viewport = keyed(&ui, viewport_key);
    let table = tables.get_mut(viewport).unwrap();
    let [name_key, rank_key] = column_keys();
    table
        .table
        .set_columns(
            [&name_key, &rank_key]
                .map(|key| ColumnDef::new(key.clone(), 100.0))
                .into(),
        )
        .unwrap();
    table
        .table
        .set_rows((0..BANDS).map(|i| Row::new(band_key(i))).collect())
        .unwrap();
    let request = WindowRequest {
        viewport: [300.0, 90.0],
        ..Default::default()
    };
    let first = table.table.window(request);
    let bind = |tree: &mut fret_core::UiTree, change: TableNodeChange<'_>| {
        if let TableNodeChange::Cell(fret_table::PoolChange::Bind { node, .. }) = change {
            bind_table_cell(tree, change);
            tree.set_text_input(node, Some(Default::default()));
            let style = tree
                .style(node)
                .unwrap()
                .with(|style| style.focus_mode = FocusMode::All);
            tree.node_mut(node).unwrap().set_style(style).unwrap();
        }
    };
    table.reconcile_nodes(&mut ui.tree, &first, bind).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let cell = CellKey {
        row: band_key(0).into(),
        column: name_key.clone(),
    };
    let editor = table.cell_node(&cell).unwrap();
    let stamp = ui.tree.occupant_id(editor).unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    assert!(
        ui.dispatch(InputEvent::TextCommit(" draft".into()))
            .consumed
    );
    let draft = ui.tree.text_edit(editor).unwrap().draft().to_owned();
    assert!(draft.ends_with(" draft"));
    let scrolled = table.table.window(WindowRequest {
        scroll: [0.0, 150.0],
        ..request
    });
    table
        .reconcile_nodes(&mut ui.tree, &scrolled, bind)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(table.cell_node(&cell), Some(editor));
    assert!(stamp.is_live_in(&ui.tree));
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), draft);
    ui.dispatch(key(KeyCode::Escape));

    let name = keyed(&ui, &name_key);
    let rank = keyed(&ui, &rank_key);
    let divider = ui
        .tree
        .find_by_key(ui.tree.parent(name).unwrap(), "data_table_resize")
        .unwrap();
    let point = |ui: &FretTester, node| {
        let bounds = ui.tree.visual_bounds(node).unwrap();
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ]
    };
    let send = |ui: &mut FretTester, table: &mut fret_table::MountedTable, event| {
        ui.dispatch_with(event, |tree, event, response| {
            table.handle_input(tree, event, response);
        });
    };
    let mouse = PointerId::Mouse;
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    let start = point(&ui, divider);
    let end = [start[0] + 24.0, start[1]];
    let original = table.table.column(&name_key).unwrap().size;
    send(&mut ui, table, down.at(mouse, start));
    assert_eq!(ui.tree.pointer_capture(mouse).unwrap().target, divider);
    send(
        &mut ui,
        table,
        PointerPhase::Move([24.0, 0.0]).at(mouse, end),
    );
    assert!(table.table.column(&name_key).unwrap().size > original);
    send(&mut ui, table, key(KeyCode::Escape));
    assert_eq!(table.table.column(&name_key).unwrap().size, original);
    assert!(ui.tree.pointer_capture(mouse).is_none());
    send(&mut ui, table, up.at(mouse, end));

    let start = point(&ui, name);
    let mut end = point(&ui, rank);
    end[0] += 12.0;
    send(&mut ui, table, down.at(mouse, start));
    send(
        &mut ui,
        table,
        PointerPhase::Move([end[0] - start[0], 0.0]).at(mouse, end),
    );
    assert!(table.column_drop_slot().is_some());
    send(&mut ui, table, InputEvent::WindowFocus(false));
    assert!(table.column_drop_slot().is_none());
    assert!(ui.tree.pointer_capture(mouse).is_none());
    send(&mut ui, table, InputEvent::WindowFocus(true));
    send(&mut ui, table, up.at(mouse, end));
    assert!(table.take_column_order_change().is_none());
    let order = table.table.window(request).columns;
    assert_eq!(
        order
            .iter()
            .map(|column| column.key.as_str())
            .collect::<Vec<_>>(),
        [name_key.as_str(), rank_key.as_str()]
    );
}
