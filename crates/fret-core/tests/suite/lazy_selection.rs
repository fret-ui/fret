use fret_core::{
    CollectionTopology, ItemEligibility, SeatId, SelectionCore, SelectionDelta,
    behaviors::{SelectionMode, SelectionOp},
};

struct Rows<'a> {
    keys: &'a [usize],
    disabled: usize,
}

impl CollectionTopology<usize> for Rows<'_> {
    fn eligibility(&self, key: &usize) -> ItemEligibility {
        if *key >= self.keys.len() {
            return ItemEligibility::empty();
        }
        let mut flags = ItemEligibility::all();
        flags.set(ItemEligibility::SELECTABLE, *key != self.disabled);
        flags.set(ItemEligibility::VISIBLE, *key != 3);
        flags
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a usize>
    where
        usize: 'a,
    {
        self.keys.iter()
    }
}

#[test]
fn selecting_all_without_an_anchor_includes_future_keys() {
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let empty = Rows {
        keys: &[],
        disabled: 2,
    };
    assert!(selection.select_all_except());
    assert!(selection.is_all_except());
    assert_eq!(selection.selected_count(&empty), 0);
    assert!(selection.cursor(SeatId::PRIMARY).is_none());
    let populated = Rows {
        keys: &[0, 1, 2],
        disabled: 2,
    };
    assert_eq!(selection.selected_count(&populated), 2);
}

#[test]
fn lazy_selection_stores_only_exceptions_and_projects_live_keys() {
    let keys: Vec<_> = (0..100_000).collect();
    let rows = Rows {
        keys: &keys,
        disabled: 2,
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let seat = SeatId::PRIMARY;
    let stats = allocation_counter::measure(|| {
        assert!(selection.select_all_except());
    });
    assert_eq!(stats.count_total, 0);
    assert_eq!(selection.exceptions().unwrap().capacity(), 0);
    assert_eq!(selection.selected_count(&rows), 99_998);
    for key in [2, 3, 100_000] {
        assert!(!selection.is_selected(&key, &rows));
        selection.select(seat, &key, SelectionOp::Toggle, &rows, &mut delta);
        assert!(delta.is_empty());
    }
    selection.select(seat, &4, SelectionOp::Toggle, &rows, &mut delta);
    assert_eq!(delta.removed(), [4]);
    assert!(!selection.contains(&4));
    assert_eq!(
        selection
            .selected_in_order(&rows)
            .take(3)
            .copied()
            .collect::<Vec<_>>(),
        [0, 1, 5]
    );
    selection.select(seat, &4, SelectionOp::Toggle, &rows, &mut delta);
    assert_eq!(delta.added(), [4]);
    for key in [8, 4, 1] {
        selection.select(seat, &key, SelectionOp::Toggle, &rows, &mut delta);
    }
    selection.select(seat, &5, SelectionOp::Extend, &rows, &mut delta);
    assert_eq!(delta.added(), [1, 4]);
    assert_eq!(selection.exceptions().unwrap().len(), 1);
    assert!(!selection.contains(&8));
    assert_eq!(selection.selected_count(&rows), 99_997);
    selection.select(seat, &0, SelectionOp::Replace, &rows, &mut delta);
    assert!(!selection.is_all_except());
    assert_eq!(selection.iter().copied().collect::<Vec<_>>(), [0]);
    assert!(selection.select_all_except());
    selection.clear(&mut delta);
    assert!(selection.is_empty());
    assert!(selection.cursor(seat).is_none());
    assert!(delta.is_empty());
    assert!(!SelectionCore::<usize>::default().select_all_except());
}

#[test]
fn lazy_retention_prunes_exclusions_and_reanchors_each_seat() {
    let keys = [0, 1, 2, 3, 4, 5, 6];
    let before = Rows {
        keys: &keys,
        disabled: 2,
    };
    let after = Rows {
        keys: &keys[..6],
        disabled: 4,
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let primary = SeatId::PRIMARY;
    let other = SeatId(1);
    selection.select_all_except();
    for (seat, key) in [(primary, 4), (primary, 6), (other, 1)] {
        selection.select(seat, &key, SelectionOp::Toggle, &before, &mut delta);
    }
    selection.retain_with_topology(&before, &after, &mut delta, |_, _| true);
    assert_eq!(
        selection.cursor(primary).unwrap().anchor().copied(),
        Some(5)
    );
    assert_eq!(selection.cursor(other).unwrap().anchor().copied(), Some(1));
    assert_eq!(selection.exceptions().unwrap().len(), 1);
    assert_eq!(
        selection
            .selected_in_order(&after)
            .copied()
            .collect::<Vec<_>>(),
        [0, 2, 5]
    );
    for seat in [primary, other] {
        selection.apply_range_contribution(seat, [&1], &after, &mut delta);
    }
    selection.apply_range_contribution(primary, [], &after, &mut delta);
    assert!(selection.contains(&1));
    selection.apply_range_contribution(other, [], &after, &mut delta);
    assert_eq!(delta.removed(), [1]);
    selection.add(&1, &after, &mut delta);
    assert_eq!(delta.added(), [1]);
    selection.remove(&1, &mut delta);
    selection.select_all(&after, &mut delta);
    assert_eq!(delta.added(), [1]);
    assert_eq!(selection.len(), 4);
    assert!(!selection.is_all_except());
}
