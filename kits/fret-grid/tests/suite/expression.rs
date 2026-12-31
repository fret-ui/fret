use fret_core::{NodeKind, UiTree, UiValue};
use fret_grid::{
    Cell, Grid, GridItem, GridLayout, GridSection, GridSelectionExpr, GridSlot, PoolChange, RowKey,
};

#[test]
fn expression_matches_dense_oracle_across_edits_and_epoch_changes() {
    let mut expr = GridSelectionExpr::explicit(1, []);
    let mut selected = [false; 64];
    let mut seed = 12345_u32;
    for step in 0..4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let key = (seed >> 16) as usize % selected.len();
        let scope = step / 256 + 1;
        if scope > expr.scope() {
            selected.fill(false);
            assert!(expr.reconcile(scope, []));
            assert!(!expr.reconcile(scope - 1, [key]));
        }
        match seed % 11 {
            0 => {
                expr.select_all();
                selected.fill(true);
            }
            1 => {
                expr.invert();
                selected.iter_mut().for_each(|value| *value = !*value);
            }
            2 => {
                expr.subtract([key, key]);
                selected[key] = false;
            }
            3 => {
                // Permanent removal followed by insertion under the same identity.
                expr.reconcile(scope, [key]);
                selected[key] = expr.is_all_except();
            }
            4 => assert!(expr.reconcile(scope, [])), // sort
            _ => {
                selected[key] = !selected[key];
                assert_eq!(expr.toggle(key), selected[key]);
            }
        }
        assert_eq!(
            expr.selected_count(64),
            selected.iter().filter(|&&value| value).count()
        );
        for (index, expected) in selected.iter().enumerate() {
            assert_eq!(expr.is_selected(&index), *expected);
        }
    }
}

#[test]
fn record_round_trip_distinguishes_typed_keys_and_canonicalizes_order() {
    let keys = [RowKey::Int(1), RowKey::Uint(1), RowKey::from("1")];
    let expr = GridSelectionExpr::all_except(7, keys.clone());
    let reversed = GridSelectionExpr::all_except(7, keys.into_iter().rev());
    assert_eq!(expr.to_value(), reversed.to_value());
    assert_eq!(GridSelectionExpr::from_value(&expr.to_value()), Some(expr));
}

#[test]
fn ten_thousand_rows_refresh_one_occupant_and_store_three_exceptions() {
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 100.,
        tile_height: 20.,
        header_height: 20.,
    })
    .unwrap();
    grid.set_viewport([100., 120.]).unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..10_000)
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: UiValue::U64(id),
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
        .unwrap();
    let key = RowKey::Uint(3);
    let slot = GridSlot::Item(key.clone());
    let node = grid.node(&slot).unwrap();
    let occupant = tree.occupant_id(node);
    let unchanged = grid.item(&RowKey::Uint(9999)).unwrap() as *const _;
    let mut expr = GridSelectionExpr::explicit(8, []);
    let cost = allocation_counter::measure(|| {
        expr.select_all();
        expr.subtract([3, 9998, 9999].map(RowKey::Uint));
        assert!(grid.update_item(&key, UiValue::Bool(true)));
    });
    assert!(cost.bytes_total < 1024, "{cost:?}");
    assert!(grid.set_selection_expr(&expr));
    assert_eq!(grid.selected().exceptions().unwrap().len(), 3);
    assert!(!grid.set_selection_expr(&GridSelectionExpr::explicit(7, [])));
    assert_eq!(grid.selection_expr(8), expr);
    assert_eq!(expr.stored_keys().len(), 3);
    assert_eq!(expr.selected_count(10_000), 9997);
    assert_eq!(
        grid.item(&RowKey::Uint(9999)).unwrap() as *const _,
        unchanged
    );
    assert!(grid.invalidate_item(&key));
    assert!(grid.update_item(&RowKey::Uint(8888), UiValue::Bool(true)));
    assert!(!grid.update_item(&key, UiValue::Bool(true)));
    assert!(!grid.invalidate_item(&RowKey::Uint(10_000)));
    let mut refreshed = 0;
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, change| {
        let PoolChange::Bind {
            key,
            previous,
            node: bound,
        } = change
        else {
            panic!()
        };
        assert_eq!((key, previous, bound), (&slot, Some(&slot), node));
        refreshed += 1;
    })
    .unwrap();
    assert_eq!(refreshed, 1);
    assert_eq!(tree.occupant_id(node), occupant);
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| panic!())
        .unwrap();
    assert!(grid.invalidate_item(&key));
    grid.scroll_to([0., 8888. * 20.]);
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, change| {
        if let PoolChange::Bind { key, previous, .. } = change {
            assert_ne!(Some(key), previous);
        }
    })
    .unwrap();
    assert_eq!(
        grid.item_at(Cell::new(8888, 0)).unwrap().value,
        UiValue::Bool(true)
    );
}

#[test]
fn matrix_replacement_and_global_refresh_supersede_pending_keyed_work() {
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![20.],
        column_widths: vec![80.],
    })
    .unwrap();
    grid.set_viewport([80., 20.]).unwrap();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let cell = Cell::new(0, 0);
    for id in 1..=2 {
        grid.insert_cell(
            cell,
            GridItem {
                key: RowKey::Uint(id),
                value: UiValue::Null,
            },
        )
        .unwrap();
        let mut count = 0;
        grid.sync_nodes_borrowed(&mut tree, root, &[], |_, change| {
            if let PoolChange::Bind { .. } = change {
                count += 1;
            }
        })
        .unwrap();
        assert_eq!(count, 1);
        assert!(grid.update_item(&RowKey::Uint(id), UiValue::Bool(true)));
        if id == 1 {
            grid.remove_cell(cell).unwrap();
        }
    }
    grid.invalidate_content();
    let mut count = 0;
    grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| count += 1)
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn standalone_scoped_expression_preserves_off_page_keys_across_paging_until_reconcile() {
    let page = |keys: &[u64]| {
        vec![GridSection {
            items: keys
                .iter()
                .map(|&id| GridItem {
                    key: RowKey::Uint(id),
                    value: UiValue::U64(id),
                })
                .collect(),
            ..Default::default()
        }]
    };
    let a = RowKey::Uint(1);
    let b = RowKey::Uint(2);
    for is_all_except in [true, false] {
        let mut grid = Grid::new(GridLayout::Responsive {
            tile_width: 40.,
            tile_height: 20.,
            header_height: 20.,
        })
        .unwrap();
        grid.set_viewport([80., 40.]).unwrap();
        grid.set_sections(page(&[1, 2])).unwrap();
        let mut expr = if is_all_except {
            GridSelectionExpr::all_except(9, [a.clone()])
        } else {
            GridSelectionExpr::explicit(9, [a.clone()])
        };
        assert!(grid.set_selection_expr(&expr));
        assert_eq!(grid.selected_view().contains(&a), !is_all_except);
        assert_eq!(grid.selected_view().contains(&b), is_all_except);

        // Switch to page containing only B and C (A is off-page).
        grid.set_sections(page(&[2, 3])).unwrap();
        assert_eq!(grid.selection_expr(9), expr);
        assert!(grid.selection_cursor().is_none());

        // Switch back to page containing A and B: off-page membership/exclusion survived.
        grid.set_sections(page(&[1, 2])).unwrap();
        assert_eq!(grid.selection_expr(9), expr);
        assert_eq!(grid.selected_view().contains(&a), !is_all_except);
        assert_eq!(grid.selected_view().contains(&b), is_all_except);

        // Permanent deletion prunes only through reconcile.
        assert!(expr.reconcile(9, [a.clone()]));
        assert!(grid.set_selection_expr(&expr));
        assert_eq!(grid.selection_expr(9), expr);
        assert!(expr.stored_keys().is_empty());
        assert_eq!(grid.selected_view().contains(&a), is_all_except);
    }
}

#[test]
fn offscreen_item_update_and_invalidate_evict_stale_disabled_eligibility() {
    use fret_core::{
        InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, PseudoState,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_grid::GridOptions;

    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 100.,
        tile_height: 20.,
        header_height: 20.,
    })
    .unwrap();
    grid.set_options(GridOptions::default().with_overscan(0));
    grid.set_viewport([100., 40.]).unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..10u64)
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: UiValue::Bool(id >= 2),
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    fn bind(grid_values: &[bool]) -> impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>) + '_ {
        move |tree, change| {
            if let PoolChange::Bind {
                key: GridSlot::Item(RowKey::Uint(id)),
                node,
                ..
            } = change
            {
                let enabled = grid_values[*id as usize];
                tree.set_pseudo_state(node, PseudoState::DISABLED, !enabled);
            }
        }
    }
    let mut enabled = vec![true; 10];
    enabled[0] = false;
    enabled[1] = false;
    grid.sync_nodes(&mut tree, root, &[], bind(&enabled))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100., 40.])));

    // Scroll items 0 and 1 offscreen so their disabled eligibility is retained in cache.
    grid.scroll_to([0., 120.]);
    grid.sync_nodes(&mut tree, root, &[], bind(&enabled))
        .unwrap();
    assert!(grid.node(&GridSlot::Item(RowKey::Uint(0))).is_none());
    assert!(grid.node(&GridSlot::Item(RowKey::Uint(1))).is_none());

    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(1, [])));
    assert!(!grid.selected_view().contains(&RowKey::Uint(0)));
    assert!(!grid.selected_view().contains(&RowKey::Uint(1)));
    assert!(grid.selected_view().contains(&RowKey::Uint(6)));

    // Re-enable offscreen item 0 via update_item and item 1 via invalidate_item.
    enabled[0] = true;
    enabled[1] = true;
    assert!(grid.update_item(&RowKey::Uint(0), UiValue::Bool(true)));
    assert!(grid.invalidate_item(&RowKey::Uint(1)));

    // Immediately eligible in AllExcept while still offscreen.
    assert!(grid.node(&GridSlot::Item(RowKey::Uint(0))).is_none());
    assert!(grid.node(&GridSlot::Item(RowKey::Uint(1))).is_none());
    assert!(grid.selected_view().contains(&RowKey::Uint(0)));
    assert!(grid.selected_view().contains(&RowKey::Uint(1)));

    // Keyboard navigation reaches item 0 (no longer skipped as disabled).
    assert!(tree.set_focus_in(root, root));
    let event = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Home,
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    let mut response = tree.dispatch(root, event.clone(), Default::default());
    assert!(grid.handle_selection_input(&mut tree, &event, &mut response));
    assert_eq!(grid.selection_cursor(), Some(&RowKey::Uint(0)));

    // Navigating down lands on re-enabled item 1 as well.
    let down = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), Modifiers::default()),
        repeat: false,
    };
    let mut response = tree.dispatch(root, down.clone(), Default::default());
    assert!(grid.handle_selection_input(&mut tree, &down, &mut response));
    assert_eq!(grid.selection_cursor(), Some(&RowKey::Uint(1)));
}

#[test]
fn lazy_count_tracks_only_current_selectable_exclusions_at_50k() {
    use fret_core::PseudoState;
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 20.,
        tile_height: 20.,
        header_height: 10.,
    })
    .unwrap();
    grid.set_viewport([100., 20.]).unwrap();
    let section = |range: std::ops::Range<u64>| GridSection {
        items: range
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: UiValue::Null,
            })
            .collect(),
        ..Default::default()
    };
    grid.set_sections(vec![section(0..50_000)]).unwrap();
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(
        1,
        [1, 49_999, 50_000].map(RowKey::Uint)
    )));
    let check = |grid: &Grid, expected| {
        let view = grid.selected_view();
        assert_eq!(view.iter().count(), expected);
        let stats = allocation_counter::measure(|| {
            for _ in 0..128 {
                assert_eq!(std::hint::black_box(view).len(), expected);
            }
        });
        assert_eq!(stats.count_total, 0, "{stats:?}");
    };
    check(&grid, 49_998);
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let sync = |grid: &mut Grid, tree: &mut UiTree| {
        grid.sync_nodes_borrowed(tree, root, &[], |_, _| {})
            .unwrap();
    };
    sync(&mut grid, &mut tree);
    let [first, excluded, third] =
        [0, 1, 2].map(|id| grid.node(&GridSlot::Item(RowKey::Uint(id))).unwrap());
    tree.set_pseudo_state(first, PseudoState::DISABLED, true);
    tree.set_pseudo_state(excluded, PseudoState::DISABLED, true);
    tree.set_pseudo_state(third, PseudoState::READ_ONLY, true);
    sync(&mut grid, &mut tree);
    check(&grid, 49_997);
    tree.set_pseudo_state(first, PseudoState::DISABLED, false);
    // The last change before recycling must be captured even without layout.
    tree.set_pseudo_state(third, PseudoState::DISABLED, true);
    grid.scroll_to([0., 200.]);
    sync(&mut grid, &mut tree);
    assert!(grid.selected_view().contains(&RowKey::Uint(0)));
    assert!(!grid.selected_view().contains(&RowKey::Uint(2)));
    check(&grid, 49_997);
    assert!(grid.invalidate_item(&RowKey::Uint(2)));
    check(&grid, 49_998);
    grid.set_sections(vec![section(2..50_002)]).unwrap();
    check(&grid, 49_998);
    grid.set_sections(vec![section(0..4)]).unwrap();
    check(&grid, 3);
    grid.detach_nodes(&mut tree, |_, _| {});
    check(&grid, 3);
}

#[test]
fn disabled_matrix_item_does_not_follow_a_reused_key() {
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![20.; 10],
        column_widths: vec![20.],
    })
    .unwrap();
    grid.set_viewport([20.; 2]).unwrap();
    let item = GridItem {
        key: RowKey::Uint(0),
        value: UiValue::Null,
    };
    let cell = Cell::new(0, 0);
    grid.insert_cell(cell, item.clone()).unwrap();
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(1, [])));
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    let node = grid.node(&GridSlot::Item(item.key.clone())).unwrap();
    tree.set_pseudo_state(node, fret_core::PseudoState::DISABLED, true);
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    assert!(grid.selected_view().is_empty());
    grid.remove_cell(cell).unwrap();
    assert_eq!(grid.selected_view().len(), 0);
    grid.insert_cell(Cell::new(9, 0), item).unwrap();
    assert_eq!(grid.selected_view().len(), 1);
    tree.set_pseudo_state(node, fret_core::PseudoState::READ_ONLY, true);
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    assert_eq!(grid.selected_view().len(), 1);
}

fn responsive_items(viewport: [f64; 2], count: u64) -> Grid {
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 20.,
        tile_height: 20.,
        header_height: 10.,
    })
    .unwrap();
    grid.set_options(fret_grid::GridOptions::default().with_overscan(0));
    grid.set_viewport(viewport).unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..count)
            .map(|id| GridItem {
                key: RowKey::Uint(id),
                value: UiValue::Null,
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    grid
}

#[test]
fn changed_resident_values_are_invalidated_before_scroll_out() {
    use fret_core::PseudoState;
    let mut grid = responsive_items([60., 20.], 6);
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(1, [])));
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let sync = |grid: &mut Grid, tree: &mut UiTree| {
        grid.sync_nodes(tree, root, &[], |_, _| {}).unwrap();
    };
    sync(&mut grid, &mut tree);
    let [a, b, c] = [0, 1, 2].map(|id| grid.node(&GridSlot::Item(RowKey::Uint(id))).unwrap());
    tree.set_pseudo_state(a, PseudoState::DISABLED, true);
    tree.set_pseudo_state(c, PseudoState::DISABLED, true);
    sync(&mut grid, &mut tree);
    // B's old content becomes disabled after the last snapshot.
    tree.set_pseudo_state(b, PseudoState::DISABLED, true);
    let mut sections = grid.sections().unwrap().to_vec();
    sections[0].items[0].value = UiValue::Bool(true);
    sections[0].items[1].value = UiValue::Bool(true);
    grid.set_sections(sections).unwrap();
    grid.scroll_to([0., 20.]);
    sync(&mut grid, &mut tree);
    for id in 0..3 {
        let key = RowKey::Uint(id);
        assert!(grid.node(&GridSlot::Item(key.clone())).is_none());
        assert_eq!(grid.selected_view().contains(&key), id < 2);
    }
    assert_eq!(grid.selected_view().len(), 5);
}

#[test]
fn lazy_count_after_ten_thousand_exceptions_shrink_to_one() {
    use fret_core::{Modifiers, SeatId};
    let mut grid = responsive_items([100., 20.], 10_000);
    let large = GridSelectionExpr::all_except(1, (0..10_000).map(RowKey::Uint));
    assert!(grid.set_selection_expr(&large));
    for seat in [SeatId::PRIMARY, SeatId(2)] {
        assert!(grid.select_item_for_seat(seat, &RowKey::Uint(3), Modifiers::PRIMARY));
    }
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(1, [RowKey::Uint(42)])));
    for seat in [SeatId::PRIMARY, SeatId(2)] {
        assert_eq!(
            grid.selected().cursor(seat).unwrap().anchor,
            Some(RowKey::Uint(3))
        );
    }
    let check = |grid: &Grid| {
        let excluded = grid.selected().exceptions().unwrap();
        assert_eq!(excluded.len(), 1);
        assert!(
            excluded.capacity() <= 64,
            "capacity {}",
            excluded.capacity()
        );
        let stats = allocation_counter::measure(|| {
            for _ in 0..256 {
                assert_eq!(std::hint::black_box(grid.selected_view()).len(), 9999);
            }
        });
        assert_eq!(stats.bytes_total, 0);
    };
    check(&grid);
    assert!(grid.set_selection_expr(&large));
    let other = SeatId(3);
    assert!(grid.select_item_for_seat(other, &RowKey::Uint(0), Modifiers::PRIMARY));
    assert!(grid.select_item_for_seat(
        other,
        &RowKey::Uint(9998),
        Modifiers {
            shift: true,
            ..Default::default()
        }
    ));
    assert_eq!(
        grid.selected().cursor(other).unwrap().range_head,
        Some(RowKey::Uint(9998))
    );
    check(&grid);
}

#[test]
fn hidden_parent_preserves_only_local_restrictions_on_pool_removal() {
    use fret_core::PseudoState;
    let mut grid = responsive_items([60., 40.], 6);
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(1, [])));
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    let [hidden, disabled] = [3, 4].map(|id| grid.node(&GridSlot::Item(RowKey::Uint(id))).unwrap());
    tree.set_control_hidden(root, true);
    tree.set_pseudo_state(root, PseudoState::DISABLED, true);
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    tree.set_control_hidden(hidden, true);
    tree.set_pseudo_state(disabled, PseudoState::DISABLED, true);
    grid.set_viewport([60., 20.]).unwrap();
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    tree.set_pseudo_state(root, PseudoState::DISABLED, false);
    tree.set_control_hidden(root, false);
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    for id in 3..6 {
        let key = RowKey::Uint(id);
        assert!(grid.node(&GridSlot::Item(key.clone())).is_none());
        assert_eq!(grid.selected_view().contains(&key), id == 5);
    }
    assert_eq!(grid.selected_view().len(), 4);
}

#[test]
fn shrinking_lazy_exceptions_keeps_overlapping_marquee_claims_retractable() {
    use fret_core::SeatId;
    let mut grid = responsive_items([200., 20.], 101);
    assert!(grid.set_selection_expr(&GridSelectionExpr::all_except(
        1,
        (0..101).map(RowKey::Uint)
    )));
    let tree = UiTree::new();
    grid.preview_marquee(&tree, SeatId::PRIMARY, [0.; 2], [200.; 2]);
    assert_eq!(grid.selected_view().len(), 100);
    grid.preview_marquee(&tree, SeatId(2), [0.; 2], [20.; 2]);
    grid.cancel_marquee(SeatId::PRIMARY);
    assert_eq!(grid.selected_view().len(), 1);
    assert!(grid.selected_view().contains(&RowKey::Uint(0)));
    grid.cancel_marquee(SeatId(2));
    assert!(grid.selected_view().is_empty());
    grid.preview_marquee(&tree, SeatId::PRIMARY, [0.; 2], [200.; 2]);
    grid.finish_marquee(SeatId::PRIMARY);
    assert!(grid.selected().exceptions().unwrap().capacity() <= 64);
    assert_eq!(grid.selected_view().len(), 100);
}
