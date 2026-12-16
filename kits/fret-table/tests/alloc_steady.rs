#![forbid(unsafe_code)]
use allocation_counter::measure;
use fret_core::{UiTree, UiValue};
use fret_data::{DataStore, blueprint::parse_blueprint_with_tags, patch::MountOptions};
use fret_table::{
    ColumnDef, ColumnGroup, ColumnGroupChild, ColumnPin, DATA_TABLE_TAG, PoolChange, Row, Table,
    TableNodeChange, TableRowKey, TableWindowBuffers, Tables, WindowRequest,
};

fn model(grouped: bool) -> Table {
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
            (0..500)
                .map(|i| {
                    let mut row = Row::new(format!("record-{i}"));
                    row.cells.insert("group".into(), UiValue::I64(i / 100));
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

#[test]
fn mounted_steady_and_recycling_frames() {
    for grouped in [false, true] {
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
        tables.get_mut(id).unwrap().table = model(grouped);
        let mut buffers = TableWindowBuffers::default();
        exercise(
            |y| {
                let mut recycled = 0;
                let window = tables
                    .get_mut(id)
                    .unwrap()
                    .sync_window_into(&mut tree, request(y), &mut buffers, |_, event| {
                        if matches!(
                            event,
                            TableNodeChange::Row(PoolChange::Bind {
                                previous: Some(_),
                                ..
                            })
                        ) {
                            recycled += 1;
                        }
                    })
                    .unwrap();
                assert_eq!(window.scroll[1], y);
                recycled
            },
            true,
            grouped,
        );
    }
}
