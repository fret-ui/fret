#[test]
fn select_all_and_two_primary_clicks_store_only_two_exceptions_at_100k() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    table
        .table
        .set_rows(
            (0..100_000)
                .map(|index| Row::new(index.to_string()))
                .collect(),
        )
        .unwrap();
    let window = mount_window(&mut ui.tree, table, window_request([120.0, 52.5]));
    assert!(
        ui.tree
            .set_focus_in(surface, table.row_node(&row("0")).unwrap())
    );
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    let event = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("a".into()), primary),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &window, &event));
    assert!(table.table.is_all_rows_selected_except());
    assert_eq!(
        table.table.row_selection().exceptions().unwrap().capacity(),
        0
    );
    assert_eq!(table.table.selected_row_count(), 100_000);
    for key in ["1", "2"] {
        let token = table.row_slot_token(&row(key)).unwrap();
        assert!(table.select_row_slot(&ui.tree, surface, SeatId::PRIMARY, token, primary));
        assert!(!table.table.is_row_selected(key));
    }
    assert_eq!(table.table.row_selection().exceptions().unwrap().len(), 2);
    assert_eq!(table.table.row_selection_view().len(), 99_998);
    assert!(table.table.is_row_selected("99999"));
    assert_eq!(
        table.table.selected_rows().take(2).collect::<Vec<_>>(),
        ["0", "3"]
    );
    reconcile(&mut ui.tree, table, &window);
    for (key, selected) in [("0", true), ("1", false), ("2", false)] {
        let node = table.row_node(&row(key)).unwrap();
        assert_eq!(
            ui.tree
                .semantic_flags(node)
                .contains(SemanticsFlags::SELECTED),
            selected
        );
    }
}

#[test]
fn programmatic_row_selection_respects_cached_disabled_rows() {
    let mut ui = Fixture::new();
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    mounted
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    mounted
        .table
        .set_rows(["A", "B", "C"].map(Row::new).into())
        .unwrap();
    let window = mount_window(&mut ui.tree, mounted, window_request([120.0, 52.5]));
    let disable = |tree: &mut UiTree, mounted: &MountedTable, key: &str| {
        tree.set_pseudo_state(
            mounted.row_node(&row(key)).unwrap(),
            PseudoState::DISABLED,
            true,
        );
    };
    disable(&mut ui.tree, mounted, "B");
    reconcile(&mut ui.tree, mounted, &window);
    let table = &mut mounted.table;
    assert!(!table.select_row("B", false, false));
    assert!(table.row_selection().cursor(SeatId::PRIMARY).is_none());
    assert!(table.select_row("A", false, false));
    assert!(table.select_row("C", true, false));
    assert!(!table.row_selection().contains("B"));
    assert!(table.select_all());
    assert!(!table.select_row("B", false, true));
    assert!(!table.select_row("B", true, false));
    assert!(table.row_selection().exceptions().unwrap().is_empty());
    assert_eq!(
        table
            .row_selection()
            .cursor(SeatId::PRIMARY)
            .unwrap()
            .anchor().map(|key| key.as_str()),
        Some("A")
    );
    assert!(!table.row_selection_view().contains("B"));

    disable(&mut ui.tree, mounted, "A");
    disable(&mut ui.tree, mounted, "C");
    reconcile(&mut ui.tree, mounted, &window);
    assert!(mounted.table.select_all());
    assert!(mounted.table.row_selection().is_all_except());
    assert!(
        mounted
            .table
            .row_selection()
            .cursor(SeatId::PRIMARY)
            .is_none()
    );
    assert!(mounted.table.row_selection_view().is_empty());
}

#[test]
fn native_cell_activation_selects_only_a_live_cell_occupant() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    set_columns(table, [("name", 100.0)]);
    table
        .table
        .set_rows(["A", "B"].map(Row::new).into())
        .unwrap();
    let request = window_request([120.0, 10.5]);
    let cell = |row: &str| CellKey {
        row: row.into(),
        column: "name".into(),
    };
    let first = table.table.window(request);
    reconcile(&mut ui.tree, table, &first);
    layout_and_settle(&mut ui.tree, table);
    let node = table.cell_node(&cell("A")).unwrap();
    let original = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    assert!(
        ui.tree
            .semantic_action_allowed(surface, node, original.action())
    );
    assert!(table.handle_row_action(&ui.tree, surface, original));
    assert!(table.table.cell_selected("A", "name"));
    assert!(table.table.row_selection().is_empty());
    reconcile(&mut ui.tree, table, &first);
    assert!(
        ui.tree
            .semantic_flags(node)
            .contains(SemanticsFlags::SELECTED)
    );

    let second = table.table.window(request.with_scroll([0.0, 10.5]));
    reconcile(&mut ui.tree, table, &second);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(table.cell_node(&cell("B")), Some(node));
    assert_ne!(ui.tree.semantics_id(node), original.semantics_id());
    assert!(!table.handle_row_action(&ui.tree, surface, original));
    assert!(table.table.cell_selected("A", "name"));
    let current = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    ui.tree.set_pseudo_state(node, PseudoState::DISABLED, true);
    assert!(!table.handle_row_action(&ui.tree, surface, current));
    ui.tree.set_pseudo_state(node, PseudoState::DISABLED, false);
    assert!(table.handle_row_action(&ui.tree, surface, current));
    assert_eq!(
        table.table.selected_cells().collect::<Vec<_>>(),
        [("B", "name")]
    );
}

#[test]
fn seats_extend_from_independent_anchors_and_skip_live_disabled_rows() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    table
        .table
        .set_rows(["A", "B", "C", "D"].map(Row::new).into())
        .unwrap();
    let window = table.table.window(window_request([120.0, 42.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let [a, b, c, d] = ["A", "B", "C", "D"].map(|key| table.row_node(&row(key)).unwrap());
    let primary = SeatId::PRIMARY;
    let secondary = SeatId(1);
    for (seat, key, node) in [(primary, "A", a), (secondary, "D", d)] {
        assert!(ui.tree.set_focus_for_seat(surface, seat, node));
        assert!(table.select_row_slot(
            &ui.tree,
            surface,
            seat,
            table.row_slot_token(&row(key)).unwrap(),
            Modifiers::default(),
        ));
    }
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let key = |direction| InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(direction), shift),
        repeat: false,
    };
    let selected = |table: &MountedTable| {
        let mut keys: Vec<_> = table
            .table
            .row_selection()
            .iter()
            .map(ToString::to_string)
            .collect();
        keys.sort();
        keys
    };
    assert!(table.handle_row_key_for_seat(
        &mut ui.tree,
        &window,
        primary,
        &key(NavDirection::Down)
    ));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(selected(table), ["A", "B"]);
    assert_eq!(ui.tree.focused_for_seat(primary), Some(b));

    assert!(table.handle_row_key_for_seat(
        &mut ui.tree,
        &window,
        secondary,
        &key(NavDirection::Up)
    ));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(selected(table), ["C", "D"]);
    assert_eq!(ui.tree.focused_for_seat(secondary), Some(c));

    // Change eligibility after the anchors are established, without a model update.
    assert!(ui.tree.set_focus_for_seat(surface, primary, a));
    ui.tree.set_pseudo_state(b, PseudoState::DISABLED, true);
    assert!(table.handle_row_key_for_seat(
        &mut ui.tree,
        &window,
        primary,
        &key(NavDirection::Down)
    ));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(selected(table), ["A", "C"]);
    assert_eq!(ui.tree.focused_for_seat(primary), Some(c));
    assert!(!ui.tree.pseudo_state(b).contains(PseudoState::SELECTED));
    assert!(
        !ui.tree
            .semantic_node(b)
            .unwrap()
            .flags
            .contains(SemanticsFlags::SELECTED)
    );
    assert!(!table.select_row_slot(
        &ui.tree,
        surface,
        primary,
        table.row_slot_token(&row("B")).unwrap(),
        shift
    ));
    assert!(!table.handle_row_action(
        &ui.tree,
        surface,
        SemanticActionRequest::new(&ui.tree, b, SemanticsActions::ACTIVATE, None)
    ));

    let selection = table.table.row_selection();
    assert_eq!(
        selection.cursor(primary).unwrap().anchor().map(|key| key.as_str()),
        Some("A")
    );
    assert_eq!(
        selection.cursor(secondary).unwrap().anchor().map(|key| key.as_str()),
        Some("D")
    );
    assert!(table.handle_row_key_for_seat(
        &mut ui.tree,
        &window,
        secondary,
        &key(NavDirection::Up)
    ));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(selected(table), ["A", "C", "D"]);
    assert_eq!(ui.tree.focused_for_seat(secondary), Some(a));
}

#[test]
fn armed_marquee_ignores_stale_terminations_before_crossing_slop() {
    use fret_core::input::{InputRoutingVerdict, PhysicalSequenceId, PointerSequenceKey};

    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["one", "two", "three"].map(Row::new).into())
        .unwrap();
    table.table.set_row_height(24.0);
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    mount_window(&mut ui.tree, table, window_request([120.0, 120.0]));
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let [old, live] = [1, 2].map(|serial| PointerSequenceKey {
        device: InputDeviceId::DEFAULT,
        pointer: id,
        button,
        sequence: PhysicalSequenceId(serial),
    });
    let mut send = |event: InputEvent, key| {
        let mut response = ui.tree.dispatch_with_pointer_sequence(
            surface,
            event.clone(),
            Default::default(),
            Default::default(),
            key,
        );
        let handled = table.handle_input(&mut ui.tree, &event, &mut response);
        (handled, response, ui.tree.pointer_capture(id))
    };
    let start = [20.0, 6.0];
    let end = [20.0, 54.0];
    let down = PointerPhase::Down(button).at(id, start);
    send(down.clone(), old);
    send(InputEvent::PointerCancel { id }, old);
    let (_, _, hit) = send(down, live);
    assert_ne!(hit.unwrap().target(), ui.id);
    for event in [
        PointerPhase::Up(button).at(id, start),
        InputEvent::PointerCancel { id },
    ] {
        let (handled, response, capture) = send(event, old);
        assert!(!handled);
        assert!(response.suppressed);
        assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        assert_eq!(capture, hit);
    }
    let (handled, _, capture) = send(PointerPhase::Move([0.0, 48.0]).at(id, end), live);
    assert!(handled);
    assert_eq!(capture.unwrap().target(), ui.id);
    assert!(send(PointerPhase::Up(button).at(id, end), live).0);
    assert!(table.marquee().is_none());
    assert!(table.table.row_selection().contains("three"));
}

#[test]
fn marquee_preview_cancels_when_the_pointer_device_changes_seats() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["one", "two", "three"].map(Row::new).into())
        .unwrap();
    table.table.set_row_height(24.0);
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    let window = table.table.window(window_request([120.0, 120.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let device = InputDeviceId(11);
    let send = |tree: &mut UiTree, table: &mut MountedTable, event: InputEvent| {
        let mut response = tree.dispatch_with_pointer_options(
            surface,
            event.clone(),
            Default::default(),
            PointerDispatchOptions::default().with(|options| options.device = Some(device)),
        );
        table.handle_input(tree, &event, &mut response);
    };
    let mouse = PointerId::Mouse;
    send(
        &mut ui.tree,
        table,
        PointerPhase::Down(PointerButton::Primary).at(mouse, [20.0, 6.0]),
    );
    send(
        &mut ui.tree,
        table,
        PointerPhase::Move([0.0, 48.0]).at(mouse, [20.0, 54.0]),
    );
    assert!(table.marquee().is_some());
    assert!(!table.table.row_selection().is_empty());
    ui.tree.set_pointer_device_seat(device, SeatId(8));
    send(
        &mut ui.tree,
        table,
        PointerPhase::Up(PointerButton::Primary).at(mouse, [20.0, 54.0]),
    );
    assert!(table.marquee().is_none());
    assert!(table.table.row_selection().is_empty());
    assert!(ui.tree.pointer_capture_for_device(device, mouse).is_none());
}

#[test]
fn table_drags_survive_ctrl_escape_and_ime_escape() {
    use fret_core::{FocusMode, NodeStyle, text::TextEditConfig};

    for resize in [false, true] {
        let mut ui = Fixture::new();
        let surface = ui.mounted.root();
        let divider = ui.divider;
        let table = ui.tables.get_mut(ui.id).unwrap();
        if resize {
            set_columns(table, [("name", 40.0)]);
            layout(&mut ui.tree, [120.0, 120.0]);
        } else {
            table
                .table
                .set_rows(["one", "two", "three"].map(Row::new).into())
                .unwrap();
            table.table.set_row_height(24.0);
            table
                .table
                .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
            mount_window(&mut ui.tree, table, window_request([120.0, 120.0]));
        }

        let mouse = PointerId::Mouse;
        let primary = PointerButton::Primary;
        let (start, end) = if resize {
            let bounds = ui.tree.bounds(divider).unwrap();
            let point = [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ];
            (point, [point[0] + 30.0, point[1]])
        } else {
            ([20.0, 6.0], [20.0, 54.0])
        };
        let send = |tree: &mut UiTree, table: &mut MountedTable, event: InputEvent, start: bool| {
            let mut response = tree.dispatch(surface, event.clone(), Default::default());
            let handled = if resize {
                table.handle_resize_input(
                    tree,
                    start.then_some((divider, "name")),
                    &event,
                    &mut response,
                )
            } else {
                table.handle_input(tree, &event, &mut response)
            };
            (handled, response.ime_owned)
        };
        assert_eq!(
            send(
                &mut ui.tree,
                table,
                PointerPhase::Down(primary).at(mouse, start),
                true
            ),
            (resize, false)
        );
        let delta = [end[0] - start[0], end[1] - start[1]];
        assert!(
            send(
                &mut ui.tree,
                table,
                PointerPhase::Move(delta).at(mouse, end),
                false
            )
            .0,
            "drag did not start (resize: {resize})"
        );
        let capture = ui.tree.pointer_capture(mouse).unwrap();
        assert_eq!(capture.target(), if resize { divider } else { ui.id });
        let escape = |ctrl| InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Escape,
                Modifiers {
                    ctrl,
                    ..Default::default()
                },
            ),
            repeat: false,
        };
        assert_eq!(
            send(&mut ui.tree, table, escape(true), false),
            (false, false)
        );
        assert_eq!(ui.tree.pointer_capture(mouse), Some(capture));

        let editor = ui
            .tree
            .spawn_child(
                surface,
                NodeKind::Text("".into()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        ui.tree
            .set_text_input(editor, Some(TextEditConfig::default()));
        assert!(ui.tree.set_focus_in(surface, editor));
        assert!(
            ui.tree
                .dispatch(
                    surface,
                    InputEvent::ImePreedit {
                        text: "あ".into(),
                        selection_utf16: None
                    },
                    Default::default()
                )
                .consumed
        );
        assert_eq!(
            send(&mut ui.tree, table, escape(false), false),
            (false, true)
        );
        assert_eq!(ui.tree.pointer_capture(mouse), Some(capture));
        if resize {
            assert_eq!(table.table.column("name").unwrap().size(), 70.0);
        } else {
            assert!(table.marquee().is_some());
        }

        assert!(
            send(
                &mut ui.tree,
                table,
                PointerPhase::Up(primary).at(mouse, end),
                false
            )
            .0
        );
        assert!(ui.tree.pointer_capture(mouse).is_none());
        if resize {
            assert_eq!(table.table.column("name").unwrap().size(), 70.0);
        } else {
            assert!(table.marquee().is_none());
            assert!(table.table.row_selection().contains("three"));
        }
    }
}

#[test]
fn virtual_cell_paging_reveals_the_same_column_and_extends_from_the_shift_anchor() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["a", "b", "c", "d", "e", "f"].map(Row::new).into())
        .unwrap();
    set_columns(table, [("name", 40.0), ("value", 40.0)]);
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    table.table.set_group_by(Some("group".into()));
    assert!(table.table.set_row_height(20.0));
    for (key, height) in [("b", 25.0), ("c", 10.0), ("d", 5.0)] {
        assert!(table.table.resize_row(key, Some(height)));
    }
    let request = WindowRequest::new([80.0, 60.0])
        .with_overscan([0, 1])
        .with_sticky_groups(true);
    let show = |tree: &mut UiTree, table: &mut MountedTable, scroll| {
        let window = table.table.window(request.with_scroll(scroll));
        table
            .reconcile_nodes(tree, &window, |tree, change| {
                let (node, disabled) = match change {
                    TableNodeChange::Row(PoolChange::Bind { key, node, .. }) => {
                        (node, key == &row("b"))
                    }
                    TableNodeChange::Cell(PoolChange::Bind { key, node, .. }) => {
                        (node, key == &cell("c", "value"))
                    }
                    _ => return,
                };
                let _ = tree
                    .node_mut(node)
                    .unwrap()
                    .apply_property("disabled", &disabled.into());
            })
            .unwrap();
        layout_and_settle(tree, table);
        window
    };
    let mut window = show(&mut ui.tree, table, [0.0, 0.0]);
    assert!(window.rows.iter().any(|row| row.sticky()));
    assert!(table.cell_node(&cell("d", "value")).is_none());
    for disabled in [
        table.row_node(&row("b")),
        table.cell_node(&cell("c", "value")),
    ] {
        assert!(
            ui.tree
                .semantic_flags(disabled.unwrap())
                .contains(SemanticsFlags::DISABLED)
        );
    }
    assert!(
        ui.tree
            .set_focus_in(surface, table.cell_node(&cell("a", "value")).unwrap())
    );

    for (key, shift, target, offset, selected) in [
        (KeyCode::PageDown, false, "d", 20.0, &[][..]),
        (KeyCode::PageUp, false, "a", 0.0, &[][..]),
        (KeyCode::PageDown, true, "d", 20.0, &["a", "d"][..]),
        (KeyCode::PageUp, true, "a", 0.0, &["a"][..]),
    ] {
        assert!(table.handle_row_key(
            &mut ui.tree,
            &window,
            &InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    key,
                    Modifiers {
                        shift,
                        ..Default::default()
                    }
                ),
                repeat: false,
            }
        ));
        assert_eq!(ui.tree.focused(), Some(ui.id));
        let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
        assert_eq!(scroll, [0.0, offset]);
        window = show(&mut ui.tree, table, scroll);
        let focused = table.cell_node(&cell(target, "value")).unwrap();
        assert_eq!(ui.tree.focused(), Some(focused));
        assert_eq!(
            ui.tree.semantic_node(ui.id).unwrap().active_descendant,
            Some(focused)
        );
        let mut selection: Vec<_> = table.table.selected_cells().collect();
        selection.sort_unstable();
        assert_eq!(
            selection,
            selected
                .iter()
                .map(|&row| (row, "value"))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn shift_ranges_skip_recycled_disabled_rows_and_cells_until_enabled() {
    for select_cells in [false, true] {
        let mut ui = Fixture::new();
        let surface = ui.mounted.root();
        let table = ui.tables.get_mut(ui.id).unwrap();
        table
            .table
            .set_rows(["a", "b", "c", "d"].map(Row::new).into())
            .unwrap();
        set_columns(table, [("value", 40.0)]);
        table
            .table
            .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
        assert!(table.table.set_row_height(20.0));
        let show = |tree: &mut UiTree, table: &mut MountedTable, offset, height| {
            let window = table.table.window(
                WindowRequest::new([40.0, height])
                    .with_scroll([0.0, offset])
                    .with_overscan([0, 0]),
            );
            table
                .reconcile_nodes(tree, &window, |tree, change| {
                    if let TableNodeChange::Row(PoolChange::Bind { node, .. })
                    | TableNodeChange::Cell(PoolChange::Bind { node, .. }) = change
                    {
                        tree.set_pseudo_state(node, PseudoState::DISABLED, false);
                    }
                })
                .unwrap();
            layout_and_settle(tree, table);
            window
        };
        let target = |table: &MountedTable, key| {
            if select_cells {
                table.cell_node(&cell(key, "value"))
            } else {
                table.row_node(&row(key))
            }
        };
        let skipped_head = if select_cells { "d" } else { "c" };
        for (disabled, head) in [(true, skipped_head), (false, "b")] {
            show(&mut ui.tree, table, 20.0, 40.0);
            ui.tree.set_pseudo_state(
                table.row_node(&row("b")).unwrap(),
                PseudoState::DISABLED,
                disabled,
            );
            ui.tree.set_pseudo_state(
                table.cell_node(&cell("c", "value")).unwrap(),
                PseudoState::DISABLED,
                disabled,
            );
            for key in [KeyCode::PageDown, KeyCode::Arrow(NavDirection::Down)] {
                let window = show(&mut ui.tree, table, 0.0, 20.0);
                assert!(table.row_node(&row("b")).is_none());
                assert!(table.cell_node(&cell("c", "value")).is_none());
                table.table.clear_selection();
                assert!(ui.tree.set_focus_in(surface, target(table, "a").unwrap()));
                assert!(table.handle_row_key(
                    &mut ui.tree,
                    &window,
                    &InputEvent::KeyDown {
                        stroke: KeyStroke::logical(
                            key,
                            Modifiers {
                                shift: true,
                                ..Default::default()
                            },
                        ),
                        repeat: false,
                    },
                ));

                let mut selected: Vec<_> = if select_cells {
                    table.table.selected_cells().map(|(row, _)| row).collect()
                } else {
                    table
                        .table
                        .row_selection()
                        .iter()
                        .map(|row| row.as_str())
                        .collect()
                };
                selected.sort_unstable();
                assert_eq!(selected, ["a", head]);
                let [_, offset] = table.take_scroll_offsets_in(&ui.tree).unwrap();
                show(&mut ui.tree, table, offset, 20.0);
                assert_eq!(ui.tree.focused(), Some(target(table, head).unwrap()));
            }
        }
    }
}

#[test]
fn fixed_header_selection_and_pool_traversal_follow_the_current_table_order() {
    let mut ui = Fixture::from_source(
        r#"@fret(1)

        component Viewport() wraps headless::DataTable {
            scroll_view(axis: .y, role: .box)
        }
        export component Main() {
            col(role: .table) {
                Viewport()
                row(role: .row) {
                    text("Name", role: .columnheader)
                    text("Rank", role: .columnheader)
                }
            }
        }
    "#,
    );
    let viewport = ui.divider;
    let header = ui.tree.children(ui.id)[1];
    let table = ui.tables.get_mut(viewport).unwrap();
    set_columns(table, [("name", 40.0), ("rank", 40.0)]);
    let ranked = |key, rank| {
        let mut record = Row::new(key);
        record.set_cell("rank".into(), UiValue::I64(rank));
        record
    };
    table
        .table
        .set_rows(vec![ranked("one", 1), ranked("two", 2)])
        .unwrap();
    assert!(table.table.select_cell("two", "rank", false, false));
    let request = window_request([80.0, 48.0]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    assert_eq!(ui.tree.children(ui.id), [header, viewport]);
    let position = |tree: &UiTree, node| tree.semantic_node(node).unwrap().position_in_set;
    assert_eq!(ui.tree.semantic_node(ui.id).unwrap().size_of_set, Some(3));
    assert_eq!(window.column_count(), 2);
    assert_eq!(position(&ui.tree, header), Some(1));
    assert_eq!(position(&ui.tree, ui.tree.children(header)[1]), Some(2));
    let first = table.row_node(&row("one")).unwrap();
    let second = table.row_node(&row("two")).unwrap();
    let selected = table.cell_node(&cell("two", "rank")).unwrap();
    let name = table.cell_node(&cell("two", "name")).unwrap();
    assert_eq!(position(&ui.tree, first), Some(2));
    assert!(
        ui.tree
            .semantic_node(selected)
            .unwrap()
            .flags
            .contains(SemanticsFlags::SELECTED)
    );

    table.table.set_sort(vec![SortColumn::new(
        "rank".into(),
        SortDirection::Descending,
    )]);
    assert!(table.table.move_column("rank", 0));
    let sorted = table.table.window(request);
    reconcile(&mut ui.tree, table, &sorted);
    assert_eq!(
        ui.tree.children(ui.tree.parent(first).unwrap()),
        [second, first]
    );
    assert_eq!(
        ui.tree.children(ui.tree.parent(selected).unwrap()),
        [selected, name]
    );
    assert_eq!(position(&ui.tree, second), Some(2));
    assert_eq!(position(&ui.tree, selected), Some(1));
}

#[test]
fn raw_shoulders_move_only_the_requesting_seats_row_once() {
    for (button, destination) in [(KeyCode::GamepadL1, 0), (KeyCode::GamepadR1, 2)] {
        let mut ui = Fixture::new();
        let surface = ui.mounted.root();
        let table = ui.tables.get_mut(ui.id).unwrap();
        table
            .table
            .set_rows(["a", "b", "c"].map(Row::new).into())
            .unwrap();
        let window = table.table.window(window_request([120.0, 80.0]));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        let seat = SeatId(2);
        let [a, b, c] = ["a", "b", "c"].map(|key| table.row_node(&row(key)).unwrap());
        assert!(ui.tree.set_focus_in(surface, a));
        assert!(ui.tree.set_focus_for_seat(surface, seat, b));
        let event = |pressed, repeat| InputEvent::GamepadButton {
            button: button.clone(),
            seat,
            pressed,
            repeat,
        };
        for input in [event(false, false), event(true, true)] {
            assert!(!table.handle_row_key(&mut ui.tree, &window, &input));
        }
        let target = if destination == 0 { a } else { c };
        ui.tree
            .set_pseudo_state(target, PseudoState::DISABLED, true);
        assert!(!table.handle_row_key(&mut ui.tree, &window, &event(true, false)));
        assert_eq!(*table.table.row_order()[1].key(), row("b"));
        ui.tree
            .set_pseudo_state(target, PseudoState::DISABLED, false);
        assert!(table.handle_row_key(&mut ui.tree, &window, &event(true, false)));
        assert_eq!(*table.table.row_order()[destination].key(), row("b"));
    }
}

#[test]
fn repeated_activation_preserves_row_selection_and_group_expansion() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    table
        .table
        .set_rows(["a", "b"].map(Row::new).into())
        .unwrap();
    set_columns(table, [("group", 40.0)]);
    let request = window_request([120.0, 80.0]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    ui.tree.set_focus(table.row_node(&row("a")));
    let event = |key, modifiers, repeat| InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, modifiers),
        repeat,
    };
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    for repeat in [false, true] {
        assert!(table.handle_row_key(
            &mut ui.tree,
            &window,
            &event(KeyCode::Space, primary, repeat)
        ));
        assert_eq!(table.table.row_selection_view().len(), 1);
    }
    assert!(table.handle_row_key(
        &mut ui.tree,
        &window,
        &event(
            KeyCode::Arrow(NavDirection::Down),
            Modifiers::default(),
            true
        )
    ));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), table.row_node(&row("b")));
    table.table.set_group_by(Some("group".into()));
    for (code, count) in [
        (KeyCode::Enter, 1),
        (KeyCode::Space, 3),
        (KeyCode::NumpadEnter, 1),
    ] {
        for repeat in [false, true] {
            let window = table.table.window(request);
            reconcile(&mut ui.tree, table, &window);
            layout_and_settle(&mut ui.tree, table);
            ui.tree
                .set_focus(table.row_node(window.rows[0].row().key()));
            assert!(table.handle_row_key(
                &mut ui.tree,
                &window,
                &event(code.clone(), Modifiers::default(), repeat)
            ));
            assert_eq!(table.table.window(request).rows.len(), count);
        }
    }
}

#[test]
fn paging_reverses_at_disabled_edges_without_crossing_the_anchor() {
    for cells in [false, true] {
        for forward in [false, true] {
            for blocked in 1..=3 {
                let mut ui = Fixture::new();
                let table = ui.tables.get_mut(ui.id).unwrap();
                let mut keys = ["a", "b", "c", "d", "e"];
                table.table.set_rows(keys.map(Row::new).into()).unwrap();
                set_columns(table, [("value", 40.0)]);
                table
                    .table
                    .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
                let window = table.table.window(window_request([120.0, 100.0]));
                reconcile(&mut ui.tree, table, &window);
                layout_and_settle(&mut ui.tree, table);
                if !forward {
                    keys.reverse();
                }
                let nodes = keys.map(|key| {
                    if cells {
                        table.cell_node(&cell(key, "value"))
                    } else {
                        table.row_node(&row(key))
                    }
                    .unwrap()
                });
                ui.tree.set_focus(Some(nodes[1]));
                for &node in &nodes[5 - blocked..] {
                    ui.tree.set_pseudo_state(node, PseudoState::DISABLED, true);
                }
                let code = if forward {
                    KeyCode::PageDown
                } else {
                    KeyCode::PageUp
                };
                let stroke = KeyStroke::logical(
                    code,
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                );
                assert!(table.handle_row_key(
                    &mut ui.tree,
                    &window,
                    &InputEvent::KeyDown {
                        stroke,
                        repeat: true
                    }
                ));
                reconcile(&mut ui.tree, table, &window);
                layout_and_settle(&mut ui.tree, table);
                assert_eq!(ui.tree.focused(), Some(nodes[4 - blocked]));
                let mut selected: Vec<_> = if cells {
                    table.table.selected_cells().map(|(row, _)| row).collect()
                } else {
                    table
                        .table
                        .row_selection()
                        .iter()
                        .map(|row| row.as_str())
                        .collect()
                };
                selected.sort_unstable();
                let mut expected = if blocked == 3 {
                    vec![]
                } else {
                    keys[1..5 - blocked].to_vec()
                };
                expected.sort_unstable();
                assert_eq!(selected, expected);
            }
        }
    }
}

#[test]
fn page_up_skips_a_disabled_group_for_rows_and_cells() {
    for cells in [false, true] {
        let mut ui = Fixture::new();
        let table = ui.tables.get_mut(ui.id).unwrap();
        table
            .table
            .set_rows(["a", "b", "c"].map(Row::new).into())
            .unwrap();
        set_columns(table, [("group", 40.0)]);
        table.table.set_group_by(Some("group".into()));
        let window = table.table.window(window_request([120.0, 100.0]));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        let group = table.row_node(window.rows[0].row().key()).unwrap();
        let target = |name| {
            if cells {
                table.cell_node(&cell(name, "group"))
            } else {
                table.row_node(&row(name))
            }
        };
        ui.tree.set_focus(target("c"));
        ui.tree.set_pseudo_state(group, PseudoState::DISABLED, true);
        let expected = target("a");
        let stroke = KeyStroke::logical(KeyCode::PageUp, Modifiers::default());
        assert!(table.handle_row_key(
            &mut ui.tree,
            &window,
            &InputEvent::KeyDown {
                stroke,
                repeat: false
            }
        ));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(ui.tree.focused(), expected);
    }
}

#[test]
fn paging_select_all_typeahead_and_reorder_share_the_projected_rows() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
    table
        .table
        .set_rows(["alpha", "bravo", "charlie", "delta"].map(Row::new).into())
        .unwrap();
    let request = window_request([120.0, 21.0]);
    let first = table.table.window(request);
    reconcile(&mut ui.tree, table, &first);
    ui.tree.set_focus(table.row_node(&row("alpha")));
    let key = |key, modifiers| InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, modifiers),
        repeat: false,
    };
    assert!(table.handle_row_key(
        &mut ui.tree,
        &first,
        &key(KeyCode::PageDown, Modifiers::default())
    ));
    let offset = table.take_scroll_request().unwrap();
    let page = table.table.window(request.with_scroll([0.0, offset]));
    reconcile(&mut ui.tree, table, &page);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), table.row_node(&row("charlie")));
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    assert!(table.handle_row_key(
        &mut ui.tree,
        &page,
        &key(KeyCode::Character("a".into()), primary)
    ));
    assert_eq!(table.table.row_selection_view().len(), 4);
    assert!(table.handle_row_key(&mut ui.tree, &page, &InputEvent::TextCommit("de".into())));
    let offset = table.take_scroll_request().unwrap();
    let end = table.table.window(request.with_scroll([0.0, offset]));
    reconcile(&mut ui.tree, table, &end);
    layout_and_settle(&mut ui.tree, table);
    let delta = table.row_node(&row("delta")).unwrap();
    assert_eq!(ui.tree.focused(), Some(delta));
    assert!(table.handle_row_key(
        &mut ui.tree,
        &end,
        &key(KeyCode::GamepadL1, Modifiers::default())
    ));
    assert_eq!(*table.table.row_order()[2].key(), row("delta"));
    let offset = table.take_scroll_request().unwrap();
    let reordered = table.table.window(request.with_scroll([0.0, offset]));
    reconcile(&mut ui.tree, table, &reordered);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), table.row_node(&row("delta")));
    assert!(table.handle_row_key(
        &mut ui.tree,
        &reordered,
        &key(
            KeyCode::Arrow(NavDirection::Up),
            Modifiers {
                alt: true,
                ..Default::default()
            }
        )
    ));
    assert_eq!(*table.table.row_order()[1].key(), row("delta"));
    assert!(ui.tree.set_focus_in(surface, ui.id));
    assert!(!table.handle_row_key(
        &mut ui.tree,
        &reordered,
        &InputEvent::Navigate {
            direction: NavDirection::Down,
            device: ActiveInputDevice::Gamepad,
            seat: SeatId(1)
        }
    ));
}

#[test]
fn table_typeahead_restarts_when_the_seat_is_reused() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let seat = SeatId(2);
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["start", "amber", "abacus", "blue"].map(Row::new).into())
        .unwrap();
    let window = table.table.window(window_request([120.0, 120.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    for (text, expected) in [("a", "amber"), ("b", "blue")] {
        assert!(
            ui.tree
                .set_focus_for_seat(surface, seat, table.row_node(&row("start")).unwrap())
        );
        assert!(table.handle_row_key_for_seat(
            &mut ui.tree,
            &window,
            seat,
            &InputEvent::TextCommit(text.into())
        ));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(
            ui.tree.focused_for_seat(seat),
            table.row_node(&row(expected))
        );
        ui.tree.retire_input_seat(seat);
    }
}

#[test]
fn cell_edges_and_primary_selection_follow_the_projected_grid() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["a", "b"].map(Row::new).into())
        .unwrap();
    table
        .table
        .set_columns(["x", "y"].map(|key| ColumnDef::new(key, 40.0)).into())
        .unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let window = table.table.window(window_request([120.0, 80.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let node = table.cell_node(&cell("b", "y")).unwrap();
    assert!(ui.tree.set_focus_in(ui.mounted.root(), node));
    for (key, primary, row, column, count) in [
        (KeyCode::Home, false, "b", "x", 0),
        (KeyCode::End, false, "b", "y", 0),
        (KeyCode::Home, true, "a", "x", 0),
        (KeyCode::Character("a".into()), true, "a", "x", 4),
        (KeyCode::Space, true, "a", "x", 3),
        (KeyCode::End, true, "b", "y", 3),
    ] {
        let toggle = key == KeyCode::Space;
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                key,
                if primary {
                    Modifiers::PRIMARY
                } else {
                    Modifiers::default()
                },
            ),
            repeat: false,
        };
        assert!(table.handle_row_key(&mut ui.tree, &window, &event));
        if toggle {
            assert!(table.handle_row_key(
                &mut ui.tree,
                &window,
                &InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Space, Modifiers::PRIMARY),
                    repeat: true,
                }
            ));
        }
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        assert_eq!(ui.tree.focused(), table.cell_node(&cell(row, column)));
        assert_eq!(table.table.selected_cells().count(), count);
    }
    assert!(!table.table.cell_selected("a", "x"));
}

#[test]
fn group_arrows_collapse_then_expand_the_focused_group() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_columns(vec![ColumnDef::new("group", 60.0)])
        .unwrap();
    table.table.set_rows(vec![Row::new("a")]).unwrap();
    table.table.set_group_by(Some("group".into()));
    for (direction, count) in [(NavDirection::Left, 1), (NavDirection::Right, 2)] {
        let window = table.table.window(window_request([120.0, 80.0]));
        reconcile(&mut ui.tree, table, &window);
        layout_and_settle(&mut ui.tree, table);
        let group = table.row_node(window.rows[0].row().key()).unwrap();
        assert!(ui.tree.set_focus_in(ui.mounted.root(), group));
        for repeat in [true, false] {
            let event = InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Arrow(direction), Modifiers::default()),
                repeat,
            };
            assert!(table.handle_row_key(&mut ui.tree, &window, &event));
            assert_eq!(
                table.table.window(window_request([120.0, 80.0])).rows.len(),
                if repeat { window.rows.len() } else { count }
            );
        }
    }
}

#[test]
fn pending_group_focus_survives_keyboard_collapse() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    set_columns(table, [("group", 60.0)]);
    table.table.set_rows(vec![Row::new("a")]).unwrap();
    table.table.set_group_by(Some("group".into()));
    let request = window_request([120.0, 80.0]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let group = window.rows[0].row().key().clone();
    assert!(table.focus_item(
        &mut ui.tree,
        ui.mounted.root(),
        SeatId::PRIMARY,
        group.clone(),
        &window
    ));
    assert_eq!(ui.tree.focused(), Some(ui.id));
    let collapse = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Left), Modifiers::default()),
        repeat: false,
    };
    assert!(table.handle_row_key(&mut ui.tree, &window, &collapse));
    let collapsed = table.table.window(request);
    assert_eq!(collapsed.rows.len(), 1);
    reconcile(&mut ui.tree, table, &collapsed);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), Some(table.row_node(&group).unwrap()));
}

#[test]
fn virtual_ctrl_a_and_shift_to_last_cell_are_bounded_on_a_hundred_million_cells() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_columns(
            (0..1000)
                .map(|i| ColumnDef::new(i.to_string(), 40.0))
                .collect(),
        )
        .unwrap();
    table
        .table
        .set_rows((0..100_000).map(|i| Row::new(i.to_string())).collect())
        .unwrap();
    table
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let window = table.table.window(window_request([120.0, 80.0]));
    reconcile(&mut ui.tree, table, &window);
    layout_and_settle(&mut ui.tree, table);
    let first = table.cell_node(&cell("0", "0")).unwrap();
    assert!(ui.tree.set_focus_in(ui.mounted.root(), first));
    ui.tree.set_pseudo_state(
        table.cell_node(&cell("0", "1")).unwrap(),
        PseudoState::DISABLED,
        true,
    );
    ui.tree.set_pseudo_state(
        table.row_node(&row("1")).unwrap(),
        PseudoState::DISABLED,
        true,
    );
    let all = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("a".into()), Modifiers::PRIMARY),
        repeat: false,
    };
    let start = std::time::Instant::now();
    assert!(table.handle_row_key(&mut ui.tree, &window, &all));
    assert_eq!(
        table.table.selected_cells().take(2).collect::<Vec<_>>(),
        [("0", "0"), ("0", "2")]
    );
    assert_eq!(table.table.selected_cells().count(), 99_998_999);
    assert!(!table.table.cell_selected("1", "999"));
    assert!(table.table.cell_selected("99999", "999"));
    for expected in [false, true] {
        assert!(table.table.select_cell("0", "0", false, true));
        assert_eq!(table.table.cell_selected("0", "0"), expected);
        assert_eq!(
            table.table.selected_cells().count(),
            99_998_998 + usize::from(expected)
        );
    }
    assert!(table.table.select_cell("99999", "999", true, false));
    assert!(table.table.cell_selected("50000", "500"));
    assert!(table.table.select_cell("2", "3", false, false));
    assert_eq!(
        table.table.selected_cells().collect::<Vec<_>>(),
        [("2", "3")]
    );
    assert!(table.handle_row_key(&mut ui.tree, &window, &all));
    table.table.clear_selection();
    assert!(table.table.selected_cells().next().is_none());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn measured_middle_cell_anchor_survives_sort_filter_collapse_recycle_and_shift_page() {
    for sticky_groups in [false, true] {
        let mut ui = Fixture::new();
        let surface = ui.mounted.root();
        let table = ui.tables.get_mut(ui.id).unwrap();
        set_columns(table, [("left", 40.), ("middle", 40.), ("right", 40.)]);
        table
            .table
            .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
        table.table.set_row_height(20.);
        table.table.set_measure_row_heights(true);
        table
            .table
            .set_rows(
                ('a'..='z')
                    .map(|letter| {
                        let mut record = Row::new(letter.to_string());
                        record.set_cell("group".into(), UiValue::Bool(letter > 'b'));
                        record.set_cell("keep".into(), UiValue::Bool(!matches!(letter, 'b' | 'f')));
                        record.set_cell(
                            "middle".into(),
                            UiValue::I64(if letter == 'c' { 999 } else { letter as i64 }),
                        );
                        record
                    })
                    .collect(),
            )
            .unwrap();
        table.table.set_group_by(Some("group".into()));
        let request = WindowRequest::new([120., 60.]).with_sticky_groups(sticky_groups);
        // A measured cell has natural height. Give its focus target content even
        // when an explicit whole-row report supplies the final band height.
        let bind = |tree: &mut UiTree, table: &mut MountedTable, window: &TableWindow| {
            table
                .reconcile_nodes(tree, window, |tree, event| {
                    if let TableNodeChange::Cell(PoolChange::Bind { node, .. }) = event {
                        tree.node_mut(node)
                            .unwrap()
                            .edit_style(|style| {
                                style.min_height = fret_core::layout::Length::Px(10.)
                            })
                            .unwrap();
                    }
                })
                .unwrap();
        };
        let initial = table.table.window(request.with_overscan([0, 12]));
        bind(&mut ui.tree, table, &initial);
        let first_group = initial.rows[0].row().key().clone();
        for (key, height) in [("a", 42.), ("e", 30.), ("g", 24.), ("h", 18.)] {
            let token = table.row_measurement_token(&row(key)).unwrap();
            assert!(table.report_row_height(&ui.tree, token, height));
        }
        let show = |tree: &mut UiTree, table: &mut MountedTable, key: &str| {
            let index = table
                .table
                .row_order()
                .iter()
                .position(|r| *r.key() == row(key))
                .unwrap();
            let y = table
                .table
                .engine()
                .row_axis()
                .prefix(index as u64)
                .unwrap()
                .to_logical_f64();
            let scroll = [0., y - if sticky_groups { 20. } else { 0. }];
            let window = table.table.window_at(request.with_scroll(scroll));
            bind(tree, table, &window);
            layout_and_settle(tree, table);
            assert_eq!(window.columns[1].index(), 1);
            assert_eq!(window.columns[1].key(), "middle");
            window
        };
        let first = show(&mut ui.tree, table, "a");
        assert_eq!(
            first
                .rows
                .iter()
                .find(|r| *r.row().key() == row("a"))
                .unwrap()
                .height(),
            42.
        );
        show(&mut ui.tree, table, "e");
        assert!(
            ui.tree
                .set_focus_in(surface, table.cell_node(&cell("e", "middle")).unwrap())
        );
        // A different anchor prevents silently reseeding the range from focus.
        assert!(table.table.select_cell("d", "middle", false, false));
        let check = |tree: &UiTree, table: &MountedTable, key: &str| {
            let target = table.cell_node(&cell(key, "middle")).unwrap();
            assert_eq!(tree.focused(), Some(target));
            assert_eq!(
                table.table.cell_selection_anchor(SeatId::PRIMARY),
                Some(&cell("d", "middle"))
            );
        };
        check(&ui.tree, table, "e");
        let mut rebuilds = Vec::new();
        for (step, rank) in [5, 4, 3].into_iter().enumerate() {
            let cost = allocation_counter::measure(|| {
                match step {
                    0 => table.table.set_sort(vec![SortColumn::new(
                        "middle".into(),
                        SortDirection::Ascending,
                    )]),
                    1 => table.table.set_filters(vec![Filter::Equals {
                        column: "keep".into(),
                        value: UiValue::Bool(true),
                    }]),
                    _ => assert!(table.table.set_expanded(first_group.clone(), false)),
                }
                assert_eq!(*table.table.row_order()[rank].key(), row("e"));
            });
            rebuilds.push(cost.count_total);
            let window = show(&mut ui.tree, table, "e");
            assert_eq!(
                window
                    .rows
                    .iter()
                    .find(|r| *r.row().key() == row("e"))
                    .unwrap()
                    .height(),
                30.
            );
            check(&ui.tree, table, "e");
            assert_eq!(
                table.table.selected_cells().collect::<Vec<_>>(),
                [("d", "middle")]
            );
        }
        let token = table.row_slot_token(&row("e")).unwrap();
        let away = show(&mut ui.tree, table, "s");
        assert!(table.resolve_row_slot(&ui.tree, &row("e"), token).is_none());
        assert!(table.cell_node(&cell("e", "middle")).is_none());
        assert_eq!(ui.tree.focused(), Some(ui.id));
        assert_eq!(
            table.table.cell_selection_anchor(SeatId::PRIMARY),
            Some(&cell("d", "middle"))
        );
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::PageDown,
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        };
        assert!(table.handle_row_key(&mut ui.tree, &away, &event));
        let scroll = table.take_scroll_offsets_in(&ui.tree).unwrap();
        let page = table.table.window_at(request.with_scroll(scroll));
        bind(&mut ui.tree, table, &page);
        layout_and_settle(&mut ui.tree, table);
        // From e, 40px falls inside g (30..54) and 60px inside h (54..72).
        // Uniform 20px bands would land on h and i respectively.
        let target = if sticky_groups { "g" } else { "h" };
        check(&ui.tree, table, target);
        let selected = |table: &MountedTable| {
            let mut keys = table.table.selected_cells().collect::<Vec<_>>();
            keys.sort_unstable();
            let mut expected = vec![("d", "middle"), ("e", "middle"), ("g", "middle")];
            if !sticky_groups {
                expected.push(("h", "middle"));
            }
            assert_eq!(keys, expected);
        };
        selected(table);
        table.table.set_filters(vec![]);
        show(&mut ui.tree, table, target);
        check(&ui.tree, table, target);
        selected(table);
        assert!(!table.table.cell_selected("f", "middle"));
        for (key, height) in [("e", 30), ("g", 24), ("h", 18)] {
            let index = table
                .table
                .row_order()
                .iter()
                .position(|r| *r.key() == row(key))
                .unwrap();
            assert_eq!(
                table.table.engine().row_axis().height_at(index as u64),
                Some(height * fret_table::gridloom_core::SUBPX_PER_PX),
                "restored {key}"
            );
        }
        let mut buffers = fret_table::TableWindowBuffers::default();
        let mut plan = |offset| {
            table
                .table
                .window_at_into(request.with_scroll([0., offset]), &mut buffers);
        };
        plan(101.);
        let steady = allocation_counter::measure(|| {
            plan(101.);
            plan(102.);
        });
        assert_eq!(steady.count_total, 0, "{steady:?}, rebuilds={rebuilds:?}");
        assert!(rebuilds.iter().all(|&cost| cost > steady.count_total));
    }
}

#[test]
fn rtl_marquee_preserves_the_gap_between_pinned_and_center_columns() {
    use fret_core::layout::Direction;
    use fret_table::{MarqueeTarget, TableMarquee};

    let mut ui = Fixture::new();
    ui.tree.set_root_language(Direction::Rtl, None);
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    set_columns(mounted, [("L", 40.), ("A", 40.), ("B", 40.)]);
    mounted.table.set_column_pin("L", ColumnPin::Left);
    mounted.table.set_rows(vec![Row::new("row")]).unwrap();
    mounted
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let window = mounted.window(&ui.tree, window_request([120., 60.]));
    let table = &mut mounted.table;
    let drag = TableMarquee::new(
        MarqueeTarget::Cells,
        window.content_point([1., 1.]),
        window.content_point([79., 9.]),
    );
    table.preview_marquee(SeatId::PRIMARY, drag);
    for step in 0..3 {
        if step == 1 {
            table.finish_marquee(SeatId::PRIMARY, drag.target());
        } else if step == 2 {
            assert!(table.move_column("B", 1));
        }
        assert!(table.cell_selected("row", "L"));
        assert!(table.cell_selected("row", "B"));
        assert!(!table.cell_selected("row", "A"));
        assert_eq!(table.selected_cell_count(), 2);
        let mut selected = table.selected_cells().collect::<Vec<_>>();
        selected.sort_unstable();
        assert_eq!(selected, [("row", "B"), ("row", "L")]);
    }
}

#[test]
fn cell_drag_checks_live_vetoes_and_cached_disabled_rows_and_cells() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    set_columns(mounted, [("x", 40.), ("y", 40.), ("z", 40.)]);
    mounted
        .table
        .set_rows(["a", "b", "c", "d"].map(Row::new).into())
        .unwrap();
    mounted
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    mounted.table.set_row_height(24.);
    let window = mount_window(&mut ui.tree, mounted, window_request([120., 96.]));
    assert!(mounted.table.select_all());
    assert_eq!(mounted.table.selected_row_count(), 4);
    let disabled_row = mounted.row_node(&row("b")).unwrap();
    let disabled_cell = mounted.cell_node(&cell("c", "y")).unwrap();
    ui.tree
        .set_pseudo_state(disabled_row, PseudoState::DISABLED, true);
    ui.tree
        .set_pseudo_state(disabled_cell, PseudoState::DISABLED, true);
    // No reconciliation before dispatch: only the live access check knows these vetoes.
    let mouse = PointerId::Mouse;
    for phase in [
        PointerPhase::Down(PointerButton::Primary).at(mouse, [20., 6.]),
        PointerPhase::Move([90., 80.]).at(mouse, [110., 86.]),
        PointerPhase::Up(PointerButton::Primary).at(mouse, [110., 86.]),
    ] {
        let mut response = ui.tree.dispatch(surface, phase.clone(), Default::default());
        mounted.handle_input(&mut ui.tree, &phase, &mut response);
    }
    assert_eq!(mounted.table.selected_cell_count(), 8);
    assert!(!mounted.table.cell_selected("b", "x"));
    assert!(!mounted.table.cell_selected("c", "y"));
    reconcile(&mut ui.tree, mounted, &window);
    assert_eq!(mounted.table.selected_row_count(), 3);
    let full = TableMarquee::new(MarqueeTarget::Cells, [0., 0.], [120., 96.]);
    mounted.table.preview_marquee(SeatId(2), full);
    assert_eq!(mounted.table.selected_cell_count(), 8);
    assert!(mounted.table.select_cell("a", "x", false, true));
    assert_eq!(mounted.table.selected_cell_count(), 7);
    assert_eq!(mounted.table.selected_cells().collect::<Vec<_>>().len(), 7);
    mounted.table.cancel_marquee(SeatId(2), full.target());
    assert_eq!(mounted.table.selected_cell_count(), 7);
    ui.tree
        .set_pseudo_state(disabled_row, PseudoState::DISABLED, false);
    ui.tree
        .set_pseudo_state(disabled_cell, PseudoState::DISABLED, false);
    reconcile(&mut ui.tree, mounted, &window);
    assert_eq!(mounted.table.selected_row_count(), 4);
    mounted.table.select_marquee(full, true);
    assert_eq!(mounted.table.selected_cell_count(), 12);
    assert_eq!(mounted.table.selected_cells().collect::<Vec<_>>().len(), 12);
}

#[test]
fn committing_a_drag_keeps_the_same_vetoes_after_slot_recycling() {
    for scroll in [false, true] {
        let mut ui = Fixture::new();
        let surface = ui.mounted.root();
        let mounted = ui.tables.get_mut(ui.id).unwrap();
        set_columns(mounted, [("x", 40.), ("y", 40.)]);
        mounted
            .table
            .set_rows(["a", "b", "c", "d", "e", "f"].map(Row::new).into())
            .unwrap();
        mounted
            .table
            .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
        mounted.table.set_row_height(20.);
        let height = if scroll { 60. } else { 120. };
        let request = WindowRequest::new([80., height]).with_overscan([0, 0]);
        let first = mount_window(&mut ui.tree, mounted, request);
        let row_node = mounted.row_node(&row("b")).unwrap();
        let cell_node = mounted.cell_node(&cell("c", "y")).unwrap();
        ui.tree
            .set_pseudo_state(row_node, PseudoState::DISABLED, true);
        ui.tree
            .set_pseudo_state(cell_node, PseudoState::DISABLED, true);
        reconcile(&mut ui.tree, mounted, &first);
        let mouse = PointerId::Mouse;
        let end = [70., height as f32 - 5.];
        for phase in [
            PointerPhase::Down(PointerButton::Primary).at(mouse, [10., 5.]),
            PointerPhase::Move([60., end[1] - 5.]).at(mouse, end),
        ] {
            let mut response = ui.tree.dispatch(surface, phase.clone(), Default::default());
            mounted.handle_input(&mut ui.tree, &phase, &mut response);
        }
        assert!(mounted.marquee().is_some());
        if scroll {
            let last = mounted.table.window(request.with_scroll([0., 60.]));
            mounted
                .reconcile_nodes(&mut ui.tree, &last, |tree, change| {
                    if let TableNodeChange::Row(PoolChange::Bind { node, .. })
                    | TableNodeChange::Cell(PoolChange::Bind { node, .. }) = change
                    {
                        tree.set_pseudo_state(node, PseudoState::DISABLED, false);
                    }
                })
                .unwrap();
            layout_and_settle(&mut ui.tree, mounted);
            assert!(mounted.row_node(&row("b")).is_none());
            assert!(mounted.cell_node(&cell("c", "y")).is_none());
        }
        let up = PointerPhase::Up(PointerButton::Primary).at(mouse, end);
        let mut response = ui.tree.dispatch(surface, up.clone(), Default::default());
        mounted.handle_input(&mut ui.tree, &up, &mut response);
        assert_eq!(mounted.table.selected_cell_count(), 9);
        reconcile(&mut ui.tree, mounted, &first);
        for node in [
            mounted.row_node(&row("b")).unwrap(),
            mounted.cell_node(&cell("c", "y")).unwrap(),
        ] {
            ui.tree.set_pseudo_state(node, PseudoState::DISABLED, false);
        }
        reconcile(&mut ui.tree, mounted, &first);
        assert_eq!(mounted.table.selected_cell_count(), 9, "scroll={scroll}");
        assert_eq!(mounted.table.selected_cells().collect::<Vec<_>>().len(), 9);
        assert!(!mounted.table.cell_selected("b", "x"));
        assert!(!mounted.table.cell_selected("c", "y"));
        assert!(mounted.table.select_cell("b", "x", false, true));
        assert!(mounted.table.select_cell("c", "y", false, true));
        assert_eq!(mounted.table.selected_cell_count(), 11);
    }
}

#[test]
fn live_reenable_accepts_activation_and_toggle_before_reconciliation() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    set_columns(mounted, [("x", 40.)]);
    mounted.table.set_rows(vec![Row::new("a")]).unwrap();
    mounted
        .table
        .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let window = mount_window(&mut ui.tree, mounted, window_request([80., 40.]));
    let key = cell("a", "x");
    let node = mounted.cell_node(&key).unwrap();
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    for disabled in [node, mounted.row_node(&row("a")).unwrap()] {
        for toggle in [false, true] {
            ui.tree
                .set_pseudo_state(disabled, PseudoState::DISABLED, true);
            reconcile(&mut ui.tree, mounted, &window);
            assert!(!mounted.table.select_cell("a", "x", false, false));
            ui.tree
                .set_pseudo_state(disabled, PseudoState::DISABLED, false);
            if toggle {
                assert!(ui.tree.set_focus_in(surface, node));
                let event = InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Space, primary),
                    repeat: false,
                };
                assert!(mounted.handle_row_key(&mut ui.tree, &window, &event));
            } else {
                let action =
                    SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
                assert!(mounted.handle_row_action(&ui.tree, surface, action));
            }
            assert_eq!(mounted.table.cell_selected("a", "x"), !toggle);
        }
    }
    mounted.table.set_disabled_cells([key]);
    let action = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    assert!(!mounted.handle_row_action(&ui.tree, surface, action));
}
