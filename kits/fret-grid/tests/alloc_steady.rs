#![forbid(unsafe_code)]
use fret_core::{NodeKind, UiTree};
use fret_grid::{Grid, GridLayout};

#[test]
fn unchanged_and_subcell_scrolled_viewports_reuse_storage() {
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![20.; 100],
        column_widths: vec![20.; 100],
    })
    .unwrap();
    grid.set_viewport([80., 80.]).unwrap();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let mut sync = |offset| {
        grid.scroll_to([offset, offset]);
        let plan = grid
            .sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
            .unwrap();
        assert!(plan.tiles.len() >= 16);
    };
    for offset in [1., 2., 1.] {
        sync(offset);
    }
    let stats = allocation_counter::measure(|| {
        for offset in [1., 1., 2., 1.] {
            sync(offset);
        }
    });
    assert_eq!(stats.count_total, 0, "{stats:?}");
}

#[test]
fn populated_flow_and_matrix_recycle_one_band_at_a_time() {
    use fret_grid::{Cell, GridItem, GridOptions, GridSection, PoolChange, RowKey};
    for (flow, drag) in [(true, true), (false, true), (true, false), (false, false)] {
        let layout = if flow {
            GridLayout::Responsive {
                tile_width: 20.,
                tile_height: 20.,
                header_height: 10.,
            }
        } else {
            GridLayout::Matrix {
                row_heights: vec![20.; 100],
                column_widths: vec![20.; 10],
            }
        };
        let mut grid = Grid::new(layout).unwrap();
        if !drag {
            grid.set_drag_payload_mapper(|_| None);
        }
        grid.set_options(GridOptions::default().with_overscan(0));
        grid.set_viewport([80., 80.]).unwrap();
        let item = |key| GridItem {
            key: RowKey::Uint(key),
            value: fret_core::UiValue::U64(key),
        };
        if flow {
            grid.set_sections(vec![GridSection {
                items: (0..400).map(item).collect(),
                ..Default::default()
            }])
            .unwrap();
        } else {
            for i in 0..1000 {
                grid.insert_cell(Cell::new(i / 10, i % 10), item(i as u64))
                    .unwrap();
            }
        }
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        let _overlay = tree
            .spawn_child(root, NodeKind::Box, Default::default())
            .unwrap();
        // Warm the tree's bounded semantic history as well as the pool. The
        // grid keeps its subscription live across the entire scroll sequence.
        grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
            .unwrap();
        for i in 0..4096 {
            tree.set_pseudo_state(root, fret_core::PseudoState::SELECTED, i % 2 == 0);
        }
        let mut sync = |offset| {
            grid.scroll_to([0., offset]);
            let mut recycled = 0;
            let plan = grid
                .sync_nodes_borrowed(&mut tree, root, &[], |_, event| {
                    if let PoolChange::Bind {
                        key,
                        previous: Some(previous),
                        ..
                    } = event
                    {
                        assert_ne!(previous, key);
                        recycled += 1;
                    }
                })
                .unwrap();
            assert_eq!(plan.tiles.len(), 20);
            recycled
        };
        for i in 0..8 {
            sync(1. + 20. * i as f64);
        }
        let stats = allocation_counter::measure(|| {
            for offset in [141., 142., 143., 144.] {
                assert_eq!(sync(offset), 0);
            }
        });
        eprintln!("flow={flow} drag={drag} stable={stats:?}");
        assert_eq!(stats.count_total, 0, "{stats:?}");
        let cross = allocation_counter::measure(|| {
            for i in 8..40 {
                assert_eq!(sync(1. + 20. * i as f64), 4);
            }
        });
        eprintln!("flow={flow} drag={drag} recycled={cross:?}");
        // Four new item previews each own a boxed style and a shared preview.
        // The common budget covers core recycling and occasional pool growth.
        let previews = if drag { 4 } else { 0 };
        assert!(
            cross.count_total <= 32 * (2 + 2 * previews) + 4,
            "{cross:?}"
        );
        assert!(
            cross.bytes_total <= 32 * (512 + previews * 1664),
            "{cross:?}"
        );
    }
}

#[test]
fn sole_grid_subscriber_recycles_without_reallocating_semantic_history() {
    use fret_grid::{GridItem, GridOptions, GridSection, PoolChange, RowKey};
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 20.,
        tile_height: 20.,
        header_height: 10.,
    })
    .unwrap();
    grid.set_options(GridOptions::default().with_overscan(0));
    grid.set_drag_payload_mapper(|_| None);
    grid.set_viewport([20.; 2]).unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..2)
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: fret_core::UiValue::Null,
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
        .unwrap();
    let mut recycle = || {
        for offset in [20., 0.] {
            grid.scroll_to([0., offset]);
            let mut recycled = false;
            grid.sync_nodes_borrowed(&mut tree, root, &[], |_, event| {
                recycled |= matches!(
                    event,
                    PoolChange::Bind {
                        previous: Some(_),
                        ..
                    }
                );
            })
            .unwrap();
            assert!(recycled);
        }
    };
    // Fill the bounded history before measuring steady-state scrolling.
    for _ in 0..1024 {
        recycle();
    }
    let stats = allocation_counter::measure(|| {
        for _ in 0..64 {
            recycle();
        }
    });
    assert_eq!(stats.count_total, 0, "{stats:?}");
}
