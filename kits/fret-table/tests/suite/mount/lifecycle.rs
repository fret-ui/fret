#[test]
fn resetting_a_table_resets_all_cell_subtrees_before_restoring_focus() {
    use fret_core::{
        NodeStyle,
        behaviors::FocusRecovery,
        input::{CueId, CueSpec, CueTrigger, HapticKind},
    };

    let source = SOURCE.replace(" &orders", "").replace(
        "    Orders()",
        "    Orders()\n    frame &landing(focusable: true)",
    );
    let mut ui = Fixture::from_source(&source);
    let landing = ui.tree.children(ui.mounted.root())[1];
    let table = ui.tables.get_mut(ui.id).unwrap();
    table.table.set_rows(vec![Row::new("one")]).unwrap();
    set_columns(table, [("name", 40.0), ("value", 40.0)]);
    let window = table.table.window(window_request([120.0, 100.0]));
    reconcile(&mut ui.tree, table, &window);
    let editors = ["name", "value"].map(|column| {
        let slot = table.cell_node(&cell("one", column)).unwrap();
        let editor = ui.tree.spawn(
            NodeKind::Text("original".into()),
            NodeStyle::default().with(|style| {
                style.focus_mode = fret_core::FocusMode::All;
            }),
        );
        ui.tree.append_child(slot, editor).unwrap();
        ui.tree.set_text_input(editor, Some(Default::default()));
        ui.tree.set_write_bindings(
            editor,
            &[(
                "value".into(),
                WriteBinding {
                    path: ui.store.path(column),
                    commit: CommitPolicy::Blur,
                },
            )],
        );
        editor
    });
    let [first, second] = editors;
    ui.tree.set_focus_recovery(
        first,
        FocusRecovery {
            target: Some(second),
        },
    );
    ui.tree.set_cue(
        second,
        CueTrigger::Focus,
        Some(CueSpec {
            cue: CueId("bounce".into()),
            haptic: HapticKind::None,
            param: None,
        }),
    );
    ui.tree.set_focus(Some(first));
    let _ = ui.tree.dispatch(
        ui.mounted.root(),
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    assert_eq!(
        ui.tree.kind(first),
        Some(&NodeKind::Text("original draft".into()))
    );
    ui.reload(&source);
    assert_eq!(ui.tree.focused(), Some(first));
    assert_eq!(
        ui.tree.kind(first),
        Some(&NodeKind::Text("original draft".into()))
    );

    ui.reset_state();
    assert_eq!(ui.tree.focused(), Some(landing));
    for editor in editors {
        assert_eq!(
            ui.tree.kind(editor),
            Some(&NodeKind::Text("original".into()))
        );
        assert!(!ui.tree.is_text_editing(editor));
    }
    assert!(ui.tree.pending_actions().is_empty());
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn reactive_configuration_and_hot_reload_keep_keyed_state_and_clean_retagged_nodes() {
    let mut ui = Fixture::new();
    let sem = ui.tree.semantic_node(ui.id).unwrap();
    assert_eq!((sem.role, sem.size_of_set), (SemanticsRole::Table, Some(0)));
    let table = ui.tables.get_mut(ui.id).unwrap();
    assert_eq!(table.table.row_height(), 10.5);
    table
        .table
        .set_rows(vec![Row::new("one"), Row::new("two")])
        .unwrap();
    set_columns(table, [("name", 40.0)]);
    assert!(table.table.set_column_size("name", 45.25));
    assert!(table.table.select_row("one", false, false));
    assert!(table.table.select_cell("one", "name", false, false));
    let request = window_request([80.0, 80.0]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    let row = table.row_node(&row("one")).unwrap();
    let cell = table.cell_node(&cell("one", "name")).unwrap();
    assert_eq!(through_clip(&ui.tree, row), Some(ui.id));
    assert_eq!(through_clip(&ui.tree, cell), Some(row));
    assert_eq!(ui.tree.semantic_node(ui.id).unwrap().size_of_set, Some(2));

    let height = ui.store.path("row_height");
    let _ = ui
        .store
        .set(height, fret_core::layout::Length::Px(18.75).into());
    ui.mounted.flush(&mut ui.tree, &mut ui.store).unwrap();
    ui.deliver_delta();
    assert_eq!(ui.tables.get(ui.id).unwrap().table.row_height(), 18.75);
    let _ = ui
        .store
        .set(height, fret_core::layout::Length::Px(-1.0).into());
    ui.mounted.flush(&mut ui.tree, &mut ui.store).unwrap();
    ui.deliver_delta();
    assert_eq!(
        ui.tables.get(ui.id).unwrap().table.row_height(),
        DEFAULT_ROW_HEIGHT
    );

    ui.reload(&SOURCE.replace("row_height: row_height", "row_height: 31.5px"));
    let table = ui.tables.get_mut(ui.id).unwrap();
    assert_eq!(table.table.row_height(), 31.5);
    assert_eq!(table.table.column("name").unwrap().size(), 45.25);
    assert!(table.table.row_selection().contains("one"));
    assert!(table.table.cell_selected("one", "name"));
    assert_eq!(table.table.window(request).content_size[1], 63.0);
    assert_eq!(
        table.cell_node(&CellKey {
            row: "one".into(),
            column: "name".into()
        }),
        Some(cell)
    );
    assert_eq!(through_clip(&ui.tree, cell), Some(row));

    let bad_source = SOURCE.replace("row_height: row_height", "row_height: missing_height");
    let err =
        fret_data::blueprint::parse_blueprint_with_tags(&bad_source, &[fret_table::DATA_TABLE_TAG])
            .unwrap_err();
    assert!(err.message.contains("missing_height"));
    assert_eq!(ui.mounted.tag(ui.id), Some("data_table"));
    ui.reload(&SOURCE.replace("row_height: row_height, ", ""));
    assert_eq!(
        ui.tables.get(ui.id).unwrap().table.row_height(),
        DEFAULT_ROW_HEIGHT
    );

    let slot_width = ui.store.path("slot_width");
    let _ = ui.store.set(slot_width, UiValue::I64(40));
    let binding = Arc::new(CompiledExpr::Direct(slot_width));
    for node in [row, cell] {
        ui.store.replace_bindings(
            &ui.tree,
            node,
            [("width".into(), Arc::clone(&binding), None)],
        );
    }
    assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 2);

    ui.reload(
        &SOURCE
            .replace(" wraps headless::DataTable", "")
            .replace("row_height: row_height, ", ""),
    );
    let retired_table = ui.id;
    let replacement = ui.tree.children(ui.mounted.root())[0];
    assert_ne!(replacement, retired_table);
    assert_ne!(ui.mounted.tag(replacement), Some(DATA_TABLE_TAG.tag));
    assert!(ui.tables.get(retired_table).is_none());
    assert!(ui.tree.kind(row).is_none() && ui.tree.kind(cell).is_none());
    assert_eq!(ui.tree.children(replacement).len(), 1);
    let sem = ui.tree.semantic_node(replacement).unwrap();
    assert_eq!(
        (sem.role, sem.size_of_set),
        (SemanticsRole::ScrollView, None)
    );
    let _ = ui.store.set(slot_width, UiValue::I64(50));
    assert_eq!(ui.store.flush(&mut ui.tree).bindings_evaluated, 0);

    ui.reload(SOURCE);
    ui.id = ui.tree.children(ui.mounted.root())[0];
    let table = ui.tables.get_mut(ui.id).unwrap();
    table.table.set_rows(vec![Row::new("last")]).unwrap();
    set_columns(table, [("name", 40.0)]);
    let window = table.table.window(request);
    reconcile(&mut ui.tree, table, &window);
    let last_row = table.row_node(&self::row("last")).unwrap();
    let last_cell = table.cell_node(&self::cell("last", "name")).unwrap();
    let cell_identity = ui.tree.semantics_id(last_cell);
    ui.tree.detach_subtree(last_cell).unwrap();

    let final_delta = ui.mounted.unmount(&mut ui.tree, &mut ui.store);
    assert!(final_delta.removed.contains(&ui.id));
    assert!(ui.tables.get(ui.id).is_some());
    assert!(ui.tree.kind(last_row).is_none());
    assert!(ui.tree.kind(last_cell).is_some());
    let mut retired = Vec::new();
    for _ in 0..2 {
        ui.tables
            .apply_delta(&mut ui.tree, &ui.store, None, &final_delta, |tree, node| {
                retired.push((node, tree.kind(node).is_some()));
            });
    }
    assert_eq!(retired, [(last_cell, true), (last_row, false)]);
    assert!(ui.tables.get(ui.id).is_none());
    assert!(ui.tree.node_for_semantics_id(cell_identity).is_none());
    assert!(ui.tree.is_empty());
}

#[test]
fn hot_reload_releases_placement_on_surviving_header_parts() {
    let source = r#"@fret(1)
        component Viewport() wraps headless::DataTable {
            scroll_view(axis: .y, role: .box)
        }
        export component Main() {
            col(role: .table) {
                Viewport()
                row(key: "headers", role: .row) {
                    row(key: "clip", h: 20px, overflow: .clip) {
                        text("Price", key: "price", role: .columnheader)
                        frame(key: "data_table_resize", w: 8px, h: 20px)
                    }
                }
            }
        }
    "#;
    let mut ui = Fixture::from_source(source);
    let viewport = ui.divider;
    let table = ui.tables.get_mut(viewport).unwrap();
    set_columns(table, [("name", 60.), ("price", 80.)]);
    let window = table.table.window(window_request([150., 100.]));
    reconcile(&mut ui.tree, table, &window);
    layout(&mut ui.tree, [150., 120.]);
    let keys = ["clip", "price", "data_table_resize"];
    let parts = keys.map(|key| ui.tree.find_by_key(ui.id, key).unwrap());
    assert_eq!(ui.tree.local_bounds(parts[0]).unwrap().x, 60.);
    assert_eq!(ui.tree.local_bounds(parts[2]).unwrap().x, 72.);
    ui.reload(&source.replace(" wraps headless::DataTable", ""));
    assert!(ui.tables.get(viewport).is_none());
    assert_eq!(
        parts,
        keys.map(|key| ui.tree.find_by_key(ui.id, key).unwrap())
    );
    for part in parts {
        assert!(!ui.tree.set_virtual_offset(part, [0.; 2]));
    }
    layout(&mut ui.tree, [150., 120.]);
    assert_eq!(ui.tree.local_bounds(parts[0]).unwrap().x, 0.);
}
