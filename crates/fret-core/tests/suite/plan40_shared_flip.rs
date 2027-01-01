use std::time::Duration;

use allocation_counter::measure;
use fret_core::{
    ActionId, EventKind, FlipMode, NodeId, NodeKind, NodeStyle, SharedElementKey, Transform2d,
    UiAction, UiTree, WakeDemand,
    behaviors::{Curve, PaintFlip, TransitionSpec},
    layout::{Display, LayoutPass, Length, Overflow, Position, RootSizing, ViewportMetrics},
    semantics::{SemanticsFlags, SemanticsNode},
    tree::PanelPresence,
};
use fret_render::{Rect, UiSurface};

const TAB_PILL: SharedElementKey = SharedElementKey::from_str_hash("tabs.indicator");
const PARENT_CARD: SharedElementKey = SharedElementKey::from_str_hash("card.container");
const LINEAR: TransitionSpec = TransitionSpec::new(1.0, Curve::Linear);
const PILL_SPRING: TransitionSpec = TransitionSpec::new(
    0.16,
    Curve::Spring {
        response: 0.105,
        damping: 1.0,
    },
);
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
            tree.flip_state(incoming).unwrap().bounds(),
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
                tree.surface_wake_demand(root, 0).demand(),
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
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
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
        let spec = LINEAR.with_curve(curve);
        tree.set_shared_element_transition(second, TAB_PILL, spec, FlipMode::Scale);
        tree.layout(pass());
        assert!(tree.tick_animations(0.25));
        let departing_paint = tree.paint_bounds(second).unwrap();
        let departing = tree.flip_state(second).unwrap();
        assert!(departing.velocity().into_iter().all(|v| v > 0.0));
        assert!(tree.remove_subtree(second));

        let returned = box_at(&mut tree, list, card);
        tree.set_shared_element_transition(returned, TAB_PILL, spec, FlipMode::Redraw);
        tree.layout(pass());
        let resumed = tree.flip_state(returned).unwrap();
        assert_eq!(resumed.velocity(), departing.velocity());
        assert_rect(resumed.bounds(), departing_paint.translated([-20.0, -30.0]));
        let resumed_paint = tree.paint_bounds(returned).unwrap();
        assert_rect(resumed_paint, departing_paint);

        let dt = 1.0 / 4096.0;
        assert!(tree.tick_animations(dt));
        let advanced = tree.paint_bounds(returned).unwrap();
        for ((before, after), velocity) in rect_values(resumed_paint)
            .into_iter()
            .zip(rect_values(advanced))
            .zip(departing.velocity())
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
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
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
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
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
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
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
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );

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

#[test]
fn a_measured_indicator_yields_its_paint_to_declarative_flip() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let start = Rect::new(20.0, 30.0, 55.0, 20.0);
    let end = Rect::new(140.0, 30.0, 100.0, 20.0);
    let pill = box_at(&mut tree, root, start);
    tree.layout(pass());

    let mut indicator = PaintFlip::default();
    indicator.update(start, None);
    indicator.update(end, Some(LINEAR));
    indicator.advance(Duration::from_millis(80));
    indicator.publish(&mut tree, pill, start);
    assert!(indicator.running());
    assert_ne!(tree.paint_bounds(pill), Some(start));

    tree.set_shared_element_transition(pill, TAB_PILL, PILL_SPRING, FlipMode::Redraw);
    place(&mut tree, pill, end);
    tree.layout(pass());
    assert!(tree.flip_state(pill).is_some());
    for _ in 0..32 {
        indicator.publish(&mut tree, pill, start);
        assert!(!indicator.running());
        assert_rect(
            tree.paint_bounds(pill).unwrap(),
            tree.visual_bounds(pill).unwrap(),
        );
        let _ = tree.tick_animations(0.008);
    }
    assert_rect(tree.paint_bounds(pill).unwrap(), end);
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn shared_pill_retargets_live_width_and_position_with_allocation_free_frames() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let boxes = [
        Rect::new(15.0, 20.0, 32.0, 16.0),
        Rect::new(60.0, 20.0, 150.0, 16.0),
        Rect::new(220.0, 20.0, 66.0, 16.0),
    ];
    let pills = boxes.map(|rect| box_at(&mut tree, root, rect));
    for (index, pill) in pills.into_iter().enumerate() {
        if index != 0 {
            set_display(&mut tree, pill, Display::None);
        }
        tree.set_shared_element_transition(pill, TAB_PILL, PILL_SPRING, FlipMode::Redraw);
    }
    tree.layout(pass());

    let cycle = |tree: &mut UiTree, warmed: bool| {
        let mut active = 0;
        for (next, frames) in [(1, 4), (2, 3), (1, 2), (0, 32)] {
            let live = tree.paint_bounds(pills[active]).unwrap();
            set_display(tree, pills[active], Display::None);
            set_display(tree, pills[next], Display::Flex);
            tree.layout(pass());
            tree.clear_dirty();
            assert_rect(tree.paint_bounds(pills[next]).unwrap(), live);
            assert!(tree.flip_state(pills[next]).is_some());
            let target = rect_values(boxes[next]);
            let mut tick = || {
                let mut previous = rect_values(live);
                for _ in 0..frames {
                    let _ = tree.tick_animations(0.008);
                    tree.layout(pass());
                    let current = rect_values(tree.paint_bounds(pills[next]).unwrap());
                    for ((from, to), actual) in previous.into_iter().zip(target).zip(current) {
                        assert!((from.min(to) - 0.001..=from.max(to) + 0.001).contains(&actual));
                    }
                    previous = current;
                    tree.clear_dirty();
                }
            };
            if warmed {
                let stats = measure(tick);
                assert_eq!(stats.count_total, 0, "{stats:?}");
            } else {
                tick();
            }
            active = next;
        }
        assert_eq!(tree.flip_state(pills[active]), None);
        assert_rect(tree.paint_bounds(pills[active]).unwrap(), boxes[active]);
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
    };
    cycle(&mut tree, false);
    cycle(&mut tree, true);
}

fn scroll_box_at(tree: &mut UiTree, parent: NodeId, rect: Rect, content: [f32; 2]) -> NodeId {
    let scroller = tree
        .spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                position(style, rect);
                style.overflow_x = Overflow::Scroll;
                style.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let _spacer = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(content[0]);
                style.height = Length::Px(content[1]);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    scroller
}

#[test]
fn cross_scroll_container_handoff_uses_presented_surface_bounds() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let scroller = scroll_box_at(
        &mut tree,
        root,
        Rect::new(20.0, 30.0, 120.0, 100.0),
        [300.0, 300.0],
    );
    let source = box_at(&mut tree, scroller, Rect::new(35.0, 90.0, 28.0, 16.0));
    tree.set_shared_element_key(source, Some(TAB_PILL));
    tree.layout(pass());
    assert!(tree.set_scroll_offset(scroller, [15.0, 60.0]));
    assert_eq!(tree.scroll_offset_f64(scroller), [15.0, 60.0]);
    let from = tree.paint_bounds(source).unwrap();
    assert_rect(from, Rect::new(40.0, 60.0, 28.0, 16.0));
    assert!(tree.remove_subtree(source));

    let sibling = box_at(&mut tree, root, Rect::new(200.0, 80.0, 140.0, 120.0));
    let incoming = box_at(&mut tree, sibling, Rect::new(12.0, 18.0, 60.0, 28.0));
    tree.set_shared_element_transition(incoming, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_rect(tree.paint_bounds(incoming).unwrap(), from);
    assert!(tree.tick_animations(0.5));
    let target = Rect::new(212.0, 98.0, 60.0, 28.0);
    assert_rect(
        tree.paint_bounds(incoming).unwrap(),
        Rect::new(126.0, 79.0, 44.0, 22.0),
    );
    assert!(tree.tick_animations(0.5));
    assert_eq!(tree.flip_state(incoming), None);
    assert_rect(tree.paint_bounds(incoming).unwrap(), target);

    // Reverse: unscrolled source into a scrolled target container.
    assert!(tree.remove_subtree(incoming));
    let returned = box_at(&mut tree, scroller, Rect::new(55.0, 100.0, 36.0, 20.0));
    tree.set_shared_element_transition(returned, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_rect(tree.paint_bounds(returned).unwrap(), target);
    assert!(tree.tick_animations(1.0));
    assert_eq!(tree.flip_state(returned), None);
    assert_rect(
        tree.paint_bounds(returned).unwrap(),
        Rect::new(20.0 + 55.0 - 15.0, 30.0 + 100.0 - 60.0, 36.0, 20.0),
    );
}

#[test]
fn scaled_affine_parent_handoff_preserves_paint_bounds_and_velocity() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let source_parent = box_at(&mut tree, root, Rect::new(20.0, 30.0, 100.0, 100.0));
    tree.node_mut(source_parent)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 3.0],
            origin: [0.0, 0.0],
            translate: [5.0, -10.0],
            ..Default::default()
        })
        .unwrap();
    let source = box_at(&mut tree, source_parent, Rect::new(5.0, 5.0, 20.0, 10.0));
    tree.set_shared_element_transition(source, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    place(&mut tree, source, Rect::new(45.0, 25.0, 40.0, 20.0));
    tree.layout(pass());
    assert!(tree.tick_animations(0.25));
    let departing_paint = tree.paint_bounds(source).unwrap();
    let departing_local = tree.flip_state(source).unwrap();
    let surface_velocity = [
        departing_local.velocity()[0] * 2.0,
        departing_local.velocity()[1] * 3.0,
        departing_local.velocity()[2] * 2.0,
        departing_local.velocity()[3] * 3.0,
    ];
    assert_rect(departing_paint, Rect::new(55.0, 50.0, 50.0, 37.5));
    assert!(tree.remove_subtree(source));

    let target_parent = box_at(&mut tree, root, Rect::new(180.0, 70.0, 120.0, 100.0));
    tree.node_mut(target_parent)
        .unwrap()
        .set_transform(Transform2d {
            scale: [0.5, 2.0],
            origin: [0.0, 0.0],
            ..Default::default()
        })
        .unwrap();
    let target = box_at(&mut tree, target_parent, Rect::new(20.0, 15.0, 60.0, 20.0));
    let spring = LINEAR.with_curve(Curve::Spring {
        response: 0.85,
        damping: 0.85,
    });
    tree.set_shared_element_transition(target, TAB_PILL, spring, FlipMode::Redraw);
    tree.layout(pass());
    assert_rect(tree.paint_bounds(target).unwrap(), departing_paint);
    let resumed = tree.flip_state(target).unwrap();
    for (actual, expected) in resumed.velocity().into_iter().zip([
        surface_velocity[0] / 0.5,
        surface_velocity[1] / 2.0,
        surface_velocity[2] / 0.5,
        surface_velocity[3] / 2.0,
    ]) {
        assert!((actual - expected).abs() < 0.01, "{actual} vs {expected}");
    }
    let dt = 1.0 / 4096.0;
    assert!(tree.tick_animations(dt));
    let advanced = tree.paint_bounds(target).unwrap();
    for ((before, after), velocity) in rect_values(departing_paint)
        .into_iter()
        .zip(rect_values(advanced))
        .zip(surface_velocity)
    {
        let sampled_velocity = (after - before) / dt;
        assert!(
            (sampled_velocity - velocity).abs() < 8.0,
            "{sampled_velocity} vs {velocity}"
        );
    }
    let _ = tree.tick_animations(64.0);
    assert_eq!(tree.flip_state(target), None);
    assert_rect(
        tree.paint_bounds(target).unwrap(),
        Rect::new(190.0, 100.0, 30.0, 40.0),
    );

    // A rotated target ancestor degrades cleanly: consumes the departure without jumping.
    assert!(tree.remove_subtree(target));
    let rotated_parent = box_at(&mut tree, root, Rect::new(100.0, 100.0, 100.0, 100.0));
    tree.node_mut(rotated_parent)
        .unwrap()
        .set_transform(Transform2d {
            rotation: std::f32::consts::FRAC_PI_4,
            ..Default::default()
        })
        .unwrap();
    let rotated_target = box_at(&mut tree, rotated_parent, Rect::new(10.0, 10.0, 40.0, 20.0));
    tree.set_shared_element_transition(rotated_target, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(rotated_target), None);

    let bystander = box_at(&mut tree, root, Rect::new(10.0, 10.0, 30.0, 20.0));
    tree.set_shared_element_transition(bystander, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(bystander), None);
}

#[test]
fn nested_parent_and_child_flip_simultaneously_without_jump() {
    for parent_mode in [FlipMode::Redraw, FlipMode::Scale] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let old_parent = box_at(&mut tree, root, Rect::new(20.0, 30.0, 100.0, 80.0));
        let old_child = box_at(&mut tree, old_parent, Rect::new(10.0, 12.0, 24.0, 14.0));
        tree.set_shared_element_key(old_parent, Some(PARENT_CARD));
        tree.set_shared_element_key(old_child, Some(TAB_PILL));
        tree.layout(pass());
        let parent_from = tree.paint_bounds(old_parent).unwrap();
        let child_from = tree.paint_bounds(old_child).unwrap();
        assert!(tree.remove_subtree(old_parent));

        let new_parent = box_at(&mut tree, root, Rect::new(160.0, 90.0, 200.0, 160.0));
        let new_child = box_at(&mut tree, new_parent, Rect::new(40.0, 30.0, 60.0, 28.0));
        tree.set_shared_element_transition(new_parent, PARENT_CARD, LINEAR, parent_mode);
        tree.set_shared_element_transition(new_child, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());

        assert_rect(tree.paint_bounds(new_parent).unwrap(), parent_from);
        assert_rect(tree.paint_bounds(new_child).unwrap(), child_from);

        assert!(tree.tick_animations(1.0));
        assert_eq!(tree.flip_state(new_parent), None);
        assert_eq!(tree.flip_state(new_child), None);
        assert_rect(
            tree.paint_bounds(new_parent).unwrap(),
            Rect::new(160.0, 90.0, 200.0, 160.0),
        );
        assert_rect(
            tree.paint_bounds(new_child).unwrap(),
            Rect::new(200.0, 120.0, 60.0, 28.0),
        );
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
    }
}

#[test]
fn clean_layout_rebind_triggers_shared_flight_in_both_call_orders_and_reduced_motion() {
    for order in 0..3 {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let from = Rect::new(10.0, 20.0, 30.0, 14.0);
        let target = Rect::new(180.0, 90.0, 70.0, 26.0);
        let a = box_at(&mut tree, root, from);
        let b = box_at(&mut tree, root, target);
        tree.set_shared_element_key(a, Some(TAB_PILL));
        tree.layout(pass());

        tree.set_shared_element_key(a, None);
        match order {
            0 => {
                tree.set_shared_element_key(b, Some(TAB_PILL));
                tree.set_layout_transition(b, Some(LINEAR));
            }
            1 => {
                tree.set_layout_transition(b, Some(LINEAR));
                tree.set_shared_element_key(b, Some(TAB_PILL));
            }
            _ => tree.set_shared_element_transition(b, TAB_PILL, LINEAR, FlipMode::Redraw),
        }
        assert!(tree.needs_layout(&pass()));
        tree.layout(pass());
        assert!(tree.flip_state(b).is_some(), "order {order}");
        assert_rect(tree.paint_bounds(b).unwrap(), from);
        assert!(tree.tick_animations(1.0));
        assert_eq!(tree.flip_state(b), None);
        assert_rect(tree.paint_bounds(b).unwrap(), target);
    }

    // Clean rebind under reduced motion snaps immediately and consumes the departure.
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let a = box_at(&mut tree, root, Rect::new(10.0, 20.0, 30.0, 14.0));
    let b = box_at(&mut tree, root, Rect::new(180.0, 90.0, 70.0, 26.0));
    let c = box_at(&mut tree, root, Rect::new(260.0, 120.0, 50.0, 20.0));
    tree.set_shared_element_key(a, Some(TAB_PILL));
    tree.layout(pass());
    tree.set_reduced_motion(true);
    tree.set_shared_element_key(a, None);
    tree.set_shared_element_transition(b, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(b), None);
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    tree.set_reduced_motion(false);
    tree.set_shared_element_transition(c, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(c), None);
}

#[test]
fn retire_occupant_clears_shared_key_and_same_slot_hidden_departure_only() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let row = box_at(&mut tree, root, Rect::new(20.0, 30.0, 80.0, 24.0));
    let other_from = Rect::new(210.0, 110.0, 60.0, 20.0);
    let other = box_at(&mut tree, root, other_from);
    tree.set_shared_element_transition(row, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());

    // Hide the row (same-slot hidden departure), then recycle it with retire_occupant.
    set_display(&mut tree, row, Display::None);
    tree.layout(pass());
    assert!(tree.retire_occupant(row).is_some());
    assert_eq!(tree.shared_element_key(row), None);

    set_display(&mut tree, row, Display::Flex);
    place(&mut tree, row, Rect::new(100.0, 50.0, 90.0, 30.0));
    tree.set_shared_element_key(row, Some(TAB_PILL));
    tree.layout(pass());
    assert_eq!(tree.flip_state(row), None);

    // Genuine cross-NodeId departure from an unmounted node survives another slot's retire_occupant.
    tree.set_shared_element_key(row, None);
    tree.clear_shared_element_departures();
    tree.set_shared_element_key(other, Some(TAB_PILL));
    assert!(tree.remove_subtree(other));
    assert!(tree.retire_occupant(row).is_some());
    tree.set_shared_element_key(row, Some(TAB_PILL));
    tree.layout(pass());
    assert!(tree.flip_state(row).is_some());
    assert_rect(tree.paint_bounds(row).unwrap(), other_from);
}

#[test]
fn semantics_hidden_and_parked_panels_capture_departures_and_defer_hidden_targets() {
    let mut hidden_semantics = SemanticsNode::default();
    hidden_semantics.flags = SemanticsFlags::HIDDEN;

    // 1. SemanticsFlags::HIDDEN captures on hide and resumes on clean unhide.
    {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let branch = box_at(&mut tree, root, Rect::new(40.0, 20.0, 200.0, 140.0));
        let node = box_at(&mut tree, branch, Rect::new(10.0, 10.0, 30.0, 14.0));
        tree.set_shared_element_transition(node, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        place(&mut tree, node, Rect::new(90.0, 50.0, 70.0, 30.0));
        tree.layout(pass());
        assert!(tree.tick_animations(0.25));
        let departing = tree.flip_state(node).unwrap();
        let departing_paint = tree.paint_bounds(node).unwrap();

        tree.node_mut(branch)
            .unwrap()
            .set_semantics(Some(hidden_semantics.clone()))
            .unwrap();
        assert_eq!(tree.flip_state(node), None);
        assert_eq!(
            tree.surface_wake_demand(root, 0).demand(),
            WakeDemand::Parked
        );
        tree.layout(pass());
        assert_eq!(tree.flip_state(node), None);

        tree.node_mut(branch).unwrap().set_semantics(None).unwrap();
        tree.layout(pass());
        assert_eq!(tree.flip_state(node), Some(departing));
        assert_rect(tree.paint_bounds(node).unwrap(), departing_paint);
    }

    // 2. PanelPresence::Park { reserve_layout: true } captures on park and resumes on clean unpark.
    {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let panel = box_at(&mut tree, root, Rect::new(40.0, 20.0, 200.0, 140.0));
        let node = box_at(&mut tree, panel, Rect::new(10.0, 10.0, 30.0, 14.0));
        tree.set_shared_element_transition(node, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        place(&mut tree, node, Rect::new(90.0, 50.0, 70.0, 30.0));
        tree.layout(pass());
        assert!(tree.tick_animations(0.25));
        let departing = tree.flip_state(node).unwrap();
        let departing_paint = tree.paint_bounds(node).unwrap();
        let owner = tree.occupant_id(panel).unwrap();

        assert!(
            tree.set_panel_presence(
                owner,
                PanelPresence::Park {
                    reserve_layout: true,
                },
            )
            .is_none()
        );
        assert_eq!(tree.flip_state(node), None);
        tree.layout(pass());
        assert_eq!(tree.flip_state(node), None);

        assert!(
            tree.set_panel_presence(owner, PanelPresence::InFlowReveal)
                .is_none()
        );
        tree.layout(pass());
        assert_eq!(tree.flip_state(node), Some(departing));
        assert_rect(tree.paint_bounds(node).unwrap(), departing_paint);
    }

    // 3. Hidden target does not consume departure prematurely; pure aria-hidden stays eligible.
    {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let from = Rect::new(15.0, 25.0, 32.0, 16.0);
        let source = box_at(&mut tree, root, from);
        tree.set_shared_element_key(source, Some(TAB_PILL));
        tree.layout(pass());
        assert!(tree.set_aria_hidden(source, true));
        assert!(tree.remove_subtree(source));

        let hidden_parent = box_at(&mut tree, root, Rect::new(80.0, 80.0, 100.0, 80.0));
        tree.node_mut(hidden_parent)
            .unwrap()
            .set_semantics(Some(hidden_semantics))
            .unwrap();
        let hidden_target = box_at(&mut tree, hidden_parent, Rect::new(5.0, 5.0, 40.0, 20.0));
        tree.set_shared_element_transition(hidden_target, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        assert_eq!(tree.flip_state(hidden_target), None);

        let aria_only_target = box_at(&mut tree, root, Rect::new(200.0, 120.0, 60.0, 24.0));
        assert!(tree.set_aria_hidden(aria_only_target, true));
        tree.set_shared_element_transition(aria_only_target, TAB_PILL, LINEAR, FlipMode::Redraw);
        tree.layout(pass());
        assert!(tree.flip_state(aria_only_target).is_some());
        assert_rect(tree.paint_bounds(aria_only_target).unwrap(), from);
    }
}

#[test]
fn retained_exit_snapshot_publishes_once_on_entry_revokes_on_cancel_and_skips_final_removal() {
    let mut tree = UiTree::new();
    assert!(tree.reserve_exit_snapshots(4));
    let root = surface(&mut tree);

    // 1. Overlapping mount during retained exit receives the hero flight immediately;
    // final retirement does not re-publish stale frozen geometry.
    let from = Rect::new(20.0, 30.0, 40.0, 18.0);
    let outgoing = box_at(&mut tree, root, from);
    tree.set_shared_element_key(outgoing, Some(TAB_PILL));
    tree.layout(pass());
    let exit = tree.begin_exit_snapshot(outgoing, 1).unwrap();

    let incoming = box_at(&mut tree, root, Rect::new(180.0, 110.0, 80.0, 32.0));
    tree.set_shared_element_transition(incoming, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert!(tree.kind(outgoing).is_some());
    assert!(tree.flip_state(incoming).is_some());
    assert_rect(tree.paint_bounds(incoming).unwrap(), from);
    assert!(tree.tick_animations(1.0));
    assert_eq!(tree.flip_state(incoming), None);

    assert!(tree.set_exit_snapshot_remaining_tracks(exit, 0));
    tree.begin_frame();
    assert!(tree.kind(outgoing).is_none());

    let late = box_at(&mut tree, root, Rect::new(240.0, 140.0, 50.0, 20.0));
    tree.set_shared_element_transition(late, TAB_PILL, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(late), None);

    // 2. Cancelling a retained exit revokes its still-unconsumed departure.
    let kept = box_at(&mut tree, root, Rect::new(30.0, 50.0, 44.0, 20.0));
    tree.set_shared_element_key(kept, Some(PARENT_CARD));
    tree.layout(pass());
    let cancelled = tree.begin_exit_snapshot(kept, 1).unwrap();
    assert!(tree.cancel_exit_snapshot(cancelled));

    let after_cancel = box_at(&mut tree, root, Rect::new(140.0, 80.0, 70.0, 28.0));
    tree.set_shared_element_transition(after_cancel, PARENT_CARD, LINEAR, FlipMode::Redraw);
    tree.layout(pass());
    assert_eq!(tree.flip_state(after_cancel), None);
}

#[test]
fn reparenting_mid_flight_rebases_on_same_surface_and_retires_across_surfaces() {
    let mut tree = UiTree::new();
    let surface_a = surface(&mut tree);
    let surface_b = surface(&mut tree);
    let parent_a = box_at(&mut tree, surface_a, Rect::new(20.0, 30.0, 120.0, 100.0));
    tree.node_mut(parent_a)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 1.0],
            origin: [0.0, 0.0],
            ..Default::default()
        })
        .unwrap();
    let parent_b = box_at(&mut tree, surface_a, Rect::new(220.0, 90.0, 140.0, 120.0));
    let node = box_at(&mut tree, parent_a, Rect::new(5.0, 10.0, 20.0, 16.0));
    tree.set_layout_transition(node, Some(LINEAR));
    tree.layout(pass().for_root(surface_a, RootSizing::Surface));
    tree.layout(pass().for_root(surface_b, RootSizing::Surface));

    place(&mut tree, node, Rect::new(45.0, 30.0, 40.0, 24.0));
    tree.layout(pass().for_root(surface_a, RootSizing::Surface));
    assert!(tree.tick_animations(0.25));
    let before_paint = tree.paint_bounds(node).unwrap();
    let before_local = tree.flip_state(node).unwrap();
    let before_surface_vel = [
        before_local.velocity()[0] * 2.0,
        before_local.velocity()[1],
        before_local.velocity()[2] * 2.0,
        before_local.velocity()[3],
    ];
    assert_rect(before_paint, Rect::new(50.0, 45.0, 50.0, 18.0));

    // Same-surface reparent rebases pose and velocity into parent_b's coordinates.
    tree.append_child(parent_b, node).unwrap();
    assert_rect(tree.paint_bounds(node).unwrap(), before_paint);
    let rebased = tree.flip_state(node).unwrap();
    for (actual, expected) in rebased.velocity().into_iter().zip(before_surface_vel) {
        assert!((actual - expected).abs() < 0.01, "{actual} vs {expected}");
    }

    tree.layout(pass().for_root(surface_a, RootSizing::Surface));
    assert_rect(tree.paint_bounds(node).unwrap(), before_paint);
    let dt = 1.0 / 4096.0;
    assert!(tree.tick_animations(dt));
    let advanced = tree.paint_bounds(node).unwrap();
    for ((before, after), velocity) in rect_values(before_paint)
        .into_iter()
        .zip(rect_values(advanced))
        .zip(before_surface_vel)
    {
        let sampled_velocity = (after - before) / dt;
        assert!(
            (sampled_velocity - velocity).abs() < 8.0,
            "{sampled_velocity} vs {velocity}"
        );
    }

    // Cross-surface reparent retires the active FLIP cleanly.
    tree.append_child(surface_b, node).unwrap();
    assert_eq!(tree.flip_state(node), None);
    assert_eq!(
        tree.surface_wake_demand(surface_a, 0).demand(),
        WakeDemand::Parked
    );
    assert_eq!(
        tree.surface_wake_demand(surface_b, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn batch_remove_children_handles_many_shared_elements_deterministically() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let container = box_at(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 300.0));
    let count = 300_usize;
    let mut expected = Vec::with_capacity(count);
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let rect = Rect::new(
            (index % 20) as f32 * 15.0 + 4.0,
            (index / 20) as f32 * 14.0 + 4.0,
            12.0,
            10.0,
        );
        let child = box_at(&mut tree, container, rect);
        tree.set_shared_element_transition(
            child,
            SharedElementKey::new(index as u64),
            LINEAR,
            FlipMode::Redraw,
        );
        expected.push(rect);
        nodes.push(child);
    }
    tree.layout(pass());
    for (index, &child) in nodes.iter().take(64).enumerate() {
        let moved = expected[index].translated([8.0, 6.0]);
        place(&mut tree, child, moved);
    }
    tree.layout(pass());
    assert!(tree.tick_animations(0.25));
    for (index, &child) in nodes.iter().take(64).enumerate() {
        expected[index] = tree.paint_bounds(child).unwrap();
    }

    assert_eq!(tree.remove_children(container).unwrap(), count);
    assert!(!tree.has_active_animations());
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    let arrivals: Vec<_> = (0..count)
        .map(|index| {
            let target = box_at(&mut tree, container, Rect::new(260.0, 220.0, 40.0, 20.0));
            tree.set_shared_element_transition(
                target,
                SharedElementKey::new(index as u64),
                LINEAR,
                FlipMode::Redraw,
            );
            target
        })
        .collect();
    tree.layout(pass());

    let mut matched = 0;
    for (index, arrival) in arrivals.into_iter().enumerate() {
        if tree.flip_state(arrival).is_some() {
            matched += 1;
            assert_rect(tree.paint_bounds(arrival).unwrap(), expected[index]);
        }
    }
    assert_eq!(matched, 256);
}

#[test]
fn continuously_visible_sibling_cannot_take_a_deeper_arrivals_snapshot() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let rect = |x| Rect::new(x, 10.0, 20.0, 10.0);
    let a = box_at(&mut tree, root, rect(10.0));
    let b = box_at(&mut tree, root, rect(100.0));
    let parent = box_at(&mut tree, root, Rect::new(200.0, 0.0, 100.0, 100.0));
    let c = box_at(&mut tree, parent, rect(20.0));
    set_display(&mut tree, c, Display::None);
    for id in [a, b, c] {
        tree.set_shared_element_transition(id, TAB_PILL, LINEAR, FlipMode::Redraw);
    }
    tree.layout(pass());
    set_display(&mut tree, a, Display::None);
    place(&mut tree, b, rect(150.0));
    set_display(&mut tree, c, Display::Flex);
    tree.layout(pass());
    assert_rect(tree.paint_bounds(c).unwrap(), rect(10.0));
    assert_rect(tree.paint_bounds(b).unwrap(), rect(100.0));
}

#[test]
fn poplayout_mid_flight_exit_freezes_live_flip_bounds_retires_track_and_paints_behind_siblings() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty, SpringSpec};
    use fret_core::paint::{PaintCache, extract_draw_list};
    use fret_core::text::TextLayoutCache;
    use fret_render::{Color, DrawCmd, DrawList};

    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let col_style = NodeStyle::default().with(|s| {
        s.display = Display::Flex;
        s.flex_direction = fret_core::layout::FlexDirection::Column;
        s.width = Length::Px(200.0);
        s.gap = Length::Px(10.0);
    });
    let list = tree.spawn_child(root, NodeKind::Box, col_style).unwrap();
    let colors = [
        Color::from_srgb8(220, 40, 40, 255),
        Color::from_srgb8(40, 180, 60, 255),
        Color::from_srgb8(40, 100, 220, 255),
    ];
    let flip_spec = SpringSpec::from_visual_duration_bounce(0.20, 0.0).to_transition(0.20);
    let fade_out = std::sync::Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.25;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));
    let mut items = Vec::new();
    let mut cards = Vec::new();
    for color in colors {
        let wrapper = tree
            .spawn_child(
                list,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(40.0);
                }),
            )
            .unwrap();
        let card = tree
            .spawn_child(
                wrapper,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(40.0);
                    s.background = color;
                }),
            )
            .unwrap();
        tree.set_layout_transition(wrapper, Some(flip_spec));
        tree.set_exit_animation(card, Some(fade_out.clone()));
        items.push(wrapper);
        cards.push(card);
    }
    tree.layout(pass());
    assert_rect(
        tree.bounds(items[0]).unwrap(),
        Rect::new(0.0, 0.0, 200.0, 40.0),
    );
    assert_rect(
        tree.bounds(items[1]).unwrap(),
        Rect::new(0.0, 50.0, 200.0, 40.0),
    );
    assert_rect(
        tree.bounds(items[2]).unwrap(),
        Rect::new(0.0, 100.0, 200.0, 40.0),
    );

    // Pop item 0 -> item 1 and item 2 start FLIP on Frame 0!
    assert!(tree.begin_pop_layout_branch_exit(items[0], &[cards[0]], false));
    tree.layout(pass());
    assert!(tree.is_exiting_snapshot(items[0]));
    assert!(tree.flip_state(items[1]).is_some());
    assert!(tree.flip_state(items[2]).is_some());

    // Advance 32ms so item 1 is mid-flight between y=50 and y=0.
    assert!(tree.tick_animations(0.032));
    let live_item1 = tree.paint_bounds(items[1]).unwrap();
    assert!(
        live_item1.y > 5.0 && live_item1.y < 45.0,
        "item 1 must be mid-flight, got {:?}",
        live_item1
    );

    // Pop item 1 mid-flight -> must freeze at live_item1 (0px teleport!) and retire its FLIP!
    assert!(tree.begin_pop_layout_branch_exit(items[1], &[cards[1]], false));
    assert!(
        tree.flip_state(items[1]).is_none(),
        "exiting item FLIP must be retired"
    );
    let frozen_paint = tree.paint_bounds(items[1]).unwrap();
    let frozen_visual = tree.visual_bounds(items[1]).unwrap();
    assert!(
        (frozen_paint.y - live_item1.y).abs() < 0.05
            && (frozen_visual.y - live_item1.y).abs() < 0.05,
        "mid-flight exit must freeze at live FLIP y={} instead of resting box (paint={}, visual={})",
        live_item1.y,
        frozen_paint.y,
        frozen_visual.y
    );

    // Reorder children tail-last like fret-data reload does, then layout & verify paint order!
    tree.reorder_children(list, &[items[2], items[0], items[1]])
        .unwrap();
    tree.layout(pass());
    let mut text_cache = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut draw_list,
    );
    let fills: Vec<Color> = draw_list
        .commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            DrawCmd::SdfQuad { fill, .. } => Some(fill),
            _ => None,
        })
        .collect();
    let pos_c = fills.iter().position(|&c| c == colors[2]).unwrap();
    let pos_b = fills.iter().position(|&c| c == colors[1]).unwrap();
    assert!(
        pos_b < pos_c,
        "exiting item 1 must paint behind surviving item 2 (fills={fills:?})"
    );

    // Warm one frame, then prove 0 B steady-state allocations during active FLIP + exit ticks!
    let _ = tree.tick_animations(0.016);
    tree.layout(pass());
    let stats = measure(|| {
        for _ in 0..4 {
            let _ = tree.tick_animations(0.016);
            tree.layout(pass());
        }
    });
    assert_eq!(
        stats.count_total, 0,
        "active popLayout + FLIP ticks allocated: {stats:?}"
    );

    // Settle completely -> WakeDemand::Parked!
    for _ in 0..60 {
        let _ = tree.tick_animations(0.016);
    }
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn bottom_anchored_parent_shrink_suppresses_false_flip_and_flips_on_bottom_dismiss() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty, SpringSpec};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.display = Display::Flex;
            s.flex_direction = fret_core::layout::FlexDirection::Column;
            s.justify_content = fret_core::layout::JustifyContent::END;
            s.width = Length::Px(320.0);
            s.height = Length::Px(400.0);
        }),
    );
    let queue = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::Flex;
                s.flex_direction = fret_core::layout::FlexDirection::Column;
                s.width = Length::Px(300.0);
                s.gap = Length::Px(10.0);
            }),
        )
        .unwrap();
    let flip_spec = SpringSpec::from_visual_duration_bounce(0.22, 0.0).to_transition(0.22);
    let fade_out = std::sync::Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));
    let mut items = Vec::new();
    let mut cards = Vec::new();
    for _ in 0..3 {
        let w = tree
            .spawn_child(
                queue,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(300.0);
                    s.height = Length::Px(50.0);
                }),
            )
            .unwrap();
        let c = tree
            .spawn_child(
                w,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(300.0);
                    s.height = Length::Px(50.0);
                }),
            )
            .unwrap();
        tree.set_layout_transition(w, Some(flip_spec));
        tree.set_exit_animation(c, Some(fade_out.clone()));
        items.push(w);
        cards.push(c);
    }
    let vp = || LayoutPass::new(ViewportMetrics::new([320.0, 400.0]));
    tree.layout(vp());
    let t1_surface_before = tree.bounds(items[1]).unwrap();
    let t2_surface_before = tree.bounds(items[2]).unwrap();
    assert!((t1_surface_before.y - 290.0).abs() < 0.01);
    assert!((t2_surface_before.y - 350.0).abs() < 0.01);

    // Dismiss TOP item 0 -> parent shrinks downward by +60px, so T1 and T2 stay at the
    // exact same screen coordinates -> ZERO false reverse FLIP!
    assert!(tree.begin_pop_layout_branch_exit(items[0], &[cards[0]], false));
    tree.layout(vp());
    assert_eq!(tree.bounds(items[1]).unwrap(), t1_surface_before);
    assert_eq!(tree.bounds(items[2]).unwrap(), t2_surface_before);
    assert!(
        tree.flip_state(items[1]).is_none(),
        "top dismiss in bottom-anchored column must not trigger false reverse FLIP on T1"
    );
    assert!(
        tree.flip_state(items[2]).is_none(),
        "top dismiss in bottom-anchored column must not trigger false reverse FLIP on T2"
    );

    // Dismiss BOTTOM item 2 -> parent shrinks downward by +60px, T1's screen y moves DOWN
    // from 290 -> 350 -> T1 MUST start a downward FLIP from 290 to 350 on Frame 0!
    assert!(tree.begin_pop_layout_branch_exit(items[2], &[cards[2]], false));
    tree.layout(vp());
    assert!((tree.bounds(items[1]).unwrap().y - 350.0).abs() < 0.01);
    assert!(
        tree.flip_state(items[1]).is_some(),
        "bottom dismiss in bottom-anchored column must FLIP surviving T1 downward on Frame 0"
    );
    let painted_t1 = tree.paint_bounds(items[1]).unwrap();
    assert!(
        (painted_t1.y - 290.0).abs() < 0.05,
        "T1 FLIP must start at its pre-dismiss screen y=290, got {}",
        painted_t1.y
    );
}

#[test]
fn monotone_timed_flip_retarget_never_overshoots_target() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let node = box_at(&mut tree, root, Rect::new(0.0, 20.0, 40.0, 40.0));
    let ease_out = TransitionSpec::new(0.25, Curve::CubicBezier(0.0, 0.0, 0.58, 1.0));
    tree.set_layout_transition(node, Some(ease_out));
    tree.layout(pass());

    // Start fast move 0 -> 200, tick 40ms (high positive velocity), then retarget same direction
    // to a nearby target just ahead (current + 8px).
    place(&mut tree, node, Rect::new(200.0, 20.0, 40.0, 40.0));
    tree.layout(pass());
    assert!(tree.tick_animations(0.04));
    let mid_x = tree.paint_bounds(node).unwrap().x;
    let close_target = mid_x + 8.0;
    place(&mut tree, node, Rect::new(close_target, 20.0, 40.0, 40.0));
    tree.layout(pass());

    for _ in 0..80 {
        let _ = tree.tick_animations(0.004);
        let x = tree.paint_bounds(node).unwrap().x;
        assert!(
            x <= close_target + 0.05,
            "monotone ease_out retarget overshot target {close_target}: x={x}"
        );
    }
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn flip_pre_pass_stays_zero_alloc_with_140_flip_nodes_and_active_reveal() {
    use fret_core::{
        UiValue,
        behaviors::{Layer, LayerKind, OpenPresentation, Placement},
        layout::Overflow,
    };

    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    // Place the 0-child reveal leaf as a positioned overlay on the SAME surface so
    // Taffy runs its zero-alloc leaf solver while Fret executes `publish_layout` and
    // `flip_pre_pass` against all 140 registered `@flip` specs on `root`.
    let reveal = box_at(&mut tree, root, Rect::new(0.0, 0.0, 300.0, 100.0));
    let mut layer = Layer::new(reveal, LayerKind::Popover);
    layer.anchor = Some(root);
    layer.placement = Some(Placement::default());
    tree.open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();

    let mut flip_nodes = Vec::with_capacity(140);
    for i in 0..140 {
        let host = box_at(
            &mut tree,
            root,
            Rect::new(0.0, 120.0 + (i as f32) * 14.0, 320.0, 12.0),
        );
        tree.node_mut(host)
            .unwrap()
            .edit_style(|style| {
                style.overflow_x = Overflow::Clip;
                style.overflow_y = Overflow::Clip;
            })
            .unwrap();
        let item = box_at(&mut tree, host, Rect::new(0.0, 0.0, 300.0, 10.0));
        tree.set_layout_transition(item, Some(PILL_SPRING));
        flip_nodes.push(item);
    }
    let vp = || LayoutPass::new(ViewportMetrics::new([400.0, 2200.0]));
    tree.layout(vp());

    // 1) Warm two frames where all 140 @flip nodes + reveal change layout,
    // then prove 0 B allocations when reveal animates continuously on a surface with
    // 140 registered @flip nodes (verifying flip_pre_pass does not shrink below 140
    // or reallocate on steady-state frames)!
    for step in 0..2 {
        let factor = 0.25 + f64::from(step) * 0.1;
        assert!(
            tree.node_mut(reveal)
                .unwrap()
                .apply_property("reveal-height", &UiValue::F64(factor))
        );
        for &item in &flip_nodes {
            place(
                &mut tree,
                item,
                Rect::new((step as f32) * 2.0, 0.0, 300.0, 10.0),
            );
        }
        tree.layout(vp());
        let _ = tree.tick_animations(0.016);
    }

    let stationary_stats = measure(|| {
        for step in 0..10 {
            let factor = 0.4 + f64::from(step) * 0.05;
            assert!(
                tree.node_mut(reveal)
                    .unwrap()
                    .apply_property("reveal-height", &UiValue::F64(factor))
            );
            tree.layout(vp());
            let _ = tree.tick_animations(0.016);
        }
    });
    assert_eq!(
        stationary_stats.count_total, 0,
        "continuous reveal with 140 stationary @flip nodes must allocate 0 B: {stationary_stats:?}"
    );

    // 2) Trigger all 140 @flip nodes simultaneously on a single pass and verify the
    // warmed flip_pre_pass capacity handles >= 140 tracks cleanly without shrinking away.
    for &item in &flip_nodes {
        place(&mut tree, item, Rect::new(8.0, 0.0, 300.0, 10.0));
    }
    tree.layout(vp());
    let _ = tree.tick_animations(0.016);
    let active_after_bulk = measure(|| {
        for _ in 0..6 {
            let _ = tree.tick_animations(0.016);
        }
    });
    assert_eq!(
        active_after_bulk.count_total, 0,
        "ticking 140 active @flip tracks must allocate 0 B: {active_after_bulk:?}"
    );
}

#[test]
fn pop_layout_anchor_compensates_after_scroll_anchor_restore_and_respects_surface_scope() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty};
    use std::sync::Arc;

    let fade = Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.25;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));

    let mut tree = UiTree::new();
    // Surface A: scrollable list with non-zero scroll offset + scroll anchoring.
    let surface_a = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(100.0);
            s.overflow_y = Overflow::Scroll;
            s.display = Display::Flex;
            s.flex_direction = fret_core::layout::FlexDirection::Column;
        }),
    );
    let mut rows = Vec::new();
    for _ in 0..6 {
        let row = tree
            .spawn_child(
                surface_a,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(50.0);
                    s.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        tree.set_exit_animation(row, Some(fade.clone()));
        rows.push(row);
    }
    // Surface B: independent surface in the same UiTree.
    let surface_b = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(100.0);
            s.height = Length::Px(100.0);
        }),
    );
    let vp_a = || {
        LayoutPass::new(ViewportMetrics::new([200.0, 100.0]))
            .for_surface(UiSurface::Offscreen {
                width: 200.0,
                height: 100.0,
                scale_factor: 1.0,
            })
            .for_root(surface_a, RootSizing::Surface)
    };
    let vp_b = || {
        LayoutPass::new(ViewportMetrics::new([100.0, 100.0]))
            .for_surface(UiSurface::Offscreen {
                width: 100.0,
                height: 100.0,
                scale_factor: 1.0,
            })
            .for_root(surface_b, RootSizing::Surface)
    };
    tree.layout(vp_a());
    tree.layout(vp_b());

    // Scroll Surface A down by 100px so rows[2] (y=100..150) is at screen y=0..50
    // and rows[3] (y=150..200) is at screen y=50..100.
    let _ = tree.set_scroll_offset(surface_a, [0.0, 100.0]);
    let pre_exit_screen_y = tree.paint_bounds(rows[3]).unwrap().y;
    assert!(
        (pre_exit_screen_y - 50.0).abs() < 0.1,
        "got {pre_exit_screen_y}"
    );

    // Detach visible rows[3] into popLayout exit AND remove above-viewport rows[0]
    // so restore_scroll_anchors will adjust scroll offset from 100 -> 50 AFTER publish_layout!
    assert!(tree.begin_pop_layout_branch_exit(rows[3], &[rows[3]], false));
    assert!(tree.remove_subtree(rows[0]));

    // Lay out Surface B FIRST — it MUST NOT consume Surface A's PopLayoutAnchor!
    tree.layout(vp_b());

    // Now lay out Surface A — restore_scroll_anchors shifts scroll 100 -> 50,
    // and Surface A's final compensation must pin rows[3] at its exact pre-exit screen y=50!
    tree.layout(vp_a());
    let post_scroll = tree.scroll_offset(surface_a);
    assert!(
        (post_scroll[1] - 50.0).abs() < 0.5,
        "expected scroll anchor restore to shift scroll from 100 -> 50, got {post_scroll:?}"
    );
    let post_exit_screen_y = tree.paint_bounds(rows[3]).unwrap().y;
    assert!(
        (post_exit_screen_y - pre_exit_screen_y).abs() < 0.2,
        "exiting popLayout snapshot jumped across scroll-anchor restore / dual-surface layout: pre={pre_exit_screen_y}, post={post_exit_screen_y}"
    );
}

#[test]
fn exit_snapshot_freezes_active_ancestor_scale_and_descendant_flips_and_thaws_cleanly() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty};
    use std::sync::Arc;

    let fade = Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.3;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));

    // 1) Active ancestor FLIP (translate): parent moves 0 -> 100, currently at x=40;
    // child at local x=10 (live screen x=50) exits -> stays pinned at x=50 throughout!
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let parent = box_at(&mut tree, root, Rect::new(0.0, 0.0, 120.0, 60.0));
    let child = box_at(&mut tree, parent, Rect::new(10.0, 10.0, 40.0, 30.0));
    let inner = box_at(&mut tree, child, Rect::new(0.0, 0.0, 20.0, 15.0));
    tree.set_layout_transition(parent, Some(LINEAR));
    tree.set_layout_transition(inner, Some(LINEAR));
    tree.set_exit_animation(child, Some(fade.clone()));
    tree.layout(pass());

    // Start parent FLIP 0 -> 100 AND inner descendant FLIP 0 -> 20 simultaneously.
    place(&mut tree, parent, Rect::new(100.0, 0.0, 120.0, 60.0));
    place(&mut tree, inner, Rect::new(20.0, 0.0, 20.0, 15.0));
    tree.layout(pass());
    assert!(tree.tick_animations(0.4));
    let live_child = tree.paint_bounds(child).unwrap();
    let live_inner = tree.paint_bounds(inner).unwrap();
    assert!((live_child.x - 50.0).abs() < 0.2, "got {live_child:?}");
    assert!((live_inner.x - 58.0).abs() < 0.2, "got {live_inner:?}");

    // Exit child mid-flight -> Frame 0 must hold BOTH child (50) AND inner (58) with 0px jump!
    assert!(tree.start_exit(child));
    assert!(
        tree.flip_state(inner).is_none(),
        "inner FLIP retired on exit"
    );
    let exit_child_0 = tree.paint_bounds(child).unwrap();
    let exit_inner_0 = tree.paint_bounds(inner).unwrap();
    assert!(
        (exit_child_0.x - live_child.x).abs() < 0.1,
        "child jumped: {live_child:?} -> {exit_child_0:?}"
    );
    assert!(
        (exit_inner_0.x - live_inner.x).abs() < 0.1,
        "inner jumped: {live_inner:?} -> {exit_inner_0:?}"
    );

    // Advance parent FLIP to x=80 and then all the way to settled x=100 -> child & inner stay pinned!
    assert!(tree.tick_animations(0.2));
    let exit_child_mid = tree.paint_bounds(child).unwrap();
    let exit_inner_mid = tree.paint_bounds(inner).unwrap();
    assert!((exit_child_mid.x - live_child.x).abs() < 0.1);
    assert!((exit_inner_mid.x - live_inner.x).abs() < 0.1);

    // Mid-exit thaw clears frozen flips & ancestor compensation cleanly.
    tree.cancel_exit(child);
    tree.layout(pass());
    assert!(!tree.is_exiting_snapshot(child));
    for _ in 0..40 {
        let _ = tree.tick_animations(0.05);
    }
    assert!((tree.paint_bounds(child).unwrap().x - 110.0).abs() < 0.1);
    assert!((tree.paint_bounds(inner).unwrap().x - 130.0).abs() < 0.1);

    // 2) FlipMode::Scale on exiting root preserves scaled child bounds on Frame 0!
    let mut scale_tree = UiTree::new();
    let sroot = surface(&mut scale_tree);
    let card = box_at(&mut scale_tree, sroot, Rect::new(0.0, 0.0, 100.0, 50.0));
    let badge = box_at(&mut scale_tree, card, Rect::new(10.0, 10.0, 40.0, 20.0));
    scale_tree.set_layout_transition_with_mode(card, Some(LINEAR), FlipMode::Scale);
    scale_tree.set_exit_animation(card, Some(fade));
    scale_tree.layout(pass());

    place(&mut scale_tree, card, Rect::new(0.0, 0.0, 200.0, 100.0));
    scale_tree.layout(pass());
    assert!(scale_tree.tick_animations(0.5)); // live scale = 0.75 (width 150 / 200)
    let live_card = scale_tree.paint_bounds(card).unwrap();
    let live_badge = scale_tree.paint_bounds(badge).unwrap();
    assert!((live_card.width - 150.0).abs() < 0.2, "got {live_card:?}");
    assert!((live_badge.width - 30.0).abs() < 0.2, "got {live_badge:?}");

    assert!(scale_tree.start_exit(card));
    let exit_card = scale_tree.paint_bounds(card).unwrap();
    let exit_badge = scale_tree.paint_bounds(badge).unwrap();
    assert!((exit_card.width - live_card.width).abs() < 0.1);
    assert!((exit_badge.width - live_badge.width).abs() < 0.1);
}

#[test]
fn stationary_flip_ancestor_does_not_suppress_moving_intermediate_container_flip() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty, SpringSpec};
    use std::sync::Arc;

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.display = Display::Flex;
            s.flex_direction = fret_core::layout::FlexDirection::Column;
            s.justify_content = fret_core::layout::JustifyContent::END;
            s.width = Length::Px(320.0);
            s.height = Length::Px(400.0);
        }),
    );
    // Stationary outer ancestor WITH @flip spec!
    let outer_flip_card = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::Flex;
                s.flex_direction = fret_core::layout::FlexDirection::Column;
                s.justify_content = fret_core::layout::JustifyContent::END;
                s.width = Length::Px(300.0);
                s.height = Length::Px(300.0);
            }),
        )
        .unwrap();
    let flip_spec = SpringSpec::from_visual_duration_bounce(0.22, 0.0).to_transition(0.22);
    tree.set_layout_transition(outer_flip_card, Some(flip_spec));

    // Non-FLIP intermediate bottom-aligned queue inside the stationary @flip ancestor.
    let queue = tree
        .spawn_child(
            outer_flip_card,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::Flex;
                s.flex_direction = fret_core::layout::FlexDirection::Column;
                s.width = Length::Px(300.0);
                s.gap = Length::Px(10.0);
            }),
        )
        .unwrap();
    let fade = Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));
    let mut items = Vec::new();
    for _ in 0..2 {
        let item = tree
            .spawn_child(
                queue,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(300.0);
                    s.height = Length::Px(50.0);
                }),
            )
            .unwrap();
        tree.set_layout_transition(item, Some(flip_spec));
        tree.set_exit_animation(item, Some(fade.clone()));
        items.push(item);
    }
    let vp = || LayoutPass::new(ViewportMetrics::new([320.0, 400.0]));
    tree.layout(vp());
    let top_before = tree.bounds(items[0]).unwrap();
    assert!(tree.flip_state(outer_flip_card).is_none());

    // Pop bottom item[1]: queue shrinks & shifts down +60px while outer_flip_card stays stationary.
    // Surviving item[0] MUST start a downward FLIP from top_before.y on Frame 0!
    assert!(tree.begin_pop_layout_branch_exit(items[1], &[items[1]], false));
    tree.layout(vp());
    assert!(tree.flip_state(outer_flip_card).is_none());
    assert!(
        tree.flip_state(items[0]).is_some(),
        "stationary @flip ancestor must NOT suppress intermediate container FLIP on surviving child"
    );
    let painted_0 = tree.paint_bounds(items[0]).unwrap();
    assert!((painted_0.y - top_before.y).abs() < 0.1);
}

#[test]
fn layer_entrance_slide_is_paint_only_continuous_on_reversal_and_ignores_ordinary_or_loop_tracks() {
    use fret_core::{
        ChangeSource, SeatId,
        behaviors::{
            Animation, AnimationFill, AnimationIterations, KeyframeTrack, Layer, LayerKind,
            MotionProperty, OpenPresentation, Placement, PlacementAlign, PlacementSide,
        },
    };
    use std::sync::Arc;

    let enter_anim = Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.fill = AnimationFill::Both;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 0.0.into()), (1.0, 1.0.into())],
            )
            .unwrap(),
        ];
    });
    let exit_anim = Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.fill = AnimationFill::Both;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));

    // 1) Paint-only check across all 4 PlacementSides: Paint shifts by 4px while Border & Hit stay unshifted!
    let expected_deltas = [
        (PlacementSide::Above, [0.0_f32, 4.0]),
        (PlacementSide::Below, [0.0, -4.0]),
        (PlacementSide::Left, [4.0, 0.0]),
        (PlacementSide::Right, [-4.0, 0.0]),
    ];
    for (side, [dx, dy]) in expected_deltas {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let anchor = box_at(&mut tree, root, Rect::new(160.0, 120.0, 60.0, 40.0));
        let panel = box_at(&mut tree, root, Rect::new(0.0, 0.0, 80.0, 40.0));
        let mut layer = Layer::new(panel, LayerKind::Popover);
        layer.anchor = Some(anchor);
        layer.placement = Some(Placement::default().with(|placement| {
            placement.side = side;
            placement.align = PlacementAlign::Center;
        }));
        layer.entrance_slide_px = 4.0;
        tree.defer_animation_track(
            panel,
            Some("enter"),
            enter_anim.clone(),
            ChangeSource::Programmatic,
            SeatId::PRIMARY,
        );
        tree.set_exit_animation(panel, Some(exit_anim.clone()));
        assert!(
            tree.open_presentation(OpenPresentation::surface(root, layer))
                .is_ok()
        );
        tree.layout(pass());
        tree.start_deferred_animation(panel);

        let visual = tree.visual_bounds(panel).unwrap();
        let paint = tree.paint_bounds(panel).unwrap();
        assert!(
            ((paint.x - visual.x) - dx).abs() < 0.05 && ((paint.y - visual.y) - dy).abs() < 0.05,
            "side={side:?}: expected paint-vs-visual delta=({dx},{dy}), got ({},{})",
            paint.x - visual.x,
            paint.y - visual.y
        );
        // Probe 1px inside the unshifted visual edge opposite the slide direction:
        // hit test MUST hit the unshifted resting visual box (no slide leak into hit-testing!).
        let probe = [
            if dx < 0.0 {
                visual.x + visual.width - 1.0
            } else {
                visual.x + 1.0
            },
            if dy < 0.0 {
                visual.y + visual.height - 1.0
            } else {
                visual.y + 1.0
            },
        ];
        assert_eq!(tree.hit_test(root, probe), Some(panel));
    }

    // 2) Continuous offset on close mid-entrance AND reopen mid-exit (0-dt continuity) +
    // Ordinary, Restart, and Infinite animations must NEVER drive entrance slide!
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = box_at(&mut tree, root, Rect::new(160.0, 60.0, 60.0, 30.0));
    let panel = box_at(&mut tree, root, Rect::new(0.0, 0.0, 80.0, 40.0));
    let mut layer = Layer::new(panel, LayerKind::Popover);
    layer.anchor = Some(anchor);
    layer.placement = Some(Placement::default().with(|placement| {
        placement.side = PlacementSide::Below;
        placement.align = PlacementAlign::Center;
    }));
    layer.entrance_slide_px = 4.0;
    tree.defer_animation_track(
        panel,
        Some("enter"),
        enter_anim.clone(),
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
    );
    tree.set_exit_animation(panel, Some(exit_anim));
    let opening = tree
        .open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();
    tree.layout(pass());
    tree.start_deferred_animation(panel);

    let rest_y = tree.visual_bounds(panel).unwrap().y;
    assert!(tree.tick_animations(0.1)); // 50% into entrance -> offset = -2.0px
    let before_close_y = tree.paint_bounds(panel).unwrap().y;
    assert!(((before_close_y - rest_y) - (-2.0)).abs() < 0.1);

    // Rapid close mid-entrance -> zero-dt continuity!
    assert!(tree.retire_presentation(opening));
    let after_close_y = tree.paint_bounds(panel).unwrap().y;
    assert!(
        (after_close_y - before_close_y).abs() < 0.05,
        "close mid-entrance jumped slide offset: before={before_close_y}, after={after_close_y}"
    );

    // Advance 50% into exit, then rapid reopen (cancel_exit -> reverse_exit) -> zero-dt continuity!
    assert!(tree.tick_animations(0.1));
    let before_reopen_y = tree.paint_bounds(panel).unwrap().y;
    tree.cancel_exit(panel);
    tree.layout(pass());
    let after_reopen_y = tree.paint_bounds(panel).unwrap().y;
    assert!(
        (after_reopen_y - before_reopen_y).abs() < 0.05,
        "reopen mid-exit jumped slide offset: before={before_reopen_y}, after={after_reopen_y}"
    );
    // Re-settle entrance cleanly to rest_y.
    tree.start_deferred_animation(panel);
    let after_start_reopen_y = tree.paint_bounds(panel).unwrap().y;
    assert!(
        (after_start_reopen_y - before_reopen_y).abs() < 0.05,
        "start_deferred_animation after reopen jumped slide offset: before={before_reopen_y}, after={after_start_reopen_y}"
    );
    for _ in 0..30 {
        let _ = tree.tick_animations(0.02);
    }
    assert!((tree.paint_bounds(panel).unwrap().y - rest_y).abs() < 1e-4);

    // Post-entrance Restart & Infinite emphasis animations must NOT move paint_bounds!
    let loop_anim = Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.iterations = AnimationIterations::Infinite;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 0.5.into()), (1.0, 1.0.into())],
            )
            .unwrap(),
        ];
    });
    tree.restart_animation_track(
        panel,
        Some("pulse"),
        enter_anim,
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
        false,
    );
    tree.set_animation_track_for_seat(
        panel,
        Some("loop"),
        Some(loop_anim),
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
    );
    for _ in 0..5 {
        let _ = tree.tick_animations(0.03);
        let y = tree.paint_bounds(panel).unwrap().y;
        assert!(
            (y - rest_y).abs() < 1e-4,
            "Restart/Infinite animation must not drive layer entrance slide: rest={rest_y}, y={y}"
        );
    }
}

#[test]
fn park_layer_cancels_started_timeline_preserving_origin_and_replays_cleanly() {
    use fret_core::{
        ChangeSource, SeatId,
        behaviors::{Animation, KeyframeTrack, Layer, LayerKind, MotionProperty, OpenPresentation},
    };

    const START: ActionId = ActionId(91);
    const CANCEL: ActionId = ActionId(92);
    const END: ActionId = ActionId(93);

    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = box_at(&mut tree, root, Rect::new(0.0, 0.0, 80.0, 40.0));
    tree.set_event_actions(
        panel,
        &[
            (EventKind::AnimationStart, START),
            (EventKind::AnimationCancel, CANCEL),
            (EventKind::AnimationEnd, END),
        ],
    );

    let seat = SeatId(7);
    let anim = Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 0.0.into()), (1.0, 1.0.into())],
            )
            .unwrap(),
        ];
    });

    let trigger_info = |tree: &mut UiTree| -> Vec<(ActionId, ChangeSource, SeatId)> {
        tree.drain_actions()
            .filter_map(|action| match action {
                UiAction::Trigger {
                    action,
                    source_kind,
                    seat,
                    ..
                } => Some((action, source_kind, seat)),
                _ => None,
            })
            .collect()
    };

    // Start a finite animation before first park -> emits AnimationStart with Mouse/seat(7).
    tree.set_animation_track_for_seat(panel, Some("enter"), Some(anim), ChangeSource::Mouse, seat);
    assert_eq!(
        trigger_info(&mut tree),
        vec![(START, ChangeSource::Mouse, seat)]
    );

    // First park cancels the already-started timeline via Timeline::cancel and preserves origin!
    assert!(tree.park_layer(panel).is_ok());
    assert_eq!(
        trigger_info(&mut tree),
        vec![(CANCEL, ChangeSource::Mouse, seat)]
    );

    // First open + settled placement starts cleanly once with the preserved Mouse/seat(7) origin!
    assert!(
        tree.open_presentation(OpenPresentation::surface(
            root,
            Layer::new(panel, LayerKind::Popover),
        ))
        .is_ok()
    );
    tree.layout(pass());
    tree.start_deferred_animation(panel);
    assert_eq!(
        trigger_info(&mut tree),
        vec![(START, ChangeSource::Mouse, seat)]
    );

    // Finish first open -> AnimationEnd.
    let _ = tree.tick_animations(0.25);
    assert_eq!(
        trigger_info(&mut tree),
        vec![(END, ChangeSource::Mouse, seat)]
    );

    // Close + repeat open -> replays cleanly once!
    assert!(tree.close_layer(panel));
    let _ = trigger_info(&mut tree);
    assert!(
        tree.open_presentation(OpenPresentation::surface(
            root,
            Layer::new(panel, LayerKind::Popover),
        ))
        .is_ok()
    );
    tree.layout(pass());
    tree.start_deferred_animation(panel);
    let repeat = trigger_info(&mut tree);
    assert_eq!(repeat.len(), 1);
    assert_eq!(repeat[0].0, START);
}
