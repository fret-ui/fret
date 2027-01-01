use crate::fixtures::{
    IgnoreChanges, access_id, contains, node, request, spawn_box, spawn_input, update,
};
use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
use fret_a11y::accesskit::{Action, ActionData, Affine, Role, TreeId, TreeUpdate};
use fret_a11y::{Accessibility, ActionResult, GraftTarget};
use fret_core::semantics::{
    SemanticActionRequest, SemanticsActions, SemanticsNode, SemanticsNumeric, SemanticsRole,
};
use fret_core::text::TextLayoutCache;
use fret_core::{InputEvent, NodeKind, NodeStyle, UiTree};

#[test]
fn a_one_pixel_splitter_move_only_publishes_the_two_changed_layout_nodes() {
    check_splitter_move(Some(200.0), 0.0, 2);
}

#[test]
fn an_auto_sized_splitter_root_publishes_its_real_resize() {
    check_splitter_move(None, 1.0, 3);
}

fn check_splitter_move(root_height: Option<f32>, root_growth: f32, change_count: usize) {
    use fret_core::layout::{FlexDirection, LayoutPass, Length, ViewportMetrics};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(80.0);
            style.height = root_height.map_or(Length::Auto, Length::Px);
            style.flex_direction = FlexDirection::Column;
        }),
    );
    let splitter = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.height = Length::Px(10.0)),
        )
        .unwrap();
    tree.node_mut(splitter)
        .and_then(|mut node| node.set_semantics(Some(SemanticsNode::new(SemanticsRole::Splitter))))
        .unwrap();
    let panel = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.flex_direction = FlexDirection::Column;
                style.height = Length::Px(128.0);
            }),
        )
        .unwrap();
    let last = (0..128)
        .map(|_| {
            tree.spawn_child(
                panel,
                NodeKind::Box,
                NodeStyle::default().with(|style| style.height = Length::Px(1.0)),
            )
            .unwrap()
        })
        .last()
        .unwrap();
    let viewport = ViewportMetrics::new([80.0, 200.0]);
    tree.layout(LayoutPass::new(viewport));
    let original_root = tree.local_bounds(root).unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let mut consumer = Tree::new(update(&mut bridge, &tree, root, &mut text), true);
    let last_id = access_id(&bridge, last);
    let bottom = |consumer: &Tree| {
        consumer
            .state()
            .node_by_tree_local_id(last_id, TreeId::ROOT)
            .unwrap()
            .bounding_box()
            .unwrap()
    };
    let original = bottom(&consumer);

    tree.node_mut(splitter)
        .and_then(|mut node| node.edit_style(|style| style.height = Length::Px(11.0)))
        .unwrap();
    tree.layout(LayoutPass::new(viewport));
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        tree.local_bounds(root).unwrap().height,
        original_root.height + root_growth
    );
    assert_eq!(delta.nodes.len(), change_count);
    assert_eq!(contains(&bridge, &delta, root), root_growth != 0.0);
    assert!(contains(&bridge, &delta, splitter) && contains(&bridge, &delta, panel));
    assert_eq!(node(&delta, access_id(&bridge, panel)).children().len(), 1);
    if root_growth != 0.0 {
        let bounds = node(&delta, access_id(&bridge, root)).bounds().unwrap();
        assert_eq!(
            bounds.y1 - bounds.y0,
            f64::from(original_root.height + root_growth)
        );
    }
    consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    assert_eq!(bottom(&consumer), original + accesskit::Vec2::new(0.0, 1.0));
}

#[test]
fn wide_geometry_shells_preserve_existing_children_when_the_group_changes() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let retained = spawn_input(&mut tree, root, "retained");
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut consumer = Tree::new(update(&mut bridge, &tree, root, &mut text), true);
    let others: Vec<_> = (0..64)
        .map(|_| {
            tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap()
        })
        .collect();
    let retained_id = access_id(&bridge, retained);
    let value = |consumer: &Tree| {
        consumer
            .state()
            .node_by_tree_local_id(retained_id, TreeId::ROOT)
            .unwrap()
            .value()
    };

    let expanded = update(&mut bridge, &tree, root, &mut text);
    consumer.update_and_process_changes(expanded, &mut IgnoreChanges);
    assert_eq!(value(&consumer).as_deref(), Some("retained"));
    for node in others {
        assert!(tree.remove_subtree(node));
    }
    let contracted = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&contracted, access_id(&bridge, root)).children(),
        &[access_id(&bridge, retained)]
    );
    consumer.update_and_process_changes(contracted, &mut IgnoreChanges);
    assert_eq!(value(&consumer).as_deref(), Some("retained"));
}

#[test]
fn scroll_and_transform_project_incrementally_across_ten_thousand_text_rows() {
    use fret_core::layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics};
    use fret_core::{PointerId, Transform2d};

    #[derive(Default)]
    struct Changes(usize);

    impl TreeChangeHandler for Changes {
        fn node_added(&mut self, _: &NodeRef) {
            panic!("geometry updates must preserve topology");
        }
        fn node_removed(&mut self, _: &NodeRef) {
            panic!("geometry updates must preserve topology");
        }
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {
            self.0 += 1;
        }
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(128.0);
            style.height = Length::Px(80.0);
            style.flex_direction = FlexDirection::Column;
            (style.overflow_x, style.overflow_y) = (Overflow::Scroll, Overflow::Scroll);
        }),
    );
    let rows: Vec<_> = (0..10_000)
        .map(|i| {
            let id = tree.spawn(
                NodeKind::Text(format!("Row {i}").into()),
                NodeStyle::default().with(|style| {
                    style.height = Length::Px(20.0);
                    style.flex_shrink = 0.0;
                }),
            );
            tree.append_child(root, id).unwrap();
            id
        })
        .collect();
    tree.layout(LayoutPass::new(ViewportMetrics::new([128.0, 80.0])));
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let root_node = node(&initial, access_id(&bridge, root));
    assert!(root_node.clips_children());
    let [scroll] = root_node.children() else {
        panic!("expected one scroll projection");
    };
    let scroll = *scroll;
    let contents = node(&initial, scroll).children()[0];
    assert_eq!(node(&initial, contents).children().len(), 10_000);
    let row = rows[2];
    let run = node(&initial, access_id(&bridge, row)).children()[0];
    assert_eq!(node(&initial, run).role(), Role::TextRun);
    let mut consumer = Tree::new(initial, true);
    let box_for = |consumer: &Tree, id| {
        consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .unwrap()
            .bounding_box()
            .unwrap()
    };
    let original = box_for(&consumer, run);
    assert!(original.y0 >= 40.0 && original.y0 < 60.0);

    let _ = tree.dispatch(
        root,
        InputEvent::Wheel {
            id: PointerId::Mouse,
            delta: [0.0, 1.0],
            modifiers: Default::default(),
            point: [5.0, 5.0],
        },
        Default::default(),
    );
    assert_eq!(tree.scroll_offset(root), [0.0, 1.0]);
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(delta.nodes.len(), 2);
    assert_eq!(node(&delta, access_id(&bridge, root)).scroll_y(), Some(1.0));
    let projection = node(&delta, scroll);
    assert_eq!(projection.children(), &[contents]);
    assert_eq!(
        projection.transform(),
        Some(&Affine::translate((0.0, -1.0)))
    );
    let mut changes = Changes::default();
    consumer.update_and_process_changes(delta, &mut changes);
    assert_eq!(changes.0, 2);
    assert_eq!(box_for(&consumer, access_id(&bridge, row)).y0, 39.0);
    assert_eq!(
        box_for(&consumer, run),
        original + accesskit::Vec2::new(0.0, -1.0)
    );

    tree.node_mut(root)
        .and_then(|mut node| {
            node.set_transform(Transform2d {
                translate: [3.0, 4.0],
                ..Default::default()
            })
        })
        .unwrap();
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(delta.nodes.len(), 1);
    assert_eq!(node(&delta, access_id(&bridge, root)).children(), &[scroll]);
    consumer.update_and_process_changes(delta, &mut changes);
    assert_eq!(changes.0, 3);
    assert_eq!(
        box_for(&consumer, run),
        original + accesskit::Vec2::new(3.0, 3.0)
    );
}

#[test]
fn scroll_range_updates_when_content_grows_at_the_zero_offset() {
    use fret_core::layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(100.0);
            s.height = Length::Px(50.0);
            s.flex_direction = FlexDirection::Column;
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let child = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.height = Length::Px(80.0);
            s.flex_shrink = 0.0;
        }),
    );
    tree.append_child(root, child).unwrap();
    let viewport = ViewportMetrics::new([100.0, 50.0]);
    tree.layout(LayoutPass::new(viewport));
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let viewport_node = node(&initial, access_id(&bridge, root));
    let scroll = viewport_node.children()[0];
    assert_eq!(viewport_node.scroll_y_max(), Some(30.0));
    tree.node_mut(child)
        .and_then(|mut node| node.edit_style(|s| s.height = Length::Px(150.0)))
        .unwrap();
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(tree.scroll_offset(root), [0.0; 2]);
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&delta, access_id(&bridge, root)).scroll_y_max(),
        Some(100.0)
    );
    assert!(delta.nodes.iter().all(|(id, _)| *id != scroll));
}

#[test]
fn scrollbar_relative_actions_and_projection_follow_the_live_viewport() {
    use fret_core::{
        layout::{LayoutPass, Length, Overflow, ViewportMetrics},
        semantics::Orientation,
    };

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let viewport = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.0);
                style.height = Length::Px(100.0);
                style.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let content = tree
        .spawn_child(
            viewport,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.0);
                style.height = Length::Px(200.0);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let track = spawn_box(&mut tree);
    tree.append_child(root, track).unwrap();
    tree.node_mut(track)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(SemanticsRole::ScrollBar).with(
                |sem| {
                    sem.orientation = Some(Orientation::Vertical);
                    sem.controls.push(viewport);
                    sem.actions = SemanticsActions::INCREMENT | SemanticsActions::DECREMENT;
                    sem.numeric = Some(SemanticsNumeric {
                        value: 0.0,
                        min: 0.0,
                        max: 100.0,
                        step: 40.0,
                    });
                },
            )))
        })
        .unwrap();
    let layout = |tree: &mut UiTree| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 200.0])));
    };
    layout(&mut tree);
    assert_eq!(tree.scroll_limit(viewport), [0.0, 100.0]);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let first = update(&mut bridge, &tree, root, &mut text);
    let published = node(&first, access_id(&bridge, track));
    assert_eq!(published.numeric_value(), Some(0.0));
    assert_eq!(published.max_numeric_value(), Some(100.0));

    tree.node_mut(content)
        .and_then(|mut node| node.edit_style(|style| style.height = Length::Px(400.0)))
        .unwrap();
    layout(&mut tree);
    assert!(tree.set_scroll_offset(viewport, [0.0, 280.0]));
    for (action, capability, value) in [
        (Action::Increment, SemanticsActions::INCREMENT, 300.0),
        (Action::Decrement, SemanticsActions::DECREMENT, 240.0),
    ] {
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, track, action, None)),
            ActionResult::Widget(SemanticActionRequest {
                target: track,
                semantics_id: tree.semantics_id(track),
                action: capability,
                numeric: Some(value)
            })
        );
    }
    let next = update(&mut bridge, &tree, root, &mut text);
    let published = node(&next, access_id(&bridge, track));
    assert_eq!(published.numeric_value(), Some(280.0));
    assert_eq!(published.max_numeric_value(), Some(300.0));
    assert!(tree.set_scroll_offset(viewport, [0.0, 260.0]));
    let scrolled = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&scrolled, access_id(&bridge, track)).numeric_value(),
        Some(260.0)
    );
    assert!(!contains(&bridge, &scrolled, content));

    for (overflow, max) in [(Overflow::Visible, 100.), (Overflow::Scroll, 300.)] {
        tree.node_mut(viewport)
            .unwrap()
            .edit_style(|s| s.overflow_y = overflow)
            .unwrap();
        layout(&mut tree);
        let delta = update(&mut bridge, &tree, root, &mut text);
        let current = node(&delta, access_id(&bridge, track));
        let mut fresh = Accessibility::default();
        fresh.set_active(true);
        let full = update(&mut fresh, &tree, root, &mut text);
        let expected = node(&full, access_id(&fresh, track));
        assert_eq!(current.max_numeric_value(), Some(max));
        assert_eq!(current.max_numeric_value(), expected.max_numeric_value());
        assert_eq!(current.numeric_value(), expected.numeric_value());
        assert_eq!(current.min_numeric_value(), expected.min_numeric_value());
    }

    tree.node_mut(content)
        .and_then(|mut node| node.edit_style(|style| style.height = Length::Px(50.0)))
        .unwrap();
    layout(&mut tree);
    assert_eq!(tree.scroll_offset(viewport), [0.0; 2]);
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, track, Action::Increment, None)),
        ActionResult::Ignored
    );
    let empty = update(&mut bridge, &tree, root, &mut text);
    let published = node(&empty, access_id(&bridge, track));
    assert_eq!(published.max_numeric_value(), Some(0.0));
    assert!(!published.supports_action(Action::Increment));
}

#[test]
fn scroll_into_view_hints_align_only_the_requested_physical_edges() {
    use fret_a11y::accesskit::ScrollHint;
    use fret_core::layout::{LayoutPass, Length, Overflow, Position, ViewportMetrics};

    let sized = |size| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(size);
            style.height = Length::Px(size);
            style.flex_shrink = 0.0;
        })
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        sized(100.0).with(|style| {
            style.overflow_x = Overflow::Scroll;
            style.overflow_y = Overflow::Scroll;
        }),
    );
    let content = tree.spawn_child(root, NodeKind::Box, sized(300.0)).unwrap();
    let target = tree
        .spawn_child(
            content,
            NodeKind::Box,
            sized(20.0).with(|style| {
                style.position = Position::Absolute;
                style.inset.left = Some(Length::Px(120.0));
                style.inset.top = Length::Px(140.0);
            }),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let _ = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    for (hint, expected) in [
        (ScrollHint::TopLeft, [120.0, 140.0]),
        (ScrollHint::BottomRight, [40.0, 60.0]),
        (ScrollHint::TopEdge, [80.0, 140.0]),
        (ScrollHint::BottomEdge, [80.0, 60.0]),
        (ScrollHint::LeftEdge, [120.0, 80.0]),
        (ScrollHint::RightEdge, [40.0, 80.0]),
    ] {
        assert!(tree.set_scroll_offset(root, [80.0; 2]));
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    target,
                    Action::ScrollIntoView,
                    Some(ActionData::ScrollHint(hint))
                )
            ),
            ActionResult::Handled,
        );
        assert_eq!(tree.scroll_offset(root), expected, "{hint:?}");
    }
}

#[test]
fn perspective_ancestor_projects_child_depth_and_clears_behind_horizon() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let button = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(root, button).unwrap();
    tree.node_mut(root)
        .unwrap()
        .set_bounds(fret_render::Rect::new(0.0, 0.0, 200.0, 200.0))
        .unwrap();
    tree.node_mut(button)
        .unwrap()
        .set_bounds(fret_render::Rect::new(60.0, 60.0, 20.0, 20.0))
        .unwrap();
    let mut perspective = fret_core::Transform2d {
        perspective: 100.0,
        ..Default::default()
    };
    tree.node_mut(root)
        .unwrap()
        .set_transform(perspective)
        .unwrap();
    let mut depth = fret_core::Transform2d {
        translate_z: 50.0,
        ..Default::default()
    };
    tree.node_mut(button).unwrap().set_transform(depth).unwrap();

    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let target = GraftTarget::new(TreeId::ROOT, 1.0);
    let [initial]: [TreeUpdate; 1] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();

    let surface_rect = |update: &TreeUpdate, parent_id, child_id| {
        let parent_node = node(update, access_id(&bridge, parent_id));
        let child_node = node(update, access_id(&bridge, child_id));
        let composed = *parent_node
            .transform()
            .unwrap_or(&accesskit::Affine::IDENTITY)
            * *child_node
                .transform()
                .unwrap_or(&accesskit::Affine::IDENTITY);
        let b = child_node.bounds().unwrap();
        let p0 = composed * accesskit::Point::new(b.x0, b.y0);
        let p1 = composed * accesskit::Point::new(b.x1, b.y1);
        [p0.x, p0.y, p1.x - p0.x, p1.y - p0.y]
    };
    let projected = surface_rect(&initial, root, button);
    for (actual, expected) in projected.into_iter().zip([20.0, 20.0, 40.0, 40.0]) {
        assert!((actual - expected).abs() < 1e-3, "got {projected:?}");
    }

    // Move button past the camera horizon (z = 101 > perspective 100): bounds must collapse to empty.
    depth.translate_z = 101.0;
    tree.node_mut(button).unwrap().set_transform(depth).unwrap();
    let [behind]: [TreeUpdate; 1] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();
    let behind_bounds = node(&behind, access_id(&bridge, button)).bounds().unwrap();
    assert_eq!(
        (behind_bounds.width(), behind_bounds.height()),
        (0.0, 0.0),
        "behind-horizon node must not publish non-empty bounds"
    );

    // Changing ancestor perspective triggers incremental child update too.
    depth.translate_z = 50.0;
    tree.node_mut(button).unwrap().set_transform(depth).unwrap();
    let _ = bridge.update(&tree, root, &mut text, target);
    perspective.perspective = 200.0;
    tree.node_mut(root)
        .unwrap()
        .set_transform(perspective)
        .unwrap();
    let [rescaled]: [TreeUpdate; 1] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();
    let child_node = node(&rescaled, access_id(&bridge, button));
    let child_transform = *child_node
        .transform()
        .unwrap_or(&accesskit::Affine::IDENTITY);
    let b = child_node.bounds().unwrap();
    let p0 = child_transform * accesskit::Point::new(b.x0, b.y0);
    let p1 = child_transform * accesskit::Point::new(b.x1, b.y1);
    // With perspective=200 and z=50, w = 0.75 -> scale = 4/3 around (100, 100).
    let expected_x = 100.0 + (60.0 - 100.0) / 0.75;
    let expected_w = 20.0 / 0.75;
    assert!((p0.x - expected_x).abs() < 1e-2, "got {p0:?}..{p1:?}");
    assert!(
        (p1.x - p0.x - expected_w).abs() < 1e-2,
        "got {p0:?}..{p1:?}"
    );
}
