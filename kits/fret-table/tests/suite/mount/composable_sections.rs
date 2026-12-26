#[test]
fn composable_table_header_footer_caption_interop_with_virtualized_gridloom() {
    const COMPOSABLE_SOURCE: &str = r#"@fret(1)
export component Main() {
    col(key: "table_root", role: .table, w: 360px, h: 280px) {
        col(key: "table_header", role: .box, w: 100%) {
            row(key: "header_row", role: .row, w: 100%, h: 36px) {
                row(key: "clip_name", overflow: .clip, w: 1fr, h: 36px) {
                    text("Name", key: "col_name", role: .columnheader, item_key: "name")
                    frame(key: "data_table_resize", w: 12px, h: 100%, hit: .opaque)
                }
                row(key: "clip_size", overflow: .clip, w: 1fr, h: 36px) {
                    text("Size", key: "col_size", role: .columnheader, item_key: "size")
                    frame(key: "data_table_resize", w: 12px, h: 100%, hit: .opaque)
                }
                row(key: "clip_state", overflow: .clip, w: 1fr, h: 36px) {
                    text("State", key: "col_state", role: .columnheader, item_key: "state")
                    frame(key: "data_table_resize", w: 12px, h: 100%, hit: .opaque)
                }
            }
        }
        data_table(key: "viewport", role: .box, w: 100%, h: 160px, row_height: 28px)
        col(key: "table_footer", role: .box, w: 100%, h: 32px) {
            row(key: "footer_row", role: .row, w: 100%) {
                text("Total: 100", key: "footer_cell", role: .cell)
            }
        }
        text("Artifacts summary", key: "table_caption", role: .text)
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mounted =
        fret_data::blueprint::parse_blueprint_with_tags(COMPOSABLE_SOURCE, &[DATA_TABLE_TAG])
            .unwrap()
            .compile(&[DATA_TABLE_TAG])
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                fret_data::patch::MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
    let mut tables = fret_table::Tables::default();
    let delta = mounted.take_delta(&mut store);
    tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});

    let root = mounted.root();
    let table_root = tree.find_by_key(root, "table_root").unwrap();
    let table_header = tree.find_by_key(root, "table_header").unwrap();
    let header_row = tree.find_by_key(root, "header_row").unwrap();
    let viewport = tree.find_by_key(root, "viewport").unwrap();
    let table_footer = tree.find_by_key(root, "table_footer").unwrap();
    let table_caption = tree.find_by_key(root, "table_caption").unwrap();
    let col_name = tree.find_by_key(root, "col_name").unwrap();
    let col_size = tree.find_by_key(root, "col_size").unwrap();
    let clip_size = tree.find_by_key(root, "clip_size").unwrap();
    let size_divider = tree
        .children(clip_size)
        .iter()
        .copied()
        .find(|&n| tree.key(n) == Some("data_table_resize"))
        .unwrap();

    let table_state = tables.get_mut(viewport).expect("mounted viewport");
    let mut col_name_def = ColumnDef::new("name", 120.0);
    col_name_def.pin = ColumnPin::Left;
    let mut col_size_def = ColumnDef::new("size", 100.0);
    col_size_def.min_size = 60.0;
    col_size_def.max_size = 240.0;
    let col_state_def = ColumnDef::new("state", 140.0);
    table_state
        .table
        .set_columns(vec![col_name_def, col_size_def, col_state_def])
        .unwrap();
    let rows: Vec<Row> = (0..100)
        .map(|i| {
            let mut r = Row::new(format!("r{i}"));
            r.cells.insert("name".into(), format!("Bundle-{i:03}").into());
            r.cells.insert("size".into(), format!("{:04} KB", 100 - i).into());
            r.cells.insert("state".into(), "Verified".into());
            r
        })
        .collect();
    table_state.table.set_rows(rows).unwrap();

    let request = WindowRequest {
        viewport: [360.0, 160.0],
        scroll: [0.0, 0.0],
        ..Default::default()
    };
    let window = table_state.table.window(request);
    reconcile(&mut tree, table_state, &window);
    layout(&mut tree, [360.0, 280.0]);
    table_state.sync_header_layout(&mut tree, &window).unwrap();

    // Sibling order in table_root must preserve TableHeader, viewport, TableFooter, TableCaption!
    assert_eq!(
        tree.children(table_root),
        &[table_header, viewport, table_footer, table_caption],
        "TableFooter and TableCaption must never be clobbered or reordered"
    );
    assert_eq!(tree.children(table_header), &[header_row]);
    assert!(tree.eligibility(table_footer).is_painted());
    assert!(tree.eligibility(table_caption).is_painted());

    // Header semantics & column header targets are linked to virtualized body cells.
    let first_cell = table_state
        .cell_node(&CellKey {
            row: "r0".into(),
            column: "name".into(),
        })
        .expect("virtualized r0/name cell");
    let cell_sem = tree.authored_semantics(first_cell).unwrap();
    assert!(
        cell_sem.column_header_targets().any(|h| h == col_name),
        "virtualized body cell must link back to header inside TableHeader"
    );

    // 12px authored resize divider width is respected on resize handle.
    let div_bounds = tree.bounds(size_divider).unwrap();
    assert!(
        (div_bounds.width - 12.0).abs() < 0.5,
        "expected 12px resize divider, got {:?}",
        div_bounds
    );

    // Column sorting through TableHeader works cleanly and updates aria_sort.
    let size_pt = {
        let b = tree.bounds(col_size).unwrap();
        [b.x + b.width * 0.5, b.y + b.height * 0.5]
    };
    let send = |tree: &mut UiTree, table: &mut MountedTable, event: InputEvent| {
        let mut response = tree.dispatch(root, event.clone(), Default::default());
        let handled = table.handle_input(tree, &event, &mut response);
        (handled, response)
    };
    let _ = send(
        &mut tree,
        table_state,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, size_pt),
    );
    let _ = send(
        &mut tree,
        table_state,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, size_pt),
    );
    let window = table_state.table.window(request);
    reconcile(&mut tree, table_state, &window);
    layout(&mut tree, [360.0, 280.0]);
    table_state.sync_header_layout(&mut tree, &window).unwrap();
    assert_eq!(
        table_state
            .table
            .sort_spec()
            .first()
            .map(|s| (&s.column, s.direction)),
        Some((&"size".into(), SortDirection::Ascending))
    );
    assert_eq!(
        tree.authored_semantics(col_size)
            .and_then(|s| s.properties.as_ref())
            .and_then(|p| p.sort_direction),
        Some(fret_core::semantics::SortDirection::Ascending)
    );

    // Column resizing through TableHeader divider updates column size and keeps footer/caption intact.
    let div_bounds = tree.bounds(size_divider).unwrap();
    let start = [div_bounds.x + 6.0, div_bounds.y + 10.0];
    assert!(
        send(
            &mut tree,
            table_state,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        )
        .1
        .consumed
    );
    assert!(
        send(
            &mut tree,
            table_state,
            PointerPhase::Move([30.0, 0.0]).at(PointerId::Mouse, [start[0] + 30.0, start[1]]),
        )
        .1
        .consumed
    );
    assert!(
        send(
            &mut tree,
            table_state,
            PointerPhase::Up(PointerButton::Primary)
                .at(PointerId::Mouse, [start[0] + 30.0, start[1]]),
        )
        .1
        .consumed
    );
    assert!(
        (table_state.table.column("size").unwrap().size - 130.0).abs() < 1.0,
        "expected resized column width ~130, got {}",
        table_state.table.column("size").unwrap().size
    );
    let window = table_state.table.window(request);
    reconcile(&mut tree, table_state, &window);
    assert_eq!(
        tree.children(table_root),
        &[table_header, viewport, table_footer, table_caption]
    );
}

#[test]
fn composable_table_viewport_inside_table_body_and_nested_table_boundary() {
    const NESTED_SOURCE: &str = r#"@fret(1)
export component Main() {
    col(key: "outer_table", role: .table, w: 320px, h: 240px) {
        col(key: "outer_header", role: .box, w: 100%) {
            row(key: "outer_row", role: .row, w: 100%, h: 32px) {
                text("Metric", key: "outer_col", role: .columnheader, item_key: "metric")
            }
        }
        col(key: "outer_body", role: .box, w: 100%) {
            data_table(key: "outer_viewport", role: .box, w: 100%, h: 120px, row_height: 28px)
        }
        col(key: "nested_table", role: .table, w: 100%) {
            row(key: "nested_header_row", role: .row, w: 100%, h: 24px) {
                text("Inner", key: "nested_col", role: .columnheader, item_key: "inner")
            }
        }
        text("Outer caption", key: "outer_caption", role: .text)
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mounted =
        fret_data::blueprint::parse_blueprint_with_tags(NESTED_SOURCE, &[DATA_TABLE_TAG])
            .unwrap()
            .compile(&[DATA_TABLE_TAG])
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                fret_data::patch::MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
    let mut tables = fret_table::Tables::default();
    let delta = mounted.take_delta(&mut store);
    tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});

    let root = mounted.root();
    let outer_table = tree.find_by_key(root, "outer_table").unwrap();
    let outer_header = tree.find_by_key(root, "outer_header").unwrap();
    let outer_body = tree.find_by_key(root, "outer_body").unwrap();
    let outer_viewport = tree.find_by_key(root, "outer_viewport").unwrap();
    let outer_col = tree.find_by_key(root, "outer_col").unwrap();
    let nested_table = tree.find_by_key(root, "nested_table").unwrap();
    let nested_col = tree.find_by_key(root, "nested_col").unwrap();
    let outer_caption = tree.find_by_key(root, "outer_caption").unwrap();

    let table_state = tables.get_mut(outer_viewport).expect("viewport inside TableBody");
    table_state
        .table
        .set_columns(vec![ColumnDef::new("metric", 180.0)])
        .unwrap();
    let mut r0 = Row::new("m0");
    r0.cells.insert("metric".into(), "42 ms".into());
    table_state.table.set_rows(vec![r0]).unwrap();
    let request = WindowRequest {
        viewport: [320.0, 120.0],
        scroll: [0.0, 0.0],
        ..Default::default()
    };
    let window = table_state.table.window(request);
    reconcile(&mut tree, table_state, &window);

    // Body cell links to outer_col, NOT nested_col (bounded at nested SemanticsRole::Table).
    let cell = table_state
        .cell_node(&CellKey {
            row: "m0".into(),
            column: "metric".into(),
        })
        .unwrap();
    let targets: Vec<_> = tree
        .authored_semantics(cell)
        .unwrap()
        .column_header_targets()
        .collect();
    assert_eq!(targets, vec![outer_col]);
    assert!(!targets.contains(&nested_col));
    assert_eq!(
        tree.children(outer_table),
        &[outer_header, outer_body, nested_table, outer_caption]
    );
}
