use fret_core::{
    CandidateState, DragAxis, GestureAdmissionError, GestureArena, GestureDelivery, GestureId,
    GestureRegistration, GestureSpec, InputDeviceId, NodeId, NodeKind, NodeStyle, OccupantEpoch,
    OwnerStamp, PhysicalSequenceId, PointerButton, PointerId, PointerSequenceKey, SeatId,
    SequencePhase, UiTree,
};
use fret_render::Rect;

fn key(device: u64, button: PointerButton, serial: u64) -> PointerSequenceKey {
    PointerSequenceKey {
        device: InputDeviceId(device),
        pointer: PointerId::Touch(7),
        button,
        sequence: PhysicalSequenceId(serial),
    }
}

fn begin(arena: &mut GestureArena, key: PointerSequenceKey) -> GestureId {
    arena
        .begin(key, SeatId::PRIMARY, NodeId::default(), [0.0; 2], 0, 4.0)
        .unwrap()
}

fn candidate(spec: GestureSpec, depth: usize) -> GestureRegistration {
    GestureRegistration {
        owner: OwnerStamp {
            node: NodeId::default(),
            occupant: OccupantEpoch::INITIAL,
            registration_gen: 7,
        },
        spec,
        depth,
        immediate: false,
        strict_tap: false,
    }
}

fn project(_: OwnerStamp, from: [f32; 2], to: [f32; 2]) -> Option<[f32; 2]> {
    Some(difference(from, to))
}

fn difference(from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    [to[0] - from[0], to[1] - from[1]]
}

#[test]
fn single_axis_scroll_requires_dominance_and_two_axis_scroll_accepts_diagonals() {
    for (horizontal, vertical, delta, claims) in [
        (true, false, [1.0, 60.0], false),
        (true, false, [-60.0, 1.0], true),
        (false, true, [60.0, 1.0], false),
        (false, true, [1.0, -60.0], true),
        (false, true, [60.0, 60.0], false),
        (true, true, [60.0, 60.0], true),
    ] {
        let mut arena = GestureArena::default();
        let id = begin(&mut arena, key(2, PointerButton::Primary, 3));
        arena
            .register(
                id,
                candidate(
                    GestureSpec::ScrollPan {
                        horizontal,
                        vertical,
                    },
                    1,
                ),
            )
            .unwrap();
        assert!(arena.seal(id).is_empty());
        let events = arena.advance(id, delta, 1, project);
        assert_eq!(
            events
                .iter()
                .any(|event| matches!(event.delivery, GestureDelivery::Begin { .. })),
            claims
        );
    }
}

#[test]
fn one_winner_cancels_then_begins_in_depth_and_registration_order() {
    let mut arena = GestureArena::default();
    let id = begin(&mut arena, key(2, PointerButton::Primary, 3));
    let tap = arena.register(id, candidate(GestureSpec::Tap, 8)).unwrap();
    let shallow = arena
        .register(id, candidate(GestureSpec::FreeDrag { slop: 5.0 }, 1))
        .unwrap();
    let winner = arena
        .register(
            id,
            candidate(
                GestureSpec::AxisDrag {
                    axis: DragAxis::Vertical,
                    slop: 5.0,
                },
                3,
            ),
        )
        .unwrap();
    let last = arena
        .register(id, candidate(GestureSpec::FreeDrag { slop: 5.0 }, 3))
        .unwrap();
    assert!(arena.seal(id).is_empty());
    assert_eq!(
        arena.register(id, candidate(GestureSpec::Tap, 0)),
        Err(GestureAdmissionError::Sealed)
    );
    let events = arena.advance(id, [8.0, 0.0], 10, |_, from, to| {
        let [x, y] = difference(from, to);
        Some([-y, x])
    });
    assert_eq!(events.last().unwrap().candidate, winner);
    assert_eq!(
        events.last().unwrap().delivery,
        GestureDelivery::Begin { delta: [0.0, 8.0] }
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.delivery, GestureDelivery::Begin { .. }))
            .count(),
        1
    );
    for loser in [tap, shallow, last] {
        assert!(
            events[..events.len() - 1]
                .iter()
                .any(|event| event.candidate == loser && event.delivery == GestureDelivery::Cancel)
        );
        assert_eq!(
            arena.candidate_state(id, loser),
            Some(CandidateState::Rejected)
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event.delivery == GestureDelivery::SuppressClick)
            .count(),
        1
    );
    assert_eq!(arena.advance(id, [16.0, 0.0], 20, project).len(), 1);
    let terminal = arena.release(id, [16.0, 0.0], 30, true);
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].delivery, GestureDelivery::End);
    assert!(arena.release(id, [16.0, 0.0], 30, true).is_empty());
    assert_eq!(arena.sequence(id).unwrap().phase, SequencePhase::Ended);
}

#[test]
fn surface_slop_and_local_axis_are_independent() {
    let mut arena = GestureArena::default();
    let id = begin(&mut arena, key(2, PointerButton::Primary, 3));
    arena
        .register(
            id,
            candidate(
                GestureSpec::AxisDrag {
                    axis: DragAxis::Vertical,
                    slop: 5.0,
                },
                1,
            ),
        )
        .unwrap();
    let _ = arena.seal(id);
    assert!(arena.advance(id, [10.0, 0.0], 1, project).is_empty());
    let project = |_, from, to| {
        let [x, y] = difference(from, to);
        Some([-y * 0.25, x * 0.25])
    };
    assert!(arena.advance(id, [4.0, 0.0], 2, project).is_empty());
    assert_eq!(
        arena
            .advance(id, [8.0, 0.0], 3, project)
            .last()
            .unwrap()
            .delivery,
        GestureDelivery::Begin { delta: [0.0, 2.0] }
    );
}

#[test]
fn strict_tap_remembers_peak_and_hold_uses_injected_time() {
    let mut arena = GestureArena::default();
    let press = key(2, PointerButton::Primary, 11);
    let id = begin(&mut arena, press);
    let mut tap = candidate(GestureSpec::Tap, 1);
    tap.strict_tap = true;
    arena.register(id, tap).unwrap();
    let _ = arena.seal(id);
    let events = arena.advance(id, [20.0, 0.0], 10, project);
    assert_eq!(events[0].delivery, GestureDelivery::Cancel);
    assert_eq!(events[1].delivery, GestureDelivery::SuppressClick);
    let _ = arena.advance(id, [0.0; 2], 20, project);
    assert!(arena.release(id, [0.0; 2], 30, true).is_empty());
    assert_eq!(arena.sequence(id).unwrap().max_excursion, 20.0);

    let hold = begin(&mut arena, press);
    arena
        .register(
            hold,
            candidate(
                GestureSpec::Hold {
                    min_duration_ms: 30,
                },
                1,
            ),
        )
        .unwrap();
    let _ = arena.seal(hold);
    assert!(
        arena
            .advance(hold, [0.0; 2], 29_999_999, project)
            .is_empty()
    );
    assert_eq!(
        arena
            .advance(hold, [0.0; 2], 30_000_000, project)
            .last()
            .unwrap()
            .delivery,
        GestureDelivery::Begin { delta: [0.0; 2] }
    );
}

#[test]
fn rejecting_a_strict_tap_keeps_an_eligible_wide_tap_pending() {
    let mut arena = GestureArena::default();
    let id = begin(&mut arena, key(2, PointerButton::Primary, 11));
    let mut strict = candidate(GestureSpec::Tap, 2);
    strict.strict_tap = true;
    let strict_id = arena.register(id, strict).unwrap();
    let wide_id = arena.register(id, candidate(GestureSpec::Tap, 1)).unwrap();
    assert!(arena.seal(id).is_empty());

    let events = arena.advance(id, [20.0, 0.0], 10, project);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].candidate, strict_id);
    assert_eq!(events[0].delivery, GestureDelivery::Cancel);
    assert!(arena.advance(id, [0.0; 2], 20, project).is_empty());
    let events = arena.release(id, [0.0; 2], 30, true);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.candidate == wide_id));
    assert_eq!(
        events[0].delivery,
        GestureDelivery::Begin { delta: [0.0; 2] }
    );
    assert_eq!(events[1].delivery, GestureDelivery::End);
    assert_eq!(arena.sequence(id).unwrap().max_excursion, 20.0);
}

#[test]
fn retiring_one_pending_candidate_preserves_the_other_candidate() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let child = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 100.0))
        .unwrap();
    tree.node_mut(child)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 50.0, 50.0))
        .unwrap();
    let press = key(1, PointerButton::Primary, 1);
    let id = tree
        .begin_pointer_sequence(root, SeatId::PRIMARY, press, [10.0; 2], 0)
        .unwrap();
    let retired = tree.occupant_id(child).unwrap();
    let mut register = |node, depth| {
        tree.register_gesture_candidate(
            id,
            GestureRegistration {
                owner: OwnerStamp {
                    node,
                    occupant: tree.occupant_epoch(node).unwrap(),
                    registration_gen: 0,
                },
                spec: GestureSpec::FreeDrag { slop: 5.0 },
                depth,
                immediate: false,
                strict_tap: false,
            },
        )
        .unwrap()
    };
    let deepest = register(child, 1);
    let remaining = register(root, 0);
    assert!(tree.seal_pointer_sequence(id).is_empty());
    assert!(tree.retire_occupant(child).is_some());
    assert_eq!(
        tree.gesture_arena().candidate_state(id, deepest),
        Some(CandidateState::Rejected)
    );
    assert_eq!(tree.cancel_gestures_for_occupant(retired), 0);
    let events = tree.advance_pointer_sequence(press, [30.0, 10.0], 1);
    assert_eq!(events.last().unwrap().candidate, remaining);
    assert_eq!(
        events.last().unwrap().delivery,
        GestureDelivery::Begin { delta: [20.0, 0.0] }
    );
}
