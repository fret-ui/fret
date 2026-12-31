#![forbid(unsafe_code)]
use allocation_counter::measure;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NodeId, SeatId, UiTree, UiValue,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{DataStore, blueprint::parse_blueprint_with_tags, patch::MountOptions};
use fret_table::{
    CellKey, ColumnDef, ColumnGroup, ColumnGroupChild, ColumnPin, DATA_TABLE_TAG, MountedTable,
    PoolChange, Row, SelectionMode, SortColumn, SortDirection, Table, TableNodeChange,
    TableQueryMode, TableRowKey, TableWindowBuffers, Tables, WindowRequest,
    gridloom_core::FrameBuffers,
};

fn model(grouped: bool) -> Table {
    scaled_model(grouped, 500, false)
}

fn scaled_model(grouped: bool, count: usize, hierarchy: bool) -> Table {
    let mut left = ColumnDef::new("name", 40.);
    left.pin = ColumnPin::Left;
    let mut table = Table::new(vec![
        left,
        ColumnDef::new("price", 80.),
        ColumnDef::new("qty", 80.),
    ])
    .unwrap();
    table
        .set_column_groups(vec![ColumnGroup {
            key: "metrics".into(),
            label: "Metrics".into(),
            children: ["price", "qty"]
                .map(|key| ColumnGroupChild::Leaf(key.into()))
                .into(),
        }])
        .unwrap();
    if grouped {
        table.set_group_by(Some("group".into()));
    }
    table
        .set_rows(
            (0..count)
                .map(|i| {
                    let mut row = Row::new(format!("record-{i}"));
                    if hierarchy && i % 10 == 1 {
                        row.parent = Some(format!("record-{}", i - 1).into());
                    }
                    row.cells
                        .insert("group".into(), UiValue::I64((i / 100) as i64));
                    row
                })
                .collect(),
        )
        .unwrap();
    table
}

fn request(y: f64) -> WindowRequest<'static> {
    WindowRequest {
        viewport: [160., 120.],
        scroll: [10., y],
        overscan: [1, 1],
        sticky_groups: true,
        ..Default::default()
    }
}

#[test]
fn reusable_windows_match_snapshots_and_allow_source_lookup() {
    let mut scratch = TableWindowBuffers::default();
    for grouped in [true, false] {
        let mut table = model(grouped);
        let mut reference = model(grouped);
        let pins = ["record-220".into()];
        for i in [0, 1, 4, 5, 85, 99, 100, 101, 102, 104, 201, 498, 500, 0] {
            let req = WindowRequest {
                pinned_rows: &pins,
                scroll: [i as f64, 24. * i as f64],
                ..request(0.)
            };
            let expected = reference.window_at(req);
            let window = table.window_at_into(req, &mut scratch);
            assert_eq!(window, &expected);
            for band in &window.rows {
                if let TableRowKey::Data(key) = &band.row.key {
                    assert_eq!(&table.row(key).unwrap().key, key);
                }
            }
        }
        let mut frame = fret_table::gridloom_core::FrameBuffers::default();
        let rows = table.row_order().as_ptr();
        let projection = table.project_window(request(97.), &mut frame);
        let snapshot = projection.window();
        let stats = measure(|| {
            assert_eq!(projection.rows().count(), snapshot.rows.len());
            for (band, slot) in projection.rows().zip(&snapshot.rows) {
                assert!(std::ptr::eq(band.row(), rows.wrapping_add(band.index())));
                assert_eq!(
                    (
                        band.index(),
                        band.y(),
                        band.height(),
                        band.sticky(),
                        band.visible()
                    ),
                    (slot.index, slot.y, slot.height, slot.sticky, slot.visible)
                );
                assert_eq!(band.row(), &slot.row);
            }
        });
        assert_eq!(stats.count_total, 0);
        table.set_column_groups(vec![]).unwrap();
        reference.set_column_groups(vec![]).unwrap();
        assert_eq!(
            table.window_into(request(121.), &mut scratch),
            &reference.window(request(121.))
        );
        assert_eq!(snapshot.scroll[1], 97.);
    }
}

#[test]
fn sticky_replacement_projects_once_without_allocating() {
    let mut table = model(true);
    let mut frame = FrameBuffers::default();
    let mut window = TableWindowBuffers::default();
    let request = request(5.0);
    table
        .project_window(request, &mut frame)
        .window_into(&mut window);
    assert_eq!(frame.sticky[0].rank, frame.rows[0].rank);

    let stats = measure(|| {
        for _ in 0..20 {
            let projection = table.project_window(request, &mut frame);
            let mut rows = projection.rows();
            let sticky = rows.next().unwrap();
            assert_eq!((sticky.index(), sticky.y()), (0, 0.0));
            assert!(sticky.sticky() && sticky.visible());
            assert!(rows.all(|row| row.index() > 0));
            let window = projection.window_into(&mut window);
            assert_eq!(window.rows.iter().filter(|row| row.index == 0).count(), 1);
        }
    });
    assert_eq!((stats.count_total, stats.bytes_total), (0, 0), "{stats:?}");
}

fn exercise(mut sync: impl FnMut(f64) -> usize, mounted: bool, grouped: bool) {
    for i in 1..=10 {
        sync(24. * i as f64 + 1.);
    }
    for pixel in [false, true] {
        let stats = measure(|| {
            for i in 1..=20 {
                assert_eq!(sync(240. + if pixel { i as f64 } else { 1. }), 0);
            }
        });
        eprintln!("mounted={mounted} grouped={grouped} pixel={pixel} {stats:?}");
        assert_eq!((stats.count_total, stats.bytes_total), (0, 0), "{stats:?}");
    }
    let cross = measure(|| {
        for i in 11..43 {
            assert_eq!(sync(24. * i as f64 + 1.), usize::from(mounted));
        }
    });
    eprintln!("mounted={mounted} grouped={grouped} recycled={cross:?}");
    if mounted {
        // Core resets cells, the row and the cells again after host callbacks.
        // Leave room for occasional growth of the keyed pool during turnover.
        assert!(
            cross.count_total <= 32 * 3 + 4 && cross.bytes_total <= 32 * 512,
            "{cross:?}"
        );
    } else {
        assert_eq!(cross.count_total, 0, "{cross:?}");
    }
}

#[test]
fn window_into_steady_and_recycling_frames() {
    for grouped in [false, true] {
        let mut table = model(grouped);
        let mut buffers = TableWindowBuffers::default();
        exercise(
            |y| {
                let window = table.window_into(request(y), &mut buffers);
                assert_eq!(window.scroll[1], y);
                assert_eq!(window.header_groups.len(), 2);
                0
            },
            false,
            grouped,
        );
    }
}

fn with_mount(grouped: bool, run: impl FnOnce(&mut UiTree, &mut MountedTable, NodeId)) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tags = [DATA_TABLE_TAG];
    let mounted = parse_blueprint_with_tags(
        r#"@fret(1)
component View() wraps headless::DataTable {
    scroll_view(w: 160px, h: 120px, axis: .y, role: .box)
}
export component Main() {
    col(role: .table) {
        View()
        row(role: .row) {
            text("Name", role: .columnheader)
            text("Price", role: .columnheader)
            text("Quantity", role: .columnheader)
        }
    }
}
"#,
        &tags,
    )
    .unwrap()
    .compile(&tags)
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Main",
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut tables = Tables::default();
    let delta = mounted.take_delta(&mut store);
    tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    let id = tree.children(tree.children(mounted.root())[0])[0];
    let header = tree.children(tree.children(mounted.root())[0])[1];
    let table = tables.get_mut(id).unwrap();
    table.table = model(grouped);
    run(&mut tree, table, header);
}

#[test]
fn pixel_scroll_preserves_layout_across_table_scales() {
    for count in [10_000, 100_000, 1_000_000] {
        for grouped in [false, true] {
            with_mount(grouped, |tree, mounted, _| {
                mounted.table = scaled_model(grouped, count, grouped);
                if grouped {
                    mounted
                        .table
                        .set_expanded(TableRowKey::Data("record-10".into()), true);
                }
                let mut buffers = TableWindowBuffers::default();
                let layout = |tree: &mut UiTree| {
                    tree.layout(LayoutPass::new(ViewportMetrics::new([160., 160.])))
                };
                tree.track_layout_solves(true);
                let mut solves = 0;
                for i in 0..=22 {
                    let window = mounted
                        .sync_window_into(tree, request(241. + i as f64), &mut buffers, |_, _| {})
                        .unwrap();
                    assert_eq!(window.scroll[1], 241. + i as f64);
                    if i == 0 {
                        layout(tree);
                        solves = tree.layout_solve_count();
                        assert!(solves > 0);
                        continue;
                    }
                    let info = measure(|| {
                        layout(tree);
                    });
                    assert_eq!(
                        (info.count_total, info.bytes_total),
                        (0, 0),
                        "{count} grouped={grouped} frame={i}"
                    );
                    assert_eq!(tree.layout_solve_count(), solves);
                }
                mounted.table.set_row_height(25.);
                mounted
                    .sync_window_into(tree, request(263.), &mut buffers, |_, _| {})
                    .unwrap();
                layout(tree);
                assert!(tree.layout_solve_count() > solves);
            });
        }
    }
}

#[test]
fn mounted_pixel_step_including_binding_and_surface_layout_allocates_nothing() {
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{Position, RootSizing},
    };
    with_mount(false, |tree, table, header| {
        let mut root = header;
        while let Some(parent) = tree.parent(root) {
            root = parent;
        }
        let other = tree.spawn(NodeKind::Box, NodeStyle::default());
        for parent in [root, other] {
            tree.spawn_child(
                parent,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.position = Position::Sticky),
            )
            .unwrap();
        }
        let mut buffers = TableWindowBuffers::default();
        tree.track_layout_solves(true);
        let mut frame = |tree: &mut UiTree, y| {
            let request = WindowRequest {
                viewport: [160., 960.],
                ..request(y)
            };
            let window = table
                .sync_window_into(tree, request, &mut buffers, |_, _| {})
                .unwrap();
            assert!(window.rows.len() >= 40);
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([160., 1000.]))
                    .for_root(root, RootSizing::Surface),
            );
        };
        for y in 241..245 {
            frame(tree, f64::from(y));
        }
        let solves = tree.layout_solve_count();
        let info = measure(|| {
            for y in 245..260 {
                frame(tree, f64::from(y));
            }
        });
        assert_eq!((info.count_total, info.bytes_total), (0, 0));
        assert_eq!(tree.layout_solve_count(), solves);
    });
}

#[test]
fn mounted_steady_and_recycling_frames() {
    for grouped in [false, true] {
        with_mount(grouped, |tree, table, _| {
            let mut buffers = TableWindowBuffers::default();
            exercise(
                |y| {
                    let mut recycled = 0;
                    let window = table
                        .sync_window_into(tree, request(y), &mut buffers, |_, event| match event {
                            TableNodeChange::Row(PoolChange::Bind {
                                key,
                                previous: Some(previous),
                                ..
                            }) => {
                                assert_ne!(previous, key);
                                recycled += 1;
                            }
                            TableNodeChange::Cell(PoolChange::Bind {
                                key,
                                previous: Some(previous),
                                ..
                            }) => assert_ne!(previous, key),
                            _ => {}
                        })
                        .unwrap();
                    assert_eq!(window.scroll[1], y);
                    recycled
                },
                true,
                grouped,
            );
        });
    }
}

fn assert_idle(mut frame: impl FnMut()) {
    for _ in 0..8 {
        frame();
    }
    let stats = measure(|| {
        for _ in 0..32 {
            frame();
        }
    });
    assert_eq!((stats.count_total, stats.bytes_total), (0, 0), "{stats:?}");
}

#[test]
fn lazy_row_selection_reuses_exception_storage_and_mounted_windows() {
    with_mount(false, |tree, mounted, _| {
        mounted
            .table
            .set_selection_mode(SelectionMode::Multiple, SelectionMode::Single);
        let mut buffers = TableWindowBuffers::default();
        mounted
            .sync_window_into(tree, request(0.), &mut buffers, |_, _| {})
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([160., 120.])));
        let first = mounted
            .row_slot_token(&TableRowKey::Data("record-0".into()))
            .unwrap();
        let second = mounted
            .row_slot_token(&TableRowKey::Data("record-1".into()))
            .unwrap();
        let surface = tree.interaction_root(first.occupant().node);
        assert!(tree.set_focus_in(surface, first.occupant().node));
        let primary = tree.shortcut_platform().primary_modifiers();
        let select_all = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("a".into()), primary),
            repeat: false,
        };
        assert_idle(|| {
            let window = mounted
                .sync_window_into(tree, request(0.), &mut buffers, |_, _| {})
                .unwrap();
            assert!(mounted.handle_row_key(tree, window, &select_all));
            assert!(mounted.select_row_slot(
                tree,
                surface,
                SeatId::PRIMARY,
                first,
                Default::default()
            ));
            assert_eq!(mounted.table.row_selection().len(), 1);
            assert!(!mounted.table.is_all_rows_selected_except());
            assert!(mounted.handle_row_key(tree, window, &select_all));
            assert!(mounted.select_row_slot(tree, surface, SeatId::PRIMARY, second, primary));
            assert_eq!(mounted.table.row_selection().exceptions().unwrap().len(), 1);
            assert_eq!(mounted.table.selected_row_count(), 499);
            assert_eq!(mounted.table.selected_rows().next(), Some("record-0"));
        });
    });
}

#[test]
fn sorted_keyed_headers_reuse_semantic_properties() {
    with_mount(false, |tree, table, header| {
        let price = tree.children(header)[1];
        tree.node_mut(price).unwrap().set_key("price").unwrap();
        table.table.set_sort(vec![SortColumn {
            column: "price".into(),
            direction: SortDirection::Descending,
        }]);
        table.table.set_query_mode(TableQueryMode::Remote);
        let mut buffers = TableWindowBuffers::default();
        assert_idle(|| {
            table
                .sync_window_into(tree, request(0.), &mut buffers, |_, _| {})
                .unwrap();
            assert_eq!(
                tree.authored_semantics(price)
                    .unwrap()
                    .properties
                    .as_ref()
                    .unwrap()
                    .sort_direction,
                Some(fret_core::semantics::SortDirection::Descending)
            );
        });
    });
}

#[test]
fn idle_offscreen_editor_reuses_resident_rows_and_columns() {
    with_mount(false, |tree, table, _| {
        let mut buffers = TableWindowBuffers::default();
        let mut req = WindowRequest {
            viewport: [120., 120.],
            overscan: [0, 0],
            scroll: [0., 0.],
            ..request(0.)
        };
        table
            .sync_window_into(tree, req, &mut buffers, |_, _| {})
            .unwrap();
        let key = CellKey {
            row: "record-0".into(),
            column: "price".into(),
        };
        let editor = table.cell_node(&key).unwrap();
        tree.node_mut(editor).unwrap().set_text("draft").unwrap();
        tree.node_mut(editor)
            .unwrap()
            .edit_style(|style| style.focus_mode = fret_core::FocusMode::All)
            .unwrap();
        tree.set_text_input(editor, Some(Default::default()));
        tree.set_focus(Some(editor));
        req.scroll = [80., 480.];
        assert_idle(|| {
            let window = table
                .sync_window_into(tree, req, &mut buffers, |_, _| {})
                .unwrap();
            assert!(window.rows.iter().all(|row| row.index > 0));
            assert!(window.columns.iter().all(|column| column.key != key.column));
            assert_eq!(table.cell_node(&key), Some(editor));
            assert!(tree.is_text_editing(editor));
        });
    });
}

#[test]
fn unkeyed_headers_release_only_adapter_sort_directions() {
    use fret_core::semantics::SortDirection as Direction;
    with_mount(false, |tree, table, header| {
        let [name, price, qty] = tree.children(header) else {
            panic!("three headers")
        };
        let (name, price, qty) = (*name, *price, *qty);
        let author = |tree: &mut UiTree, node, direction| {
            let mut sem = tree.authored_semantics(node).unwrap().clone();
            sem.properties_mut().sort_direction = Some(direction);
            tree.node_mut(node)
                .unwrap()
                .set_semantics(Some(sem))
                .unwrap();
        };
        let sort = |tree: &UiTree, node| {
            tree.authored_semantics(node)
                .unwrap()
                .properties
                .as_ref()
                .and_then(|p| p.sort_direction)
        };
        author(tree, name, Direction::Ascending);
        tree.node_mut(price).unwrap().set_key("price").unwrap();
        table.table.set_sort(vec![SortColumn {
            column: "price".into(),
            direction: SortDirection::Descending,
        }]);
        let window = table.table.window(request(0.));
        table.reconcile_nodes(tree, &window, |_, _| {}).unwrap();
        assert_eq!(sort(tree, price), Some(Direction::Descending));
        tree.node_mut(price).unwrap().clear_key().unwrap();
        author(tree, qty, Direction::Descending);
        table.reconcile_nodes(tree, &window, |_, _| {}).unwrap();
        assert_eq!(sort(tree, price), None);
        assert_eq!(sort(tree, name), Some(Direction::Ascending));
        assert_eq!(sort(tree, qty), Some(Direction::Descending));
    });
}

#[test]
fn grouped_headers_and_row_parents_follow_recycled_slots() {
    use fret_core::{
        NodeKind, NodeStyle,
        semantics::{SemanticsFlags as F, SemanticsNode, SemanticsRole as R},
    };
    with_mount(true, |tree, mounted, leaf_row| {
        mounted.table = scaled_model(true, 100_000, true);
        assert!(mounted.table.set_column_pin("price", ColumnPin::Left));
        let table = tree.parent(leaf_row).unwrap();
        let qty = tree.children(leaf_row)[2];
        let viewport = tree.children(table)[0];
        let price = tree.children(leaf_row)[1];
        let parent = tree
            .spawn_child(table, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let metrics = tree
            .spawn_child(parent, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(parent)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::Row)))
            .unwrap();
        tree.node_mut(metrics).unwrap().set_key("metrics").unwrap();
        tree.node_mut(metrics)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::ColumnHeader)))
            .unwrap();
        tree.reorder_children(table, &[parent, leaf_row, viewport])
            .unwrap();
        let mut buffers = TableWindowBuffers::default();
        for (y, hidden) in [
            (0., false),
            (1_200_000., true),
            (2_000_000., false),
            (0., false),
        ] {
            tree.set_aria_hidden(metrics, hidden);
            let window = mounted
                .sync_window_into(tree, request(y), &mut buffers, |_, _| {})
                .unwrap();
            assert!(tree.semantic_node(table).unwrap().tree_grid);
            let mut checked = 0;
            for row in &window.rows {
                let Some(node) = mounted.row_node(&row.row.key) else {
                    continue;
                };
                let sem = tree.authored_semantics(node).unwrap();
                assert_eq!(sem.level, Some(row.row.depth));
                assert_eq!(sem.position_in_set, Some(row.index + 3));
                assert_eq!(sem.flags.contains(F::EXPANDED), row.row.expanded);
                if row.row.depth == 1 && y == 0. {
                    assert_eq!(sem.row_parent, mounted.row_node(&window.rows[0].row.key));
                    assert!(sem.row_parent.is_some());
                }
                let TableRowKey::Data(key) = &row.row.key else {
                    continue;
                };
                let cell = mounted
                    .cell_node(&CellKey {
                        row: key.clone(),
                        column: "price".into(),
                    })
                    .unwrap();
                let expected = if hidden {
                    vec![price]
                } else {
                    vec![metrics, price]
                };
                assert_eq!(
                    tree.semantic_node(cell)
                        .unwrap()
                        .column_header_targets()
                        .collect::<Vec<_>>(),
                    expected
                );
                let qty_cell = mounted
                    .cell_node(&CellKey {
                        row: key.clone(),
                        column: "qty".into(),
                    })
                    .unwrap();
                let expected = if hidden {
                    vec![qty]
                } else {
                    vec![metrics, qty]
                };
                assert_eq!(
                    tree.semantic_node(qty_cell)
                        .unwrap()
                        .column_header_targets()
                        .collect::<Vec<_>>(),
                    expected
                );
                checked += 1;
            }
            assert!(checked > 1);
        }
    });
}

fn header_row(tree: &mut UiTree, table: NodeId, key: &str) -> (NodeId, NodeId) {
    use fret_core::{
        NodeKind, NodeStyle,
        semantics::{SemanticsNode, SemanticsRole as R},
    };
    let row = tree
        .spawn_child(table, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let header = tree
        .spawn_child(row, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(row)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Row)))
        .unwrap();
    tree.node_mut(header).unwrap().set_key(key).unwrap();
    tree.node_mut(header)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::ColumnHeader)))
        .unwrap();
    (row, header)
}

#[test]
fn three_and_four_level_header_bind_and_layout_remain_allocation_free() {
    use fret_core::{
        NodeKind, NodeStyle,
        semantics::{SemanticsNode, SemanticsRole as R},
    };
    for levels in [3, 4] {
        with_mount(false, |tree, mounted, leaf| {
            let table = tree.parent(leaf).unwrap();
            let viewport = tree.children(table)[0];
            let price = tree.children(leaf)[1];
            let mut children = vec![
                ColumnGroupChild::Leaf("price".into()),
                ColumnGroupChild::Leaf("qty".into()),
            ];
            let mut headers = vec![price];
            let mut order = vec![leaf];
            for key in ["metrics", "tools", "all"].into_iter().take(levels - 1) {
                let (row, node) = header_row(tree, table, key);
                order.push(row);
                headers.push(node);
                children = vec![ColumnGroupChild::Group(ColumnGroup {
                    key: key.into(),
                    label: key.into(),
                    children,
                })];
            }
            let ColumnGroupChild::Group(group) = children.remove(0) else {
                unreachable!()
            };
            mounted.table.set_column_groups(vec![group]).unwrap();
            order.reverse();
            headers.reverse();
            order.push(viewport);
            let name = tree
                .spawn_child(order[0], NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.node_mut(name).unwrap().set_key("name").unwrap();
            tree.node_mut(name)
                .unwrap()
                .set_semantics(Some(SemanticsNode::new(R::ColumnHeader)))
                .unwrap();
            tree.reorder_children(table, &order).unwrap();
            let mut buffers = TableWindowBuffers::default();
            let mut sync = |tree: &mut UiTree, mounted: &mut MountedTable, y| {
                mounted
                    .sync_window_into(tree, request(y), &mut buffers, |_, _| {})
                    .unwrap();
                tree.layout(LayoutPass::new(ViewportMetrics::new([160., 160.])));
            };
            for y in 241..245 {
                sync(tree, mounted, f64::from(y));
            }
            let stats = measure(|| {
                for y in 245..260 {
                    sync(tree, mounted, f64::from(y));
                }
            });
            assert_eq!(
                (stats.count_total, stats.bytes_total),
                (0, 0),
                "levels={levels}: {stats:?}"
            );
            let key = CellKey {
                row: "record-11".into(),
                column: "price".into(),
            };
            let cell = mounted.cell_node(&key).unwrap();
            let path = |tree: &UiTree| {
                tree.semantic_node(cell)
                    .unwrap()
                    .column_header_targets()
                    .collect::<Vec<_>>()
            };
            assert_eq!(path(tree), headers);
            assert_eq!(tree.semantic_node(name).unwrap().row_span, Some(levels));
            assert_eq!(tree.semantic_node(headers[0]).unwrap().col_span, Some(2));
            tree.set_aria_hidden(order[0], true);
            sync(tree, mounted, 260.);
            assert_eq!(path(tree), headers[1..]);
            assert_eq!(
                tree.semantic_node(order[1]).unwrap().position_in_set,
                Some(1)
            );
        });
    }
}

fn live_table(tree: &mut UiTree, header: NodeId) -> fret_test::FretTester {
    let root = tree.parent(header).unwrap();
    fret_test::FretTester::new(std::mem::take(tree), DataStore::new(), root, (160., 160.))
}

#[test]
fn unkeyed_headers_bind_to_column_identity_across_reorder_and_hide() {
    with_mount(false, |tree, mounted, row| {
        mounted.table = Table::new(
            ["name", "price", "rank"]
                .map(|key| ColumnDef::new(key, 40.))
                .into(),
        )
        .unwrap();
        mounted.table.set_rows(vec![Row::new("data")]).unwrap();
        let headers = tree.children(row).to_vec();
        let mut ui = live_table(tree, row);
        let mut consumer = None;
        for step in 0..3 {
            if step == 1 {
                assert!(mounted.table.move_column("rank", 0));
            }
            if step == 2 {
                assert!(mounted.table.set_column_visible("rank", false));
            }
            let window = mounted.table.window(request(0.));
            mounted
                .reconcile_nodes(&mut ui.tree, &window, |_, _| {})
                .unwrap();
            let live = consumer
                .get_or_insert_with(|| fret_test::test_support::live_access::LiveAccess::new(&ui));
            live.replay(&ui);
            let tree = &ui.tree;
            for (i, column) in ["name", "price", "rank"].iter().enumerate() {
                let cell = mounted.cell_node(&CellKey {
                    row: "data".into(),
                    column: (*column).into(),
                });
                if i == 2 && step == 2 {
                    assert!(cell.is_none());
                    continue;
                }
                let sem = tree.semantic_node(cell.unwrap()).unwrap();
                assert_eq!(
                    live.node(cell.unwrap()).data().labelled_by(),
                    [live.id(headers[i])]
                );
                assert_eq!(
                    sem.column_header_targets().collect::<Vec<_>>(),
                    [headers[i]]
                );
                assert_eq!(
                    tree.semantic_node(headers[i]).unwrap().position_in_set,
                    sem.position_in_set
                );
            }
        }
    });
}

#[test]
fn offscreen_parent_retains_identity_until_reentry() {
    with_mount(true, |tree, mounted, header| {
        let mut ui = live_table(tree, header);
        let mut consumer = None;
        let mut buffers = TableWindowBuffers::default();
        let mut parent = None;
        for y in [0., 960., 0.] {
            let window = mounted
                .sync_window_into(
                    &mut ui.tree,
                    WindowRequest {
                        sticky_groups: false,
                        ..request(y)
                    },
                    &mut buffers,
                    |_, _| {},
                )
                .unwrap();
            assert_eq!(window.rows.iter().any(|r| r.index == 0), y == 0.);
            let child = window.rows.iter().find(|r| r.row.depth == 1).unwrap();
            let node = mounted.row_node(&child.row.key).unwrap();
            let tree = &ui.tree;
            let current = tree.semantic_node(node).unwrap().row_parent.unwrap();
            let live = consumer
                .get_or_insert_with(|| fret_test::test_support::live_access::LiveAccess::new(&ui));
            live.replay(&ui);
            assert_eq!(live.node(node).data().member_of(), Some(live.id(current)));
            assert_eq!(*parent.get_or_insert(current), current);
            assert_eq!(tree.semantic_node(current).unwrap().level, Some(0));
            if y == 0. {
                assert_eq!(mounted.row_node(&window.rows[0].row.key), Some(current));
            }
        }
    });
}

#[test]
fn pinned_header_segments_publish_their_own_contiguous_spans() {
    use fret_core::{
        NodeKind, NodeStyle,
        semantics::{SemanticsNode, SemanticsRole as R},
    };
    with_mount(false, |tree, mounted, leaf| {
        let table = tree.parent(leaf).unwrap();
        let viewport = tree.children(table)[0];
        mounted
            .table
            .set_column_groups(vec![ColumnGroup {
                key: "tools".into(),
                label: "Tools".into(),
                children: ["name", "price", "qty"]
                    .map(|key| ColumnGroupChild::Leaf(key.into()))
                    .into(),
            }])
            .unwrap();
        let (row, left) = header_row(tree, table, "tools");
        tree.node_mut(left).unwrap().clear_key().unwrap();
        let center = tree
            .spawn_child(row, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(center)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::ColumnHeader)))
            .unwrap();
        tree.reorder_children(table, &[row, leaf, viewport])
            .unwrap();
        let window = mounted.table.window(request(0.));
        mounted.reconcile_nodes(tree, &window, |_, _| {}).unwrap();
        let ui = live_table(tree, leaf);
        let live = fret_test::test_support::live_access::LiveAccess::new(&ui);
        for (id, start, len) in [(left, 0, 1), (center, 1, 2)] {
            let sem = ui.tree.semantic_node(id).unwrap();
            assert_eq!(
                (sem.position_in_set, sem.col_span, sem.row_span),
                (Some(start + 1), Some(len), Some(1))
            );
            let access = live.node(id);
            assert_eq!(access.data().column_index(), Some(start));
            assert_eq!(access.data().column_span(), Some(len));
            assert_eq!(access.data().row_span(), Some(1));
        }
    });
}

#[test]
fn hundred_million_cell_drag_stores_only_the_axes() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut table = Table::new(
        (0..1_000)
            .map(|i| ColumnDef::new(i.to_string(), 40.))
            .collect(),
    )
    .unwrap();
    table
        .set_rows((0..100_000).map(|i| Row::new(i.to_string())).collect())
        .unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let seat = SeatId::PRIMARY;
    let drag = |rows: usize, columns: usize| TableMarquee {
        target: MarqueeTarget::Cells,
        start: [0.; 2],
        end: [columns as f64 * 40., rows as f64 * 24.],
    };
    let start = std::time::Instant::now();
    let stats = measure(|| {
        for (rows, cols) in [(1, 1), (100_000, 1_000), (25, 17), (0, 0), (100_000, 1_000)] {
            assert!(table.preview_marquee(seat, drag(rows, cols)));
            assert_eq!(table.selected_cell_count(), rows * cols);
            assert_eq!(table.selected_cells().count(), rows * cols);
            assert_eq!(table.cell_selected("99999", "999"), rows == 100_000);
        }
        table.cancel_marquee(seat, MarqueeTarget::Cells);
        assert_eq!(table.selected_cell_count(), 0);
        table.preview_marquee(seat, drag(100_000, 1_000));
        table.finish_marquee(seat, MarqueeTarget::Cells);
        table.cancel_marquee(seat, MarqueeTarget::Cells);
        assert_eq!(table.selected_cell_count(), 100_000_000);
        assert!(table.select_cell("50000", "500", false, true));
        assert_eq!(table.selected_cells().count(), 99_999_999);
        assert!(table.select_marquee(drag(100_000, 1_000), true));
        assert_eq!(table.selected_cell_count(), 100_000_000);
    });
    assert!(
        stats.bytes_total < 16_384 && stats.count_total <= 12,
        "{stats:?}"
    );
    let elapsed = start.elapsed();
    eprintln!("Marquee operations on 100M cells took {elapsed:?}, {stats:?}");
    assert!(elapsed < std::time::Duration::from_millis(500));
    let mut wide = false;
    assert_idle(|| {
        wide = !wide;
        table.preview_marquee(seat, drag(100_000, if wide { 1_000 } else { 1 }));
        assert_eq!(table.selected_cells().count(), 100_000_000);
    });
}

#[test]
fn rtl_horizontal_scroll_with_pins_disabled_rows_and_marquee_reuses_storage() {
    use fret_core::{PseudoState, layout::Direction};
    use fret_table::{MarqueeTarget, TableMarquee};
    with_mount(false, |tree, mounted, _| {
        tree.set_root_language(Direction::Rtl, None);
        mounted
            .table
            .set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
        let mut buffers = TableWindowBuffers::default();
        let req = |x, y| WindowRequest {
            scroll: [x, y],
            ..request(y)
        };
        for i in 0..100 {
            mounted
                .sync_window_into(
                    tree,
                    req(10., i as f64 * 120.),
                    &mut buffers,
                    |tree, change| {
                        if let TableNodeChange::Row(PoolChange::Bind {
                            key: TableRowKey::Data(key),
                            node,
                            ..
                        }) = change
                        {
                            tree.set_pseudo_state(node, PseudoState::DISABLED, !key.ends_with('0'));
                        }
                    },
                )
                .unwrap();
        }
        assert!(mounted.table.select_all());
        assert_eq!(mounted.table.selected_row_count(), 50);
        assert!(mounted.table.select_row("record-10", false, true));
        let mut x = 1.;
        assert_idle(|| {
            x = 40. - x;
            let window = mounted
                .sync_window_into(tree, req(x, 11_880.), &mut buffers, |_, _| {})
                .unwrap();
            assert_eq!(window.scroll[0], x);
            assert_eq!(window.columns[0].pin, ColumnPin::Left);
            assert_eq!(mounted.table.selected_row_count(), 49);
            mounted.table.preview_marquee(
                SeatId::PRIMARY,
                TableMarquee {
                    target: MarqueeTarget::Cells,
                    start: [0., 0.],
                    end: [110. + x, 12_000.],
                },
            );
            assert_eq!(
                mounted.table.selected_cell_count(),
                if x > 10. { 150 } else { 100 }
            );
        });
    });
}

#[test]
fn repeated_freezes_coalesce_matching_axes_and_keep_counts_allocation_free() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut table = model(false);
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    for i in 0..24 {
        let drag = TableMarquee {
            target: MarqueeTarget::Cells,
            start: [0., 0.],
            end: [200., 12_000.],
        };
        table.select_marquee(drag, true);
        assert!(table.move_column("price", if i % 2 == 0 { 2 } else { 1 }));
        let stats = measure(|| {
            assert_eq!(table.selected_cell_count(), 1_500);
            assert_eq!(table.selected_cells().count(), 1_500);
        });
        assert_eq!(stats.count_total, 0, "{stats:?}");
    }
}

#[test]
fn sparse_holes_do_not_split_or_duplicate_wide_axes_on_freeze() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut table = Table::new(
        (0..10_000)
            .map(|i| ColumnDef::new(i.to_string(), 40.))
            .collect(),
    )
    .unwrap();
    table
        .set_rows((0..1_000).map(|i| Row::new(i.to_string())).collect())
        .unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let strip = |y, height| TableMarquee {
        target: MarqueeTarget::Cells,
        start: [0., y * 24.],
        end: [400_000., (y + height) * 24.],
    };
    assert!(table.select_marquee(strip(0., 1_000.), false));
    for i in 0..1_000 {
        let key = i.to_string();
        assert!(table.select_cell(&key, &key, false, true));
    }
    assert_eq!(table.selected_cell_count(), 9_999_000);
    let start = std::time::Instant::now();
    let stats = measure(|| {
        // Trigger compaction with disjoint strips sharing the full column axis.
        for i in 0..16 {
            assert!(table.select_marquee(strip(f64::from(i * 2), 1.), true));
        }
        table.set_sort(vec![SortColumn {
            column: "0".into(),
            direction: SortDirection::Descending,
        }]);
        table.row_order();
        assert_eq!(table.selected_cell_count(), 9_999_016);
    });
    let elapsed = start.elapsed();
    eprintln!("Sparse compaction and freeze took {elapsed:?}, {stats:?}");
    assert!(stats.bytes_total < 4 * 1024 * 1024, "{stats:?}");
    assert!(elapsed < std::time::Duration::from_secs(1));
    assert!(table.cell_selected("30", "30"));
    assert!(!table.cell_selected("31", "31"));
}

#[test]
fn moving_preview_over_sorted_frozen_cells_reuses_rank_index() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut table = Table::new(
        (0..100)
            .map(|i| ColumnDef::new(i.to_string(), 40.))
            .collect(),
    )
    .unwrap();
    table
        .set_rows(
            (0..100_000)
                .map(|i| {
                    let mut row = Row::new(i.to_string());
                    row.cells.insert("0".into(), UiValue::I64(i));
                    row
                })
                .collect(),
        )
        .unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let mut drag = TableMarquee {
        target: MarqueeTarget::Cells,
        start: [0., 0.],
        end: [70. * 40., 60_000. * 24.],
    };
    assert!(table.select_marquee(drag, false));
    table.set_sort(vec![SortColumn {
        column: "0".into(),
        direction: SortDirection::Descending,
    }]);
    let mut frame = 0_usize;
    assert_idle(|| {
        frame += 1;
        let rows = 30_000 + frame * 1_500;
        let left = frame;
        drag.start[0] = left as f64 * 40.;
        drag.end = [100. * 40., rows as f64 * 24.];
        assert!(table.preview_marquee(SeatId(2), drag));
        let overlap = rows.saturating_sub(40_000) * (70 - left);
        assert_eq!(
            table.selected_cell_count(),
            4_200_000 + rows * (100 - left) - overlap
        );
    });
}

#[test]
fn full_grid_above_wasm32_capacity_counts_holes_before_saturating() {
    use fret_table::{MarqueeTarget, TableMarquee};
    let mut table = Table::new(
        (0..65_536)
            .map(|i| ColumnDef::new(i.to_string(), 40.))
            .collect(),
    )
    .unwrap();
    table
        .set_rows((0..65_536).map(|i| Row::new(i.to_string())).collect())
        .unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let drag = TableMarquee {
        target: MarqueeTarget::Cells,
        start: [0.; 2],
        end: [65_536. * 40., 65_536. * 24.],
    };
    assert!(table.select_marquee(drag, false));
    let full = 65_536_u64 * 65_536;
    assert_eq!(
        table.selected_cell_count(),
        usize::try_from(full).unwrap_or(usize::MAX)
    );
    let mut iter = table.selected_cells();
    assert!(iter.next().is_some());
    assert_eq!(iter.count(), u32::MAX as usize);
    assert!(table.select_cell("0", "0", false, true));
    assert_eq!(table.selected_cell_count(), u32::MAX as usize);
    assert!(table.set_column_visible("0", false));
    assert_eq!(table.selected_cell_count(), u32::MAX as usize);
    assert!(table.preview_marquee(SeatId(2), drag));
    assert_eq!(table.selected_cell_count(), u32::MAX as usize);
}
