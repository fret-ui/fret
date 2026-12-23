#[test]
fn one_pixel_moves_the_hit_boundary_and_published_cell_without_relayout() {
    for rtl in [false, true] {
        let (mut ui, mut tables, id) = Fixture::new().into_tester((120.0, 120.0));
        if rtl {
            assert!(
                ui.tree
                    .node_mut(id)
                    .unwrap()
                    .apply_property("direction", &UiValue::from("rtl"))
            );
        }
        let table = tables.get_mut(id).unwrap();
        set_columns(table, [("name", 120.0)]);
        table.table.set_row_height(20.0);
        table
            .table
            .set_rows((0..30).map(|i| Row::new(format!("row{i}"))).collect())
            .unwrap();
        assert!(table.table.resize_row("row2", Some(22.5)));
        let request = |offset| WindowRequest {
            scroll: [0., offset],
            overscan: [0, 2],
            ..window_request([120., 120.])
        };
        let window = table.window(&ui.tree, request(1.));
        reconcile(&mut ui.tree, table, &window);
        ui.tree.track_layout_solves(true);
        settle_and_audit(&mut ui, table);
        let solves = ui.tree.layout_solve_count();
        let a = table.cell_node(&cell("row2", "name")).unwrap();
        let b = table.cell_node(&cell("row3", "name")).unwrap();
        let bounds = ui.tree.bounds(a).unwrap();
        let point = [bounds.x + 60., bounds.y + bounds.height - 0.5];
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(a));
        let window = table.window(&ui.tree, request(2.));
        reconcile(&mut ui.tree, table, &window);
        settle_and_audit(&mut ui, table);
        assert_eq!(ui.tree.layout_solve_count(), solves);
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(b));
        let moved = bounds.translated([0., -1.]);
        assert_eq!(ui.tree.bounds(a), Some(moved));
        assert_eq!(ui.tree.paint_bounds(a), Some(moved));
        assert_eq!(ui.tree.visual_bounds(a), Some(moved));
        ui.assert_layout_equivalent();
    }
}

#[test]
fn cancelled_seat_scroll_request_falls_back_to_the_remaining_reveal() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let outside = ui
        .tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    ui.tree
        .set_control_focus_mode(outside, Some(fret_core::FocusMode::All));
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["first", "second", "third", "last"].map(Row::new).into())
        .unwrap();
    let request = window_request([120.0, 20.0]);
    let window = table.table.window(request);
    let primary = SeatId::PRIMARY;
    let other = SeatId(7);
    assert!(table.focus_item(&mut ui.tree, surface, primary, row("third"), &window));
    let primary_offset = table.take_scroll_request_in(&ui.tree).unwrap();
    assert!(table.focus_item(&mut ui.tree, surface, other, row("last"), &window));
    assert!(table.table.resize_row("first", Some(20.5)));
    let _ = table.table.window(request);
    assert!(ui.tree.set_focus_for_seat(surface, other, outside));
    assert_eq!(
        table.take_scroll_request_in(&ui.tree),
        Some(primary_offset + 10.0)
    );
    assert!(ui.tree.set_focus_for_seat(surface, primary, outside));
    assert_eq!(table.take_scroll_request_in(&ui.tree), None);
}

#[test]
fn center_overscan_cannot_hit_pinned_columns_or_the_sticky_header() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    let mut left = ColumnDef::new("left", 20.0);
    left.pin = ColumnPin::Left;
    let mut right = ColumnDef::new("right", 20.0);
    right.pin = ColumnPin::Right;
    table
        .table
        .set_columns(vec![left, ColumnDef::new("center", 160.0), right])
        .unwrap();
    table
        .table
        .set_rows(["a", "b", "c", "d", "e", "f"].map(Row::new).into())
        .unwrap();
    table.table.set_group_by(Some("group".into()));
    let window = table.table.window(WindowRequest {
        viewport: [120.0, 31.5],
        scroll: [30.0, 15.5],
        sticky_groups: true,
        overscan: [1, 1],
        ..Default::default()
    });
    reconcile(&mut ui.tree, table, &window);
    layout(&mut ui.tree, [120.0, 120.0]);
    let bounds = ui.tree.bounds(ui.id).unwrap();
    let hit = |x, y| {
        ui.tree
            .hit_test(ui.mounted.root(), [bounds.x + x, bounds.y + y])
    };
    let sticky = window.rows.iter().find(|row| row.sticky).unwrap();
    assert_eq!(hit(90.0, 1.0), table.row_node(&sticky.row.key));
    let data = window
        .rows
        .iter()
        .find(|row| row.y <= 13.0 && row.y + row.height > 13.0)
        .unwrap();
    let TableRowKey::Data(key) = &data.row.key else {
        panic!("expected data below the sticky header");
    };
    assert_eq!(hit(10.0, 13.0), table.cell_node(&cell(key, "left")));
    assert_eq!(hit(60.0, 13.0), table.cell_node(&cell(key, "center")));
    assert_eq!(hit(110.0, 13.0), table.cell_node(&cell(key, "right")));
}

#[test]
fn sticky_header_reveal_clears_the_row_in_one_scroll() {
    let (mut ui, mut tables, id) =
        Fixture::from_source(&SOURCE.replace("h: 120px", "h: 60px")).into_tester((120.0, 60.0));
    let surface = ui.root();
    let table = tables.get_mut(id).unwrap();
    table.table.set_row_height(20.0);
    table
        .table
        .set_rows(["a", "b", "c", "d", "e", "f", "g"].map(Row::new).into())
        .unwrap();
    table.table.set_group_by(Some("group".into()));
    let request = WindowRequest {
        viewport: [120.0, 60.0],
        scroll: [0.0, 80.0],
        sticky_groups: true,
        ..Default::default()
    };
    let window = table.table.window(request);
    assert_eq!(
        window.rows.iter().find(|row| row.sticky).unwrap().height,
        20.0
    );
    reconcile(&mut ui.tree, table, &window);
    settle_and_audit(&mut ui, table);
    let target = table.row_node(&row("d")).unwrap();
    let root = ui.tree.bounds(id).unwrap();
    assert_eq!(ui.tree.bounds(target).unwrap().y, root.y);
    assert_ne!(
        ui.tree.hit_test(surface, [root.x + 10.0, root.y + 10.0]),
        Some(target)
    );

    assert!(table.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, row("d"), &window));
    reconcile(&mut ui.tree, table, &window);
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(id));
    assert_eq!(ui.tree.semantic_node(id).unwrap().active_descendant, None);
    assert_eq!(table.take_scroll_request_in(&ui.tree), Some(60.0));
    let revealed = table.table.window(WindowRequest {
        scroll: [0.0, 60.0],
        ..request
    });
    assert_eq!(revealed.scroll, [0.0, 60.0]);
    reconcile(&mut ui.tree, table, &revealed);
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(target));
    assert_eq!(
        ui.tree.semantic_node(id).unwrap().active_descendant,
        Some(target)
    );
    assert_eq!(ui.tree.bounds(target).unwrap().y - root.y, 20.0);
    assert_eq!(
        ui.tree.hit_test(surface, [root.x + 10.0, root.y + 30.0]),
        Some(target)
    );
    assert_eq!(table.take_scroll_request_in(&ui.tree), None);

    reconcile(&mut ui.tree, table, &window);
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(id));
    assert_eq!(table.row_node(&row("d")), Some(target));
    assert_eq!(ui.tree.semantic_node(id).unwrap().active_descendant, None);
    assert_eq!(table.take_scroll_request_in(&ui.tree), None);

    reconcile(&mut ui.tree, table, &revealed);
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(target));
    assert!(table.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, row("g"), &revealed));
    let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
    assert_eq!(scroll, [0.0, 100.0]);
    let end = table.table.window(WindowRequest { scroll, ..request });
    reconcile(&mut ui.tree, table, &end);
    settle_and_audit(&mut ui, table);
    let last = table.row_node(&row("g")).unwrap();
    assert_eq!(ui.tree.focused(), Some(last));
    assert_eq!(ui.tree.bounds(last).unwrap().y - root.y, 40.0);
    assert_eq!(table.take_scroll_offsets_in(&ui.tree), None);
}

#[test]
fn center_cell_focus_waits_for_clearance_from_both_frozen_edges() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    let mut leading = ColumnDef::new("leading", 15.0);
    leading.pin = ColumnPin::Left;
    let mut trailing = ColumnDef::new("trailing", 25.0);
    trailing.pin = ColumnPin::Right;
    let mut columns = vec![leading, trailing];
    columns.extend(["c0", "c1", "c2", "c3", "c4"].map(|key| ColumnDef::new(key, 20.0)));
    table.table.set_columns(columns).unwrap();
    table.table.set_rows(vec![Row::new("row")]).unwrap();
    let request = WindowRequest {
        viewport: [80.0, 10.5],
        scroll: [30.0, 0.0],
        ..Default::default()
    };
    for (from, direction, target, origin, expected) in [
        ("c2", NavDirection::Left, "c1", 30.0, 20.0),
        ("c2", NavDirection::Right, "c3", 30.0, 40.0),
        ("c3", NavDirection::Right, "c4", 50.0, 60.0),
    ] {
        let window = table.table.window(WindowRequest {
            scroll: [origin, 0.0],
            ..request
        });
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(window.column_clip(ColumnPin::None), 15.0..55.0);
        assert!(
            ui.tree
                .set_focus_in(surface, table.cell_node(&cell("row", from)).unwrap())
        );
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(direction), Modifiers::default()),
            repeat: false,
        };
        assert!(table.handle_row_key(&mut ui.tree, &window, &event));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(ui.tree.focused(), Some(ui.id));
        let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
        assert_eq!(scroll, [expected, 0.0]);
        let revealed = table.table.window(WindowRequest { scroll, ..request });
        reconcile(&mut ui.tree, table, &revealed);
        layout_and_settle(&mut ui.tree, table);
        let focused = table.cell_node(&cell("row", target)).unwrap();
        assert_eq!(ui.tree.focused(), Some(focused));
        let root = ui.tree.bounds(ui.id).unwrap();
        let bounds = ui.tree.bounds(focused).unwrap();
        assert!(bounds.x >= root.x + 15.0 && bounds.x + bounds.width <= root.x + 55.0);
        assert_eq!(table.take_scroll_offsets_in(&ui.tree), None);
    }
}

#[test]
fn million_rows_keep_reconciliation_and_nearby_navigation_window_bounded() {
    let (mut ui, mut tables, id) = Fixture::new().into_tester((120.0, 120.0));
    let surface = ui.root();
    let table = tables.get_mut(id).unwrap();
    const ROWS: usize = 1_000_000;
    table
        .table
        .set_rows((0..ROWS).map(|index| Row::new(index.to_string())).collect())
        .unwrap();
    set_columns(table, [("name", 40.0), ("value", 40.0)]);
    table.table.set_row_height(20.0);
    table.table.resize_row("0", Some(21.0));
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    let request = WindowRequest {
        viewport: [120.0, 60.0],
        overscan: [0, 1],
        ..Default::default()
    };
    for index in [0, 500_000, 999_990, 2, 999_995] {
        let offset = index as f64 * 20.0 + f64::from(index != 0);
        let window = table.table.window(WindowRequest {
            scroll: [0.0, offset],
            ..request
        });
        assert_eq!(window.row_count(), ROWS);
        assert_eq!(window.content_size[1], 20_000_001.0);
        assert!(window.rows.len() <= 5);
        let mut changes = 0;
        table
            .reconcile_nodes(&mut ui.tree, &window, |_, _| changes += 1)
            .unwrap();
        let frame = ui.pump(Duration::ZERO).unwrap();
        table.settle_focus(&mut ui.tree);
        assert!(changes <= 30, "{changes} changes");
        assert!(frame.stats.live_nodes <= 32, "{:?}", frame.stats);
        assert!(frame.stats.spawned <= 32 && frame.stats.removed <= 32);
        let first = index.to_string();
        let second = (index + 1).to_string();
        let token = table.row_slot_token(&row(&first)).unwrap();
        assert!(table.select_row_slot(
            &ui.tree,
            surface,
            SeatId::PRIMARY,
            token,
            Modifiers::default()
        ));
        assert!(ui.tree.set_focus_in(surface, token.occupant().node));
        assert!(table.handle_row_key(
            &mut ui.tree,
            &window,
            &InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Arrow(NavDirection::Down),
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    }
                ),
                repeat: false,
            }
        ));
        table
            .reconcile_nodes(&mut ui.tree, &window, |_, _| {
                panic!("unchanged window rebound a slot")
            })
            .unwrap();
        let frame = ui.pump(Duration::ZERO).unwrap();
        table.settle_focus(&mut ui.tree);
        assert_eq!(frame.stats.spawned, 0);
        assert_eq!(frame.stats.removed, 0);
        assert_eq!(ui.tree.focused(), table.row_node(&row(&second)));
        assert_eq!(table.table.row_selection().len(), 2);
        assert!(table.table.row_selection().contains(first.as_str()));
        assert!(table.table.row_selection().contains(second.as_str()));
    }
}

#[test]
fn rtl_columns_preserve_pins_and_navigate_by_physical_position() {
    let (mut ui, mut tables, id) = Fixture::new().into_tester((120.0, 120.0));
    let surface = ui.root();
    let table = tables.get_mut(id).unwrap();
    table.table.set_rows(vec![Row::new("entry")]).unwrap();
    table
        .table
        .set_columns(
            [
                ("left", 20.0),
                ("first", 30.0),
                ("second", 40.0),
                ("right", 30.0),
            ]
            .map(|(key, width)| ColumnDef::new(key, width))
            .into(),
        )
        .unwrap();
    table.table.set_column_pin("left", ColumnPin::Left);
    table.table.set_column_pin("right", ColumnPin::Right);
    let request = window_request([120.0, 24.0]);
    let original = table.table.window(request);
    assert!(
        ui.tree
            .node_mut(id)
            .unwrap()
            .apply_property("direction", &UiValue::from("rtl"))
    );
    layout(&mut ui.tree, [120.0, 120.0]);
    reconcile(&mut ui.tree, table, &original);
    layout_and_settle(&mut ui.tree, table);
    let node = |table: &MountedTable, column| table.cell_node(&cell("entry", column)).unwrap();
    let positions = [
        ("left", 0.0),
        ("first", 60.0),
        ("second", 20.0),
        ("right", 90.0),
    ];
    for (column, x) in positions {
        let bounds = ui.tree.bounds(node(table, column)).unwrap();
        assert_eq!(bounds.x - ui.tree.bounds(id).unwrap().x, x);
    }
    let rtl = table.window(&ui.tree, request);
    for (column, (key, x)) in rtl.columns.iter().zip(positions) {
        assert_eq!((column.key.as_str(), column.x), (key, f64::from(x)));
        let header = &rtl.header_groups[0].cells[column.index];
        assert_eq!(header.kind, fret_table::HeaderKind::Leaf(key.into()));
        assert_eq!(
            (header.first_column, header.col_span, header.row_span),
            (column.index, 1, 1)
        );
        assert_eq!(
            (header.x, header.width, header.visible),
            (column.x, column.width, true)
        );
    }
    let seat = SeatId(6);
    assert!(
        ui.tree
            .set_focus_for_seat(surface, seat, node(table, "right"))
    );
    for (direction, expected) in [
        (NavDirection::Left, "first"),
        (NavDirection::Left, "second"),
        (NavDirection::Left, "left"),
        (NavDirection::Right, "second"),
    ] {
        assert!(table.handle_row_key(
            &mut ui.tree,
            &rtl,
            &InputEvent::Navigate {
                direction,
                seat,
                device: ActiveInputDevice::Gamepad,
            }
        ));
        reconcile(&mut ui.tree, table, &rtl);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(ui.tree.focused_for_seat(seat), Some(node(table, expected)));
    }
    assert!(table.handle_row_key(
        &mut ui.tree,
        &rtl,
        &InputEvent::Confirm {
            seat,
            device: ActiveInputDevice::Gamepad
        }
    ));
    assert_eq!(
        table.table.selected_cells().collect::<Vec<_>>(),
        [("entry", "second")]
    );

    // With both pins disabled, the first and last candidates are the reversed center columns.
    for pin in ["left", "right"] {
        ui.tree
            .set_pseudo_state(node(table, pin), PseudoState::DISABLED, true);
    }
    for modifiers in [Modifiers::default(), Modifiers::PRIMARY] {
        for (code, expected) in [(KeyCode::End, "first"), (KeyCode::Home, "second")] {
            let event = InputEvent::KeyDown {
                stroke: KeyStroke::logical(code, modifiers),
                repeat: false,
            };
            assert!(table.handle_row_key_for_seat(&mut ui.tree, &rtl, seat, &event));
            reconcile(&mut ui.tree, table, &rtl);
            layout_and_settle(&mut ui.tree, table);
            assert_eq!(ui.tree.focused_for_seat(seat), Some(node(table, expected)));
        }
    }
    for pin in ["left", "right"] {
        ui.tree
            .set_pseudo_state(node(table, pin), PseudoState::DISABLED, false);
    }
    let clipped = table.window(
        &ui.tree,
        WindowRequest {
            viewport: [50.0, 24.0],
            ..request
        },
    );
    reconcile(&mut ui.tree, table, &clipped);
    layout_and_settle(&mut ui.tree, table);
    assert!(
        ui.tree
            .set_focus_for_seat(surface, seat, node(table, "left"))
    );
    assert!(table.handle_row_key(
        &mut ui.tree,
        &clipped,
        &InputEvent::Navigate {
            direction: NavDirection::Right,
            seat,
            device: ActiveInputDevice::Gamepad,
        }
    ));
    assert_eq!(
        table.take_scroll_offsets_in(&ui.tree).unwrap()[0],
        clipped.scroll[0]
    );
    reconcile(&mut ui.tree, table, &clipped);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused_for_seat(seat), Some(node(table, "right")));

    let clipped = table.window(&ui.tree, window_request([15.0, 24.0]));
    assert_eq!(clipped.columns.len(), 2);
    let right = &clipped.columns[1];
    let header = &clipped.header_groups[0].cells[1];
    assert_eq!(right.key, "right");
    assert_eq!((right.x, right.visible), (-15.0, false));
    assert_eq!((header.x, header.visible), (right.x, right.visible));

    let scrolled = table.window(
        &ui.tree,
        WindowRequest {
            viewport: [100.0, 24.0],
            scroll: [8.875, 0.0],
            ..request
        },
    );
    assert_eq!(scrolled.content_point([5.25, 2.0])[0], 5.25);
    assert_eq!(scrolled.content_point([25.5, 2.0])[0], 36.625);
    assert_eq!(scrolled.content_point([85.25, 2.0])[0], 105.25);
}
