use fret_core::{
    ActiveInputDevice, InputDeviceId, InputEvent, InputRoutingVerdict, KeyCode, KeyStroke,
    Modifiers, NodeId, NodeKind, NodeStyle, PointerButton, PointerId, SeatId, UiTree,
    input::{PointerLease, PointerRoute},
};
use fret_render::Rect;

fn claimed_pointer() -> (UiTree, NodeId, PointerLease) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    for node in [root, owner] {
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
            .unwrap();
    }
    let down = InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: [20.0, 20.0],
    };
    let response = tree.dispatch(root, down.clone(), Default::default());
    let mut lease = PointerLease::new(
        &tree,
        PointerRoute::from_response(root, &down, &response),
        owner,
    )
    .unwrap();
    assert!(lease.claim_pointer(&mut tree, true));
    (tree, root, lease)
}

#[test]
fn released_capture_cannot_be_reclaimed_by_a_lease_copy() {
    let (mut tree, root, lease) = claimed_pointer();
    let mut copy = lease;
    assert!(lease.release(&mut tree));
    assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
    assert!(tree.pointer_capture(lease.pointer()).is_none());
}

#[test]
fn cancelled_capture_cannot_be_reclaimed_by_a_lease_copy() {
    for event in [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
        InputEvent::WindowFocus(false),
    ] {
        let (mut tree, root, mut copy) = claimed_pointer();
        let _ = tree.dispatch(root, event, Default::default());
        assert!(!copy.has_capture(&tree));
        if !tree.window_has_focus(root) {
            let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
        }
        assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
        assert!(tree.pointer_capture(copy.pointer()).is_none());
    }
}

#[test]
fn unmounted_capture_handoff_expires_before_the_next_routed_input() {
    let (mut tree, root, mut lease) = claimed_pointer();
    assert!(tree.remove_subtree(lease.owner().node()));
    let motion = InputEvent::PointerMove {
        id: lease.pointer(),
        point: [30.0, 20.0],
        delta: [10.0, 0.0],
    };
    let response = tree.dispatch(root, motion, Default::default());
    assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
    assert!(!lease.transfer_or_reclaim_pointer(&mut tree, root, true));
}

#[test]
fn only_the_last_capture_token_can_reclaim_each_unmounted_press_once() {
    let (mut tree, root, mut lease) = claimed_pointer();
    let next = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mut original = lease;
    assert!(tree.remove_subtree(lease.owner().node()));
    assert!(!lease.transfer_or_reclaim_pointer(&mut tree, original.owner().node(), true));
    assert!(lease.transfer_or_reclaim_pointer(&mut tree, next, true));
    assert_ne!(original.capture_token(), lease.capture_token());
    assert!(tree.remove_subtree(next));
    assert!(!original.transfer_or_reclaim_pointer(&mut tree, root, true));
    let mut copy = lease;
    assert!(lease.transfer_or_reclaim_pointer(&mut tree, root, true));
    assert!(lease.release(&mut tree));
    assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
}

#[test]
fn cancel_respects_ime_ownership_and_ignores_repeated_escape() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
        .unwrap();
    let pointer = PointerId::Mouse;
    let down = InputEvent::PointerDown {
        id: pointer,
        button: PointerButton::Primary,
        point: [20.0, 20.0],
    };
    let dispatch = tree.dispatch(root, down.clone(), Default::default());
    let lease = PointerLease::new(
        &tree,
        PointerRoute::from_response(root, &down, &dispatch),
        root,
    )
    .unwrap();
    let route = |event| PointerRoute::new(root, SeatId::PRIMARY, InputDeviceId::DEFAULT, event);
    let cancel = InputEvent::Cancel {
        device: ActiveInputDevice::Gamepad,
        seat: SeatId::PRIMARY,
    };
    let escape = |repeat| InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat,
    };
    let first_escape = escape(false);
    let repeated_escape = escape(true);
    for event in [&cancel, &first_escape] {
        assert!(lease.matches_cancel(route(event)));
        assert!(!lease.matches_cancel(route(event).with_composing(true)));
    }
    assert!(!lease.matches_cancel(route(&repeated_escape)));
}
