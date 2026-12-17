#[test]
fn accessible_actions_expand_rows_and_keyboard_reveals_unrealized_rows() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    let mut child = Row::new("child");
    child.parent = Some("parent".into());
    table
        .table
        .set_rows(vec![Row::new("parent"), child, Row::new("last")])
        .unwrap();
    let request = window_request([120.0, 10.5]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    let parent = table.row_node(&row("parent")).unwrap();
    assert!(!table.handle_row_action(
        &ui.tree,
        surface,
        SemanticActionRequest::new(&ui.tree, parent, SemanticsActions::COLLAPSE, None),
    ));
    assert!(table.handle_row_action(
        &ui.tree,
        surface,
        SemanticActionRequest::new(&ui.tree, parent, SemanticsActions::EXPAND, None),
    ));
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    layout(&mut ui.tree, [120.0, 120.0]);
    ui.tree.set_focus(Some(parent));
    assert!(table.row_node(&row("child")).is_none());
    let down = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), Modifiers::default()),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &window, &down));
    let scroll = table.take_scroll_request().unwrap();
    assert_eq!(scroll, 10.5);
    let window = table.table.window(WindowRequest {
        scroll: [0.0, scroll],
        ..request
    });
    reconcile(&mut ui.tree, table, &window);
    assert_ne!(ui.tree.focused(), table.row_node(&row("child")));
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), table.row_node(&row("child")));
    assert!(table.table.row_selection().contains("child"));
}

#[test]
fn focus_requests_are_independent_by_seat_and_revoke_on_filter_aba() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["a", "b", "c", "d"].map(Row::new).into())
        .unwrap();
    let request = window_request([120.0, 21.0]);
    let initial = table.table.window(request);
    reconcile(&mut ui.tree, table, &initial);
    let start = table.row_node(&row("a")).unwrap();
    let secondary = SeatId(1);
    assert!(ui.tree.set_focus_for_seat(surface, SeatId::PRIMARY, start));
    assert!(ui.tree.set_focus_for_seat(surface, secondary, start));
    assert!(table.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, row("c"), &initial));
    assert!(table.focus_item(&mut ui.tree, surface, secondary, row("d"), &initial));
    assert!(ui.tree.set_focus_for_seat(surface, SeatId::PRIMARY, start));
    let reveal = table.take_scroll_request().unwrap();
    let last_page = table.table.window(WindowRequest {
        scroll: [0.0, reveal],
        ..request
    });
    reconcile(&mut ui.tree, table, &last_page);
    layout_and_settle(&mut ui.tree, table);
    assert_ne!(ui.tree.focused(), table.row_node(&row("c")));
    assert_eq!(
        ui.tree.focused_for_seat(secondary),
        table.row_node(&row("d"))
    );

    assert!(table.focus_item(&mut ui.tree, surface, secondary, row("a"), &last_page));
    table.table.set_filters(vec![Filter::Equals {
        column: "missing".into(),
        value: UiValue::Bool(true),
    }]);
    table.table.set_filters(Vec::new());
    let restored = table.table.window(request);
    reconcile(&mut ui.tree, table, &restored);
    layout_and_settle(&mut ui.tree, table);
    assert_ne!(
        ui.tree.focused_for_seat(secondary),
        table.row_node(&row("a"))
    );
    assert!(table.take_scroll_request().is_none());
}

#[test]
fn passive_row_recycling_restores_the_logical_focus_and_arrows_reveal_from_it() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["a", "b", "c", "d"].map(Row::new).into())
        .unwrap();
    let request = window_request([120.0, 10.5]);
    let show = |tree: &mut UiTree, table: &mut MountedTable, scroll| {
        mount_window(tree, table, WindowRequest { scroll, ..request })
    };
    show(&mut ui.tree, table, [0.0, 0.0]);
    let a = table.row_node(&row("a")).unwrap();
    assert!(ui.tree.set_focus_in(surface, a));
    show(&mut ui.tree, table, [0.0, 21.0]);
    assert!(table.row_node(&row("a")).is_none());
    assert_eq!(ui.tree.focused(), Some(ui.id));
    assert_eq!(
        ui.tree.semantic_node(ui.id).unwrap().active_descendant,
        None
    );
    assert_eq!(table.take_scroll_request_in(&ui.tree), None);

    show(&mut ui.tree, table, [0.0, 0.0]);
    let a = table.row_node(&row("a"));
    assert_eq!(ui.tree.focused(), a);
    assert_eq!(ui.tree.semantic_node(ui.id).unwrap().active_descendant, a);

    let away = show(&mut ui.tree, table, [0.0, 21.0]);
    let down = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), Modifiers::default()),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &away, &down));
    let scroll = table.take_scroll_request_in(&ui.tree).unwrap();
    assert_eq!(scroll, 10.5);
    show(&mut ui.tree, table, [0.0, scroll]);
    assert_eq!(ui.tree.focused(), table.row_node(&row("b")));

    show(&mut ui.tree, table, [0.0, 21.0]);
    assert_eq!(ui.tree.focused(), Some(ui.id));
    let outside = ui
        .tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    ui.tree
        .set_control_focus_mode(outside, Some(fret_core::FocusMode::All));
    assert!(ui.tree.set_focus_in(surface, outside));
    show(&mut ui.tree, table, [0.0, 10.5]);
    assert_eq!(ui.tree.focused(), Some(outside));
    assert_eq!(
        ui.tree.semantic_node(ui.id).unwrap().active_descendant,
        None
    );
}

#[test]
fn recycled_row_occupants_reject_stale_selection_and_focus_across_aba() {
    let (mut ui, mut tables, id) = Fixture::new().into_tester((120.0, 120.0));
    let surface = ui.root();
    let seat = SeatId::PRIMARY;
    let table = tables.get_mut(id).unwrap();
    table
        .table
        .set_rows(vec![Row::new("A"), Row::new("B")])
        .unwrap();
    let request = window_request([120.0, 10.5]);
    let a = table.table.window(request);
    reconcile(&mut ui.tree, table, &a);
    settle_and_audit(&mut ui, table);
    let key = row("A");
    let first = table.row_slot_token(&key).unwrap();
    let node = first.occupant().node;
    let action = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    assert_eq!(table.resolve_row_slot(&ui.tree, &key, first), Some(node));
    assert!(table.select_row_slot(&ui.tree, surface, seat, first, Modifiers::default()));
    assert!(ui.tree.set_focus_in(surface, node));

    let b = table.table.window(WindowRequest {
        scroll: [0.0, 10.5],
        ..request
    });
    reconcile(&mut ui.tree, table, &b);
    settle_and_audit(&mut ui, table);
    let second = table.row_slot_token(&row("B")).unwrap();
    assert_eq!(second.occupant().node, node);
    assert_ne!(first.occupant().epoch, second.occupant().epoch);
    assert!(!first.occupant().is_live_in(&ui.tree));
    assert_eq!(ui.tree.focused(), Some(id));
    assert_eq!(ui.tree.semantic_node(id).unwrap().active_descendant, None);
    assert!(table.take_scroll_offsets_in(&ui.tree).is_none());
    assert!(!table.select_row_slot(&ui.tree, surface, seat, first, Modifiers::default()));
    assert!(!table.handle_row_action(&ui.tree, surface, action));
    assert!(table.table.row_selection().contains("A"));
    assert!(!table.table.row_selection().contains("B"));
    assert!(!ui.tree.pseudo_state(node).contains(PseudoState::SELECTED));

    reconcile(&mut ui.tree, table, &a);
    assert_eq!(ui.tree.focused(), Some(id));
    let third = table.row_slot_token(&key).unwrap();
    assert_eq!(third.occupant().node, node);
    assert_ne!(third.occupant().epoch, first.occupant().epoch);
    assert_ne!(third.occupant().epoch, second.occupant().epoch);
    assert_eq!(table.resolve_row_slot(&ui.tree, &key, first), None);
    assert_eq!(table.resolve_row_slot(&ui.tree, &key, third), Some(node));
    assert!(!table.select_row_slot(&ui.tree, surface, seat, first, Modifiers::default()));
    assert!(!table.select_row_slot(&ui.tree, surface, seat, second, Modifiers::default()));
    assert!(!table.handle_row_action(&ui.tree, surface, action));
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(node));
    assert_eq!(
        ui.tree.semantic_node(id).unwrap().active_descendant,
        Some(node)
    );
    assert!(ui.tree.pseudo_state(node).contains(PseudoState::SELECTED));

    // Retire a staged slot before the post-layout focus commit.
    reconcile(&mut ui.tree, table, &b);
    settle_and_audit(&mut ui, table);
    reconcile(&mut ui.tree, table, &a);
    let staged = table.row_slot_token(&key).unwrap();
    assert!(ui.tree.retire_occupant(node).is_some());
    assert!(!staged.occupant().is_live_in(&ui.tree));
    settle_and_audit(&mut ui, table);
    assert_eq!(ui.tree.focused(), Some(id));
    assert_eq!(ui.tree.semantic_node(id).unwrap().active_descendant, None);
    assert!(!table.select_row_slot(&ui.tree, surface, seat, staged, Modifiers::default()));
}

#[test]
fn horizontal_cell_navigation_skips_disabled_cells_in_both_directions() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table.table.set_rows(vec![Row::new("a")]).unwrap();
    table
        .table
        .set_columns(
            ["first", "second", "third"]
                .map(|key| ColumnDef::new(key, 40.0))
                .into(),
        )
        .unwrap();
    let window = table.table.window(window_request([120.0, 24.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let [first, second, third] =
        ["first", "second", "third"].map(|column| table.cell_node(&cell("a", column)).unwrap());
    assert!(
        ui.tree
            .node_mut(second)
            .unwrap()
            .apply_property("disabled", &true.into())
    );
    assert!(ui.tree.set_focus_in(surface, first));
    for (direction, expected) in [(NavDirection::Right, third), (NavDirection::Left, first)] {
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(direction), Modifiers::default()),
            repeat: false,
        };
        assert!(table.handle_row_key(&mut ui.tree, &window, &event));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(ui.tree.focused(), Some(expected));
    }
}

#[test]
fn disabled_rows_and_cells_survive_a_filter_round_trip_offscreen() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    let mut start = Row::new("start");
    start.cells.insert("flag".into(), true.into());
    table
        .table
        .set_rows(vec![
            start,
            Row::new("disabled-row"),
            Row::new("disabled-cell"),
            Row::new("live"),
        ])
        .unwrap();
    set_columns(table, [("flag", 40.0)]);
    table.table.set_row_height(20.0);
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let show = |tree: &mut UiTree, table: &mut MountedTable, height| {
        mount_window(tree, table, window_request([120.0, height]))
    };
    show(&mut ui.tree, table, 80.0);
    ui.tree.set_pseudo_state(
        table.row_node(&row("disabled-row")).unwrap(),
        PseudoState::DISABLED,
        true,
    );
    ui.tree.set_pseudo_state(
        table.cell_node(&cell("disabled-cell", "flag")).unwrap(),
        PseudoState::DISABLED,
        true,
    );
    table.table.set_filters(vec![Filter::Equals {
        column: "flag".into(),
        value: true.into(),
    }]);
    show(&mut ui.tree, table, 20.0);
    table.table.set_filters(Vec::new());
    let window = show(&mut ui.tree, table, 20.0);
    assert!(table.row_node(&row("disabled-row")).is_none());
    assert!(table.cell_node(&cell("disabled-cell", "flag")).is_none());
    assert!(
        ui.tree
            .set_focus_in(surface, table.row_node(&row("start")).unwrap())
    );
    let select_all = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Character("a".into()),
            ui.tree.shortcut_platform().primary_modifiers(),
        ),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &window, &select_all));
    assert_eq!(table.table.row_selection_view().len(), 3);
    assert!(!table.table.row_selection_view().contains("disabled-row"));
    assert!(
        ui.tree
            .set_focus_in(surface, table.cell_node(&cell("start", "flag")).unwrap())
    );
    assert!(table.handle_row_key(
        &mut ui.tree,
        &window,
        &InputEvent::Navigate {
            direction: NavDirection::Down,
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        }
    ));
    let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
    assert_eq!(scroll[1], 60.0);

    table.table.refresh_bindings();
    let window = show(&mut ui.tree, table, 20.0);
    assert!(
        ui.tree
            .set_focus_in(surface, table.row_node(&row("start")).unwrap())
    );
    assert!(table.handle_row_key(&mut ui.tree, &window, &select_all));
    assert_eq!(table.table.row_selection_view().len(), 4);
}

#[test]
fn passive_cell_recycling_rebinds_active_descendant_and_recovers_both_axes() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["a", "b"].map(Row::new).into())
        .unwrap();
    table
        .table
        .set_columns(
            ["first", "second", "third"]
                .map(|key| ColumnDef::new(key, 40.0))
                .into(),
        )
        .unwrap();
    let request = window_request([40.0, 10.5]);
    let show = |tree: &mut UiTree, table: &mut MountedTable, scroll| {
        mount_window(tree, table, WindowRequest { scroll, ..request })
    };
    show(&mut ui.tree, table, [0.0, 0.0]);
    let first = cell("a", "first");
    let node = table.cell_node(&first).unwrap();
    assert!(ui.tree.set_focus_in(surface, node));
    show(&mut ui.tree, table, [80.0, 0.0]);
    assert!(table.cell_node(&first).is_none());
    assert_eq!(ui.tree.focused(), Some(ui.id));
    assert_eq!(
        ui.tree.semantic_node(ui.id).unwrap().active_descendant,
        None
    );
    assert_eq!(table.take_scroll_offsets_in(&ui.tree), None);

    show(&mut ui.tree, table, [0.0, 0.0]);
    let first_node = table.cell_node(&first);
    assert_eq!(ui.tree.focused(), first_node);
    assert_eq!(
        ui.tree.semantic_node(ui.id).unwrap().active_descendant,
        first_node
    );

    let away = show(&mut ui.tree, table, [80.0, 10.5]);
    let right = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Modifiers::default()),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &away, &right));
    let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
    assert_eq!(scroll, [40.0, 0.0]);
    show(&mut ui.tree, table, scroll);
    let second = table.cell_node(&cell("a", "second"));
    assert_eq!(ui.tree.focused(), second);
    assert_eq!(
        ui.tree.semantic_node(ui.id).unwrap().active_descendant,
        second
    );
}
