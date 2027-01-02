use crate::{
    ActionId, DispatchOptions, EventKind, InputDeviceId, NodeKind, NodeStyle, PhysicalSequenceId,
    PointerButton, PointerId, SeatId, UiTree,
    behaviors::{DismissReason, Layer, LayerKind},
    input::{
        PointerPhase,
        arena::{GestureAdmissionError, GestureArena, PointerSequenceKey},
    },
};
use fret_render::Rect;

#[test]
fn removing_one_subtree_prunes_only_its_strict_tap_registrations() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let removed = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let leaf = tree
        .spawn_child(removed, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let unrelated = (0..128)
        .map(|_| {
            tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap()
        })
        .collect::<Vec<_>>();
    for node in [root, removed, leaf]
        .into_iter()
        .chain(unrelated.iter().copied())
    {
        tree.set_strict_pointer_tap(node, true);
    }
    assert!(tree.remove_subtree(removed));
    assert!(!tree.input.arena.strict_taps.contains_key(removed));
    assert!(!tree.input.arena.strict_taps.contains_key(leaf));
    assert_eq!(tree.input.arena.strict_taps.len(), unrelated.len() + 1);
    assert!(tree.input.arena.strict_taps.contains_key(root));
    assert!(
        unrelated
            .iter()
            .all(|&node| tree.input.arena.strict_taps.contains_key(node))
    );
}

fn physical_press(serial: u64) -> PointerSequenceKey {
    PointerSequenceKey {
        device: InputDeviceId(1),
        pointer: PointerId::Touch(serial),
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(serial),
    }
}

#[test]
fn world_and_context_dispatch_keep_a_sequence_per_pressed_button() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_bounds(surface, Rect::new(0.0, 0.0, 100.0, 100.0));
    let pointer = PointerId::Mouse;
    let device = InputDeviceId::DEFAULT;
    let primary = PointerButton::Primary;
    let middle = PointerButton::Middle;
    let point = [10.0; 2];
    assert!(
        !tree
            .dispatch_surface_pointer(
                surface,
                PointerPhase::Down(primary).at(pointer, point),
                DispatchOptions {
                    hit_filter: Some(&|_, _| false),
                    ..Default::default()
                },
            )
            .consumed
    );
    assert!(tree.capture_for(device, pointer).is_none());
    assert!(tree.gesture_arena().active_sequences().next().is_none());
    assert!(tree.input.buttons.is_empty());

    tree.set_event_actions(surface, &[(EventKind::PointerDown, ActionId(1))]);
    let mut previous = 0;
    for world in [false, true] {
        let dispatch = |tree: &mut UiTree, phase: PointerPhase| {
            let event = phase.at(pointer, point);
            if world {
                tree.dispatch_surface_pointer(surface, event, Default::default())
            } else {
                let context = tree.input_context(surface, &event, device, None);
                tree.dispatch_input_with_context(context, event.into(), None, None, None)
            }
        };
        assert!(dispatch(&mut tree, PointerPhase::Down(primary)).consumed);
        let primary_key = tree.dispatched_press_key(surface, device, pointer, primary);
        let captured = tree.capture_for(device, pointer).unwrap().sequence_key();
        assert_eq!(primary_key, Some(captured));
        assert!(captured.sequence.0 > previous);
        let gesture = tree.pointer_gesture(surface, pointer, primary).unwrap();
        assert_eq!(
            tree.gesture_arena().sequence(gesture).unwrap().key,
            captured
        );

        assert!(dispatch(&mut tree, PointerPhase::Down(middle)).consumed);
        let middle_key = tree.dispatched_press_key(surface, device, pointer, middle);
        previous = middle_key.unwrap().sequence.0;
        assert!(previous > captured.sequence.0);
        assert!(dispatch(&mut tree, PointerPhase::Down(middle)).consumed);
        assert_eq!(
            tree.dispatched_press_key(surface, device, pointer, middle),
            middle_key
        );
        let _ = dispatch(&mut tree, PointerPhase::Up(middle));
        assert!(
            tree.dispatched_press_key(surface, device, pointer, middle)
                .is_none()
        );
        assert_eq!(
            tree.capture_for(device, pointer).unwrap().sequence_key(),
            captured
        );
        let _ = dispatch(&mut tree, PointerPhase::Up(primary));
        assert!(tree.capture_for(device, pointer).is_none());
        assert!(tree.gesture_arena().active_id(captured).is_none());
    }

    let key = PointerSequenceKey {
        device,
        pointer,
        button: primary,
        sequence: PhysicalSequenceId(1),
    };
    for phase in [PointerPhase::Down(primary), PointerPhase::Up(primary)] {
        let event = phase.at(pointer, point);
        let context = tree.input_context(surface, &event, device, None);
        let _ = tree.dispatch_input_with_context(context, event.into(), None, None, Some(key));
        if matches!(phase, PointerPhase::Down(_)) {
            assert_eq!(
                tree.capture_for(device, pointer).unwrap().sequence_key(),
                key
            );
            assert!(tree.gesture_arena().active_id(key).is_some());
        }
    }
    assert!(tree.input.buttons.is_empty());
}

#[test]
fn adapter_cannot_admit_a_synthetic_serial_under_another_button() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_bounds(root, Rect::new(0.0, 0.0, 100.0, 100.0));
    tree.set_click_action(root, Some(ActionId(1)));
    let device = InputDeviceId::DEFAULT;
    let pointer = PointerId::Mouse;
    let event = |phase: PointerPhase| phase.at(pointer, [10.0; 2]);
    assert!(
        tree.dispatch(
            root,
            event(PointerPhase::Down(PointerButton::Primary)),
            Default::default()
        )
        .consumed
    );
    let minted = tree.capture_for(device, pointer).unwrap().sequence_key();
    assert!(minted.sequence.is_synthetic());
    let forged = PointerSequenceKey {
        button: PointerButton::Middle,
        ..minted
    };
    let mut arena = GestureArena::default();
    assert_eq!(
        arena.begin(forged, SeatId::PRIMARY, root, [10.0; 2], 0, 4.0),
        Err(GestureAdmissionError::Unavailable)
    );
    assert_eq!(
        tree.begin_pointer_sequence(root, SeatId::PRIMARY, forged, [10.0; 2], 0),
        Err(GestureAdmissionError::Unavailable)
    );
    let down = event(PointerPhase::Down(forged.button));
    let context = tree.input_context(root, &down, device, None);
    let _ = tree.dispatch_input_with_context(context, down.into(), None, None, Some(forged));
    assert!(
        tree.dispatched_press_key(root, device, pointer, forged.button)
            .is_none()
    );
    assert!(tree.gesture_arena().active_id(forged).is_none());
    let up = event(PointerPhase::Up(minted.button));
    let context = tree.input_context(root, &up, device, None);
    let _ = tree.dispatch_input_with_context(context, up.into(), None, None, Some(minted));
    assert!(tree.capture_for(device, pointer).is_none());
    assert!(tree.gesture_arena().active_id(minted).is_none());
    assert_eq!(tree.drain_actions().count(), 1);
}

#[test]
fn a_full_arena_preserves_the_modal_dismissal_press_and_release() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_bounds(surface, Rect::new(0.0, 0.0, 100.0, 100.0));
    tree.set_click_action(surface, Some(ActionId(1)));
    let dialog = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_bounds(dialog, Rect::new(30.0, 30.0, 60.0, 60.0));
    tree.open_presentation(crate::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(dialog, LayerKind::Modal).with(|layer| layer.dismiss_on_backdrop = true),
    ))
    .unwrap();
    for serial in 0..GestureArena::MAX_SEQUENCES as u64 {
        let key = physical_press(serial);
        tree.begin_pointer_sequence(surface, SeatId::PRIMARY, key, [40.0; 2], 0)
            .unwrap();
    }
    assert_eq!(
        tree.begin_pointer_sequence(surface, SeatId::PRIMARY, physical_press(99), [0.0; 2], 0),
        Err(GestureAdmissionError::Full)
    );

    let press = PointerButton::Primary;
    for phase in [PointerPhase::Down(press), PointerPhase::Up(press)] {
        assert!(
            tree.dispatch(
                surface,
                phase.at(PointerId::Mouse, [10.0; 2]),
                Default::default()
            )
            .consumed
        );
    }
    let attempt = tree.drain_dismiss_attempts().next().unwrap();
    assert_eq!(attempt.root, dialog);
    assert_eq!(attempt.reason, DismissReason::Backdrop);
    for serial in 0..GestureArena::MAX_SEQUENCES as u64 {
        assert!(
            tree.gesture_arena()
                .active_id(physical_press(serial))
                .is_some()
        );
    }
    assert!(tree.resolve_dismiss_attempt(attempt, true));
    assert!(!tree.layers().contains(dialog));
    assert!(tree.drain_actions().next().is_none());
}
