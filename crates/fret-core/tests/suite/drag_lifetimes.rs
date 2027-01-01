use fret_core::input::{DragKindId, DragPayload, DropTarget, DropZone, PointerPhase};
use fret_core::{
    GestureDelivery, InputDeviceId, NodeId, NodeKind, NodeStyle, PhysicalSequenceId, PointerButton,
    PointerId, PointerSequenceKey, PseudoState, SeatId, UiAction, UiTree,
};
use fret_render::Rect;
const TRANSFER_KIND: DragKindId = DragKindId(21);
const HANDLES: [u64; 3] = [11, 22, 33];

fn transfer_tree() -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 100.0))
        .unwrap();
    (tree, root)
}

fn physical_key(device: u64, serial: u64) -> PointerSequenceKey {
    PointerSequenceKey {
        device: InputDeviceId(device),
        pointer: PointerId::Touch(5),
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(serial),
    }
}

fn start_transfer(tree: &mut UiTree, root: NodeId, key: PointerSequenceKey) {
    let seat = tree.pointer_device_seat(key.device);
    let id = tree
        .begin_pointer_sequence(root, seat, key, [10.0; 2], 1)
        .unwrap();
    tree.register_transfer_drag_candidate(id, root, 0, 6.0, false)
        .unwrap();
    assert!(tree.seal_pointer_sequence(id).is_empty());
    let events = tree.advance_pointer_sequence(key, [20.0, 10.0], 2);
    assert!(
        events
            .iter()
            .any(|event| matches!(event.delivery(), GestureDelivery::Begin { .. }))
    );
    assert!(tree.transfer_drag(key).is_some());
}

#[test]
fn cancelling_one_physical_transfer_leaves_the_other_deliverable() {
    let (mut origin, source) = transfer_tree();
    origin.set_drag_source(
        source,
        Some(DragPayload::with_handles(TRANSFER_KIND, HANDLES)),
    );
    let first = physical_key(1, 7);
    let second = physical_key(2, 7);
    start_transfer(&mut origin, source, first);
    start_transfer(&mut origin, source, second);
    let (mut receiver, target) = transfer_tree();
    receiver.set_drop_target(target, Some(DropTarget::new(TRANSFER_KIND)));
    for key in [first, second] {
        let (handoff, drag) = origin.take_transfer_drag(key).unwrap();
        assert_eq!(handoff.source(), origin.occupant_id(source).unwrap());
        assert_eq!(
            (handoff.device(), handoff.pointer(), handoff.sequence()),
            (key.device, key.pointer, key.sequence)
        );
        receiver
            .resume_transfer_drag(target, handoff, drag, [15.0; 2])
            .unwrap();
        assert_eq!(
            receiver
                .dispatch_transfer_drag(
                    target,
                    key,
                    PointerPhase::Move([1.0; 2]),
                    [16.0; 2],
                    Default::default()
                )
                .target,
            Some(target)
        );
    }
    assert!(
        receiver
            .pseudo_state(target)
            .contains(PseudoState::DRAG_OVER)
    );
    assert!(!receiver.cancel_pointer_sequence(first).is_empty());
    assert!(receiver.transfer_drag(first).is_none());
    assert!(receiver.transfer_drag(second).is_some());
    assert!(
        receiver
            .pseudo_state(target)
            .contains(PseudoState::DRAG_OVER)
    );
    assert!(origin.drag_source_active(source));
    assert!(
        !receiver
            .dispatch_transfer_drag(
                target,
                first,
                PointerPhase::Up(first.button),
                [16.0; 2],
                Default::default()
            )
            .consumed
    );
    assert_eq!(
        receiver
            .dispatch_transfer_drag(
                target,
                second,
                PointerPhase::Up(second.button),
                [16.0; 2],
                Default::default()
            )
            .target,
        Some(target)
    );
    assert!(
        !receiver
            .pseudo_state(target)
            .contains(PseudoState::DRAG_OVER)
    );
    assert!(!origin.drag_source_active(source));
    let mut actions = origin.drain_actions();
    assert!(
        matches!(actions.next(), Some(UiAction::DragCancel { payload, .. }) if payload.handles().as_slice() == HANDLES)
    );
    assert!(
        matches!(actions.next(), Some(UiAction::DragEnd { payload, destination, .. })
        if payload.handles().as_slice() == HANDLES && destination.target() == target)
    );
    assert!(actions.next().is_none());
}

#[test]
fn retiring_a_surface_settles_its_handoff_and_collecting_press() {
    let (mut origin, source) = transfer_tree();
    origin.set_drag_source(
        source,
        Some(DragPayload::with_handles(TRANSFER_KIND, HANDLES)),
    );
    let transfer = physical_key(1, 7);
    start_transfer(&mut origin, source, transfer);
    let (handoff, drag) = origin.take_transfer_drag(transfer).unwrap();

    let (mut receiver, surface) = transfer_tree();
    let other_surface = receiver.spawn(NodeKind::Box, NodeStyle::default());
    receiver
        .resume_transfer_drag(surface, handoff, drag, [15.0; 2])
        .unwrap();
    let collecting = physical_key(2, 7);
    let sibling = physical_key(3, 7);
    receiver
        .begin_pointer_sequence(surface, SeatId::PRIMARY, collecting, [15.0; 2], 3)
        .unwrap();
    let sibling_id = receiver
        .begin_pointer_sequence(other_surface, SeatId::PRIMARY, sibling, [15.0; 2], 3)
        .unwrap();

    assert_eq!(receiver.cancel_gestures_for_node(surface, false), 2);
    assert!(receiver.transfer_drag(transfer).is_none());
    assert!(receiver.gesture_arena().active_id(collecting).is_none());
    assert_eq!(
        receiver.gesture_arena().active_id(sibling),
        Some(sibling_id)
    );
    let mut actions = origin.drain_actions();
    assert!(matches!(
        actions.next(),
        Some(UiAction::DragCancel { payload, .. }) if payload.handles().as_slice() == HANDLES
    ));
    assert!(actions.next().is_none());
}

#[test]
fn drag_lifetimes_keep_live_transfers_but_prune_finished_sessions() {
    let mut origin = UiTree::new();
    let root = origin.spawn(NodeKind::Box, NodeStyle::default());
    let add_source = |tree: &mut UiTree, x| {
        let id = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(id)
            .unwrap()
            .set_bounds(Rect::new(x, 0.0, 40.0, 40.0))
            .unwrap();
        tree.set_drag_source(id, Some(DragPayload::new(DragKindId(1), 1)));
        id
    };
    let source = add_source(&mut origin, 0.0);
    let other = add_source(&mut origin, 50.0);
    let pointer = PointerId::Mouse;
    let primary = PointerButton::Primary;
    let start = |tree: &mut UiTree, x| {
        let _ = tree.dispatch(
            root,
            PointerPhase::Down(primary).at(pointer, [x, 5.0]),
            Default::default(),
        );
        let _ = tree.dispatch(
            root,
            PointerPhase::Move([10.0, 0.0]).at(pointer, [x + 10.0, 5.0]),
            Default::default(),
        );
        assert!(tree.drag_session().is_some());
    };
    let release = |tree: &mut UiTree, root| {
        let _ = tree.dispatch(
            root,
            PointerPhase::Up(primary).at(pointer, [15.0, 5.0]),
            Default::default(),
        );
    };

    start(&mut origin, 5.0);
    assert!(origin.drag_source_active(source));
    release(&mut origin, root);
    assert!(!origin.drag_source_active(source));

    start(&mut origin, 5.0);
    let session = origin
        .take_transfer_drag(origin.drag_session().unwrap().pointer_sequence())
        .map(|(_, session)| session)
        .unwrap();
    let mut receiver = UiTree::new();
    let receiver_root = receiver.spawn(NodeKind::Box, NodeStyle::default());
    let key = session.pointer_sequence();
    receiver
        .resume_transfer_drag(receiver_root, session.handoff(), session, [15.0, 5.0])
        .unwrap();
    assert!(origin.drag_source_active(source));
    let _ = receiver.dispatch_transfer_drag(
        receiver_root,
        key,
        PointerPhase::Up(primary),
        [15.0, 5.0],
        Default::default(),
    );
    assert!(!origin.drag_source_active(source));

    origin.flush_drag_events();
    start(&mut origin, 55.0);
    assert!(origin.drag_source_active(other));
    assert!(!origin.drag_source_active(source));
}

#[test]
fn child_source_transfer_survives_preview_layer_open_on_foreign_tree() {
    let (mut origin, root) = transfer_tree();
    let child = origin
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    origin
        .node_mut(child)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 40.0, 40.0))
        .unwrap();
    origin.set_drag_source(child, Some(DragPayload::new(TRANSFER_KIND, 7)));

    let pointer = PointerId::Mouse;
    let primary = PointerButton::Primary;
    let _ = origin.dispatch(
        root,
        PointerPhase::Down(primary).at(pointer, [5.0, 5.0]),
        Default::default(),
    );
    let _ = origin.dispatch(
        root,
        PointerPhase::Move([12.0, 0.0]).at(pointer, [17.0, 5.0]),
        Default::default(),
    );
    let session = origin
        .take_transfer_drag(origin.drag_session().unwrap().pointer_sequence())
        .map(|(_, session)| session)
        .unwrap();

    let (mut receiver, target) = transfer_tree();
    receiver.set_drop_target(target, Some(DropTarget::new(TRANSFER_KIND)));
    assert!(receiver.kind(child).is_none());
    receiver
        .resume_transfer_drag(target, session.handoff(), session, [10.0, 10.0])
        .unwrap();
    let key = receiver.drag_session().unwrap().pointer_sequence();
    let _ = receiver.dispatch_transfer_drag(
        target,
        key,
        PointerPhase::Move([2.0, 0.0]),
        [12.0, 10.0],
        Default::default(),
    );
    assert_eq!(receiver.drag_over(), Some((target, DropZone::Inside)));
    let _ = receiver.dispatch_transfer_drag(
        target,
        key,
        PointerPhase::Up(primary),
        [12.0, 10.0],
        Default::default(),
    );
    assert!(matches!(
        receiver.pending_actions(),
        [UiAction::DragDrop {
            source: None,
            target: drop_target,
            ..
        }] if *drop_target == target
    ));
}

#[test]
fn reassigning_a_source_device_revokes_only_its_cross_tree_drag() {
    let (mut origin, source) = transfer_tree();
    let (mut receiver, target) = transfer_tree();
    origin.set_drag_source(
        source,
        Some(DragPayload::with_handles(TRANSFER_KIND, HANDLES)),
    );
    receiver.set_drop_target(target, Some(DropTarget::new(TRANSFER_KIND)));
    let a = SeatId(1);
    let b = SeatId(2);
    let [first, second] = [physical_key(1, 7), physical_key(2, 7)];
    for key in [first, second] {
        origin.set_pointer_device_seat(key.device, a);
        start_transfer(&mut origin, source, key);
        let (handoff, drag) = origin.take_transfer_drag(key).unwrap();
        receiver
            .resume_transfer_drag(target, handoff, drag, [16.0; 2])
            .unwrap();
    }
    origin.set_pointer_device_seat(first.device, b);
    let release = |tree: &mut UiTree, key: PointerSequenceKey| {
        tree.dispatch_transfer_drag(
            target,
            key,
            PointerPhase::Up(key.button),
            [16.0; 2],
            Default::default(),
        )
    };
    let revoked = release(&mut receiver, first);
    assert_eq!(revoked.seat, a);
    assert_eq!(revoked.verdict, fret_core::InputRoutingVerdict::CleanupOnly);
    assert!(receiver.transfer_drag(first).is_none());
    assert!(
        receiver
            .drain_actions()
            .all(|action| !matches!(action, UiAction::DragDrop { .. }))
    );
    assert!(
        origin
            .drain_actions()
            .any(|action| matches!(action, UiAction::DragCancel { .. }))
    );
    assert_eq!(origin.pointer_device_seat(second.device), a);
    assert_eq!(release(&mut receiver, second).target, Some(target));
    assert_eq!(
        receiver
            .drain_actions()
            .filter(|action| matches!(action, UiAction::DragDrop { .. }))
            .count(),
        1
    );
    assert!(
        origin
            .drain_actions()
            .any(|action| matches!(action, UiAction::DragEnd { .. }))
    );
}
