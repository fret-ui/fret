#[test]
fn virtual_nodes_preserve_surviving_keys_and_rebind_reused_cells() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(vec![Row::new("one"), Row::new("two"), Row::new("three")])
        .unwrap();
    set_columns(table, [("name", 40.0), ("value", 40.0)]);
    let request = window_request([40.0, 21.0]);
    let first = table.table.window(request);
    reconcile(&mut ui.tree, table, &first);
    assert_eq!(ui.tree.semantic_node(ui.id).unwrap().size_of_set, Some(3));
    let stable_row = table.row_node(&row("two")).unwrap();
    let stable_cell = table.cell_node(&cell("two", "name")).unwrap();
    let reused_cell = table.cell_node(&cell("one", "name")).unwrap();
    let position = |tree: &UiTree, node, role| {
        let sem = tree.semantic_node(node).unwrap();
        assert_eq!(sem.role, role);
        (sem.position_in_set, sem.size_of_set)
    };
    assert_eq!(
        position(&ui.tree, stable_row, SemanticsRole::Row),
        (Some(2), Some(2))
    );
    assert_eq!(
        position(&ui.tree, stable_cell, SemanticsRole::Cell),
        (Some(1), None)
    );
    let live_count = ui.tree.len();
    let second = table.table.window(WindowRequest {
        scroll: [0.0, 10.5],
        ..request
    });
    let mut rebinds = 0;
    table
        .reconcile_nodes(&mut ui.tree, &second, |_, event| {
            if let TableNodeChange::Cell(PoolChange::Bind {
                key,
                node,
                previous,
            }) = event
            {
                assert_eq!(previous, Some(&cell("one", "name")));
                assert_eq!(key, &cell("three", "name"));
                assert_eq!(node, reused_cell);
                rebinds += 1;
            }
        })
        .unwrap();
    assert_eq!(rebinds, 1);
    assert_eq!(ui.tree.len(), live_count);
    assert_eq!(table.row_node(&row("two")), Some(stable_row));
    assert_eq!(table.cell_node(&cell("two", "name")), Some(stable_cell));
    let third = table.row_node(&row("three")).unwrap();
    assert_eq!(
        position(&ui.tree, third, SemanticsRole::Row),
        (Some(3), Some(2))
    );

    let moved = table.table.window(WindowRequest {
        scroll: [40.0, 10.5],
        ..request
    });
    reconcile(&mut ui.tree, table, &moved);
    assert_eq!(ui.tree.len(), live_count);
    assert!(table.cell_node(&cell("two", "name")).is_none());
    let current = table.cell_node(&cell("two", "value")).unwrap();
    let identity = ui.tree.semantics_id(current);
    assert_eq!(through_clip(&ui.tree, current), Some(stable_row));
    assert_eq!(
        position(&ui.tree, current, SemanticsRole::Cell),
        (Some(2), None)
    );

    table
        .table
        .set_rows(["new", "one", "two", "three"].map(Row::new).into())
        .unwrap();
    assert!(table.table.set_column_visible("name", false));
    let changed = table.table.window(WindowRequest {
        scroll: [0.0, 21.0],
        ..request
    });
    let mut refreshed = 0;
    table
        .reconcile_nodes(&mut ui.tree, &changed, |_, event| match event {
            TableNodeChange::Row(PoolChange::Bind { key, previous, .. }) => {
                assert_eq!(previous, Some(key))
            }
            TableNodeChange::Cell(PoolChange::Bind { key, previous, .. }) => {
                assert_eq!(previous, Some(key));
                refreshed += 1;
            }
            _ => panic!("the window's keys survived"),
        })
        .unwrap();
    assert_eq!(refreshed, 2);
    assert_eq!(table.row_node(&row("two")), Some(stable_row));
    assert_eq!(table.cell_node(&cell("two", "value")), Some(current));
    assert_eq!(ui.tree.semantics_id(current), identity);
    assert_eq!(ui.tree.semantic_node(ui.id).unwrap().size_of_set, Some(4));
    assert_eq!(
        position(&ui.tree, stable_row, SemanticsRole::Row),
        (Some(3), Some(1))
    );
    assert_eq!(
        position(&ui.tree, current, SemanticsRole::Cell),
        (Some(1), None)
    );
}

#[test]
fn virtual_cells_survive_reshapes_and_are_removed_before_their_rows() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(["one", "two", "three"].map(Row::new).into())
        .unwrap();
    table
        .table
        .set_columns(
            ["name", "value", "unit"]
                .map(|key| ColumnDef::new(key, 40.0))
                .into(),
        )
        .unwrap();
    let before = table.table.window(window_request([40.0, 31.5]));
    let mut old = Vec::new();
    table
        .reconcile_nodes(&mut ui.tree, &before, |tree, change| {
            if let TableNodeChange::Cell(PoolChange::Bind { node, .. }) = change {
                let child = tree.spawn(NodeKind::Box, Default::default());
                tree.append_child(node, child).unwrap();
                old.push((node, child));
            }
        })
        .unwrap();
    assert_eq!(old.len(), 3);
    let remaining_row = table.row_node(&row("one")).unwrap();
    let after = table.table.window(window_request([120.0, 10.5]));
    let mut rebound = 0;
    table
        .reconcile_nodes(&mut ui.tree, &after, |tree, change| match change {
            TableNodeChange::Cell(PoolChange::Bind {
                node,
                previous: Some(_),
                ..
            }) => {
                assert!(
                    old.iter()
                        .any(|&(cell, child)| cell == node && tree.parent(child) == Some(node))
                );
                assert_eq!(through_clip(tree, node), Some(remaining_row));
                rebound += 1;
            }
            TableNodeChange::Cell(
                PoolChange::Bind { previous: None, .. } | PoolChange::Remove { .. },
            ) => {
                panic!("a 3×1 to 1×3 window should reuse all cells");
            }
            _ => {}
        })
        .unwrap();
    assert_eq!(rebound, 2);
    for column in ["name", "value", "unit"] {
        let node = table.cell_node(&cell("one", column)).unwrap();
        assert_eq!(through_clip(&ui.tree, node), Some(remaining_row));
    }
    let empty = table.table.window(window_request([0.0, 0.0]));
    let mut removed = 0;
    table
        .reconcile_nodes(&mut ui.tree, &empty, |tree, change| match change {
            TableNodeChange::Cell(PoolChange::Remove { node, .. }) => {
                assert!(
                    old.iter()
                        .any(|&(cell, child)| cell == node && tree.parent(child) == Some(node))
                );
                removed += 1;
            }
            TableNodeChange::Row(PoolChange::Remove { .. }) => assert_eq!(removed, 3),
            _ => {}
        })
        .unwrap();
    assert_eq!(removed, 3);
    assert!(
        old.iter()
            .all(|&(node, child)| ui.tree.kind(node).is_none() && ui.tree.kind(child).is_none())
    );
}

#[test]
fn recycling_a_data_row_for_a_group_does_not_delete_a_recycled_cell() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_columns([ColumnDef::new("name", 40.0)].into())
        .unwrap();
    let request = window_request([40.0, 21.0]);
    table.table.set_rows([Row::new("one")].into()).unwrap();
    let before = table.table.window(request);
    reconcile(&mut ui.tree, table, &before);
    let old_row = table.row_node(&row("one")).unwrap();
    let old_cell = table.cell_node(&cell("one", "name")).unwrap();
    let child = ui.tree.spawn(NodeKind::Box, Default::default());
    ui.tree.append_child(old_cell, child).unwrap();
    ui.tree
        .node_mut(old_cell)
        .and_then(|mut node| node.set_text("Old"))
        .unwrap();
    let style = ui
        .tree
        .style(old_cell)
        .unwrap()
        .with(|style| style.focus_mode = fret_core::FocusMode::All);
    ui.tree
        .node_mut(old_cell)
        .unwrap()
        .set_style(style)
        .unwrap();
    ui.tree.set_text_input(old_cell, Some(Default::default()));

    table.table.set_rows([Row::new("two")].into()).unwrap();
    table.table.set_group_by(Some("group".into()));
    let after = table.table.window(request);
    assert_eq!(after.rows.len(), 2);
    table
        .reconcile_nodes(&mut ui.tree, &after, |tree, change| match change {
            TableNodeChange::Row(PoolChange::Bind {
                key: TableRowKey::Group { .. },
                node,
                previous: Some(_),
            }) => {
                assert_eq!(node, old_row);
                while let Some(&child) = tree.children(node).first() {
                    let _ = tree.remove_subtree(child);
                }
                tree.set_focus(Some(old_cell));
                assert!(tree.is_text_editing(old_cell));
            }
            TableNodeChange::Cell(PoolChange::Bind {
                node,
                previous: Some(_),
                ..
            }) => {
                assert_eq!(node, old_cell);
                assert!(!tree.is_text_editing(node));
                assert!(tree.node_mut(node).is_ok_and(|mut node| {
                    node.apply_property("value", &UiValue::Str("New".into()))
                }));
            }
            _ => {}
        })
        .unwrap();
    assert_eq!(table.cell_node(&cell("two", "name")), Some(old_cell));
    assert_eq!(ui.tree.parent(child), Some(old_cell));
    assert_eq!(
        through_clip(&ui.tree, old_cell),
        table.row_node(&row("two"))
    );
    assert_eq!(ui.tree.kind(old_cell), Some(&NodeKind::Text("New".into())));
}

#[test]
fn active_edit_pins_exact_cell_across_both_axes_until_it_becomes_ineligible() {
    let mut ui = Fixture::new();
    let name = ui.store.path("name");
    let value = ui.store.path("value");
    let table = ui.tables.get_mut(ui.id).unwrap();
    table
        .table
        .set_rows(vec![Row::new("one"), Row::new("two")])
        .unwrap();
    set_columns(table, [("name", 40.0), ("value", 40.0)]);
    let bind = |tree: &mut UiTree, event: TableNodeChange<'_>| {
        if let TableNodeChange::Cell(PoolChange::Bind {
            key,
            node,
            previous,
        }) = event
        {
            let (text, path) = if key.column.as_str() == "name" {
                ("First", name)
            } else {
                ("Second", value)
            };
            if previous.is_none() {
                tree.node_mut(node)
                    .and_then(|mut node| node.set_text(text))
                    .unwrap();
            } else {
                let _ = tree
                    .node_mut(node)
                    .is_ok_and(|mut node| node.apply_property("value", &UiValue::Str(text.into())));
            }
            let binding = WriteBinding {
                path,
                commit: CommitPolicy::Enter,
            };
            tree.set_write_bindings(node, &[("value".into(), binding)]);
            let style = tree
                .style(node)
                .unwrap()
                .with(|style| style.focus_mode = fret_core::FocusMode::All);
            tree.node_mut(node).unwrap().set_style(style).unwrap();
            tree.set_text_input(node, Some(Default::default()));
        }
    };
    let request = window_request([40.0, 10.5]);
    let first = table.table.window(request);
    table.reconcile_nodes(&mut ui.tree, &first, bind).unwrap();
    let node = table.cell_node(&cell("one", "name")).unwrap();
    let row_node = table.row_node(&row("one")).unwrap();
    let identity = ui.tree.semantics_id(node);
    let root = ui.mounted.root();
    ui.tree.set_focus(Some(node));
    let _ = ui.tree.dispatch(
        root,
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    table.reconcile_nodes(&mut ui.tree, &first, bind).unwrap();
    assert_eq!(ui.tree.focused(), Some(node));
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "First draft");

    let second = table.table.window(WindowRequest {
        scroll: [40.0, 10.5],
        ..request
    });
    table.reconcile_nodes(&mut ui.tree, &second, bind).unwrap();
    assert_eq!(table.row_node(&row("one")), Some(row_node));
    assert_eq!(table.cell_node(&cell("one", "name")), Some(node));
    assert_eq!(ui.tree.semantics_id(node), identity);
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "First draft");
    assert!(table.cell_node(&cell("one", "value")).is_none());
    assert!(table.cell_node(&cell("two", "name")).is_none());
    assert!(table.cell_node(&cell("two", "value")).is_some());
    assert!(table.table.set_column_visible("name", false));
    let hidden = table.table.window(WindowRequest {
        scroll: second.scroll,
        ..request
    });
    table.reconcile_nodes(&mut ui.tree, &hidden, bind).unwrap();
    assert!(table.cell_node(&cell("one", "name")).is_none());
    assert_ne!(ui.tree.focused(), Some(node));
    assert!(!ui.tree.is_text_editing(node));
    let _ = ui.tree.dispatch(
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke {
                physical_key: None,
                key: KeyCode::Enter,
                modifiers: Modifiers::default(),
            },
            repeat: false,
        },
        Default::default(),
    );
    assert!(ui.tree.drain_actions().next().is_none());
}

#[test]
fn swapping_equal_revision_tables_rebinds_every_live_subscription() {
    let mut ui = Fixture::new();
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    let keys = [
        cell("one", "name"),
        cell("one", "value"),
        cell("two", "name"),
        cell("two", "value"),
    ];
    let mut nodes = Vec::new();
    for source in ["a", "b"] {
        let mut model = fret_table::Table::new(vec![
            ColumnDef::new("name", 40.),
            ColumnDef::new("value", 40.),
        ])
        .unwrap();
        let mut row = Row::new("one");
        row.cells.insert("name".into(), UiValue::Str(source.into()));
        row.cells
            .insert("value".into(), UiValue::Str(source.into()));
        let mut second = row.clone();
        second.key = "two".into();
        // Both instances have exactly one dataset revision.
        model.set_rows(vec![row, second]).unwrap();
        let path = ui.store.path(source);
        let _ = ui.store.set(
            path,
            model.row("one").unwrap().cell("name").unwrap().clone(),
        );
        mounted.table = model;
        let window = mounted.table.window(window_request([80., 48.]));
        let mut rows = 0;
        let mut cells = 0;
        mounted
            .reconcile_nodes(&mut ui.tree, &window, |tree, event| match event {
                TableNodeChange::Cell(PoolChange::Bind {
                    key,
                    node,
                    previous,
                }) => {
                    assert_eq!(previous, (source == "b").then_some(key));
                    if previous.is_none() {
                        tree.node_mut(node).unwrap().set_text("").unwrap();
                    }
                    ui.store.replace_bindings(
                        tree,
                        node,
                        [("value".into(), Arc::new(CompiledExpr::Direct(path)), None)],
                    );
                    cells += 1;
                }
                TableNodeChange::Row(PoolChange::Bind { key, previous, .. }) => {
                    assert_eq!(previous, (source == "b").then_some(key));
                    rows += 1;
                }
                _ => panic!("all slots survive the swap"),
            })
            .unwrap();
        assert_eq!((rows, cells), (2, 4));
        assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 4);
        let live: Vec<_> = keys
            .iter()
            .map(|key| mounted.cell_node(key).unwrap())
            .collect();
        if source == "b" {
            assert_eq!(live, nodes);
        }
        nodes = live;
        for &node in &nodes {
            assert_eq!(ui.tree.kind(node), Some(&NodeKind::Text(source.into())));
        }
        mounted
            .reconcile_nodes(&mut ui.tree, &window, |_, _| panic!("idle rebind"))
            .unwrap();
    }
    for (source, expected) in [("a", 0), ("b", 4)] {
        let path = ui.store.path(source);
        let _ = ui.store.set(path, UiValue::Str("updated".into()));
        assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, expected);
    }
    for node in nodes {
        assert_eq!(ui.tree.kind(node), Some(&NodeKind::Text("updated".into())));
    }
}
