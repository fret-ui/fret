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
const LINEAR: TransitionSpec = TransitionSpec {
    duration: 1.0,
    curve: Curve::Linear,
};
const PILL_SPRING: TransitionSpec = TransitionSpec {
    duration: 0.16,
    curve: Curve::Spring {
        response: 0.105,
        damping: 1.0,
    },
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
    assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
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
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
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
        departing_local.velocity[0] * 2.0,
        departing_local.velocity[1] * 3.0,
        departing_local.velocity[2] * 2.0,
        departing_local.velocity[3] * 3.0,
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
    let spring = TransitionSpec {
        curve: Curve::Spring {
            response: 0.85,
            damping: 0.85,
        },
        ..LINEAR
    };
    tree.set_shared_element_transition(target, TAB_PILL, spring, FlipMode::Redraw);
    tree.layout(pass());
    assert_rect(tree.paint_bounds(target).unwrap(), departing_paint);
    let resumed = tree.flip_state(target).unwrap();
    for (actual, expected) in resumed.velocity.into_iter().zip([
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
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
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
    assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);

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
        assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);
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
        before_local.velocity[0] * 2.0,
        before_local.velocity[1],
        before_local.velocity[2] * 2.0,
        before_local.velocity[3],
    ];
    assert_rect(before_paint, Rect::new(50.0, 45.0, 50.0, 18.0));

    // Same-surface reparent rebases pose and velocity into parent_b's coordinates.
    tree.append_child(parent_b, node).unwrap();
    assert_rect(tree.paint_bounds(node).unwrap(), before_paint);
    let rebased = tree.flip_state(node).unwrap();
    for (actual, expected) in rebased.velocity.into_iter().zip(before_surface_vel) {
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
        tree.surface_wake_demand(surface_a, 0).demand,
        WakeDemand::Parked
    );
    assert_eq!(
        tree.surface_wake_demand(surface_b, 0).demand,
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
    assert_eq!(tree.surface_wake_demand(root, 0).demand, WakeDemand::Parked);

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
