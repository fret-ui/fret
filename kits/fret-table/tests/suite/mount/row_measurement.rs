fn bind_wrapping_cell(tree: &mut UiTree, change: TableNodeChange<'_>, long_row: &str) {
    if let TableNodeChange::Cell(PoolChange::Bind { key, node, .. }) = change {
        let mut node = tree.node_mut(node).unwrap();
        let caption = if key.row.as_str() == long_row {
            "Alpha beta gamma delta epsilon zeta eta theta"
        } else {
            "ok"
        };
        node.set_text(caption).unwrap();
        let _ = node.apply_property("font-size", &12.into());
        let _ = node.apply_property("line-height", &20.into());
        let _ = node.apply_property("wrap", &true.into());
    }
}

fn naive_mounted_heights(
    tree: &UiTree,
    table: &MountedTable,
    window: &TableWindow,
    count: usize,
) -> Vec<f64> {
    let mut sizes = vec![20.0; count];
    for row in &window.rows {
        let TableRowKey::Data(key) = &row.row.key else {
            panic!("expected an ungrouped table");
        };
        let node = table.cell_node(&cell(key, "name")).unwrap();
        sizes[row.index] = f64::from(tree.local_bounds(node).unwrap().height);
    }
    sizes
}

#[test]
fn real_wrapping_cells_reflow_and_compensate_once_at_10k_and_100k() {
    for count in [10_000_usize, 100_000] {
        let (mut ui, mut tables, id) = Fixture::new().into_tester((120.0, 120.0));
        let table = tables.get_mut(id).unwrap();
        let anchor = count / 2;
        let anchor_key = row(&anchor.to_string());
        let long_row = (anchor - 1).to_string();
        table.table.set_row_height(20.0);
        table.table.set_measure_row_heights(true);
        set_columns(table, [("name", 48.0)]);
        table
            .table
            .set_rows((0..count).map(|i| Row::new(i.to_string())).collect())
            .unwrap();
        let u = 3.0;
        let initial = anchor as f64 * 20.0 + u;
        let mut request = WindowRequest {
            viewport: [120.0, 61.0],
            scroll: [0.0, initial],
            overscan: [0, 1],
            ..Default::default()
        };
        let estimated = table.window(&ui.tree, request);
        table
            .reconcile_nodes(&mut ui.tree, &estimated, |tree, change| {
                bind_wrapping_cell(tree, change, &long_row);
            })
            .unwrap();
        assert!(!table.measure_resident_rows(&ui.tree));
        ui.layout();
        let narrow = naive_mounted_heights(&ui.tree, table, &estimated, count);
        assert!(
            narrow[anchor - 1] > 20.0,
            "wrapped cell must exceed the estimate"
        );
        let measured = table.window(&ui.tree, request);
        let narrow_offset = narrow[..anchor].iter().sum::<f64>() + u;
        assert_eq!(measured.content_size[1], narrow.iter().sum::<f64>());
        assert_eq!(measured.scroll[1], narrow_offset);
        assert_eq!(measured.scroll_delta[1], narrow_offset - initial);
        request.scroll = measured.scroll;
        table
            .reconcile_nodes(&mut ui.tree, &measured, |tree, change| {
                bind_wrapping_cell(tree, change, &long_row);
            })
            .unwrap();
        ui.layout();
        let anchor_node = table.row_node(&anchor_key).unwrap();
        let root_y = ui.tree.bounds(id).unwrap().y;
        assert_eq!(ui.tree.bounds(anchor_node).unwrap().y - root_y, -(u as f32));
        assert_eq!(
            ui.tree.style(id).unwrap().overflow_anchor,
            OverflowAnchor::None
        );
        assert_eq!(ui.tree.scroll_offset(id), [0.0; 2]);

        let old_width = table.row_measurement_token(&row(&long_row)).unwrap();
        assert!(table.table.set_column_size("name", 116.0));
        let reflow = table.window(&ui.tree, request);
        assert_eq!(reflow.scroll[1], initial);
        assert_eq!(reflow.content_size[1], count as f64 * 20.0);
        request.scroll = reflow.scroll;
        table
            .reconcile_nodes(&mut ui.tree, &reflow, |tree, change| {
                bind_wrapping_cell(tree, change, &long_row);
            })
            .unwrap();
        ui.layout();
        assert!(!table.report_row_height(&ui.tree, old_width, 200.0));
        let wide = naive_mounted_heights(&ui.tree, table, &reflow, count);
        assert!(wide[anchor - 1] < narrow[anchor - 1]);
        let remeasured = table.window(&ui.tree, request);
        let wide_offset = wide[..anchor].iter().sum::<f64>() + u;
        assert_eq!(remeasured.content_size[1], wide.iter().sum::<f64>());
        assert_eq!(remeasured.scroll[1], wide_offset);
        assert_eq!(remeasured.scroll_delta[1], wide_offset - initial);
        assert_eq!(table.row_node(&anchor_key), Some(anchor_node));
        let settled = table.window(
            &ui.tree,
            WindowRequest {
                scroll: remeasured.scroll,
                ..request
            },
        );
        assert_eq!(settled.scroll_delta, [0.0; 2]);
        assert!(settled.rows.len() <= 7);
    }
}

#[test]
fn deferred_heights_require_current_content_typography_and_occupancy() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    let a = row("a");
    let mut rows: Vec<_> = ["a", "b", "c"].map(Row::new).into();
    table.table.set_row_height(20.0);
    table.table.set_measure_row_heights(true);
    table.table.set_rows(rows.clone()).unwrap();
    let request = window_request([100.0, 20.0]);
    let mount_window = |table: &mut MountedTable, tree: &mut UiTree, scroll| {
        let window = table.table.window_at(WindowRequest {
            scroll: [0.0, scroll],
            ..request
        });
        reconcile(tree, table, &window);
        window
    };
    mount_window(table, &mut ui.tree, 0.0);
    let node = table.row_node(&a).unwrap();
    let old_content = table.row_measurement_token(&a).unwrap();
    assert!(table.report_row_height(&ui.tree, old_content.clone(), 30.0));
    assert_eq!(table.table.window(request).content_size[1], 70.0);
    rows[0].cells.insert("name".into(), "replacement".into());
    table.table.set_rows(rows).unwrap();
    let window = mount_window(table, &mut ui.tree, 0.0);
    assert_eq!(window.content_size[1], 60.0);
    assert_eq!(table.row_node(&a), Some(node));
    assert!(!table.report_row_height(&ui.tree, old_content, 90.0));

    let old_typography = table.row_measurement_token(&a).unwrap();
    table.table.invalidate_row_measurements();
    assert!(!table.report_row_height(&ui.tree, old_typography, 90.0));
    mount_window(table, &mut ui.tree, 0.0);
    let old_occupant = table.row_measurement_token(&a).unwrap();
    mount_window(table, &mut ui.tree, 20.0);
    assert_eq!(table.row_node(&row("b")), Some(node));
    assert!(!table.report_row_height(&ui.tree, old_occupant.clone(), 90.0));
    mount_window(table, &mut ui.tree, 0.0);
    let current = table.row_measurement_token(&a).unwrap();
    assert_eq!(table.row_node(&a), Some(node));
    assert_ne!(
        current.occupant_generation(),
        old_occupant.occupant_generation()
    );
    assert!(!table.report_row_height(&ui.tree, old_occupant, 90.0));
    assert!(!table.report_row_height(&ui.tree, current.clone(), f32::NAN));
    assert!(table.report_row_height(&ui.tree, current, 35.0));
    assert_eq!(table.table.window(request).content_size[1], 75.0);
}

#[test]
fn mounted_navigation_and_same_offset_user_scroll_precede_height_compensation() {
    let mut ui = Fixture::new();
    let surface = ui.mounted.root();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table.table.set_row_height(20.0);
    table.table.set_measure_row_heights(true);
    table
        .table
        .set_rows(["a", "b", "c", "d", "e", "f", "g"].map(Row::new).into())
        .unwrap();
    let request = WindowRequest {
        viewport: [120.0, 40.0],
        scroll: [0.0, 22.0],
        overscan: [0, 1],
        ..Default::default()
    };
    let initial = table.window(&ui.tree, request);
    reconcile(&mut ui.tree, table, &initial);
    layout_and_settle(&mut ui.tree, table);
    assert!(table.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, row("f"), &initial));
    let measurement = table.row_measurement_token(&row("a")).unwrap();
    assert!(table.report_row_height(&ui.tree, measurement, 45.0));
    let revealed = table.window(&ui.tree, request);
    assert_eq!(
        (revealed.scroll[1], revealed.scroll_delta[1]),
        (105.0, 83.0)
    );
    reconcile(&mut ui.tree, table, &revealed);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(ui.tree.focused(), table.row_node(&row("f")));
    assert_eq!(ui.tree.scroll_offset(ui.id), [0.0; 2]);

    assert!(table.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, row("a"), &revealed));
    assert!(table.table.resize_row("b", Some(27.0)));
    let explicit = table.window_at(
        &ui.tree,
        WindowRequest {
            scroll: revealed.scroll,
            ..request
        },
    );
    assert_eq!(explicit.scroll, revealed.scroll);
    assert_eq!(explicit.scroll_delta, [0.0; 2]);
    reconcile(&mut ui.tree, table, &explicit);
    layout_and_settle(&mut ui.tree, table);
    assert_eq!(table.take_scroll_offsets_in(&ui.tree), None);
}

#[test]
fn fractional_viewport_width_preserves_mounted_row_measurements_across_frames() {
    let mut ui = Fixture::new();
    let table = ui.tables.get_mut(ui.id).unwrap();
    table.table.set_row_height(20.0);
    table.table.set_measure_row_heights(true);
    table
        .table
        .set_rows(["a", "b"].map(Row::new).into())
        .unwrap();
    let request = WindowRequest {
        viewport: [100.1, 60.0],
        scroll: [0.0, 0.0],
        overscan: [0, 0],
        ..Default::default()
    };
    let first = table.window(&ui.tree, request);
    reconcile(&mut ui.tree, table, &first);
    layout_and_settle(&mut ui.tree, table);
    let token = table.row_measurement_token(&row("a")).unwrap();
    assert!(table.report_row_height(&ui.tree, token.clone(), 45.0));

    // Repeated frames at the same fractional width (100.1) must keep the measured 45px height!
    let second = table.window(&ui.tree, request);
    assert_eq!(second.content_size[1], 65.0);
    let third = table.window(&ui.tree, request);
    assert_eq!(third.content_size[1], 65.0);
    assert_eq!(table.row_measurement_token(&row("a")), Some(token));
}
