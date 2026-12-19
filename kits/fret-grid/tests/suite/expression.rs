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
