use fret_core::input::{DragKindId, DragPayload, PointerPhase};
use fret_core::layout::{LayoutPass, Length, Overflow, ViewportMetrics};
use fret_core::{
    ActionId, EventKind, NodeKind, NodeStyle, PointerButton, PointerId, PseudoState, UiAction,
    UiTree,
};
use fret_render::Rect;

#[test]
fn first_pan_chains_residual_in_the_same_sample() {
    let mut tree = UiTree::new();
    let sized = |height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
        })
    };
    let scroller = |height| {
        sized(height).with(|style| {
            style.overflow_y = Overflow::Scroll;
        })
    };
    let root = tree.spawn(NodeKind::Box, scroller(100.0));
    let content = tree.spawn_child(root, NodeKind::Box, sized(200.0)).unwrap();
    let inner = tree
        .spawn_child(content, NodeKind::Box, scroller(60.0))
        .unwrap();
    tree.spawn_child(inner, NodeKind::Box, sized(66.0)).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    assert_eq!(tree.scroll_limit(inner), [0.0, 6.0]);

    let finger = PointerId::Touch(1);
    let _ = tree.dispatch(
        root,
        PointerPhase::Down(PointerButton::Primary).at(finger, [10.0, 40.0]),
        Default::default(),
    );
    let _ = tree.dispatch(
        root,
        PointerPhase::Move([0.0, -20.0]).at(finger, [10.0, 20.0]),
        Default::default(),
    );
    assert_eq!(tree.scroll_offset(inner), [0.0, 6.0]);
    assert_eq!(tree.scroll_offset(root), [0.0, 14.0]);
}

#[test]
fn transfer_cancels_press_visuals_before_begin_and_suppresses_the_click() {
    let mut tree = UiTree::new();
    let button = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(button)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
        .unwrap();
    tree.set_control_activation(button, true);
    tree.set_drag_source(button, Some(DragPayload::new(DragKindId(7), 1)));
    tree.set_event_actions(
        button,
        &[
            (EventKind::Click, ActionId(1)),
            (EventKind::Cancel, ActionId(2)),
            (EventKind::DragStart, ActionId(3)),
        ],
    );
    let pointer = PointerId::Mouse;
    let press = PointerButton::Primary;
    let _ = tree.dispatch(
        button,
        PointerPhase::Down(press).at(pointer, [10.0; 2]),
        Default::default(),
    );
    assert!(tree.pseudo_state(button).contains(PseudoState::ACTIVE));
    let _ = tree.dispatch(
        button,
        PointerPhase::Move([20.0, 0.0]).at(pointer, [30.0, 10.0]),
        Default::default(),
    );
    assert!(!tree.pseudo_state(button).contains(PseudoState::ACTIVE));
    let _ = tree.dispatch(
        button,
        PointerPhase::Up(press).at(pointer, [30.0, 10.0]),
        Default::default(),
    );
    let mut actions = tree.drain_actions().filter_map(|event| match event {
        UiAction::Trigger { action, .. } => Some(action),
        _ => None,
    });
    assert_eq!(actions.next(), Some(ActionId(2)));
    assert_eq!(actions.next(), Some(ActionId(3)));
    assert_eq!(actions.next(), None);
}

#[test]
fn strict_tap_is_opt_in_for_a_wide_button() {
    for strict in [false, true] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
            .unwrap();
        tree.set_control_activation(root, true);
        tree.set_strict_pointer_tap(root, strict);
        tree.set_event_actions(root, &[(EventKind::Click, ActionId(1))]);
        let press = PointerButton::Primary;
        for (phase, point) in [
            (PointerPhase::Down(press), [10.0, 10.0]),
            (PointerPhase::Move([30.0, 0.0]), [40.0, 10.0]),
            (PointerPhase::Move([-30.0, 0.0]), [10.0, 10.0]),
            (PointerPhase::Up(press), [10.0, 10.0]),
        ] {
            let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
        }
        assert_eq!(
            tree.drain_actions().any(|event| matches!(
                event,
                UiAction::Trigger {
                    action: ActionId(1),
                    ..
                }
            )),
            !strict
        );
    }
}

#[test]
fn three_drag_handles_stay_inline() {
    let payload = DragPayload::with_handles(DragKindId(1), [10, 20, 30]);
    assert_eq!(payload.handles().as_slice(), [10, 20, 30]);
    assert!(!payload.handles().spilled());
    assert!(!payload.clone().handles().spilled());
}
