use super::physics::tick_fling_axis;
use super::*;
use crate::input::{DispatchOptions, PointerPhase, ScrollPhase};
use crate::layout::OverscrollBehavior;
use crate::{InputResponse, Modifiers, SeatId, UiTree};
use crate::{
    NodeKind, NodeStyle, PointerButton,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
};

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

fn source(device: u64) -> ScrollSourceId {
    ScrollSourceId {
        device: InputDeviceId(device),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(1),
    }
}

fn sized(width: f32, height: f32) -> NodeStyle {
    NodeStyle {
        width: Length::Px(width),
        height: Length::Px(height),
        flex_shrink: 0.0,
        ..Default::default()
    }
}

fn page() -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle {
            overflow_y: Overflow::Scroll,
            ..sized(100.0, 100.0)
        },
    );
    tree.spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
        .unwrap();
    (tree, root)
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
}

fn wheel(tree: &mut UiTree, root: NodeId, delta: f32) -> bool {
    tree.dispatch(
        root,
        PointerPhase::Wheel([0.0, delta], Modifiers::default()).at(PointerId::Mouse, [20.0; 2]),
        Default::default(),
    )
    .consumed
}

fn wheel_velocity(axis: AxisMotion) -> f32 {
    let ScrollMode::Wheel { velocity, .. } = axis.mode else {
        panic!("expected wheel glide, got {:?}", axis.mode);
    };
    velocity
}

#[test]
fn virtual_rows_publish_once_and_only_refresh_sticky_on_their_surface() {
    use super::super::Position;
    let mut tree = UiTree::new();
    let [root, other] = std::array::from_fn(|_| tree.spawn(NodeKind::Box, sized(100., 100.)));
    let [local, remote] = [root, other].map(|parent| {
        tree.spawn_child(
            parent,
            NodeKind::Box,
            sized(50., 20.).with(|s| s.position = Position::Sticky),
        )
        .unwrap()
    });
    let rows: Vec<_> = (0..40)
        .map(|_| {
            tree.spawn_child(
                root,
                NodeKind::Box,
                sized(50., 20.).with(|s| s.position = Position::Absolute),
            )
            .unwrap()
        })
        .collect();
    let cell = tree
        .spawn_child(rows[0], NodeKind::Box, sized(30., 20.))
        .unwrap();
    let label = tree
        .spawn_child(cell, NodeKind::Box, sized(10., 10.))
        .unwrap();
    tree.track_layout_solves(true);
    layout(&mut tree);
    let solves = tree.layout_solve_count();
    let before = [cell, label].map(|id| {
        tree.set_resize_observer(id, true).unwrap();
        tree.bounds(id).unwrap()
    });
    tree.scroll_motion.sticky_visits.clear();
    let passes = tree.scroll_motion.sticky_passes;
    tree.with_virtual_offsets(|tree| {
        for &row in &rows {
            assert!(tree.set_virtual_offset(row, [0., -1.]));
        }
        tree.with_virtual_offsets(|tree| assert!(tree.drain_resized_nodes().is_empty()));
    });
    let changes = tree.drain_resized_nodes();
    assert_eq!(changes.len(), 2);
    for (node, old) in [cell, label].into_iter().zip(before) {
        assert!(changes.contains(&(node, old.translated([0., -1.]))));
    }
    layout(&mut tree);
    assert_eq!(tree.layout_solve_count(), solves);
    assert!(tree.drain_resized_nodes().is_empty());
    assert_eq!(tree.scroll_motion.sticky_passes - passes, 1);
    assert_eq!(tree.scroll_motion.sticky_visits.get(&local), Some(&1));
    assert!(!tree.scroll_motion.sticky_visits.contains_key(&remote));
}

#[test]
fn momentum_tick_refreshes_nested_sticky_nodes_once() {
    let mut tree = UiTree::new();
    let mut scrollports = Vec::new();
    for _ in 0..12 {
        let port = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_y: Overflow::Scroll,
                ..sized(100.0, 100.0)
            },
        );
        let section = tree
            .spawn_child(port, NodeKind::Box, sized(100.0, 300.0))
            .unwrap();
        let sticky = sized(60.0, 20.0).with(|style| {
            style.position = super::super::Position::Sticky;
            style.inset.top = Length::Px(0.0);
        });
        let outer = tree
            .spawn_child(section, NodeKind::Box, sticky.clone())
            .unwrap();
        tree.spawn_child(outer, NodeKind::Box, sticky).unwrap();
        scrollports.push(port);
    }
    layout(&mut tree);
    for &port in &scrollports {
        let lease = tree.new_scroll_lease(port, 1, 0);
        let seat = tree.seat_stamp(SeatId::PRIMARY);
        tree.scroll_motion.tracks.entry(port).or_default().axes[1] = AxisMotion {
            lease,
            owner: None,
            seat,
            mode: ScrollMode::Coast { velocity: 1000.0 },
            ..Default::default()
        };
    }
    let before = tree.scroll_motion.sticky_passes;
    assert!(tree.tick_scroll_motion(0.016));
    assert_eq!(tree.scroll_motion.sticky_passes - before, 1);
    assert!(
        scrollports
            .iter()
            .all(|&port| tree.scroll_offset_f64(port)[1] > 0.0)
    );
}

#[test]
fn fling_handoff_projects_from_current_sticky_position() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle {
            overflow_x: Overflow::Scroll,
            overflow_y: Overflow::Scroll,
            ..sized(100.0, 100.0)
        },
    );
    let section = tree
        .spawn_child(root, NodeKind::Box, sized(320.0, 300.0))
        .unwrap();
    let sticky = tree
        .spawn_child(
            section,
            NodeKind::Box,
            sized(80.0, 65.0).with(|style| {
                style.position = super::super::Position::Sticky;
                style.inset.start = Length::Px(0.0);
            }),
        )
        .unwrap();
    let inner = tree
        .spawn_child(
            sticky,
            NodeKind::Box,
            NodeStyle {
                overflow_y: Overflow::Scroll,
                ..sized(80.0, 65.0)
            },
        )
        .unwrap();
    tree.spawn_child(inner, NodeKind::Box, sized(80.0, 180.0))
        .unwrap();
    tree.set_transform(
        inner,
        crate::Transform2d {
            rotate_x: 0.4,
            rotate_y: -0.55,
            perspective: 200.0,
            ..Default::default()
        },
    )
    .unwrap();
    layout(&mut tree);

    let root_limit = tree.scroll_limit(root);
    let inner_limit = tree.scroll_limit(inner);
    let root_offset = [20.0, 0.0];
    let inner_offset = [0.0, f64::from(inner_limit[1]) - 1.0];
    assert!(tree.write_scroll(root, root_offset, root_limit));
    assert!(tree.write_scroll(inner, inner_offset, inner_limit));
    let point = [25.0, 35.0];
    let seat = tree.seat_stamp(SeatId::PRIMARY);
    let source = source(7);
    let owner = ScrollOwner::physical(root, source);
    tree.start_touch_pan(
        root,
        inner,
        seat,
        ScrollSample {
            source,
            phase: ScrollPhase::Started,
            point,
            delta: [0.0; 2],
            time_ns: 0,
        },
    );
    tree.scroll_motion.sessions.get_mut(&owner).unwrap().state = ScrollSessionState::Fling;
    let inner_lease = tree.session_scroll_lease(owner, inner, 1).unwrap();
    let outer_lease = tree.new_scroll_lease(root, 0, 0).unwrap();
    tree.scroll_motion.tracks.entry(root).or_default().axes[0] = AxisMotion {
        lease: Some(outer_lease),
        owner: None,
        seat,
        mode: ScrollMode::Coast { velocity: 900.0 },
        ..Default::default()
    };
    tree.scroll_motion.tracks.entry(inner).or_default().axes[1] = AxisMotion {
        lease: Some(inner_lease),
        owner: Some(AxisOwner::Session(owner)),
        seat,
        mode: ScrollMode::Coast { velocity: 160.0 },
        ..Default::default()
    };

    let dt = 0.025;
    let (_, x, _) = tick_fling_axis(900.0, root_limit[0], root_offset[0], dt);
    let (_, y, impact) = tick_fling_axis(160.0, inner_limit[1], inner_offset[1], dt);
    let impact = impact.unwrap();
    let receiver = |tree: &UiTree| {
        let (id, velocity) = tree
            .fling_receiver(root, seat.seat, inner, point, [0.0, impact.velocity])
            .unwrap();
        assert_eq!(id, root);
        velocity[1]
    };
    let before = tree.sticky_offset(sticky);
    tree.layout.deferring_sticky_offsets = true;
    tree.write_scroll(root, [x, 0.0], root_limit);
    tree.write_scroll(inner, [0.0, y], inner_limit);
    let stale = receiver(&tree);
    tree.layout.deferring_sticky_offsets = false;
    tree.refresh_sticky_offsets();
    assert_ne!(tree.sticky_offset(sticky), before);
    let fresh = receiver(&tree);
    assert!((fresh - stale).abs() > 0.01, "fresh={fresh}, stale={stale}");
    let (_, expected, _) = tick_fling_axis(fresh, root_limit[1], 0.0, impact.time_left);
    tree.write_scroll(root, root_offset, root_limit);
    tree.write_scroll(inner, inner_offset, inner_limit);

    assert!(tree.tick_scroll_motion(dt));
    assert_eq!(tree.scroll_offset_f64(inner)[1], y);
    let actual = tree.scroll_offset_f64(root)[1];
    assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
}

#[test]
fn releasing_an_axis_chooses_coast_or_rebound_and_reduced_motion_settles_both() {
    let held = ScrollMode::Held { overshoot: 12.0 };
    let rebound = held.release(200.0);
    assert!(matches!(rebound, ScrollMode::Rebound(_)));
    assert_eq!(rebound.overshoot(MAX_OVERSHOOT), 12.0);
    let (stopped, offset, impact) = rebound.tick(50.0, 50.0, 0.0, true);
    assert!(matches!(stopped, ScrollMode::Idle));
    assert_eq!(offset, 50.0);
    assert!(impact.is_none());

    let held = ScrollMode::Held { overshoot: 0.0 };
    let coast = held.release(200.0);
    assert!(matches!(coast, ScrollMode::Coast { velocity: 200.0 }));
    let (stopped, offset, impact) = coast.tick(49.0, 50.0, 0.1, false);
    assert!(matches!(stopped, ScrollMode::Idle));
    assert_eq!(offset, 50.0);
    assert!(impact.is_some_and(|hit| hit.velocity > 0.0 && hit.time_left > 0.0));
}

#[test]
fn transformed_touch_release_clamps_local_fling_and_settles() {
    let (mut tree, root) = page();
    layout(&mut tree);
    assert!(tree.set_scroll_offset(root, [0.0, 50.0]));
    tree.set_transform(
        root,
        crate::Transform2d {
            scale: [0.002; 2],
            rotation: std::f32::consts::FRAC_PI_4,
            ..Default::default()
        },
    )
    .unwrap();
    let mut sample = ScrollSample {
        source: source(4),
        phase: ScrollPhase::Started,
        point: [50.0; 2],
        delta: [0.0; 2],
        time_ns: 0,
    };
    tree.start_touch_pan(root, root, tree.seat_stamp(SeatId::PRIMARY), sample);
    sample.phase = ScrollPhase::Moved;
    sample.delta = [0.0, 0.1];
    sample.time_ns = 8_000_000;
    tree.move_touch_pan(root, sample);
    tree.finish_touch_pan(root, sample.source, sample.time_ns);

    assert!(matches!(
        tree.scroll_motion.tracks[&root].axes[1].mode,
        ScrollMode::Coast { velocity } if velocity == MAX_FLING_SPEED
    ));
    for _ in 0..120 {
        let _ = tree.tick_scroll_motion(1.0 / 60.0);
        assert!(
            tree.visual_scroll_offset(root)
                .into_iter()
                .all(f32::is_finite)
        );
    }
    assert_eq!(tree.scroll_offset(root), [0.0, 200.0]);
    assert_eq!(
        tree.surface_wake_demand(root, 2_000_000_000).demand,
        crate::WakeDemand::Parked
    );
}

#[test]
fn fling_at_or_past_the_boundary_impacts_immediately() {
    for (offset, limit, velocity) in [
        (50.0, 50.0, 200.0),
        (55.0, 50.0, 200.0),
        (-55.0, -50.0, -200.0),
    ] {
        let (mode, next, impact) = tick_fling_axis(velocity, limit, offset, 0.1);
        assert!(matches!(mode, ScrollMode::Idle));
        assert_eq!(next, f64::from(limit));
        let impact = impact.unwrap();
        assert_eq!(impact.velocity, velocity);
        assert_eq!(impact.time_left, 0.1);
    }
}

#[test]
fn rebound_uses_angular_frequency_and_settles_after_slow_motion_and_zero_crossings() {
    let slow = Rebound {
        start: 10.0,
        velocity: 0.0,
        elapsed: 0.0,
        response: 1.0,
        damping: 1.0,
    };
    let mode = slow.step(1.0);
    let expected = 20.0 / std::f32::consts::E;
    assert!((mode.overshoot(MAX_OVERSHOOT) - expected).abs() < 0.0001);
    assert!(matches!(slow.step(12.0), ScrollMode::Idle));

    // For damping 1/2 and zero initial velocity, the first zero is at phase 2π/3.
    let oscillating = Rebound {
        response: 8.0,
        damping: 0.5,
        ..slow
    };
    let crossing = std::f32::consts::TAU / (3.0 * 8.0 * 0.75_f32.sqrt());
    let mode = oscillating.step(crossing);
    assert!(mode.overshoot(MAX_OVERSHOOT).abs() < 0.0001);
    let (next, _, _) = mode.tick(0.0, 0.0, 0.05, false);
    assert!(next.overshoot(MAX_OVERSHOOT) < -0.1);
    assert!(matches!(oscillating.step(3.0), ScrollMode::Idle));
}

#[test]
fn live_rebound_reanchors_and_extreme_parameters_park() {
    let (mut tree, root) = page();
    let axis = &mut tree.scroll_motion.tracks.entry(root).or_default().axes[0];
    let old = Rebound {
        start: 36.0,
        velocity: 0.0,
        elapsed: 0.1,
        response: 19.0,
        damping: 1.0,
    };
    axis.mode = ScrollMode::Rebound(old);
    let mut config = tree.scroll_bounce_config(root);
    config.rebound_response = 1.0;
    config.rebound_damping = 0.8;
    assert!(tree.set_scroll_bounce_config(root, config));
    let ScrollMode::Rebound(next) = tree.scroll_motion.tracks[&root].axes[0].mode else {
        panic!()
    };
    assert_eq!(next.elapsed, 0.0);
    assert!((next.sample().0 - old.sample().0).abs() < 1e-5);
    assert!((next.sample().1 - old.sample().1).abs() < 1e-4);
    config.max_overscroll_ratio = 4.0;
    assert!(tree.set_scroll_bounce_config(root, config));
    assert_eq!(tree.scroll_motion.tracks[&root].axes[0].overshoot(), 4.0);
    let mut mode = ScrollMode::Rebound(Rebound {
        response: 0.0001,
        damping: 16.0,
        elapsed: 0.0,
        ..old
    });
    for _ in 0..3600 {
        mode = mode.tick(0.0, 0.0, 1.0 / 60.0, false).0;
    }
    assert!(matches!(mode, ScrollMode::Idle));
}

#[test]
fn nonfinite_rebound_state_settles_without_publishing_overshoot() {
    for rebound in [
        Rebound {
            start: f32::NAN,
            velocity: 0.0,
            elapsed: 0.0,
            response: SPRING,
            damping: 1.0,
        },
        Rebound {
            start: 10.0,
            velocity: f32::INFINITY,
            elapsed: 0.0,
            response: SPRING,
            damping: 1.0,
        },
        Rebound {
            start: 10.0,
            velocity: 0.0,
            elapsed: f64::NAN,
            response: SPRING,
            damping: 1.0,
        },
    ] {
        let mode = ScrollMode::Rebound(rebound);
        assert!(mode.overshoot(MAX_OVERSHOOT).is_finite());
        let (next, offset, impact) = mode.tick(20.0, 20.0, 0.01, false);
        assert!(matches!(next, ScrollMode::Idle));
        assert_eq!(offset, 20.0);
        assert!(impact.is_none());
    }
}

fn native_wheel(tree: &mut UiTree, root: NodeId, delta: f32) {
    let sample = ScrollSample {
        source: source(3),
        phase: ScrollPhase::Moved,
        delta: [0., delta],
        point: [20.; 2],
        time_ns: tree.frame_monotonic_ns(),
    };
    assert!(
        tree.dispatch_discrete_scroll_with_glide(
            root,
            sample,
            Modifiers::default(),
            DispatchOptions::default(),
            true,
            |_, _| None
        )
        .consumed
    );
}

#[test]
fn native_wheel_honors_explicit_disable_and_settles_inherited_glide() {
    let (mut tree, root) = page();
    layout(&mut tree);
    native_wheel(&mut tree, root, 48.);
    assert_eq!(tree.scroll_offset(root)[1], 0.);
    tree.set_wheel_glide(root, false);
    assert_eq!(tree.scroll_offset(root)[1], 48.);
    native_wheel(&mut tree, root, 24.);
    assert_eq!(tree.scroll_offset(root)[1], 72.);
    assert!(!tree.scroll_motion.running());
}

fn nested_ports(count: usize) -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let port = |height| NodeStyle {
        overflow_y: Overflow::Scroll,
        ..sized(100., height)
    };
    let root = tree.spawn(NodeKind::Box, port(100.));
    let mut inner = root;
    for index in 1..count {
        inner = tree
            .spawn_child(inner, NodeKind::Box, port(100. + index as f32 * 80.))
            .unwrap();
    }
    tree.spawn_child(
        inner,
        NodeKind::Box,
        sized(100., 320. + (count - 1) as f32 * 80.),
    )
    .unwrap();
    layout(&mut tree);
    (tree, root, inner)
}

#[test]
fn warm_native_wheel_dispatch_in_seven_scrollports_allocates_nothing() {
    let (mut tree, root, inner) = nested_ports(7);
    native_wheel(&mut tree, root, 1.);
    let info = allocation_counter::measure(|| {
        for _ in 0..32 {
            native_wheel(&mut tree, root, 1.);
        }
    });
    assert_eq!(tree.wheel_glide_target(inner, 1), Some(33.));
    assert_eq!(info.bytes_total, 0);
}

#[test]
fn nested_reverse_cancels_only_reachable_parent_glides() {
    for contain in [false, true] {
        let (mut tree, root, inner) = nested_ports(2);
        assert!(tree.set_scroll_offset(inner, [0., 220.]));
        native_wheel(&mut tree, root, 24.);
        assert_eq!(tree.wheel_glide_target(root, 1), Some(24.));
        if contain {
            tree.node_mut(inner)
                .unwrap()
                .edit_style(|style| style.overscroll_behavior = OverscrollBehavior::Contain)
                .unwrap();
            layout(&mut tree);
        }
        native_wheel(&mut tree, root, -24.);
        assert_eq!(tree.wheel_glide_target(inner, 1), Some(196.));
        assert_eq!(tree.wheel_glide_target(root, 1), contain.then_some(24.));
        assert!(tree.tick_scroll_motion(0.007));
        if !contain {
            assert!(tree.scroll_offset(root)[1] + tree.scroll_offset(inner)[1] < 220.);
        }
    }
}

#[test]
fn trackpad_takes_a_stationary_edge_before_parent_handoff() {
    let (mut tree, root, inner) = nested_ports(2);
    tree.set_scroll_bounce_config(inner, ScrollBounceConfig::disabled());
    assert!(tree.set_scroll_offset(root, [0., 40.]));
    native_wheel(&mut tree, root, 24.);
    assert_eq!(tree.wheel_glide_target(inner, 1), Some(24.));
    assert!(
        scroll(
            &mut tree,
            root,
            source(3),
            ScrollPhase::Started,
            [0., -12.],
            0
        )
        .consumed
    );
    assert_eq!(tree.wheel_glide_target(inner, 1), None);
    assert_eq!(tree.scroll_offset(root)[1], 28.);
    let _ = tree.tick_animations(0.1);
    assert_eq!(tree.scroll_offset(inner)[1], 0.);
}

#[test]
fn wheel_glide_parks_at_large_absolute_offsets() {
    for hz in [60, 144, 240] {
        let mut tree = UiTree::new();
        let start = 2_f32.powi(45);
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_y: Overflow::Scroll,
                flex_direction: FlexDirection::Column,
                ..sized(100., 100.)
            },
        );
        // Individual solver lengths are capped at 1e12. The total overflow
        // of a column of independently valid rows can be much larger.
        for _ in 0..80 {
            tree.spawn_child(root, NodeKind::Box, sized(100., start / 64.))
                .unwrap();
        }
        layout(&mut tree);
        assert!(tree.scroll_limit(root)[1] > start);
        assert!(tree.set_scroll_offset(root, [0., start]));
        assert_eq!(tree.scroll_offset_f64(root)[1], f64::from(start));
        tree.set_wheel_glide(root, true);
        assert!(tree.step_scroll(root, [0., 24.]).0);
        for _ in 0..hz * 2 {
            let _ = tree.tick_animations(1. / hz as f32);
        }
        assert_eq!(tree.scroll_offset_f64(root)[1], f64::from(start) + 24.);
        assert_eq!(
            tree.surface_wake_demand(root, 2_000_000_000).demand,
            crate::WakeDemand::Parked
        );
    }
}

#[test]
fn wheel_glide_preserves_forward_velocity_but_reverses_on_the_next_frame() {
    let (mut tree, root) = page();
    layout(&mut tree);
    tree.set_wheel_glide(root, true);
    assert!(wheel(&mut tree, root, 80.0));
    assert_eq!(tree.scroll_offset(root)[1], 0.0);
    assert!(tree.tick_scroll_motion(0.025));
    let before = tree.scroll_offset(root)[1];
    let motion = tree.scroll_motion.tracks[&root].axes[1];
    assert!(before > 0.0 && before < 80.0);
    assert!(wheel_velocity(motion) > 0.0);

    assert!(wheel(&mut tree, root, 60.0));
    let next = tree.scroll_motion.tracks[&root].axes[1];
    assert_eq!(wheel_velocity(next), wheel_velocity(motion));
    assert_eq!(next.lease, motion.lease);
    assert_eq!(tree.scroll_offset(root)[1], before);
    assert_eq!(tree.wheel_glide_target(root, 1), Some(140.0));
    let visible = tree.scroll_offset_f64(root)[1];
    assert!(wheel(&mut tree, root, -5.0));
    assert_eq!(tree.wheel_glide_target(root, 1), Some(visible - 5.0));
    assert_eq!(
        wheel_velocity(tree.scroll_motion.tracks[&root].axes[1]),
        0.0
    );
    assert!(tree.tick_scroll_motion(1.0 / 144.0));
    assert!(tree.scroll_offset_f64(root)[1] < visible);
    let _ = tree.tick_scroll_motion(1.0);
    assert_eq!(tree.scroll_offset_f64(root)[1], visible - 5.0);
    assert!(tree.scroll_write_lease(root, 1).is_none());
    assert!(!tree.scroll_motion.running());
}

#[test]
fn wheel_glide_cancels_at_an_edge_and_on_surface_retirement() {
    for cancel in [UiTree::cancel_surface_scroll, UiTree::blur_surface_scroll] {
        let (mut tree, root) = page();
        layout(&mut tree);
        assert!(wheel(&mut tree, root, 20.0));
        assert_eq!(tree.scroll_offset(root)[1], 20.0);
        assert!(tree.set_scroll_offset(root, [0.0; 2]));
        tree.set_wheel_glide(root, true);
        assert!(wheel(&mut tree, root, 80.0));
        assert!(!wheel(&mut tree, root, -30.0));
        assert!(!tree.scroll_motion.running());
        assert!(wheel(&mut tree, root, 80.0));
        assert!(tree.tick_scroll_motion(0.025));
        let visible = tree.scroll_offset_f64(root);
        cancel(&mut tree, root);
        assert!(!tree.scroll_motion.running());
        assert!(tree.scroll_write_lease(root, 1).is_none());
        assert!(!tree.tick_scroll_motion(1.0));
        assert_eq!(tree.scroll_offset_f64(root), visible);
    }
}

#[test]
fn wheel_glide_yields_to_trackpad_touch_and_programmatic_writes() {
    for takeover in 0..3 {
        let (mut tree, root) = page();
        layout(&mut tree);
        tree.set_wheel_glide(root, true);
        assert!(wheel(&mut tree, root, 80.0));
        assert!(tree.tick_scroll_motion(0.025));
        let visible = tree.scroll_offset_f64(root)[1];
        match takeover {
            0 => {
                assert!(
                    scroll(
                        &mut tree,
                        root,
                        source(3),
                        ScrollPhase::Started,
                        [0., 12.],
                        1
                    )
                    .consumed
                );
            }
            1 => {
                for (phase, y) in [
                    (PointerPhase::Down(PointerButton::Primary), 60.),
                    (PointerPhase::Move([0., -18.]), 42.),
                ] {
                    let _ = tree.dispatch(
                        root,
                        phase.at(PointerId::Touch(1), [20., y]),
                        Default::default(),
                    );
                }
            }
            _ => assert!(tree.set_scroll_offset(root, [0., 30.])),
        }
        assert!(tree.scroll_offset_f64(root)[1] > visible);
        assert_eq!(tree.wheel_glide_target(root, 1), None);
    }
}

#[test]
fn prepend_compensation_translates_the_active_glide() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle {
            flex_direction: FlexDirection::Column,
            overflow_y: Overflow::Scroll,
            overflow_anchor: crate::layout::OverflowAnchor::None,
            ..sized(100.0, 100.0)
        },
    );
    let anchor = tree
        .spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
        .unwrap();
    layout(&mut tree);
    assert!(tree.set_scroll_offset(root, [0.0, 60.0]));
    tree.set_wheel_glide(root, true);
    assert!(wheel(&mut tree, root, 40.0));
    let _ = tree.tick_scroll_motion(0.03);
    let before = tree.paint_bounds(anchor).unwrap();
    let motion = tree.scroll_motion.tracks[&root].axes[1];
    let prepend = tree
        .spawn_child(root, NodeKind::Box, sized(100.0, 30.0))
        .unwrap();
    tree.reorder_children(root, &[prepend, anchor]).unwrap();
    layout(&mut tree);
    assert!(tree.compensate_prepend(root, [0.0, 30.0]));
    let after = tree.paint_bounds(anchor).unwrap();
    assert!(
        (after.y - before.y).abs() < 0.0001,
        "{before:?} -> {after:?}"
    );
    assert_eq!(
        wheel_velocity(tree.scroll_motion.tracks[&root].axes[1]),
        wheel_velocity(motion)
    );
    assert_eq!(tree.scroll_write_lease(root, 1), motion.lease);
    let _ = tree.tick_scroll_motion(1.0);
    assert_eq!(tree.scroll_offset(root)[1], 130.0);
}

#[test]
fn fling_and_rebound_match_across_tick_partitions() {
    fn sample(chunks: &[f32], boundary: Option<OverscrollBehavior>) -> [f32; 4] {
        let (mut tree, root) = page();
        let scroller = boundary.map_or(root, |overscroll_behavior| {
            let scroller = tree
                .spawn_child(
                    tree.children(root)[0],
                    NodeKind::Box,
                    NodeStyle {
                        overflow_y: Overflow::Scroll,
                        overscroll_behavior,
                        ..sized(100.0, 60.0)
                    },
                )
                .unwrap();
            tree.spawn_child(scroller, NodeKind::Box, sized(100.0, 85.0))
                .unwrap();
            scroller
        });
        layout(&mut tree);
        let finger = PointerId::Touch(5);
        for (phase, point) in [
            (PointerPhase::Down(PointerButton::Primary), [20.0, 60.0]),
            (PointerPhase::Move([0.0, -9.0]), [20.0, 51.0]),
            (PointerPhase::Move([0.0, -8.0]), [20.0, 43.0]),
            (PointerPhase::Up(PointerButton::Primary), [20.0, 43.0]),
        ] {
            tree.tick_caret(0.008);
            let _ = tree.dispatch(root, phase.at(finger, point), Default::default());
        }
        for &dt in chunks {
            let _ = tree.tick_animations(dt);
        }
        [
            tree.scroll_offset(scroller)[1],
            tree.visual_scroll_offset(scroller)[1],
            tree.scroll_offset(root)[1],
            tree.visual_scroll_offset(root)[1],
        ]
    }
    for boundary in [
        None,
        Some(OverscrollBehavior::Auto),
        Some(OverscrollBehavior::Contain),
    ] {
        let once = sample(&[0.032], boundary);
        let split = sample(&[0.008; 4], boundary);
        assert!(
            once.into_iter()
                .zip(split)
                .all(|(first, second)| (first - second).abs() < 0.0001),
            "{once:?} != {split:?}"
        );
        match boundary {
            Some(OverscrollBehavior::Contain) => {
                assert_eq!(once[0], 25.0);
                assert!(once[1] > once[0]);
                assert_eq!(once[2], 0.0);
            }
            Some(OverscrollBehavior::Auto) => {
                assert_eq!(once[0], 25.0);
                assert_eq!(once[0], once[1]);
                assert!(once[2] > 0.0);
                assert_eq!(once[2], once[3]);
            }
            _ => {
                assert!(once[0] > 17.0);
                assert_eq!(once[0], once[1]);
            }
        }
    }
}

#[test]
fn scroll_writes_and_anchoring_resolve_leases_by_axis() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle {
            overflow_x: Overflow::Scroll,
            overflow_y: Overflow::Scroll,
            ..sized(100.0, 100.0)
        },
    );
    tree.spawn_child(root, NodeKind::Box, sized(300.0, 300.0))
        .unwrap();
    layout(&mut tree);
    let vertical = source(1);
    let horizontal = source(2);
    assert!(
        scroll(
            &mut tree,
            root,
            vertical,
            ScrollPhase::Started,
            [0.0, 10.0],
            0
        )
        .consumed
    );
    let vertical_lease = tree.scroll_write_lease(root, 1).unwrap();
    assert!(tree.write_anchored_scroll(root, [5.0; 2]));
    assert_eq!(tree.scroll_offset(root), [5.0, 10.0]);
    assert_eq!(tree.scroll_write_lease(root, 1), Some(vertical_lease));
    assert!(
        scroll(
            &mut tree,
            root,
            horizontal,
            ScrollPhase::Started,
            [10.0, 0.0],
            1
        )
        .consumed
    );
    let horizontal_lease = tree.scroll_write_lease(root, 0).unwrap();
    assert!(tree.reveal_scroll_by(root, [0.0, 20.0]));
    assert_eq!(tree.scroll_offset(root), [15.0, 30.0]);
    assert_eq!(tree.scroll_write_lease(root, 1), None);
    assert_eq!(tree.scroll_write_lease(root, 0), Some(horizontal_lease));
    let _ = scroll(&mut tree, root, horizontal, ScrollPhase::Ended, [0.0; 2], 2);
    assert!(tree.scroll_motion.tracks.is_empty());
}

#[test]
fn scroll_overflow_deadzone_is_monotonic_and_normalizes_ulp_noise() {
    let scales = [0.25, 0.5, 1.0, 1.25, 1.5, 1.75, 2.0, 4.0, 50.0, 100.0];
    for pair in scales.windows(2) {
        let a = scroll_overflow_deadzone(pair[0]);
        let b = scroll_overflow_deadzone(pair[1]);
        assert!(
            a >= b && b >= MIN_SCROLL_OVERFLOW_DEADZONE_DP && a <= MAX_SCROLL_OVERFLOW_DEADZONE_DP,
            "deadzone must decrease monotonically with scale: {pair:?} -> {a} vs {b}"
        );
    }
    assert_eq!(
        scroll_overflow_deadzone(0.0),
        MAX_SCROLL_OVERFLOW_DEADZONE_DP
    );
    assert_eq!(
        scroll_overflow_deadzone(-2.0),
        MAX_SCROLL_OVERFLOW_DEADZONE_DP
    );
    assert_eq!(
        scroll_overflow_deadzone(f32::NAN),
        MAX_SCROLL_OVERFLOW_DEADZONE_DP
    );
    assert_eq!(effective_scroll_overflow(f32::NAN, 1.25), 0.0);
    assert_eq!(effective_scroll_overflow(f32::INFINITY, 1.25), 0.0);

    // Exact Gallery 1.25x 1-ULP residue (~3.0517578e-5 dp) collapses to +0.0 across all scales.
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 4.0] {
        assert_eq!(effective_scroll_overflow(3.0517578e-5, scale), 0.0);
        assert_eq!(
            effective_scroll_overflow(-3.0517578e-5, scale).to_bits(),
            0.0_f32.to_bits()
        );
        assert_eq!(effective_scroll_overflow(1.0, scale), 1.0);
        assert_eq!(effective_scroll_overflow(-1.0, scale), -1.0);
    }
    // Exact half-pixel boundary at 1.0x (0.5 dp) is preserved verbatim for auto-gutter hysteresis.
    assert_eq!(effective_scroll_overflow(0.5, 1.0), 0.5);
    assert_eq!(effective_scroll_overflow(0.499, 1.0), 0.0);
    assert_eq!(effective_scroll_overflow(0.4, 1.25), 0.4);
    assert_eq!(effective_scroll_overflow(0.39, 1.25), 0.0);
}

#[test]
fn sub_pixel_ulp_overflow_never_triggers_gutter_scroll_or_bounce() {
    let mut tree = UiTree::new();
    tree.set_reduced_motion(false);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle {
            overflow_y: Overflow::Auto,
            flex_direction: FlexDirection::Column,
            width: Length::Px(304.0),
            height: Length::Px(308.59998),
            ..NodeStyle::default()
        },
    );
    // Reproduces exact live 1.25x Gallery PopoverContent geometry:
    // 285.80002 + 22.8 = 308.600006 -> raw Taffy scroll_height = 3.0517578e-5 dp (1 f32 ULP).
    tree.spawn_child(
        root,
        NodeKind::Box,
        NodeStyle {
            width: Length::Percent(100.0),
            height: Length::Px(285.80002),
            flex_shrink: 0.0,
            ..NodeStyle::default()
        },
    )
    .unwrap();
    let badge = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle {
                width: Length::Percent(100.0),
                height: Length::Px(22.8),
                flex_shrink: 0.0,
                ..NodeStyle::default()
            },
        )
        .unwrap();
    let surface = fret_render::UiSurface::ScreenOverlay {
        width: 400.0,
        height: 480.0,
        scale_factor: 1.25,
    };
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));

    assert_eq!(tree.scroll_limit(root), [0.0, 0.0]);
    assert_eq!(tree.can_scroll(root), [false, false]);
    // Auto-gutter must NOT activate (content width stays full 304.0, not 292.0).
    assert_eq!(tree.content_bounds(root).unwrap().width, 304.0);
    assert_eq!(tree.local_bounds(badge).unwrap().width, 304.0);

    // Dispatch both discrete wheel and phased trackpad scroll events; neither scroll offset nor
    // bounce overshoot may budge from 0.0.
    let wheel = PointerPhase::Wheel([0.0, -48.0], Modifiers::default())
        .at(PointerId::Mouse, [150.0, 150.0]);
    let _ = tree.dispatch(root, wheel, DispatchOptions::default());
    let _ = tree.tick_scroll_motion(1.0 / 60.0);
    assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
    assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);

    let _ = scroll(
        &mut tree,
        root,
        source(7),
        ScrollPhase::Started,
        [0.0, -24.0],
        0,
    );
    let _ = scroll(
        &mut tree,
        root,
        source(7),
        ScrollPhase::Moved,
        [0.0, -24.0],
        1,
    );
    let _ = tree.tick_scroll_motion(1.0 / 60.0);
    assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
    assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);
    let _ = scroll(&mut tree, root, source(7), ScrollPhase::Ended, [0.0; 2], 2);
    assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);

    // Increasing child height by 1.0 dp restores exact legitimate scrolling.
    tree.node_mut(badge)
        .unwrap()
        .edit_style(|style| style.height = Length::Px(23.8))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));
    assert!((tree.scroll_limit(root)[1] - 1.0).abs() < 1e-3);
    assert_eq!(tree.can_scroll(root), [false, true]);
    assert!(tree.set_scroll_offset(root, [0.0, 1.0]));
    assert!((tree.scroll_offset(root)[1] - 1.0).abs() < 1e-3);
}
