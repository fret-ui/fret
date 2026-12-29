use fret_core::{
    CaptureIntercept, CaptureRule, InputDeviceId, InputEvent, InputResponse, InputRoutingVerdict,
    NodeId, NodeKind, NodeStyle, OverscanPrewarmBudget, PhysicalSequenceId, PointerButton,
    PointerId, ScrollPhase, ScrollSample, ScrollSessionState, ScrollSourceId, SeatId, UiTree,
    project_fling_snap_target,
};
use fret_core::{Modifiers, diagnostics::WakeSourceKind};
use fret_core::{
    behaviors::{Layer, LayerKind},
    input::PointerPhase,
    layout::{LayoutPass, Length, Overflow, OverscrollBehavior, ViewportMetrics},
};
use fret_render::Rect;

const DECAY: f32 = 7.5;

fn sized(width: f32, height: f32) -> NodeStyle {
    NodeStyle::default().with(|style| {
        style.width = Length::Px(width);
        style.height = Length::Px(height);
        style.flex_shrink = 0.0;
    })
}

fn page() -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        sized(100.0, 100.0).with(|style| {
            style.overflow_y = Overflow::Scroll;
        }),
    );
    tree.spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
        .unwrap();
    (tree, root)
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
}

fn source(device: u64) -> ScrollSourceId {
    ScrollSourceId {
        device: InputDeviceId(device),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(1),
    }
}

fn scroll(
    tree: &mut UiTree,
    root: NodeId,
    source: ScrollSourceId,
    phase: ScrollPhase,
    delta: [f32; 2],
    time_ns: u64,
) -> InputResponse {
    tree.dispatch_scroll_sample(
        root,
        ScrollSample {
            source,
            phase,
            delta,
            point: [20.0; 2],
            time_ns,
        },
    )
}

fn wheel(tree: &mut UiTree, root: NodeId, delta: f32) -> bool {
    tree.dispatch(
        root,
        PointerPhase::Wheel([0.0, delta], Modifiers::default()).at(PointerId::Mouse, [20.0; 2]),
        Default::default(),
    )
    .consumed
}

#[test]
fn reassigning_the_device_retires_scroll_until_a_fresh_start() {
    use fret_core::input::PointerDispatchOptions;

    for keyed in [false, true] {
        let (mut tree, root) = page();
        layout(&mut tree);
        let first = source(3);
        tree.set_pointer_device_seat(first.device, SeatId(2));
        let route = |tree: &mut UiTree, source: ScrollSourceId, phase, time| {
            if keyed {
                scroll(tree, root, source, phase, [0.0, 20.0], time)
            } else {
                tree.dispatch_with_pointer_options(
                    root,
                    PointerPhase::TrackpadScroll([0.0, 20.0], Modifiers::default(), phase)
                        .at(source.pointer, [20.0; 2]),
                    Default::default(),
                    PointerDispatchOptions {
                        device: Some(source.device),
                        ..Default::default()
                    },
                )
            }
        };
        let initial = route(&mut tree, first, ScrollPhase::Started, 1);
        assert!(initial.consumed);
        assert_eq!(initial.seat, SeatId(2));
        assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);

        tree.set_pointer_device_seat(first.device, SeatId(3));
        let tail = route(&mut tree, first, ScrollPhase::Moved, 2);
        assert_eq!(tail.verdict, InputRoutingVerdict::CleanupOnly);
        assert_eq!((tail.seat, tail.pointer_device), (SeatId(3), first.device));
        assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);

        let next = ScrollSourceId {
            sequence: PhysicalSequenceId(2),
            ..first
        };
        let fresh = route(&mut tree, next, ScrollPhase::Started, 3);
        assert!(fresh.consumed);
        assert_eq!(fresh.seat, SeatId(3));
        assert_eq!(tree.scroll_offset(root), [0.0, 40.0]);
    }
}

#[test]
fn fling_projection_uses_the_analytic_terminal_position_and_exact_detents() {
    let detents = [150.0, 0.0, 100.0, 50.0];
    assert_eq!(
        project_fling_snap_target(40.0, 480.0, DECAY, &detents),
        Some(100.0)
    );
    assert_eq!(
        project_fling_snap_target(40.0, -480.0, DECAY, &detents),
        Some(0.0)
    );
    assert_eq!(
        project_fling_snap_target(74.75, 8.0, DECAY, &detents),
        Some(50.0)
    );
    assert_eq!(
        project_fling_snap_target(75.0, 0.0, DECAY, &detents),
        Some(50.0)
    );
    assert_eq!(
        project_fling_snap_target(-70.0, -480.0, DECAY, &[-100.0, -150.0]),
        Some(-150.0)
    );
    assert_eq!(project_fling_snap_target(40.0, 480.0, 0.0, &detents), None);
    assert_eq!(project_fling_snap_target(40.0, 480.0, DECAY, &[]), None);
    assert_eq!(
        project_fling_snap_target(40.0, f32::MAX, f32::MIN_POSITIVE, &detents),
        Some(150.0)
    );
}

#[test]
fn prewarm_budget_discards_overruns_and_pauses_after_missed_frames() {
    use std::{cell::Cell, time::Duration};

    struct Staged<'a>(&'a Cell<bool>);
    impl Drop for Staged<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    let ms = Duration::from_millis;
    let mut budget = OverscanPrewarmBudget::new(ms(10));
    assert!(!budget.can_prewarm(ms(1), ms(1)));
    for _ in 0..128 {
        budget.record_frame(ms(5), 0);
    }
    assert_eq!(budget.p99_frame_time(), ms(5));
    assert!(budget.can_prewarm(ms(4), ms(2)));
    assert_eq!(budget.finish_prewarm(ms(4), ms(2), 7), Some(7));
    assert_eq!(budget.p99_work_time(), ms(2));
    assert!(!budget.can_prewarm(ms(9), ms(1)));
    let dropped = Cell::new(false);
    assert!(
        budget
            .finish_prewarm(ms(8), ms(3), Staged(&dropped))
            .is_none()
    );
    assert!(dropped.get());
    assert_eq!(budget.p99_work_time(), ms(3));
    budget.record_frame(ms(5), 1);
    assert_eq!(budget.missed_frames(), 1);
    assert!(!budget.can_prewarm(ms(1), ms(1)));
    for _ in 0..128 {
        budget.record_frame(ms(5), 0);
    }
    assert_eq!(budget.missed_frames(), 0);
    assert!(budget.can_prewarm(ms(1), ms(1)));
    budget.record_frame(ms(9), 0);
    assert_eq!(budget.p99_frame_time(), ms(5));
    budget.record_frame(ms(9), 0);
    assert_eq!(budget.p99_frame_time(), ms(9));
    assert!(!budget.can_prewarm(ms(1), ms(1)));
}

#[test]
fn retired_tail_does_not_clobber_or_leak_into_another_device_session() {
    let (mut tree, root) = page();
    let popup = tree.spawn(
        NodeKind::Box,
        sized(80.0, 60.0).with(|style| {
            style.overflow_y = Overflow::Scroll;
            style.overscroll_behavior = OverscrollBehavior::Contain;
        }),
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Persistent),
    ))
    .unwrap();
    tree.node_mut(popup)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 80.0, 60.0))
        .unwrap();
    layout(&mut tree);
    let first = source(1);
    let second = source(2);
    assert!(scroll(&mut tree, root, first, ScrollPhase::Started, [0.0, 10.0], 0).consumed);
    assert_eq!(tree.scroll_offset(root), [0.0; 2]);
    assert!(tree.close_layer(popup));
    assert_eq!(
        tree.scroll_session_state(root, first),
        Some(ScrollSessionState::RetiredTail)
    );
    assert!(
        scroll(
            &mut tree,
            root,
            second,
            ScrollPhase::Started,
            [0.0, 20.0],
            1
        )
        .consumed
    );
    assert!(scroll(&mut tree, root, first, ScrollPhase::Ended, [0.0, 70.0], 2).consumed);
    assert!(scroll(&mut tree, root, first, ScrollPhase::Moved, [0.0, 90.0], 3).consumed);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);
    assert_eq!(
        tree.scroll_session_state(root, first),
        Some(ScrollSessionState::RetiredTail)
    );
    assert_eq!(
        tree.scroll_session_state(root, second),
        Some(ScrollSessionState::Direct)
    );
    let _ = tree.dispatch(
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    assert_eq!(
        tree.scroll_session_state(root, second),
        Some(ScrollSessionState::Direct)
    );
    assert!(scroll(&mut tree, root, second, ScrollPhase::Moved, [0.0, 5.0], 4).consumed);
    assert_eq!(tree.scroll_offset(root), [0.0, 25.0]);
    let _ = scroll(&mut tree, root, second, ScrollPhase::Ended, [0.0; 2], 5);
    assert_eq!(
        tree.scroll_session_state(root, second),
        Some(ScrollSessionState::AwaitMomentum)
    );
    let _ = scroll(&mut tree, root, second, ScrollPhase::Moved, [0.0, 5.0], 6);
    assert_eq!(
        tree.scroll_session_state(root, second),
        Some(ScrollSessionState::NativeMomentum)
    );
    assert_eq!(tree.scroll_offset(root), [0.0, 30.0]);
}

#[test]
fn mouse_cancel_cannot_reach_a_keyed_scroll_with_default_ids() {
    let (mut tree, root) = page();
    layout(&mut tree);
    let source = ScrollSourceId {
        device: InputDeviceId::DEFAULT,
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(0),
    };
    assert!(
        scroll(
            &mut tree,
            root,
            source,
            ScrollPhase::Started,
            [0.0, 10.0],
            0
        )
        .consumed
    );
    let lease = tree.scroll_write_lease(root, 1).unwrap();
    let _ = tree.dispatch(
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    assert_eq!(tree.scroll_write_lease(root, 1), Some(lease));
    assert!(scroll(&mut tree, root, source, ScrollPhase::Moved, [0.0, 10.0], 1).consumed);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);
}

#[test]
fn a_recycled_scroller_cannot_receive_its_old_momentum() {
    let (mut tree, root) = page();
    layout(&mut tree);
    let source = source(3);
    let _ = scroll(
        &mut tree,
        root,
        source,
        ScrollPhase::Started,
        [0.0, 10.0],
        0,
    );
    let _ = scroll(&mut tree, root, source, ScrollPhase::Ended, [0.0; 2], 1);
    let occupant = tree.occupant_id(root).unwrap();
    assert!(tree.retire_occupant(root).is_some());
    tree.cancel_gestures_for_occupant(occupant);
    assert_eq!(
        tree.scroll_session_state(root, source),
        Some(ScrollSessionState::RetiredTail)
    );
    assert!(scroll(&mut tree, root, source, ScrollPhase::Moved, [0.0, 40.0], 2).consumed);
    assert_eq!(tree.scroll_offset(root), [0.0, 10.0]);
    assert_eq!(tree.scroll_write_lease(root, 1), None);
}

#[test]
fn pure_residual_chaining_preserves_the_inner_scrollbar_lease() {
    let mut tree = UiTree::new();
    let scroller = |height| {
        sized(100.0, height).with(|style| {
            style.overflow_y = Overflow::Scroll;
        })
    };
    let root = tree.spawn(NodeKind::Box, scroller(100.0));
    let inner = tree
        .spawn_child(root, NodeKind::Box, scroller(80.0))
        .unwrap();
    tree.spawn_child(inner, NodeKind::Box, sized(100.0, 300.0))
        .unwrap();
    tree.spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
        .unwrap();
    layout(&mut tree);
    let source = source(1);
    let _ = scroll(
        &mut tree,
        root,
        source,
        ScrollPhase::Started,
        [0.0, 10.0],
        0,
    );
    assert_eq!(tree.scroll_offset(inner), [0.0, 10.0]);
    assert_eq!(tree.scroll_offset(root), [0.0; 2]);
    let limit = tree.scroll_limit(inner)[1];
    let scrollbar = tree.acquire_scroll_write_lease(root, inner, 1).unwrap();
    assert!(tree.write_leased_scroll(scrollbar, limit));

    let _ = scroll(&mut tree, root, source, ScrollPhase::Moved, [0.0, 20.0], 1);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);
    assert_eq!(tree.scroll_offset(inner), [0.0, limit]);
    assert_eq!(tree.scroll_write_lease(inner, 1), Some(scrollbar));
    assert!(tree.write_leased_scroll(scrollbar, limit - 10.0));
}

#[test]
fn numeric_wheel_edit_uses_the_wheel_seat_outside_another_seats_pointer_trap() {
    use fret_core::{FocusMode, SeatId, behaviors::FocusScope};

    let (mut tree, root) = page();
    let content = tree.children(root)[0];
    let number = tree
        .spawn_child(content, NodeKind::Box, sized(80.0, 40.0))
        .unwrap();
    let trap = tree
        .spawn_child(
            content,
            NodeKind::Box,
            sized(80.0, 40.0).with(|style| {
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_focus_scope(
        trap,
        Some(FocusScope {
            trap: true,
            trap_pointer: true,
            ..Default::default()
        }),
    );
    layout(&mut tree);
    assert!(tree.set_focus_in(root, trap));
    assert_ne!(tree.hit_test(root, [20.0; 2]), Some(number));
    let mouse = source(42);
    let seat = SeatId(2);
    tree.set_pointer_device_seat(mouse.device, seat);
    tree.set_number_wheel_candidate(root, Some(number));
    let response = scroll(&mut tree, root, mouse, ScrollPhase::Started, [0.0, 10.0], 0);
    assert_eq!((response.target, response.seat), (Some(number), seat));
    assert!(response.consumed);
    assert_eq!(tree.take_number_wheel_sample(root), Some(number));
    assert_eq!(tree.scroll_offset(root), [0.0; 2]);
    assert_eq!(tree.focused(), Some(trap));
}

#[test]
fn duplicate_and_controller_consumed_precision_wheel_samples_keep_the_source_seat() {
    use fret_core::SeatId;

    let (mut tree, root) = page();
    layout(&mut tree);
    let mouse = source(42);
    let seat = SeatId(2);
    tree.set_pointer_device_seat(mouse.device, seat);
    let start = ScrollSample {
        source: mouse,
        phase: ScrollPhase::Started,
        delta: [0.0, 10.0],
        point: [20.0; 2],
        time_ns: 0,
    };
    assert!(tree.dispatch_scroll_sample(root, start).consumed);
    let duplicate = tree.dispatch_scroll_sample(root, start);
    assert_eq!(duplicate.verdict, InputRoutingVerdict::CleanupOnly);
    assert_eq!(
        (duplicate.seat, duplicate.pointer_device),
        (seat, mouse.device)
    );
    assert_eq!(
        tree.last_routing_verdict_for(root, seat),
        Some(InputRoutingVerdict::CleanupOnly)
    );
    let handled = tree.dispatch_scroll_sample_with(
        root,
        ScrollSample {
            phase: ScrollPhase::Moved,
            time_ns: 1,
            ..start
        },
        Default::default(),
        Default::default(),
        |_, _| {
            Some(InputResponse::default().with(|response| {
                response.consumed = true;
                response.target = Some(root);
            }))
        },
    );
    assert_eq!(handled.verdict, InputRoutingVerdict::ConsumedByUi);
    assert_eq!((handled.seat, handled.pointer_device), (seat, mouse.device));
    assert_eq!(tree.last_routing_verdict_for(root, SeatId::PRIMARY), None);
    assert_eq!(tree.scroll_offset(root), [0.0, 10.0]);
}

#[test]
fn number_wheel_claim_respects_existing_routes_and_expires_on_retirement() {
    let (mut tree, root) = page();
    let content = tree.children(root)[0];
    let number = tree
        .spawn_child(content, NodeKind::Box, sized(80.0, 40.0))
        .unwrap();
    layout(&mut tree);
    let direct = ScrollSample {
        source: source(1),
        phase: ScrollPhase::Started,
        delta: [0.0, 10.0],
        point: [20.0, 20.0],
        time_ns: 0,
    };
    assert_eq!(
        tree.dispatch_scroll_sample(root, direct).target,
        Some(number)
    );
    tree.set_number_wheel_candidate(root, Some(number));
    let moved = ScrollSample {
        phase: ScrollPhase::Moved,
        time_ns: 1,
        ..direct
    };
    assert_eq!(tree.dispatch_scroll_sample(root, moved).target, Some(root));
    assert_eq!(tree.take_number_wheel_sample(root), None);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);

    tree.set_capture_rules(
        root,
        &[CaptureRule {
            events: CaptureIntercept::WHEEL,
            stop: true,
            action: None,
        }],
    );
    tree.set_number_wheel_candidate(root, Some(number));
    let intercepted = ScrollSample {
        source: source(3),
        ..direct
    };
    assert_eq!(
        tree.dispatch_scroll_sample(root, intercepted).verdict,
        InputRoutingVerdict::Capture
    );
    assert_eq!(tree.take_number_wheel_sample(root), None);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);
    tree.set_capture_rules(root, &[]);

    let other = ScrollSample {
        source: source(2),
        time_ns: 2,
        ..direct
    };
    tree.set_number_wheel_candidate(root, Some(number));
    assert_eq!(
        tree.dispatch_scroll_sample(root, other).target,
        Some(number)
    );
    assert_eq!(tree.take_number_wheel_sample(root), Some(number));
    assert_eq!(tree.take_number_wheel_sample(root), None);
    let outside = ScrollSample {
        point: [90.0, 90.0],
        source: other.source,
        ..moved
    };
    assert_eq!(
        tree.dispatch_scroll_sample(root, outside).target,
        Some(number)
    );
    assert_eq!(tree.take_number_wheel_sample(root), Some(number));
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);

    tree.retire_occupant(number).unwrap();
    assert_eq!(
        tree.scroll_session_state(root, other.source),
        Some(ScrollSessionState::RetiredTail)
    );
    assert_eq!(
        tree.dispatch_scroll_sample(root, outside).verdict,
        InputRoutingVerdict::CleanupOnly
    );
    assert_eq!(tree.take_number_wheel_sample(root), None);
    assert_eq!(tree.scroll_offset(root), [0.0, 20.0]);
}

#[test]
fn contained_axis_and_zero_overflow_axis_resolve_independently() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        sized(100.0, 100.0).with(|style| {
            style.overflow_x = Overflow::Scroll;
        }),
    );
    let content = tree
        .spawn_child(root, NodeKind::Box, sized(200.0, 100.0))
        .unwrap();
    let inner = tree
        .spawn_child(
            content,
            NodeKind::Box,
            sized(80.0, 60.0).with(|style| {
                style.overflow_x = Overflow::Scroll;
                style.overflow_y = Overflow::Scroll;
                style.overscroll_behavior = OverscrollBehavior::Contain;
            }),
        )
        .unwrap();
    tree.spawn_child(inner, NodeKind::Box, sized(80.0, 66.0))
        .unwrap();
    layout(&mut tree);
    assert_eq!(tree.scroll_limit(inner), [0.0, 6.0]);
    for touch in [false, true] {
        let _ = tree.set_scroll_offset(root, [0.0; 2]);
        let _ = tree.set_scroll_offset(inner, [0.0; 2]);
        if touch {
            let finger = PointerId::Touch(1);
            let _ = tree.dispatch(
                root,
                PointerPhase::Down(PointerButton::Primary).at(finger, [40.0; 2]),
                Default::default(),
            );
            let _ = tree.dispatch(
                root,
                PointerPhase::Move([-20.0; 2]).at(finger, [20.0; 2]),
                Default::default(),
            );
            let _ = tree.dispatch(
                root,
                PointerPhase::Up(PointerButton::Primary).at(finger, [20.0; 2]),
                Default::default(),
            );
        } else {
            assert!(
                scroll(
                    &mut tree,
                    root,
                    source(1),
                    ScrollPhase::Started,
                    [20.0; 2],
                    0
                )
                .consumed
            );
            let _ = scroll(
                &mut tree,
                root,
                source(1),
                ScrollPhase::Cancelled,
                [0.0; 2],
                1,
            );
        }
        assert_eq!(tree.scroll_offset(inner), [0.0, 6.0]);
        assert_eq!(tree.scroll_offset(root), [20.0, 0.0]);
    }
}

#[test]
fn wheel_glide_chains_only_unreserved_distance() {
    for overscroll_behavior in [OverscrollBehavior::Auto, OverscrollBehavior::Contain] {
        let (mut tree, root) = page();
        let inner = tree
            .spawn_child(
                tree.children(root)[0],
                NodeKind::Box,
                sized(80.0, 60.0).with(|style| {
                    style.overflow_y = Overflow::Scroll;
                    style.overscroll_behavior = overscroll_behavior;
                }),
            )
            .unwrap();
        tree.spawn_child(inner, NodeKind::Box, sized(80.0, 90.0))
            .unwrap();
        layout(&mut tree);
        tree.set_wheel_glide(inner, true);
        assert!(wheel(&mut tree, root, 20.0));
        assert!(wheel(&mut tree, root, 20.0));
        let _ = tree.tick_animations(1.0);
        assert_eq!(tree.scroll_offset(inner)[1], 30.0);
        assert_eq!(
            tree.scroll_offset(root)[1],
            if overscroll_behavior == OverscrollBehavior::Contain {
                0.0
            } else {
                10.0
            }
        );
    }
}

#[test]
fn wheel_glide_partitions_ticks_and_settles_when_motion_is_reduced() {
    let sample = |steps: &[f32]| {
        let (mut tree, root) = page();
        layout(&mut tree);
        tree.set_wheel_glide(root, true);
        assert!(wheel(&mut tree, root, 90.0));
        for &dt in steps {
            let _ = tree.tick_animations(dt);
        }
        let sampled = tree.scroll_offset(root)[1];
        tree.set_reduced_motion(true);
        assert_eq!(tree.scroll_offset(root)[1], 90.0);
        assert!(
            tree.active_wake_sources(root)
                .iter()
                .all(|source| source.kind != WakeSourceKind::ScrollMotion)
        );
        sampled
    };
    assert!((sample(&[0.032]) - sample(&[0.008; 4])).abs() < 0.0001);
}

#[test]
fn explicit_pan_uses_its_seat_and_rejects_a_conflicting_device_mapping() {
    use fret_core::{
        GestureRegistration, GestureSpec, InputRoutePolicy, OwnerStamp, PointerSequenceKey,
    };

    let (mut tree, root) = page();
    layout(&mut tree);
    let a = SeatId::PRIMARY;
    let b = SeatId(2);
    let device = InputDeviceId(11);
    let candidate = GestureRegistration {
        owner: OwnerStamp {
            node: root,
            occupant: tree.occupant_epoch(root).unwrap(),
            registration_gen: 0,
        },
        spec: GestureSpec::ScrollPan {
            horizontal: false,
            vertical: true,
        },
        depth: 0,
        immediate: false,
        strict_tap: false,
    };
    let start = |tree: &mut UiTree, seat, serial| {
        let key = PointerSequenceKey {
            device,
            pointer: PointerId::Touch(9),
            button: PointerButton::Primary,
            sequence: PhysicalSequenceId(serial),
        };
        let id = tree
            .begin_pointer_sequence(root, seat, key, [30.0, 50.0], 1)
            .unwrap();
        (key, id)
    };
    let pan = |tree: &mut UiTree, key, id| {
        tree.register_gesture_candidate(id, candidate).unwrap();
        let _ = tree.seal_pointer_sequence(id);
        let _ = tree.advance_pointer_sequence(key, [30.0, 25.0], 2);
    };

    tree.set_active_stack_scope(root, Some(InputRoutePolicy::UiThenEngine));
    assert!(tree.set_active_stack_policy_for_seat(root, b, Some(InputRoutePolicy::EngineOnly)));
    let (denied, id) = start(&mut tree, b, 1);
    assert!(tree.register_gesture_candidate(id, candidate).is_err());
    let _ = tree.cancel_pointer_sequence(denied);
    assert!(tree.set_active_stack_policy_for_seat(root, b, None));

    // Explicit B cannot publish a pan through a device still assigned to A.
    let (conflict, id) = start(&mut tree, b, 2);
    pan(&mut tree, conflict, id);
    assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
    assert_eq!(tree.scroll_write_lease(root, 1), None);
    let _ = tree.cancel_pointer_sequence(conflict);

    tree.set_pointer_device_seat(device, b);
    assert!(tree.set_active_stack_policy_for_seat(root, a, Some(InputRoutePolicy::EngineOnly)));
    let (valid, id) = start(&mut tree, b, 3);
    pan(&mut tree, valid, id);
    let lease = tree.scroll_write_lease(root, 1).unwrap();
    assert!(tree.scroll_offset(root)[1] > 0.0);
    tree.retire_input_seat(a);
    assert_eq!(tree.scroll_write_lease(root, 1), Some(lease));
    tree.retire_input_seat(b);
    assert_eq!(tree.scroll_write_lease(root, 1), None);

    tree.set_pointer_device_seat(device, b);
    let (live, id) = start(&mut tree, b, 4);
    pan(&mut tree, live, id);
    assert!(tree.scroll_write_lease(root, 1).is_some());
    let before = tree.scroll_offset(root);
    tree.set_pointer_device_seat(device, a);
    assert_eq!(tree.scroll_write_lease(root, 1), None);
    assert!(
        tree.advance_pointer_sequence(live, [30.0, 10.0], 3)
            .is_empty()
    );
    assert_eq!(tree.scroll_offset(root), before);
}

#[test]
fn pointer_trap_retires_controller_scroll_lease_only_for_the_blocked_seat() {
    use fret_core::{FocusMode, behaviors::FocusScope};
    let (mut tree, root) = page();
    let trap = tree
        .spawn_child(
            root,
            NodeKind::Box,
            sized(10.0, 10.0).with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    layout(&mut tree);
    let lease = tree.acquire_scroll_write_lease(root, root, 1).unwrap();
    tree.set_focus_scope(
        trap,
        Some(FocusScope {
            trap_pointer: true,
            ..Default::default()
        }),
    );
    assert!(tree.set_focus_for_seat(root, SeatId(2), trap));
    tree.reconcile_pointer_hover(root);
    assert_eq!(tree.scroll_write_lease(root, 1), Some(lease));
    assert!(tree.set_focus_in(root, trap));
    tree.reconcile_pointer_hover(root);
    assert_eq!(tree.scroll_write_lease(root, 1), None);
    assert!(!tree.write_leased_scroll(lease, 10.0));
}

#[test]
fn unfocused_secondary_surface_loses_its_scroll_lease_when_a_persistent_trap_opens() {
    use fret_core::behaviors::{FocusScope, OpenPresentation};
    let (mut tree, secondary) = page();
    layout(&mut tree);
    let primary = tree.spawn(NodeKind::Box, NodeStyle::default());
    let _ = tree.dispatch(
        primary,
        PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, [5.0; 2]),
        Default::default(),
    );
    let lease = tree
        .acquire_scroll_write_lease(secondary, secondary, 1)
        .unwrap();
    let overlay = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_focus_scope(
        overlay,
        Some(FocusScope {
            trap_pointer: true,
            ..Default::default()
        }),
    );
    tree.open_presentation(OpenPresentation::surface(
        secondary,
        Layer::new(overlay, LayerKind::Persistent),
    ))
    .unwrap();
    assert!(tree.focused_seats().next().is_none());
    assert_eq!(tree.scroll_write_lease(secondary, 1), None);
    assert!(!tree.write_leased_scroll(lease, 20.0));
}

#[test]
fn warmed_reconciliation_keeps_live_input_and_scroll_routes_without_allocations() {
    use fret_core::{ActionId, EventKind, GamepadAxis};
    let (mut tree, root) = page();
    layout(&mut tree);
    let target = tree.children(root)[0];
    tree.set_event_actions(target, &[(EventKind::Pinch, ActionId(1))]);
    let mouse = PointerId::Mouse;
    for phase in [
        PointerPhase::Move([10.0, 0.0]),
        PointerPhase::Down(PointerButton::Middle),
        PointerPhase::Pinch(0.1, ScrollPhase::Started),
    ] {
        let _ = tree.dispatch(root, phase.at(mouse, [10.0; 2]), Default::default());
    }
    let seat = SeatId(2);
    let axis = GamepadAxis::LeftStickX;
    let _ = tree.dispatch(
        root,
        InputEvent::GamepadAxis {
            seat,
            axis,
            value: 1.0,
        },
        Default::default(),
    );
    let lease = tree.acquire_scroll_write_lease(root, root, 1).unwrap();
    tree.reconcile_pointer_hover(root);
    let measured = allocation_counter::measure(|| {
        for _ in 0..32 {
            tree.reconcile_pointer_hover(root);
        }
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(tree.scroll_write_lease(root, 1), Some(lease));
    assert_eq!(tree.gamepad_axis(seat, axis), 1.0);
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, mouse),
        Some(target)
    );
    assert!(tree.pointer_hovers(mouse, target));
    let _ = tree.dispatch(
        root,
        PointerPhase::Up(PointerButton::Middle).at(mouse, [10.0; 2]),
        Default::default(),
    );
    assert_eq!(tree.take_middle_click(root, mouse), Some(target));
}
