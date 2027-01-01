use allocation_counter::measure;
use fret_core::{
    InputEvent, NodeKind, NodeStyle, PointerButton, PointerId, UiTree, WakeDemand,
    input::{
        CaptureEdgeScrollOverride, CaptureRequest, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED,
        InputDeviceId, PointerCapture, edge_scroll_velocity,
    },
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
};

#[test]
fn velocity_ramps_at_each_edge_and_caps_overlapping_zones() {
    for (position, expected) in [
        (-1.0, -720.0),
        (12.0, -360.0),
        (24.0, 0.0),
        (88.0, 360.0),
        (101.0, 720.0),
    ] {
        assert_eq!(
            edge_scroll_velocity(position, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
            expected
        );
    }
    assert_eq!(
        edge_scroll_velocity(2.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
        -360.0
    );
    assert_eq!(
        edge_scroll_velocity(4.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
        0.0
    );
}

#[test]
fn velocity_is_zero_for_invalid_input() {
    for index in 0..4 {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
            inputs[index] = value;
            let [position, extent, zone, max_speed] = inputs;
            assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
        }
    }
    for index in 1..4 {
        for value in [0.0, -1.0] {
            let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
            inputs[index] = value;
            let [position, extent, zone, max_speed] = inputs;
            assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
        }
    }
}

#[test]
fn capture_edge_scroll_target_override_scrolls_hovered_column_with_zero_alloc_and_parks_when_idle()
{
    let mut tree = UiTree::new();
    let mut root_style = NodeStyle::default();
    root_style.width = Length::Px(320.0);
    root_style.height = Length::Px(200.0);
    root_style.flex_direction = FlexDirection::Row;
    let root = tree.spawn(NodeKind::Box, root_style);
    let make_column = |tree: &mut UiTree| {
        let mut scroll_style = NodeStyle::default();
        scroll_style.width = Length::Px(160.0);
        scroll_style.height = Length::Px(200.0);
        scroll_style.flex_direction = FlexDirection::Column;
        scroll_style.overflow_y = Overflow::Scroll;
        let scroll = tree.spawn_child(root, NodeKind::Box, scroll_style).unwrap();
        let mut item_style = NodeStyle::default();
        item_style.width = Length::Px(160.0);
        item_style.height = Length::Px(600.0);
        item_style.flex_shrink = 0.0;
        let item = tree.spawn_child(scroll, NodeKind::Box, item_style).unwrap();
        (scroll, item)
    };
    let (col_a, item_a) = make_column(&mut tree);
    let (col_b, item_b) = make_column(&mut tree);
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 200.0])));

    // Idle state has no edge scroll work and parks cleanly.
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
    assert!(!tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b)),
    ));

    // Press and claim controller pointer capture on Column A's item.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [40.0, 40.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert!(
        tree.capture_pointer(CaptureRequest::controller_pointer(PointerCapture {
            id: PointerId::Mouse,
            target: item_a,
            button: PointerButton::Primary,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );

    // Move into Column B's bottom edge band (x = 220, y = 190).
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [220.0, 190.0],
            delta: [180.0, 150.0],
        },
        Default::default(),
    );
    // Without target override, capture stays pinned to Column A (pointer x=220 is outside Col A).
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    // Override capture edge-scroll target to Column B with custom edge_zone + max_speed.
    assert!(
        tree.set_capture_edge_scroll_target(
            InputDeviceId::DEFAULT,
            PointerId::Mouse,
            Some(
                CaptureEdgeScrollOverride::target(item_b)
                    .with_edge_zone(32.0)
                    .with_max_speed(480.0),
            ),
        )
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::ContinuousFrame
    );

    // Warm up two ticks (populates both sides of `scroll_motion`'s double-buffered track map),
    // then assert steady-state active edge-scroll ticks allocate 0 bytes.
    assert!(tree.tick_animations(0.016));
    assert!(tree.tick_animations(0.016));
    let before_b = tree.scroll_offset(col_b)[1];
    assert!(before_b > 0.0, "Column B should scroll down");
    assert_eq!(
        tree.scroll_offset(col_a)[1],
        0.0,
        "Column A must remain stationary"
    );

    let alloc = measure(|| {
        for _ in 0..10 {
            assert!(tree.tick_animations(0.016));
        }
    });
    assert_eq!(
        alloc.count_total, 0,
        "active capture edge-scroll ticks must allocate 0 bytes"
    );
    assert!(tree.scroll_offset(col_b)[1] > before_b);

    // Moving outside Column B's edge zone immediately returns WakeDemand::Parked.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [220.0, 100.0],
            delta: [0.0, -90.0],
        },
        Default::default(),
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    // Explicitly disabling capture edge scroll keeps WakeDemand::Parked even inside the edge band.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [220.0, 195.0],
            delta: [0.0, 95.0],
        },
        Default::default(),
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::ContinuousFrame
    );
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::disabled()),
    ));
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    // Releasing pointer cleans up capture and stays Parked.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: [220.0, 195.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn capture_edge_scroll_override_retires_lease_on_hide_remove_recycle_and_reparent() {
    let mut tree = UiTree::new();
    let mut root_style = NodeStyle::default();
    root_style.width = Length::Px(320.0);
    root_style.height = Length::Px(200.0);
    root_style.flex_direction = FlexDirection::Row;
    let root = tree.spawn(NodeKind::Box, root_style.clone());
    let other_surface = tree.spawn(NodeKind::Box, root_style);

    let make_column = |tree: &mut UiTree| {
        let mut scroll_style = NodeStyle::default();
        scroll_style.width = Length::Px(160.0);
        scroll_style.height = Length::Px(200.0);
        scroll_style.flex_direction = FlexDirection::Column;
        scroll_style.overflow_y = Overflow::Scroll;
        let scroll = tree.spawn_child(root, NodeKind::Box, scroll_style).unwrap();
        let mut item_style = NodeStyle::default();
        item_style.width = Length::Px(160.0);
        item_style.height = Length::Px(300.0);
        item_style.flex_shrink = 0.0;
        let item1 = tree
            .spawn_child(scroll, NodeKind::Box, item_style.clone())
            .unwrap();
        let item2 = tree.spawn_child(scroll, NodeKind::Box, item_style).unwrap();
        (scroll, item1, item2)
    };
    let (_col_a, item_a, _) = make_column(&mut tree);
    let (col_b, item_b1, item_b2) = make_column(&mut tree);
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 200.0])));

    let _ = tree.dispatch(
        root,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [40.0, 40.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert!(
        tree.capture_pointer(CaptureRequest::controller_pointer(PointerCapture {
            id: PointerId::Mouse,
            target: item_a,
            button: PointerButton::Primary,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [220.0, 192.0],
            delta: [180.0, 152.0],
        },
        Default::default(),
    );

    // 1. Hide target: immediately retires scroll_write_lease and stops scrolling ancestor col_b.
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b1)),
    ));
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_write_lease(col_b, 1).is_some());
    tree.set_control_hidden(item_b1, true);
    assert!(
        tree.scroll_write_lease(col_b, 1).is_none(),
        "hiding override target must retire scroll_write_lease immediately"
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
    let before = tree.scroll_offset(col_b)[1];
    assert!(!tree.tick_animations(0.016));
    assert_eq!(tree.scroll_offset(col_b)[1], before);
    tree.set_control_hidden(item_b1, false);

    // 2. Occupant recycle (same NodeId, new epoch): immediately retires lease & rejects old override.
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b1)),
    ));
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_write_lease(col_b, 1).is_some());
    let _ = tree.retire_occupant(item_b1);
    assert!(
        tree.scroll_write_lease(col_b, 1).is_none(),
        "recycling override target occupant must retire scroll_write_lease"
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    // 3. Target removal: immediately retires scroll_write_lease while col_b survives.
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b2)),
    ));
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_write_lease(col_b, 1).is_some());
    assert!(tree.remove_subtree(item_b2));
    assert!(
        tree.scroll_write_lease(col_b, 1).is_none(),
        "removing override target must clear held scroll_write_lease on surviving col_b"
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );

    // 4. Reparenting override target to another surface retires lease immediately.
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b1)),
    ));
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_write_lease(col_b, 1).is_some());
    tree.append_child(other_surface, item_b1).unwrap();
    assert!(
        tree.scroll_write_lease(col_b, 1).is_none(),
        "reparenting override target to another surface must retire scroll_write_lease"
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked
    );
}

#[test]
fn implicit_press_edge_scroll_override_obeys_non_selection_edge_zone_bounds() {
    let mut tree = UiTree::new();
    let mut root_style = NodeStyle::default();
    root_style.width = Length::Px(320.0);
    root_style.height = Length::Px(200.0);
    root_style.flex_direction = FlexDirection::Row;
    let root = tree.spawn(NodeKind::Box, root_style);

    let mut scroll_style = NodeStyle::default();
    scroll_style.width = Length::Px(160.0);
    scroll_style.height = Length::Px(200.0);
    scroll_style.flex_direction = FlexDirection::Column;
    scroll_style.overflow_y = Overflow::Scroll;
    let col_a = tree
        .spawn_child(root, NodeKind::Box, scroll_style.clone())
        .unwrap();
    let col_b = tree.spawn_child(root, NodeKind::Box, scroll_style).unwrap();
    let mut item_style = NodeStyle::default();
    item_style.width = Length::Px(160.0);
    item_style.height = Length::Px(600.0);
    item_style.flex_shrink = 0.0;
    let _item_a = tree
        .spawn_child(col_a, NodeKind::Box, item_style.clone())
        .unwrap();
    let item_b = tree.spawn_child(col_b, NodeKind::Box, item_style).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 200.0])));

    // Implicit press capture (capture.press.is_some()) on non-text box — NOT text selection.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [40.0, 40.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::target(item_b)),
    ));

    // Move far away from col_b's viewport (outside both main and cross edge zones).
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [900.0, 900.0],
            delta: [860.0, 860.0],
        },
        Default::default(),
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::Parked,
        "non-selection implicit press override must not scroll far outside viewport"
    );
    assert!(!tree.tick_animations(0.016));
    assert_eq!(tree.scroll_offset(col_b)[1], 0.0);

    // Move inside col_b's edge zone -> scrolls normally.
    let _ = tree.dispatch(
        root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [220.0, 192.0],
            delta: [-680.0, -708.0],
        },
        Default::default(),
    );
    assert_eq!(
        tree.surface_wake_demand(root, 0).demand(),
        WakeDemand::ContinuousFrame
    );
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_offset(col_b)[1] > 0.0);
}

#[test]
fn surface_edge_scroll_wake_demand_is_isolated_per_surface() {
    let mut tree = UiTree::new();
    let make_surface = |tree: &mut UiTree| {
        let mut root_style = NodeStyle::default();
        root_style.width = Length::Px(160.0);
        root_style.height = Length::Px(200.0);
        root_style.flex_direction = FlexDirection::Column;
        let root = tree.spawn(NodeKind::Box, root_style);
        let mut scroll_style = NodeStyle::default();
        scroll_style.width = Length::Px(160.0);
        scroll_style.height = Length::Px(200.0);
        scroll_style.flex_direction = FlexDirection::Column;
        scroll_style.overflow_y = Overflow::Scroll;
        let scroll = tree.spawn_child(root, NodeKind::Box, scroll_style).unwrap();
        let mut item_style = NodeStyle::default();
        item_style.width = Length::Px(160.0);
        item_style.height = Length::Px(600.0);
        item_style.flex_shrink = 0.0;
        let item = tree.spawn_child(scroll, NodeKind::Box, item_style).unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160.0, 200.0]))
                .for_root(root, Default::default()),
        );
        (root, scroll, item)
    };
    let (surface_a, _scroll_a, item_a) = make_surface(&mut tree);
    let (surface_b, scroll_b, item_b) = make_surface(&mut tree);

    // Surface A has a capture with edge scroll disabled.
    let _ = tree.dispatch(
        surface_a,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            point: [40.0, 190.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert!(
        tree.capture_pointer(CaptureRequest::controller_pointer(PointerCapture {
            id: PointerId::Mouse,
            target: item_a,
            button: PointerButton::Primary,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );
    assert!(tree.set_capture_edge_scroll_target(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        Some(CaptureEdgeScrollOverride::disabled()),
    ));

    // Surface B has an active edge-scrolling capture on a separate pointer.
    let _ = tree.dispatch(
        surface_b,
        InputEvent::PointerDown {
            id: PointerId::Touch(1),
            point: [40.0, 192.0],
            button: PointerButton::Primary,
        },
        Default::default(),
    );
    assert!(
        tree.capture_pointer(CaptureRequest::controller_pointer(PointerCapture {
            id: PointerId::Touch(1),
            target: item_b,
            button: PointerButton::Primary,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );
    let _ = tree.dispatch(
        surface_b,
        InputEvent::PointerMove {
            id: PointerId::Touch(1),
            point: [40.0, 194.0],
            delta: [0.0, 2.0],
        },
        Default::default(),
    );

    assert_eq!(
        tree.surface_wake_demand(surface_b, 0).demand(),
        WakeDemand::ContinuousFrame,
        "Surface B must request frames for its active edge scroll"
    );
    assert_eq!(
        tree.surface_wake_demand(surface_a, 0).demand(),
        WakeDemand::Parked,
        "Surface A with disabled edge scroll must remain Parked while Surface B scrolls"
    );
    assert!(tree.tick_animations(0.016));
    assert!(tree.scroll_offset(scroll_b)[1] > 0.0);
}

#[test]
fn control_debug_overlay_clears_on_occupant_recycle_and_tracks_a11y_subscribers() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let child = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let authored_node = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();

    // Controller debug overlay clears when occupant is recycled on the same NodeId.
    tree.set_control_debug_overlay(child, true);
    assert!(
        tree.semantic_flags(child)
            .contains(SemanticsFlags::DEBUG_OVERLAY)
    );
    let _ = tree.retire_occupant(child);
    assert!(
        !tree
            .semantic_flags(child)
            .contains(SemanticsFlags::DEBUG_OVERLAY),
        "retire_occupant must clear stale control_debug_overlay"
    );

    // Same for retire_reset_occupant.
    tree.set_control_debug_overlay(child, true);
    assert!(
        tree.semantic_flags(child)
            .contains(SemanticsFlags::DEBUG_OVERLAY)
    );
    let _ = tree.retire_reset_occupant(child);
    assert!(
        !tree
            .semantic_flags(child)
            .contains(SemanticsFlags::DEBUG_OVERLAY),
        "retire_reset_occupant must clear stale control_debug_overlay"
    );

    // Authored DEBUG_OVERLAY remains intact when controller overlay is toggled or cleared.
    let mut sem = SemanticsNode::default();
    sem.flags.insert(SemanticsFlags::DEBUG_OVERLAY);
    tree.node_mut(authored_node)
        .unwrap()
        .set_semantics(Some(sem))
        .unwrap();
    tree.set_control_debug_overlay(authored_node, true);
    tree.set_control_debug_overlay(authored_node, false);
    assert!(
        tree.semantic_flags(authored_node)
            .contains(SemanticsFlags::DEBUG_OVERLAY),
        "authored DEBUG_OVERLAY must survive clearing control_debug_overlay"
    );
    let _ = tree.remove_subtree(child);

    // Announcement subscriber query tracks live cursors cleanly.
    assert!(!tree.has_a11y_announcement_subscribers(root));
    let cursor = tree.subscribe_a11y_announcements(root);
    assert!(tree.has_a11y_announcement_subscribers(root));
    drop(cursor);
    assert!(!tree.has_a11y_announcement_subscribers(root));
}
