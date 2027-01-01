use super::*;
use fret_core::{
    PointerId, ScrollPhase, ScrollSample, ScrollSessionState, ScrollSourceId, WheelBubbleOutcome,
    layout::{LayoutPass, Length, Overflow, OverscrollBehavior, ViewportMetrics},
};
fn box_style(size: [f32; 2], scroll: bool) -> NodeStyle {
    NodeStyle::default().with(|s| {
        s.width = Length::Px(size[0]);
        s.height = Length::Px(size[1]);
        s.flex_shrink = 0.;
        if scroll {
            s.overflow_x = Overflow::Scroll;
            s.overflow_y = Overflow::Scroll;
        }
    })
}
fn surface() -> (HostedSurface, TextSurfaceHostBridge) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, box_style([100.; 2], true));
    let node = tree
        .spawn_child(root, NodeKind::Box, box_style([300.; 2], false))
        .unwrap();
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut tree);
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
    (
        HostedSurface::new(tree, Default::default(), Default::default(), root),
        bridge,
    )
}
fn sample(phase: ScrollPhase, ms: u64, delta: [f32; 2]) -> ScrollSample {
    ScrollSample::new(
        ScrollSourceId::new(
            fret_core::InputDeviceId(13),
            PointerId::Mouse,
            fret_core::PhysicalSequenceId(15),
        ),
        phase,
        delta,
        [20.; 2],
        ms * 1_000_000,
    )
}
fn event(s: ScrollSample) -> InputEvent {
    InputEvent::TrackpadScroll {
        id: s.source().pointer(),
        point: s.point(),
        delta: s.delta(),
        phase: s.phase(),
        modifiers: Default::default(),
    }
}
fn wheel(delta: [f32; 2]) -> InputEvent {
    InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [20.; 2],
        delta,
        modifiers: Default::default(),
    }
}
#[test]
fn deferred_native_wheel_keeps_parent_glide_and_accumulates_distance() {
    use crate::driver_core::NativeScroll;
    let (mut ui, bridge) = surface();
    for serial in 1..=2 {
        let s = sample(ScrollPhase::Moved, serial, [0., 48.]);
        let scroll = NativeScroll::new(s, Default::default(), None);
        let event = scroll.event();
        use crate::driver_core::{DriverInput, InputTarget, dispatch_input};
        let mut response = dispatch_input(
            InputTarget::new(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                ui.root,
                &mut Vec::new(),
            ),
            DriverInput::new(&event, fret_core::InputOrigin::Real)
                .with_scroll(Some(scroll))
                .with_wheel_glide(true)
                .with_pointer(Some(s.source().device()), None),
            |_| None,
        );
        assert_eq!(response.target, Some(bridge.node()));
        bridge.finish_wheel(
            &mut ui,
            &event,
            &mut response,
            s.delta(),
            (0., 0.),
            (0., 0.),
        );
        assert_eq!(ui.tree.scroll_offset(ui.root)[1], 0.);
        assert_eq!(
            ui.tree.wheel_glide_target_f64(ui.root, 1),
            Some(serial as f64 * 48.)
        );
    }
}

#[test]
fn fully_consumed_physical_samples_keep_direct_and_momentum_sessions_live() {
    use ScrollPhase::*;
    let (mut ui, bridge) = surface();
    let mut send = |phase, ms, state| {
        let s = sample(phase, ms, if phase == Ended { [0.; 2] } else { [0., 8.] });
        let mut response = ui.tree.dispatch_scroll_sample(ui.root, s);
        assert_eq!(response.target, Some(bridge.node()), "{ms}");
        let out = bridge.finish_wheel(
            &mut ui,
            &event(s),
            &mut response,
            s.delta(),
            (0., 0.),
            (0., s.delta()[1].into()),
        );
        assert_eq!(out.remaining(), [0.; 2]);
        assert_eq!(
            ui.tree.scroll_session_state(ui.root, s.source()),
            Some(state)
        );
    };
    for ms in (0..=2500).step_by(50) {
        send(
            if ms == 0 { Started } else { Moved },
            ms,
            ScrollSessionState::Direct,
        );
    }
    send(Ended, 2510, ScrollSessionState::AwaitMomentum);
    for ms in (2550..=2800).step_by(50) {
        send(Moved, ms, ScrollSessionState::NativeMomentum);
    }
}
#[test]
fn cleanup_over_controller_cancels_parent_overshoot_without_callback() {
    use crate::driver_core::{DriverInput, InputTarget, NativeScroll, dispatch_cleanup};
    for phase in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        let (mut ui, bridge) = surface();
        let root = ui.root;
        let s = sample(ScrollPhase::Started, 1, [0., -40.]);
        let mut response = ui.tree.dispatch_scroll_sample(root, s);
        bridge.finish_wheel(
            &mut ui,
            &event(s),
            &mut response,
            s.delta(),
            (0., 0.),
            (0., 0.),
        );
        assert!(ui.tree.visual_scroll_offset(root)[1] < 0.);
        let s = sample(phase, 10, [0.; 2]);
        let seat = ui
            .tree
            .seat_stamp(ui.tree.pointer_device_seat(s.source().device()));
        let response = dispatch_cleanup(
            InputTarget::new(
                &mut ui.tree,
                &mut ui.store,
                &mut ui.controls,
                root,
                &mut Vec::new(),
            ),
            DriverInput::new(&event(s), fret_core::InputOrigin::Real)
                .with_scroll(Some(NativeScroll::new(
                    s,
                    Default::default(),
                    Some(ScrollSessionState::Direct),
                )))
                .with_pointer(Some(s.source().device()), None),
            seat,
        );
        assert!(!response.suppressed);
        assert_eq!(ui.tree.scroll_session_state(root, s.source()), None);
        assert_eq!(ui.tree.visual_scroll_offset(root), [0.; 2]);
    }
}
#[test]
fn controllers_chain_residual_through_normal_scroll_nodes() {
    for smooth in [false, true] {
        for (inner, outer) in [(30., 0.), (10., 20.), (0., 0.), (5., 7.)] {
            let (mut ui, mut parent) = surface();
            let node = ui
                .tree
                .spawn_child(parent.node(), NodeKind::Box, box_style([250.; 2], false))
                .unwrap();
            let mut child = TextSurfaceHostBridge::new(node);
            child.mount(&mut ui.tree);
            ui.tree
                .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
            let s = sample(ScrollPhase::Started, 1, [0., 30.]);
            let e = if smooth { event(s) } else { wheel(s.delta()) };
            let mut r = if smooth {
                ui.tree.dispatch_scroll_sample(ui.root, s)
            } else {
                ui.tree.dispatch(ui.root, e.clone(), Default::default())
            };
            assert_eq!(r.target, Some(node));
            let result = child.finish_wheel(&mut ui, &e, &mut r, s.delta(), (0., 0.), (0., inner));
            if inner < 30. {
                let WheelBubbleOutcome::Controller { node, remaining } = result.bubble() else {
                    panic!()
                };
                assert_eq!(node, parent.node());
                assert_eq!(remaining, [0., 30. - inner as f32]);
                let Some(TextGesture::Scroll(delta)) =
                    parent.route(&mut ui, &e, &mut r, &mut Target::default())
                else {
                    panic!()
                };
                assert_eq!(delta, remaining);
                parent.finish_wheel(&mut ui, &e, &mut r, delta, (0., 0.), (0., outer));
            } else {
                assert!(matches!(
                    result.bubble(),
                    WheelBubbleOutcome::Settled { .. }
                ));
            }
            assert_eq!(
                ui.tree.scroll_offset(ui.root)[1],
                (30. - inner - outer) as f32
            );
            if smooth {
                let next = ui
                    .tree
                    .dispatch_scroll_sample(ui.root, sample(ScrollPhase::Moved, 20, [0., 5.]));
                assert_eq!(next.target, Some(child.node()));
            }
        }
    }
}
#[test]
fn descendant_scroll_precedes_controller_and_self_only_skips_descendants() {
    for self_only in [false, true] {
        let (mut ui, bridge) = surface();
        if self_only {
            ui.tree
                .set_control_keys(bridge.node(), ControlKeys::WHEEL | ControlKeys::SELF_ONLY);
        }
        let child = ui
            .tree
            .spawn_child(bridge.node(), NodeKind::Box, box_style([90.; 2], true))
            .unwrap();
        ui.tree
            .spawn_child(child, NodeKind::Box, box_style([90., 110.], false))
            .unwrap();
        ui.tree
            .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
        let r = ui
            .tree
            .dispatch(ui.root, wheel([0., 30.]), Default::default());
        assert_eq!(ui.tree.scroll_offset(child), [0., 20.]);
        if self_only {
            assert_ne!(r.target, Some(bridge.node()));
            assert_eq!(ui.tree.scroll_offset(ui.root), [0., 10.]);
        } else {
            assert_eq!(r.target, Some(bridge.node()));
            assert_eq!(r.controller_delta(), Some([0., 10.]));
            assert_eq!(ui.tree.scroll_offset(ui.root), [0.; 2]);
        }
    }
}
#[test]
fn containment_traps_only_positive_extent_axes_before_bubbling() {
    for smooth in [false, true] {
        for size in [[300., 600.], [600., 300.], [600., 600.], [300., 300.]] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, box_style([100.; 2], true));
            let node = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    box_style([300.; 2], true)
                        .with(|s| s.overscroll_behavior = OverscrollBehavior::Contain),
                )
                .unwrap();
            tree.spawn_child(node, NodeKind::Box, box_style(size, false))
                .unwrap();
            tree.set_control_keys(node, ControlKeys::WHEEL);
            tree.layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
            let s = sample(ScrollPhase::Started, 1, [20.; 2]);
            let e = if smooth { event(s) } else { wheel(s.delta()) };
            let r = if smooth {
                tree.dispatch_scroll_sample(root, s)
            } else {
                tree.dispatch(root, e.clone(), Default::default())
            };
            assert_eq!(r.target, Some(node));
            tree.bubble_wheel_after(root, r.pointer_device, &e, node, s.delta());
            assert_eq!(
                tree.scroll_offset(root),
                size.map(|n| if n > 300. { 0. } else { 20. })
            );
        }
    }
}

#[test]
fn intervening_container_scroll_reduces_the_next_controller_delta() {
    for smooth in [false, true] {
        let (mut ui, outer) = surface();
        let middle = ui
            .tree
            .spawn_child(outer.node(), NodeKind::Box, box_style([90.; 2], true))
            .unwrap();
        let node = ui
            .tree
            .spawn_child(middle, NodeKind::Box, box_style([90., 100.], false))
            .unwrap();
        ui.tree
            .set_control_keys(node, ControlKeys::SELF_ONLY | ControlKeys::WHEEL);
        ui.tree
            .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
        let inner = TextSurfaceHostBridge::new(node);
        let s = sample(ScrollPhase::Started, 1, [0., 32.]);
        let e = if smooth { event(s) } else { wheel(s.delta()) };
        let mut response = if smooth {
            ui.tree.dispatch_scroll_sample(ui.root, s)
        } else {
            ui.tree.dispatch(ui.root, e.clone(), Default::default())
        };
        assert_eq!(response.target, Some(node));
        let result = inner.finish_wheel(&mut ui, &e, &mut response, s.delta(), (0., 0.), (0., 7.));
        assert_eq!(ui.tree.scroll_offset(middle), [0., 10.]);
        assert_eq!(
            result.bubble(),
            WheelBubbleOutcome::Controller {
                node: outer.node(),
                remaining: [0., 15.]
            }
        );
        outer.finish_wheel(&mut ui, &e, &mut response, [0., 15.], (0., 0.), (0., 6.));
        assert_eq!(ui.tree.scroll_offset(ui.root), [0., 9.]);
    }
}

fn scroll_child(ui: &mut HostedSurface, parent: NodeId) -> (NodeId, NodeId) {
    let child = ui
        .tree
        .spawn_child(parent, NodeKind::Box, box_style([90.; 2], true))
        .unwrap();
    let leaf = ui
        .tree
        .spawn_child(child, NodeKind::Box, box_style([90., 110.], false))
        .unwrap();
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
    (child, leaf)
}

#[test]
fn physical_scroll_between_controllers_is_direct_and_preserves_boundary_lease() {
    let (mut ui, outer) = surface();
    let (middle, node) = scroll_child(&mut ui, outer.node());
    let mut inner = TextSurfaceHostBridge::new(node);
    inner.mount(&mut ui.tree);
    ui.tree.set_wheel_glide(middle, true);
    let s = sample(ScrollPhase::Started, 1, [0., 10.]);
    let mut r = ui.tree.dispatch_scroll_sample(ui.root, s);
    assert_eq!(r.target, Some(node));
    inner.finish_wheel(&mut ui, &event(s), &mut r, s.delta(), (0., 0.), (0., 0.));
    assert_eq!(ui.tree.scroll_offset(middle), [0., 10.]);
    assert_eq!(ui.tree.wheel_glide_target_f64(middle, 1), None);
    let thumb = ui
        .tree
        .acquire_scroll_write_lease(ui.root, middle, 1)
        .unwrap();
    assert!(ui.tree.write_leased_scroll(thumb, 20.));
    for glide in [true, false] {
        ui.tree.set_wheel_glide(middle, glide);
        let s = sample(ScrollPhase::Moved, if glide { 2 } else { 3 }, [0., 12.]);
        let mut r = ui.tree.dispatch_scroll_sample(ui.root, s);
        assert_eq!(r.target, Some(node));
        let out = inner.finish_wheel(&mut ui, &event(s), &mut r, s.delta(), (0., 0.), (0., 0.));
        assert_eq!(
            out.bubble(),
            WheelBubbleOutcome::Controller {
                node: outer.node(),
                remaining: s.delta()
            }
        );
        outer.finish_wheel(&mut ui, &event(s), &mut r, s.delta(), (0., 0.), (0., 12.));
        assert_eq!(ui.tree.scroll_write_lease(middle, 1), Some(thumb));
    }
    assert!(ui.tree.write_leased_scroll(thumb, 15.));
}

#[test]
fn physical_reversal_revisits_deepest_child_after_controller_handoff() {
    for consumed in [0., 10.] {
        let (mut ui, outer) = surface();
        let (child, leaf) = scroll_child(&mut ui, outer.node());
        let s = sample(ScrollPhase::Started, 1, [0., 30.]);
        let mut r = ui.tree.dispatch_scroll_sample(ui.root, s);
        assert_eq!(ui.tree.scroll_offset(child), [0., 20.]);
        assert_eq!(r.target, Some(outer.node()));
        assert_eq!(r.controller_delta(), Some([0., 10.]));
        outer.finish_wheel(
            &mut ui,
            &event(s),
            &mut r,
            [0., 10.],
            (0., 0.),
            (0., consumed),
        );
        let reverse = sample(ScrollPhase::Moved, 2, [0., -5.]).with_point([95.; 2]);
        let r = ui.tree.dispatch_scroll_sample(ui.root, reverse);
        assert_eq!(ui.tree.scroll_offset(child), [0., 15.]);
        assert_eq!(r.target, Some(leaf));
        assert_eq!(r.controller_delta(), None);
        assert_eq!(ui.tree.scroll_offset(ui.root), [0., 10. - consumed as f32]);
    }
}

#[test]
fn remounting_only_outer_controller_retires_physical_momentum() {
    let (mut ui, outer) = surface();
    let parent = outer.node();
    let node = ui
        .tree
        .spawn_child(parent, NodeKind::Box, box_style([90.; 2], false))
        .unwrap();
    let mut inner = TextSurfaceHostBridge::new(node);
    inner.mount(&mut ui.tree);
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
    let s = sample(ScrollPhase::Started, 1, [0., 10.]);
    let mut r = ui.tree.dispatch_scroll_sample(ui.root, s);
    assert_eq!(r.target, Some(node));
    let out = inner.finish_wheel(&mut ui, &event(s), &mut r, s.delta(), (0., 0.), (0., 0.));
    assert_eq!(
        out.bubble(),
        WheelBubbleOutcome::Controller {
            node: parent,
            remaining: s.delta()
        }
    );
    outer.finish_wheel(&mut ui, &event(s), &mut r, s.delta(), (0., 0.), (0., 10.));
    let end = sample(ScrollPhase::Ended, 2, [0.; 2]);
    let mut r = ui.tree.dispatch_scroll_sample(ui.root, end);
    inner.finish_wheel(
        &mut ui,
        &event(end),
        &mut r,
        end.delta(),
        (0., 0.),
        (0., 0.),
    );
    assert_eq!(
        ui.tree.scroll_session_state(ui.root, s.source()),
        Some(ScrollSessionState::AwaitMomentum)
    );
    outer.teardown(
        &mut ui,
        &mut Accessibility::default(),
        &mut Target::default(),
    );
    let mut replacement = TextSurfaceHostBridge::new(parent);
    replacement.mount(&mut ui.tree);
    assert_eq!(
        ui.tree.scroll_session_state(ui.root, s.source()),
        Some(ScrollSessionState::RetiredTail)
    );
    let r = ui
        .tree
        .dispatch_scroll_sample(ui.root, sample(ScrollPhase::Moved, 3, [0., 10.]));
    assert!(r.consumed);
    assert_eq!(r.target, None);
    assert_eq!(r.controller_delta(), None);
    assert_eq!(ui.tree.scroll_offset(ui.root), [0.; 2]);
}

#[test]
fn deep_wheel_bubble_reuses_warmed_ancestor_storage() {
    let (mut ui, outer) = surface();
    let mut node = outer.node();
    for _ in 0..32 {
        node = ui
            .tree
            .spawn_child(node, NodeKind::Box, box_style([90.; 2], false))
            .unwrap();
    }
    ui.tree.set_control_keys(node, ControlKeys::WHEEL);
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
    let e = wheel([0., 9.]);
    let mut bubble = || {
        for delta in [[0.; 2], [0., 9.]] {
            let result = ui
                .tree
                .bubble_wheel_after(ui.root, Default::default(), &e, node, delta);
            if delta == [0.; 2] {
                assert!(matches!(result, WheelBubbleOutcome::Settled { .. }));
            } else {
                assert_eq!(
                    result,
                    WheelBubbleOutcome::Controller {
                        node: outer.node(),
                        remaining: delta
                    }
                );
            }
        }
    };
    bubble();
    assert_eq!(allocation_counter::measure(bubble).bytes_total, 0);
}
