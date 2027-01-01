use std::{cell::Cell, rc::Rc};

use fret_core::behaviors::{
    SelectionMode, SelectionOp,
    selection::{
        CollectionTopology, GridCell, GridNavDelegate, GridNavStep, GridTopology, ItemEligibility,
        LinearNavDelegate, NavDelegate, SeatSelectionCursor, SelectionCore, SelectionDelta,
    },
};
use fret_core::{KeyCode, Modifiers, NavDirection, SeatId, semantics::Orientation};
use std::hash::Hash;

const LIVE: ItemEligibility = ItemEligibility::all();

struct Topology<'a, K> {
    order: &'a [K],
    flags: &'a [ItemEligibility],
}

impl<K: Eq> CollectionTopology<K> for Topology<'_, K> {
    fn eligibility(&self, key: &K) -> ItemEligibility {
        self.presentation_index(key)
            .map_or(ItemEligibility::empty(), |i| self.flags[i])
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a K>
    where
        K: 'a,
    {
        self.order.iter()
    }
}

fn mask(keys: &[u8], members: impl IntoIterator<Item = u8>) -> u8 {
    let mut mask = 0;
    for key in members {
        let bit = 1 << keys.iter().position(|&candidate| candidate == key).unwrap();
        assert_eq!(mask & bit, 0, "a key was reported twice");
        mask |= bit;
    }
    mask
}

fn assert_membership(
    keys: &[u8],
    selection: &SelectionCore<u8>,
    delta: &SelectionDelta<u8>,
    before: u8,
    after: u8,
) {
    assert_eq!(mask(keys, selection.iter().copied()), after);
    assert_eq!(mask(keys, delta.added().iter().copied()), after & !before);
    assert_eq!(mask(keys, delta.removed().iter().copied()), before & !after);
}

#[test]
fn selection_matches_every_three_step_sequence_on_three_keys_and_two_seats() {
    let keys = [9, 1, 5];
    let commands = 2 * 3 * keys.len();
    for mode in [SelectionMode::Single, SelectionMode::Multiple] {
        for eligible in 0..8u8 {
            let flags = std::array::from_fn::<_, 3, _>(|index| {
                if eligible & (1 << index) != 0 {
                    LIVE
                } else {
                    LIVE - ItemEligibility::SELECTABLE
                }
            });
            let topology = Topology {
                order: &keys,
                flags: &flags,
            };
            for mut trace in 0..commands.pow(3) {
                let mut selection = SelectionCore::new(mode);
                let mut delta = SelectionDelta::default();
                let mut membership = 0;
                let mut cursors = [None::<(usize, usize)>; 2];
                for _ in 0..3 {
                    let command = trace % commands;
                    trace /= commands;
                    let key = command % keys.len();
                    let seat = (command / keys.len()) % 2;
                    let operation = command / (keys.len() * 2);
                    let modifiers = Modifiers {
                        shift: operation == 2,
                        ctrl: operation == 1 && seat == 0,
                        meta: operation == 1 && seat == 1,
                        ..Modifiers::default()
                    };
                    let before = membership;
                    let bit = 1 << key;
                    if eligible & bit != 0 {
                        match (mode, operation, cursors[seat]) {
                            (SelectionMode::Multiple, 1, _) => {
                                membership ^= bit;
                                cursors[seat] = Some((key, key));
                            }
                            (SelectionMode::Multiple, 2, Some((anchor, _))) => {
                                membership = (anchor.min(key)..=anchor.max(key))
                                    .fold(0, |mask, index| mask | (1 << index))
                                    & eligible;
                                cursors[seat] = Some((anchor, key));
                            }
                            _ => {
                                membership = bit;
                                cursors[seat] = Some((key, key));
                            }
                        }
                    }
                    selection.select_with_modifiers(
                        SeatId(seat as u32),
                        &keys[key],
                        modifiers,
                        &topology,
                        &mut delta,
                    );
                    assert_membership(&keys, &selection, &delta, before, membership);
                    for (seat, expected) in cursors.into_iter().enumerate() {
                        let actual = selection.cursor(SeatId(seat as u32));
                        assert_eq!(
                            actual.and_then(|cursor| cursor.anchor().copied()),
                            expected.map(|(anchor, _)| keys[anchor])
                        );
                        assert_eq!(
                            actual.and_then(|cursor| cursor.range_head().copied()),
                            expected.map(|(_, head)| keys[head])
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn interleaved_shifts_retract_from_their_own_anchors() {
    let keys = [0, 1, 2, 3, 4, 5];
    let topology = Topology {
        order: &keys,
        flags: &[LIVE; 6],
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let seats = [SeatId::PRIMARY, SeatId(u32::MAX)];
    let mut before = 0;
    for (seat, key, op, after) in [
        (0, 1, SelectionOp::Replace, 0b000010),
        (1, 4, SelectionOp::Replace, 0b010000),
        (0, 5, SelectionOp::Extend, 0b111110),
        (1, 2, SelectionOp::Extend, 0b011100),
        (0, 0, SelectionOp::Extend, 0b000011),
        (1, 5, SelectionOp::Extend, 0b110000),
    ] {
        selection.select(seats[seat], &key, op, &topology, &mut delta);
        assert_membership(&keys, &selection, &delta, before, after);
        before = after;
    }
    assert_eq!(
        selection.cursor(seats[0]).unwrap().anchor().copied(),
        Some(1)
    );
    assert_eq!(
        selection.cursor(seats[1]).unwrap().anchor().copied(),
        Some(4)
    );
}

#[test]
fn an_item_disabled_after_mount_is_skipped_by_extend_and_select_all() {
    let keys = *b"ABC";
    let initial = Topology {
        order: &keys,
        flags: &[LIVE; 3],
    };
    let disabled = Topology {
        order: &keys,
        flags: &[
            LIVE,
            LIVE - (ItemEligibility::SELECTABLE | ItemEligibility::FOCUSABLE),
            LIVE,
        ],
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let seat = SeatId::PRIMARY;
    selection.select(seat, &b'A', SelectionOp::Replace, &initial, &mut delta);
    selection.select(seat, &b'C', SelectionOp::Extend, &initial, &mut delta);
    selection.select_with_modifiers(
        seat,
        &b'C',
        Modifiers {
            shift: true,
            ctrl: true,
            ..Modifiers::default()
        },
        &disabled,
        &mut delta,
    );
    assert_membership(&keys, &selection, &delta, 0b111, 0b101);
    selection.select_all(&initial, &mut delta);
    selection.select_all(&disabled, &mut delta);
    assert_membership(&keys, &selection, &delta, 0b111, 0b101);
    let hidden = Topology {
        order: &keys,
        flags: &[
            LIVE - ItemEligibility::EXISTS,
            LIVE - ItemEligibility::VISIBLE,
            LIVE - ItemEligibility::FOCUSABLE,
        ],
    };
    selection.select_all(&hidden, &mut delta);
    assert_membership(&keys, &selection, &delta, 0b101, 0b100);
}

#[test]
fn deleted_anchor_proposes_nearest_neighbor_and_waits_for_acceptance() {
    let previous = Topology {
        order: &[1, 9, 8, 2],
        flags: &[LIVE; 4],
    };
    let current = Topology {
        order: &[1, 8, 2],
        flags: &[LIVE; 3],
    };
    let seat = SeatId::PRIMARY;
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    selection.select_all(&previous, &mut delta);
    selection.set_cursor(seat, SeatSelectionCursor::new(Some(9), Some(2)));

    let proposal = selection
        .reanchor_with_topology(seat, &previous, &current)
        .unwrap();
    assert_eq!(proposal, SeatSelectionCursor::new(Some(8), Some(2)));
    selection.retain_with_topology(&previous, &current, &mut delta, |proposing_seat, cursor| {
        assert_eq!(proposing_seat, seat);
        assert_eq!(
            (cursor.anchor().copied(), cursor.range_head().copied()),
            (Some(&8), Some(&2))
        );
        false
    });
    assert_eq!(delta.removed(), [9]);
    assert_eq!(selection.cursor(seat).unwrap().anchor().copied(), Some(9));

    selection.set_cursor(seat, proposal);
    assert_eq!(selection.cursor(seat).unwrap().anchor().copied(), Some(8));
    assert!(
        selection
            .reanchor_with_topology(seat, &previous, &current)
            .is_none()
    );
    let empty = Topology {
        order: &[],
        flags: &[],
    };
    selection.retain_with_topology(&current, &empty, &mut delta, |_, _| true);
    assert!(selection.cursor(seat).is_none());
    assert!(selection.is_empty());
    assert_eq!(delta.removed().len(), 3);
}

#[test]
fn range_contributions_match_small_set_union_on_growth_shrink_and_overlap() {
    let keys = [0, 1, 2];
    let topology = Topology {
        order: &keys,
        flags: &[LIVE; 3],
    };
    let included = |set: u8| keys.iter().filter(move |&&key| set & (1 << key) != 0);
    for baseline in 0..8 {
        for first in 0..8 {
            for other in 0..8 {
                for next in 0..8 {
                    let mut selection = SelectionCore::new(SelectionMode::Multiple);
                    let mut delta = SelectionDelta::default();
                    for key in included(baseline) {
                        selection.add(key, &topology, &mut delta);
                    }
                    let mut ranges = [0, 0];
                    for (seat, new_range) in [(0, first), (1, other), (0, next), (1, 0), (0, 0)] {
                        let before = baseline | ranges[0] | ranges[1];
                        ranges[seat] = new_range;
                        selection.apply_range_contribution(
                            SeatId(seat as u32),
                            included(new_range),
                            &topology,
                            &mut delta,
                        );
                        assert_membership(
                            &keys,
                            &selection,
                            &delta,
                            before,
                            baseline | ranges[0] | ranges[1],
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn finishing_and_editing_a_marquee_settles_its_membership() {
    let keys = [0, 1, 2];
    let topology = Topology {
        order: &keys,
        flags: &[LIVE; 3],
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let seat = SeatId::PRIMARY;
    selection.add(&0, &topology, &mut delta);
    selection.apply_range_contribution(seat, [&0, &1, &2], &topology, &mut delta);
    selection.remove(&1, &mut delta);
    selection.finish_range_contribution(seat);
    selection.apply_range_contribution(seat, [], &topology, &mut delta);
    assert_membership(&keys, &selection, &delta, 0b101, 0b101);
    selection.clear(&mut delta);
    assert_membership(&keys, &selection, &delta, 0b101, 0);

    let mut single = SelectionCore::default();
    single.apply_range_contribution(seat, [&0, &1], &topology, &mut delta);
    assert_membership(&keys, &single, &delta, 0, 1);
    single.apply_range_contribution(seat, [&2], &topology, &mut delta);
    assert_membership(&keys, &single, &delta, 1, 4);
    single.add(&2, &topology, &mut delta);
    single.apply_range_contribution(seat, [], &topology, &mut delta);
    assert_membership(&keys, &single, &delta, 4, 4);
    single.select_all(&topology, &mut delta);
    assert_membership(&keys, &single, &delta, 4, 1);
}

#[derive(Debug)]
struct TrackedKey(u8, Rc<Cell<usize>>);

impl Clone for TrackedKey {
    fn clone(&self) -> Self {
        self.1.set(self.1.get() + 1);
        Self(self.0, Rc::clone(&self.1))
    }
}

impl PartialEq for TrackedKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for TrackedKey {}

impl Hash for TrackedKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

#[test]
fn warmed_range_and_marquee_reuse_buffers_and_unchanged_keys() {
    let counts = std::array::from_fn::<_, 4, _>(|_| Rc::new(Cell::new(0)));
    let keys = std::array::from_fn::<_, 4, _>(|i| TrackedKey(i as u8, Rc::clone(&counts[i])));
    let topology = Topology {
        order: &keys,
        flags: &[LIVE; 4],
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let seat = SeatId::PRIMARY;
    selection.select(seat, &keys[0], SelectionOp::Replace, &topology, &mut delta);
    for _ in 0..4 {
        selection.select(seat, &keys[3], SelectionOp::Extend, &topology, &mut delta);
        selection.select(seat, &keys[1], SelectionOp::Extend, &topology, &mut delta);
        selection.apply_range_contribution(seat, &keys[2..], &topology, &mut delta);
        selection.apply_range_contribution(seat, [], &topology, &mut delta);
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            selection.select(seat, &keys[3], SelectionOp::Extend, &topology, &mut delta);
            counts.iter().for_each(|count| count.set(0));
            selection.select(seat, &keys[3], SelectionOp::Extend, &topology, &mut delta);
            assert!(delta.is_empty());
            assert!(counts.iter().all(|count| count.get() == 0));
            selection.select(seat, &keys[1], SelectionOp::Extend, &topology, &mut delta);
            assert_eq!(counts[0].get(), 0);
            selection.apply_range_contribution(seat, &keys[2..], &topology, &mut delta);
            counts.iter().for_each(|count| count.set(0));
            selection.apply_range_contribution(seat, &keys[2..], &topology, &mut delta);
            assert!(delta.is_empty());
            assert!(counts.iter().all(|count| count.get() == 0));
            selection.apply_range_contribution(seat, [], &topology, &mut delta);
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn overlapping_marquees_reuse_spilled_claim_buffers() {
    let keys = [0, 1, 2, 3];
    let topology = Topology {
        order: &keys,
        flags: &[LIVE; 4],
    };
    let mut selection = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let mut cycle = || {
        for seat in 0..4 {
            selection.apply_range_contribution(SeatId(seat), &keys, &topology, &mut delta);
            assert_eq!(selection.len(), keys.len());
        }
        for seat in 0..4 {
            selection.apply_range_contribution(SeatId(seat), [], &topology, &mut delta);
            assert_eq!(selection.is_empty(), seat == 3);
        }
    };
    for _ in 0..4 {
        cycle();
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            cycle();
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn linear_navigation_skips_live_ineligible_items_and_handles_edges() {
    let order = [0, 1, 2, 3, 4, 5];
    let topology = Topology {
        order: &order,
        flags: &[
            LIVE - ItemEligibility::VISIBLE,
            LIVE,
            LIVE - ItemEligibility::FOCUSABLE,
            LIVE,
            LIVE - ItemEligibility::EXISTS,
            LIVE,
        ],
    };
    let linear = LinearNavDelegate::new(Orientation::Vertical, true, 2);
    for (from, key, expected) in [
        (None, KeyCode::Home, Some(1)),
        (None, KeyCode::End, Some(5)),
        (Some(1), KeyCode::Arrow(NavDirection::Down), Some(3)),
        (Some(5), KeyCode::Arrow(NavDirection::Down), Some(1)),
        (Some(1), KeyCode::Arrow(NavDirection::Up), Some(5)),
        (Some(3), KeyCode::Arrow(NavDirection::Right), None),
        (Some(1), KeyCode::PageDown, Some(3)),
        (Some(5), KeyCode::PageUp, Some(3)),
        (Some(2), KeyCode::PageUp, Some(1)),
        (Some(5), KeyCode::PageDown, None),
    ] {
        assert_eq!(
            linear.navigate_key(&topology, from.as_ref(), &key).copied(),
            expected
        );
    }
    let horizontal = LinearNavDelegate::new(Orientation::Horizontal, false, 1);
    assert_eq!(
        horizontal.navigate(&topology, Some(&5), NavDirection::Right),
        None
    );
    assert_eq!(
        horizontal.navigate(&topology, Some(&5), NavDirection::Left),
        Some(&3)
    );
}

#[test]
fn linear_navigation_matches_all_small_eligibility_masks() {
    let order = [3, 1, 9, 2];
    for eligible in 0..16 {
        let flags = std::array::from_fn::<_, 4, _>(|index| {
            if eligible & (1 << index) != 0 {
                LIVE
            } else {
                LIVE - ItemEligibility::FOCUSABLE
            }
        });
        let topology = Topology {
            order: &order,
            flags: &flags,
        };
        let live = |index: &usize| eligible & (1 << index) != 0;
        for wrap in [false, true] {
            for (orientation, backwards, forwards) in [
                (Orientation::Vertical, NavDirection::Up, NavDirection::Down),
                (
                    Orientation::Horizontal,
                    NavDirection::Left,
                    NavDirection::Right,
                ),
            ] {
                let navigation = LinearNavDelegate::new(orientation, wrap, 2);
                for index in 0..4 {
                    let mut forward =
                        (index + 1..4).chain((0..index).take(if wrap { index } else { 0 }));
                    let mut backward = (0..index).rev().chain((index + 1..4).rev().take(if wrap {
                        3 - index
                    } else {
                        0
                    }));
                    for (direction, expected) in [
                        (forwards, forward.find(live)),
                        (backwards, backward.find(live)),
                    ] {
                        assert_eq!(
                            navigation.navigate(&topology, Some(&order[index]), direction),
                            expected.map(|index| &order[index])
                        );
                    }
                    assert_eq!(
                        navigation.navigate_key(&topology, Some(&order[index]), &KeyCode::Home),
                        (0..4).find(live).map(|index| &order[index])
                    );
                    assert_eq!(
                        navigation.navigate_key(&topology, Some(&order[index]), &KeyCode::End),
                        (0..4).rev().find(live).map(|index| &order[index])
                    );
                    let page_down = (index + 2..4)
                        .find(live)
                        .or_else(|| (index + 1..4).rev().find(live));
                    let page_up = index
                        .checked_sub(2)
                        .and_then(|landing| (0..=landing).rev().find(live))
                        .or_else(|| (0..index).find(live));
                    assert_eq!(
                        navigation.navigate_key(&topology, Some(&order[index]), &KeyCode::PageDown),
                        page_down.map(|index| &order[index])
                    );
                    assert_eq!(
                        navigation.navigate_key(&topology, Some(&order[index]), &KeyCode::PageUp),
                        page_up.map(|index| &order[index])
                    );
                }
            }
        }
    }
}

struct Grid<'a>(Topology<'a, usize>, &'a [GridCell]);

impl CollectionTopology<usize> for Grid<'_> {
    fn eligibility(&self, key: &usize) -> ItemEligibility {
        self.0.eligibility(key)
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a usize>
    where
        usize: 'a,
    {
        self.0.presentation_order()
    }
}

impl GridTopology<usize> for Grid<'_> {
    fn cell(&self, key: &usize) -> Option<GridCell> {
        self.1.get(*key).copied()
    }
}

#[test]
fn sparse_grid_retains_desired_column_and_skips_ineligible_cells() {
    let grid = Grid(
        Topology {
            order: &[0, 1, 2, 3, 4, 5, 6],
            flags: &[
                LIVE,
                LIVE - ItemEligibility::VISIBLE,
                LIVE,
                LIVE - ItemEligibility::FOCUSABLE,
                LIVE,
                LIVE,
                LIVE,
            ],
        },
        &[(0, 4), (1, 4), (2, 1), (2, 4), (4, 1), (4, 4), (4, 7)]
            .map(|(row, column)| GridCell { row, column }),
    );
    let navigation = GridNavDelegate::default();
    let mut desired = None;
    assert_eq!(
        navigation.step_with_column(&grid, Some(&2), NavDirection::Right, &mut desired),
        GridNavStep::Blocked
    );
    assert_eq!(
        navigation.step_with_column(&grid, Some(&0), NavDirection::Up, &mut desired),
        GridNavStep::Boundary
    );
    let mut from = Some(&0);
    for (direction, key, column) in [
        (NavDirection::Down, 2, 4),
        (NavDirection::Down, 5, 4),
        (NavDirection::Right, 6, 7),
        (NavDirection::Up, 2, 7),
        (NavDirection::Up, 0, 7),
    ] {
        from = navigation.navigate_with_column(&grid, from, direction, &mut desired);
        assert_eq!(from, Some(&key));
        assert_eq!(desired, Some(column));
    }
    assert_eq!(
        navigation.navigate(&grid, Some(&2), NavDirection::Down),
        Some(&4)
    );
    assert_eq!(
        navigation.navigate(&grid, Some(&2), NavDirection::Right),
        None
    );
    assert_eq!(
        navigation.navigate(&grid, Some(&0), NavDirection::DownLeft),
        Some(&2)
    );
}

#[test]
fn sparse_grid_navigation_matches_each_four_direction_walk() {
    let keys = std::array::from_fn::<_, 9, _>(|index| index);
    let cells = keys.map(|index| GridCell {
        row: index / 3,
        column: index % 3,
    });
    for eligible in 0..(1 << keys.len()) {
        let flags = keys.map(|index| {
            if eligible & (1 << index) != 0 {
                LIVE
            } else {
                ItemEligibility::empty()
            }
        });
        let grid = Grid(
            Topology {
                order: &keys,
                flags: &flags,
            },
            &cells,
        );
        let navigation = GridNavDelegate::default();
        let live = |index: usize| eligible & (1 << index) != 0;
        for origin in keys {
            for preferred in 0..3usize {
                for direction in [
                    NavDirection::Up,
                    NavDirection::Down,
                    NavDirection::Left,
                    NavDirection::Right,
                ] {
                    let row = origin / 3;
                    let column = origin % 3;
                    let expected = match direction {
                        NavDirection::Left => (0..column)
                            .rev()
                            .map(|column| row * 3 + column)
                            .find(|&index| live(index)),
                        NavDirection::Right => (column + 1..3)
                            .map(|column| row * 3 + column)
                            .find(|&index| live(index)),
                        _ => {
                            let mut columns = [0, 1, 2];
                            columns.sort_by_key(|column: &usize| {
                                (column.abs_diff(preferred), *column)
                            });
                            let nearest = |row| {
                                columns
                                    .iter()
                                    .map(|column| row * 3 + column)
                                    .find(|&index| live(index))
                            };
                            if direction == NavDirection::Up {
                                (0..row).rev().find_map(nearest)
                            } else {
                                (row + 1..3).find_map(nearest)
                            }
                        }
                    };
                    let mut desired = Some(preferred);
                    assert_eq!(
                        navigation
                            .navigate_with_column(&grid, Some(&origin), direction, &mut desired)
                            .copied(),
                        expected
                    );
                    let next_column =
                        if matches!(direction, NavDirection::Left | NavDirection::Right) {
                            expected.map_or(preferred, |key| key % 3)
                        } else {
                            preferred
                        };
                    assert_eq!(desired, Some(next_column));
                }
            }
        }
    }
}
