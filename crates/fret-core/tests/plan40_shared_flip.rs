use allocation_counter::measure;
use fret_core::{
    ActionId, EventKind, FlipMode, NodeId, NodeKind, NodeStyle, SharedElementKey, UiAction, UiTree,
    WakeDemand,
    behaviors::{Curve, TransitionSpec},
    layout::{Display, LayoutPass, Length, Position, RootSizing, ViewportMetrics},
};
use fret_render::{Rect, UiSurface};

const TAB_PILL: SharedElementKey = SharedElementKey::from_str_hash("tabs.indicator");
const LINEAR: TransitionSpec = TransitionSpec {
    duration: 1.0,
    curve: Curve::Linear,
};
const TRANSITION_END: ActionId = ActionId(40);

fn pass() -> LayoutPass<'static> {
    LayoutPass::new(ViewportMetrics::new([400.0, 300.0])).for_surface(UiSurface::Offscreen {
        width: 400.0,
        height: 300.0,
        scale_factor: 1.0,
    })
}

fn surface(tree: &mut UiTree) -> NodeId {
    tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(400.0);
            style.height = Length::Px(300.0);
        }),
    )
}

fn position(style: &mut NodeStyle, rect: Rect) {
    style.position = Position::Absolute;
    style.inset.left = Some(Length::Px(rect.x));
    style.inset.top = Length::Px(rect.y);
    style.width = Length::Px(rect.width);
    style.height = Length::Px(rect.height);
}

fn box_at(tree: &mut UiTree, parent: NodeId, rect: Rect) -> NodeId {
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|style| position(style, rect)),
    )
    .unwrap()
}

fn place(tree: &mut UiTree, node: NodeId, rect: Rect) {
    tree.node_mut(node)
        .unwrap()
        .edit_style(|style| position(style, rect))
        .unwrap();
}

fn set_display(tree: &mut UiTree, node: NodeId, display: Display) {
    tree.node_mut(node)
        .unwrap()
        .edit_style(|style| style.display = display)
        .unwrap();
}

fn rect_values(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height]
}

fn assert_rect(actual: Rect, expected: Rect) {
    assert!(
        rect_values(actual)
            .into_iter()
            .zip(rect_values(expected))
            .all(|(actual, expected)| (actual - expected).abs() < 0.001),
        "expected {expected:?}, got {actual:?}",
    );
}

#[test]
fn shared_element_keys_support_const_fnv1a_and_caller_ids() {
    const HASH: SharedElementKey = SharedElementKey::from_str_hash("foobar");
    const RAW: u64 = HASH.raw();
    assert_eq!(RAW, 0x8594_4171_f739_67e8);
    assert_eq!(HASH, SharedElementKey::new(RAW));
    assert_ne!(HASH, TAB_PILL);
}

#[test]
fn tab_pill_handoff_projects_across_parents_and_finishes_in_both_modes() {
    for mode in [FlipMode::Redraw, FlipMode::Scale] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let first_tab = box_at(&mut tree, root, Rect::new(18.0, 26.0, 140.0, 120.0));
        let outgoing = box_at(&mut tree, first_tab, Rect::new(6.0, 8.0, 24.0, 12.0));
        tree.set_shared_element_key(outgoing, Some(TAB_PILL));
        assert_eq!(tree.shared_element_key(outgoing), Some(TAB_PILL));
        assert!(!tree.capture_shared_element_departure(outgoing));
        tree.layout(pass());
        let from = tree.paint_bounds(outgoing).unwrap();
        assert_eq!(from, Rect::new(24.0, 34.0, 24.0, 12.0));
        assert!(tree.remove_subtree(first_tab));
        assert_eq!(tree.shared_element_key(outgoing), None);

        let second_tab = box_at(&mut tree, root, Rect::new(200.0, 80.0, 160.0, 110.0));
        let incoming = box_at(&mut tree, second_tab, Rect::new(11.0, 19.0, 76.0, 28.0));
        let child = box_at(&mut tree, incoming, Rect::new(4.0, 4.0, 8.0, 8.0));
        tree.set_shared_element_transition(incoming, TAB_PILL, LINEAR, mode);
        tree.set_event_actions(incoming, &[(EventKind::TransitionEnd, TRANSITION_END)]);
        tree.layout(pass());

        assert_eq!(tree.animation_tick_count(), 0);
        assert_eq!(
            tree.flip_state(incoming).unwrap().bounds,
            from.translated([-200.0, -80.0]),
        );
        assert_rect(tree.paint_bounds(incoming).unwrap(), from);
        let target = Rect::new(211.0, 99.0, 76.0, 28.0);
        assert_eq!(tree.bounds(incoming), Some(target));
        let child_size = tree.paint_bounds(child).unwrap();
        let scale = match mode {
            FlipMode::Redraw => [1.0, 1.0],
            FlipMode::Scale => [from.width / target.width, from.height / target.height],
        };
        assert!((child_size.width - 8.0 * scale[0]).abs() < 0.001);
        assert!((child_size.height - 8.0 * scale[1]).abs() < 0.001);

        for fraction in [0.25, 0.5, 0.75] {
            assert_eq!(
                tree.surface_wake_demand(root, 0).demand,
                WakeDemand::ContinuousFrame
            );
            assert!(tree.tick_animations(0.25));
            let start = rect_values(from);
            let end = rect_values(target);
            let [x, y, w, h] =
                std::array::from_fn(|axis| start[axis] + (end[axis] - start[axis]) * fraction);
            assert_rect(tree.paint_bounds(incoming).unwrap(), Rect::new(x, y, w, h));
            assert!(tree.pending_actions().is_empty());
        }

        assert!(tree.tick_animations(0.25));
        assert_eq!(tree.flip_state(incoming), None);
        assert_eq!(tree.paint_bounds(incoming), Some(target));
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
        assert!(!tree.tick_animations(0.25));
        assert!(matches!(
            tree.pending_actions(),
            [UiAction::Trigger { source, action, .. }] if *source == incoming && *action == TRANSITION_END
        ));
    }
}

#[test]
fn reversing_a_handoff_keeps_the_live_rectangle_and_velocity() {
    for curve in [
        Curve::CubicBezier(0.25, 0.1, 0.25, 1.0),
        Curve::Spring {
            response: 0.85,
            damping: 0.85,
        },
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let list = box_at(&mut tree, root, Rect::new(20.0, 30.0, 120.0, 110.0));
        let details = box_at(&mut tree, root, Rect::new(160.0, 90.0, 200.0, 160.0));
        let card = Rect::new(10.0, 12.0, 20.0, 16.0);
        let first = box_at(&mut tree, list, card);
        tree.set_shared_element_key(first, Some(TAB_PILL));
        tree.layout(pass());
        let original = tree.paint_bounds(first).unwrap();
        assert_eq!(tree.remove_children(list).unwrap(), 1);
        let second = box_at(&mut tree, details, Rect::new(8.0, 10.0, 92.0, 64.0));
        let spec = TransitionSpec { curve, ..LINEAR };
        tree.set_shared_element_transition(second, TAB_PILL, spec, FlipMode::Scale);
        tree.layout(pass());
        assert!(tree.tick_animations(0.25));
        let departing_paint = tree.paint_bounds(second).unwrap();
        let departing = tree.flip_state(second).unwrap();
        assert!(departing.velocity.into_iter().all(|v| v > 0.0));
        assert!(tree.remove_subtree(second));

        let returned = box_at(&mut tree, list, card);
        tree.set_shared_element_transition(returned, TAB_PILL, spec, FlipMode::Redraw);
        tree.layout(pass());
        let resumed = tree.flip_state(returned).unwrap();
        assert_eq!(resumed.velocity, departing.velocity);
        assert_rect(resumed.bounds, departing_paint.translated([-20.0, -30.0]));
        let resumed_paint = tree.paint_bounds(returned).unwrap();
        assert_rect(resumed_paint, departing_paint);

        let dt = 1.0 / 4096.0;
        assert!(tree.tick_animations(dt));
        let advanced = tree.paint_bounds(returned).unwrap();
        for ((before, after), velocity) in rect_values(resumed_paint)
            .into_iter()
            .zip(rect_values(advanced))
            .zip(departing.velocity)
        {
            let sampled_velocity = (after - before) / dt;
            assert!(
                (sampled_velocity - velocity).abs() < 8.0,
                "{curve:?}: {sampled_velocity} vs {velocity}"
            );
        }
        let _ = tree.tick_animations(0.75);
        assert!(tree.paint_bounds(returned).unwrap().x < resumed_paint.x);
        let _ = tree.tick_animations(64.0);
        assert_eq!(tree.paint_bounds(returned), Some(original));
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
    }
}

#[test]
fn identical_keys_are_independent_across_presenting_surfaces() {
    let mut tree = UiTree::new();
    let left = surface(&mut tree);
    let right = surface(&mut tree);
    let left_from = Rect::new(10.0, 20.0, 30.0, 12.0);
    let right_from = Rect::new(60.0, 70.0, 40.0, 16.0);
    let first_left = box_at(&mut tree, left, left_from);
    let first_right = box_at(&mut tree, right, right_from);
    for node in [first_left, first_right] {
        tree.set_shared_element_key(node, Some(TAB_PILL));
    }
    tree.layout(pass().for_root(left, RootSizing::Surface));
    tree.layout(pass().for_root(right, RootSizing::Surface));
    assert!(tree.remove_subtree(first_left));

    let right_target = Rect::new(180.0, 80.0, 60.0, 26.0);
    let early_right = box_at(&mut tree, right, right_target);
    tree.set_shared_element_transition(early_right, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass().for_root(right, RootSizing::Surface));
    assert_eq!(tree.flip_state(early_right), None);
    assert_eq!(tree.paint_bounds(early_right), Some(right_target));
    tree.set_shared_element_key(early_right, None);
    assert!(tree.remove_subtree(first_right));

    let second_left = box_at(&mut tree, left, Rect::new(140.0, 90.0, 65.0, 32.0));
    let second_right = box_at(&mut tree, right, right_target);
    for node in [second_left, second_right] {
        tree.set_shared_element_transition(node, TAB_PILL, LINEAR, FlipMode::Redraw);
    }
    tree.layout(pass().for_root(left, RootSizing::Surface));
    assert_eq!(tree.paint_bounds(second_left), Some(left_from));
    tree.layout(pass().for_root(right, RootSizing::Surface));
    assert_eq!(tree.paint_bounds(second_right), Some(right_from));
    assert_eq!(tree.flip_state(early_right), None);
}

#[test]
fn reduced_motion_snaps_and_consumes_the_departure() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let outgoing = box_at(&mut tree, root, Rect::new(10.0, 20.0, 30.0, 10.0));
    tree.set_shared_element_key(outgoing, Some(TAB_PILL));
    tree.layout(pass());
    assert!(tree.remove_subtree(outgoing));
    tree.set_reduced_motion(true);

    let target = Rect::new(150.0, 50.0, 80.0, 30.0);
    let arriving = box_at(&mut tree, root, target);
    tree.set_shared_element_transition(arriving, TAB_PILL, LINEAR, FlipMode::Scale);
    tree.layout(pass());
    assert_eq!(tree.flip_state(arriving), None);
    assert_eq!(tree.paint_bounds(arriving), Some(target));
    assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
    assert!(!tree.has_active_animations());

    tree.set_reduced_motion(false);
    let later = box_at(&mut tree, root, target);
    tree.set_shared_element_transition(later, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(later), None);
}

#[test]
fn departures_survive_two_ticks_and_expire_on_the_third() {
    for (ticks, starts) in [(2, true), (3, false)] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let from = Rect::new(10.0, 10.0, 24.0, 12.0);
        let outgoing = box_at(&mut tree, root, from);
        tree.set_shared_element_key(outgoing, Some(TAB_PILL));
        tree.layout(pass());
        assert!(tree.remove_subtree(outgoing));
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
        for _ in 0..ticks {
            assert!(!tree.tick_animations(0.0));
        }
        assert_eq!(tree.animation_tick_count(), ticks);
        let target = Rect::new(60.0, 40.0, 70.0, 26.0);
        let incoming = box_at(&mut tree, root, target);
        tree.set_shared_element_transition(incoming, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        assert_eq!(tree.flip_state(incoming).is_some(), starts);
        assert_eq!(
            tree.paint_bounds(incoming),
            Some(if starts { from } else { target })
        );
    }
}

#[test]
fn departure_capacity_evicts_the_oldest_capture_and_refreshes_replaced_keys() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let source = box_at(&mut tree, root, Rect::new(10.0, 20.0, 30.0, 12.0));
    tree.layout(pass());
    for index in 0..256 {
        tree.set_shared_element_key(source, Some(SharedElementKey::new(index)));
    }
    tree.set_shared_element_key(source, Some(SharedElementKey::new(0)));
    tree.set_shared_element_key(source, None);
    tree.set_shared_element_key(source, Some(SharedElementKey::new(256)));
    tree.set_shared_element_key(source, None);
    assert_eq!(tree.shared_element_key(source), None);

    let arrivals: Vec<_> = (0..=256)
        .map(|index| {
            let node = box_at(&mut tree, root, Rect::new(80.0, 70.0, 60.0, 24.0));
            tree.set_shared_element_transition(
                node,
                SharedElementKey::new(index),
                LINEAR,
                FlipMode::Redraw,
            );
            node
        })
        .collect();
    tree.layout(pass());
    for (index, arrival) in arrivals.into_iter().enumerate() {
        assert_eq!(
            tree.flip_state(arrival).is_some(),
            index != 1,
            "key {index}"
        );
    }
}

#[test]
fn removing_a_surface_reclaims_its_share_of_the_departure_capacity() {
    let mut tree = UiTree::new();
    let live = surface(&mut tree);
    let removed = surface(&mut tree);
    let from = Rect::new(10.0, 20.0, 30.0, 12.0);
    let live_source = box_at(&mut tree, live, from);
    let doomed_source = box_at(&mut tree, removed, from);
    tree.layout(pass());
    tree.set_shared_element_transition(live_source, TAB_PILL, LINEAR, FlipMode::Redraw);
    assert!(tree.capture_shared_element_departure(live_source));
    place(&mut tree, live_source, from.translated([12.0, 0.0]));
    tree.layout(pass());
    assert!(tree.flip_state(live_source).is_some());
    for index in 0..255 {
        tree.set_shared_element_key(doomed_source, Some(SharedElementKey::new(index)));
    }
    tree.set_shared_element_key(doomed_source, None);
    assert!(tree.remove_subtree(removed));

    let other_source = box_at(&mut tree, live, from);
    tree.set_shared_element_key(other_source, Some(SharedElementKey::new(256)));
    tree.layout(pass());
    assert!(tree.capture_shared_element_departure(other_source));
    let target = Rect::new(70.0, 80.0, 40.0, 24.0);
    let arrival = box_at(&mut tree, live, target);
    tree.set_shared_element_transition(arrival, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.paint_bounds(arrival), Some(from));

    tree.clear_shared_element_departures();
    let later = box_at(&mut tree, live, target);
    tree.set_shared_element_transition(later, SharedElementKey::new(256), LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(later), None);
}

#[test]
fn a_display_none_branch_and_a_zero_width_node_resume_from_the_live_box() {
    for hide_branch in [true, false] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let parent = box_at(&mut tree, root, Rect::new(50.0, 30.0, 200.0, 150.0));
        let node = box_at(&mut tree, parent, Rect::new(5.0, 10.0, 26.0, 12.0));
        tree.set_shared_element_transition(node, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        place(&mut tree, node, Rect::new(65.0, 46.0, 70.0, 28.0));
        tree.layout(pass());
        assert!(tree.tick_animations(0.25));
        let departing = tree.flip_state(node).unwrap();
        let departing_paint = tree.paint_bounds(node).unwrap();

        if hide_branch {
            set_display(&mut tree, parent, Display::None);
            assert_eq!(tree.flip_state(node), None);
        } else {
            place(&mut tree, node, Rect::new(65.0, 46.0, 0.0, 28.0));
        }
        tree.layout(pass());
        assert_eq!(tree.local_bounds(node).unwrap().width, 0.0);
        assert!(!tree.capture_shared_element_departure(node));
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);

        if hide_branch {
            set_display(&mut tree, parent, Display::Flex);
        }
        place(&mut tree, node, Rect::new(125.0, 72.0, 64.0, 34.0));
        tree.layout(pass());
        assert_eq!(tree.flip_state(node), Some(departing));
        assert_rect(tree.paint_bounds(node).unwrap(), departing_paint);
        assert!(tree.tick_animations(1.0));
        assert_eq!(
            tree.paint_bounds(node),
            Some(Rect::new(175.0, 102.0, 64.0, 34.0))
        );
    }
}

#[test]
fn warmed_shared_flight_ticks_and_layout_reuse_allocate_nothing() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let mut node = box_at(&mut tree, root, Rect::new(10.0, 20.0, 30.0, 12.0));
    tree.set_shared_element_key(node, Some(TAB_PILL));
    tree.layout(pass());
    let handoff = |tree: &mut UiTree, outgoing, x| {
        assert!(tree.remove_subtree(outgoing));
        let incoming = box_at(tree, root, Rect::new(x, 40.0, 60.0, 30.0));
        tree.set_shared_element_transition(incoming, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        tree.clear_dirty();
        assert!(tree.flip_state(incoming).is_some());
        incoming
    };
    node = handoff(&mut tree, node, 100.0);
    for _ in 0..2 {
        assert!(tree.tick_animations(0.5));
        tree.layout(pass());
        tree.clear_dirty();
    }

    let arrived = handoff(&mut tree, node, 200.0);
    let stats = measure(|| {
        for _ in 0..2 {
            assert!(tree.tick_animations(0.5));
            tree.layout(pass());
            tree.clear_dirty();
        }
    });
    assert_eq!(stats.count_total, 0, "{stats:?}");
    assert_eq!(tree.flip_state(arrived), None);
}
