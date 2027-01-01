use crate::fixtures::{
    IgnoreChanges, access_id, contains, node, request, spawn_box, spawn_input, update, window_id,
};
use accesskit_consumer::Tree;
use fret_a11y::accesskit::{Action, Role, TreeId, TreeUpdate, Uuid};
use fret_a11y::{Accessibility, ActionResult, GraftTarget};
use fret_core::behaviors::{Layer, LayerKind};
use fret_core::layout::Display;
use fret_core::semantics::{SemanticsFlags, SemanticsNode, SemanticsRole};
use fret_core::text::TextLayoutCache;
use fret_core::{ActionId, InputEvent, NodeKind, NodeStyle, PseudoState, UiTree};
use fret_render::Rect;

#[test]
fn update_factory_can_be_polled_twice_and_does_not_route_to_other_trees() {
    let mut first = UiTree::new();
    let mut second = UiTree::new();
    let root = spawn_box(&mut first);
    let foreign_root = spawn_box(&mut second);
    let input = spawn_input(&mut first, root, "first");
    let foreign = spawn_input(&mut second, foreign_root, "foreign");
    assert_eq!((root, input), (foreign_root, foreign));
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let target = GraftTarget::new(TreeId(Uuid::from_u128(7)), 1.0);
    let mut sent = Vec::new();
    bridge.update_if_active(&first, root, &mut text, target, |produce| {
        let update = produce();
        let duplicate = produce();
        assert_eq!(
            (duplicate.tree_id, duplicate.focus),
            (update.tree_id, update.focus)
        );
        assert!(duplicate.nodes.is_empty() && duplicate.tree.is_none());
        sent.push(update);
    });
    assert_eq!(sent.len(), 3);
    assert_eq!(
        node(&sent[1], access_id(&bridge, input)).value(),
        Some("first")
    );
    let mut focus = request(&bridge, input, Action::Focus, None);
    focus.target_tree = target.tree_id;
    assert_eq!(
        bridge.action(&mut second, focus.clone()),
        ActionResult::Ignored
    );
    assert_eq!(second.focused(), None);
    assert_eq!(bridge.action(&mut first, focus), ActionResult::Handled);
    assert_eq!(first.focused(), Some(input));
}

#[test]
fn inactive_projection_skips_updates_and_activation_reads_the_current_snapshot() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let sibling = spawn_box(&mut tree);
    let button = spawn_box(&mut tree);
    tree.append_child(root, sibling).unwrap();
    tree.append_child(root, button).unwrap();
    tree.set_click_action(button, Some(ActionId(1)));
    let mut bridge = Accessibility::default();
    let mut text = TextLayoutCache::new();
    tree.clear_dirty();
    assert!(
        bridge
            .update(&tree, root, &mut text, GraftTarget::new(TreeId::ROOT, 1.0))
            .is_empty()
    );
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut text);
    let window = first.tree.as_ref().unwrap().root;
    assert_eq!(first.focus, window);
    assert_eq!(node(&first, window).role(), Role::Window);
    assert_eq!(node(&first, window).children(), &[access_id(&bridge, root)]);
    assert_eq!(
        node(&first, access_id(&bridge, button)).role(),
        Role::Button
    );
    assert!(node(&first, access_id(&bridge, button)).supports_action(Action::Click));
    tree.node_mut(button)
        .and_then(|mut node| node.set_bounds(Rect::new(12.0, 8.0, 40.0, 16.0)))
        .unwrap();
    tree.clear_dirty();
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert!(delta.tree.is_none());
    assert_eq!(delta.nodes.len(), 1);
    let button_node = node(&delta, access_id(&bridge, button));
    assert_eq!(
        button_node.bounds(),
        Some(accesskit::Rect::new(0.0, 0.0, 40.0, 16.0))
    );
    assert_eq!(
        button_node
            .transform()
            .map(|transform| transform.transform_rect_bbox(button_node.bounds().unwrap())),
        Some(accesskit::Rect::new(12.0, 8.0, 52.0, 24.0))
    );
    assert!(
        bridge
            .update(&tree, root, &mut text, GraftTarget::new(TreeId::ROOT, 1.0))
            .is_empty()
    );

    bridge.set_active(false);
    tree.node_mut(sibling)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 4.0, 6.0, 8.0)))
        .unwrap();
    assert!(
        bridge
            .update(&tree, root, &mut text, GraftTarget::new(TreeId::ROOT, 1.0))
            .is_empty()
    );
    bridge.set_active(true);
    let reactivated = update(&mut bridge, &tree, root, &mut text);
    assert!(reactivated.tree.is_some());
    assert_eq!(
        node(&reactivated, access_id(&bridge, sibling)).bounds(),
        Some(accesskit::Rect::new(0.0, 0.0, 6.0, 8.0))
    );
}

#[test]
fn two_consumers_of_the_same_root_get_the_same_coalesced_change() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "initial");
    let mut text = TextLayoutCache::new();
    let mut first = Accessibility::default();
    let mut second = Accessibility::default();
    first.set_active(true);
    second.set_active(true);
    let _ = update(&mut first, &tree, root, &mut text);
    let _ = update(&mut second, &tree, root, &mut text);

    tree.node_mut(input)
        .and_then(|mut node| node.set_text("intermediate"))
        .unwrap();
    tree.node_mut(input)
        .and_then(|mut node| node.set_text("final"))
        .unwrap();
    let target = GraftTarget::new(TreeId::ROOT, 1.0);
    let shared = &tree;
    let first_delta = first.update(shared, root, &mut text, target);
    let second_delta = second.update(shared, root, &mut text, target);
    for (bridge, delta) in [(&first, &first_delta), (&second, &second_delta)] {
        let [delta] = delta.as_slice() else {
            panic!("each consumer must independently receive one update");
        };
        assert!(delta.tree.is_none());
        assert_eq!(node(delta, access_id(bridge, input)).value(), Some("final"));
        assert_eq!(
            delta
                .nodes
                .iter()
                .filter(|(id, _)| *id == access_id(bridge, input))
                .count(),
            1
        );
    }
}

#[test]
fn consumers_on_separate_roots_do_not_consume_each_others_updates() {
    let mut tree = UiTree::new();
    let first_root = spawn_box(&mut tree);
    let second_root = spawn_box(&mut tree);
    let first_input = spawn_input(&mut tree, first_root, "first");
    let second_input = spawn_input(&mut tree, second_root, "second");
    let mut text = TextLayoutCache::new();
    let mut first = Accessibility::default();
    let mut second = Accessibility::default();
    first.set_active(true);
    second.set_active(true);
    let _ = update(&mut first, &tree, first_root, &mut text);
    let _ = update(&mut second, &tree, second_root, &mut text);

    tree.node_mut(first_input)
        .and_then(|mut node| node.set_text("first changed"))
        .unwrap();
    tree.node_mut(second_input)
        .and_then(|mut node| node.set_text("second changed"))
        .unwrap();
    let first_delta = update(&mut first, &tree, first_root, &mut text);
    assert_eq!(
        node(&first_delta, access_id(&first, first_input)).value(),
        Some("first changed")
    );
    assert!(!contains(&first, &first_delta, second_input));
    let second_delta = update(&mut second, &tree, second_root, &mut text);
    assert_eq!(
        node(&second_delta, access_id(&second, second_input)).value(),
        Some("second changed")
    );
    assert!(!contains(&second, &second_delta, first_input));
}

#[test]
fn a_lagged_projection_rebuilds_against_the_latest_topology() {
    use fret_core::semantics::A11yChange;

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let removed = spawn_input(&mut tree, root, "removed");
    let stable = spawn_input(&mut tree, root, "stable");
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let window = window_id(&initial);
    let run = node(&initial, access_id(&bridge, stable)).children()[0];
    let removed_id = access_id(&bridge, removed);
    let mut consumer = Tree::new(initial, true);
    let mut fast = tree.subscribe_a11y();

    assert!(tree.remove_subtree(removed));
    let new = spawn_input(&mut tree, root, "new");
    assert!(
        fast.pull(&tree)
            .unwrap()
            .any(|entry| entry == (removed, A11yChange::Removed))
    );
    for batch in 0..129 {
        for offset in 0..512 {
            tree.node_mut(stable)
                .and_then(|mut node| {
                    node.set_bounds(Rect::new((batch * 512 + offset + 1) as f32, 0.0, 0.0, 0.0))
                })
                .unwrap();
        }
        assert!(
            fast.pull(&tree)
                .unwrap()
                .eq([(stable, A11yChange::Transform)])
        );
    }

    let snapshot = update(&mut bridge, &tree, root, &mut text);
    assert!(!contains(&bridge, &snapshot, removed));
    assert_eq!(
        node(&snapshot, window).children(),
        &[access_id(&bridge, root)]
    );
    assert_eq!(
        node(&snapshot, access_id(&bridge, root)).children(),
        &[access_id(&bridge, stable), access_id(&bridge, new)]
    );
    assert_eq!(
        node(&snapshot, access_id(&bridge, stable)).children(),
        &[run]
    );
    assert_eq!(
        node(&snapshot, access_id(&bridge, new)).value(),
        Some("new")
    );
    consumer.update_and_process_changes(snapshot, &mut IgnoreChanges);
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(removed_id, TreeId::ROOT)
            .is_none()
    );
    tree.node_mut(new)
        .and_then(|mut node| node.set_text("next"))
        .unwrap();
    let delta = update(&mut bridge, &tree, root, &mut text);
    assert!(!contains(&bridge, &delta, stable));
    assert_eq!(node(&delta, access_id(&bridge, new)).value(), Some("next"));
}

#[test]
fn a_lagged_projection_reattaches_children_when_shown_again() {
    use fret_core::semantics::A11yLagged;

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let [stable, no_display, hidden, debug, exiting, popup] = std::array::from_fn(|_| {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap()
    });
    let descendant = tree
        .spawn_child(no_display, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let window = window_id(&initial);
    let mut consumer = Tree::new(initial, true);
    let mut witness = tree.subscribe_a11y();
    let children = |consumer: &Tree, parent| {
        consumer
            .state()
            .node_by_tree_local_id(parent, TreeId::ROOT)
            .unwrap()
            .children()
            .map(|child| child.locate().0)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        children(&consumer, access_id(&bridge, root)),
        [stable, no_display, hidden, debug, exiting, popup].map(|id| access_id(&bridge, id))
    );
    let retired =
        [no_display, descendant, hidden, debug, exiting, popup].map(|id| access_id(&bridge, id));

    tree.node_mut(no_display)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::None))
        .unwrap();
    for (child, flags) in [
        (hidden, SemanticsFlags::HIDDEN),
        (debug, SemanticsFlags::DEBUG_OVERLAY),
    ] {
        tree.node_mut(child)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::default().with(|sem| sem.flags = flags)))
            })
            .unwrap();
    }
    tree.set_pseudo_state(exiting, PseudoState::EXITING, true);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover),
    ))
    .unwrap();
    assert!(tree.close_layer(popup));
    for offset in 1..=65_537 {
        tree.node_mut(stable)
            .and_then(|mut node| node.set_bounds(Rect::new(offset as f32, 0.0, 0.0, 0.0)))
            .unwrap();
    }
    assert!(matches!(witness.pull(&tree), Err(A11yLagged)));

    let snapshot = update(&mut bridge, &tree, root, &mut text);
    consumer.update_and_process_changes(snapshot, &mut IgnoreChanges);
    assert_eq!(
        children(&consumer, access_id(&bridge, root)),
        [access_id(&bridge, stable)]
    );
    for id in retired {
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(id, TreeId::ROOT)
                .is_none()
        );
    }

    tree.node_mut(no_display)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::Flex))
        .unwrap();
    for child in [hidden, debug] {
        tree.node_mut(child)
            .and_then(|mut node| node.set_semantics(None))
            .unwrap();
    }
    tree.set_pseudo_state(exiting, PseudoState::EXITING, false);
    let shown = update(&mut bridge, &tree, root, &mut text);
    consumer.update_and_process_changes(shown, &mut IgnoreChanges);
    assert_eq!(
        children(&consumer, access_id(&bridge, root)),
        [stable, no_display, hidden, debug, exiting].map(|id| access_id(&bridge, id))
    );
    assert_eq!(
        children(&consumer, access_id(&bridge, no_display)),
        [access_id(&bridge, descendant)]
    );

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover),
    ))
    .unwrap();
    let reopened = update(&mut bridge, &tree, root, &mut text);
    consumer.update_and_process_changes(reopened, &mut IgnoreChanges);
    assert_eq!(
        children(&consumer, window),
        [root, popup].map(|id| access_id(&bridge, id))
    );
}

#[test]
fn moving_and_hiding_subtrees_updates_parents_and_external_label_references() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let left = spawn_box(&mut tree);
    let right = spawn_box(&mut tree);
    let branch = spawn_box(&mut tree);
    let label = tree.spawn(NodeKind::Text("Name".into()), NodeStyle::default());
    tree.append_child(root, left).unwrap();
    tree.append_child(root, right).unwrap();
    tree.append_child(branch, label).unwrap();
    tree.node_mut(left)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.labelled_by = Some(label);
            })))
        })
        .unwrap();
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut text);
    assert!(!contains(&bridge, &first, branch));
    assert!(
        node(&first, access_id(&bridge, left))
            .labelled_by()
            .is_empty()
    );

    tree.append_child(left, branch).unwrap();
    let mounted = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&mounted, access_id(&bridge, left)).children(),
        &[access_id(&bridge, branch)]
    );
    assert_eq!(
        node(&mounted, access_id(&bridge, left)).labelled_by(),
        &[access_id(&bridge, label)]
    );
    assert_eq!(
        node(&mounted, access_id(&bridge, label)).value(),
        Some("Name")
    );

    tree.append_child(right, branch).unwrap();
    let moved = update(&mut bridge, &tree, root, &mut text);
    assert!(node(&moved, access_id(&bridge, left)).children().is_empty());
    assert_eq!(
        node(&moved, access_id(&bridge, right)).children(),
        &[access_id(&bridge, branch)]
    );
    assert!(!contains(&bridge, &moved, root));

    tree.node_mut(branch)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::DEBUG_OVERLAY;
            })))
        })
        .unwrap();
    tree.node_mut(label)
        .and_then(|mut node| node.set_text("Debug only"))
        .unwrap();
    let hidden = update(&mut bridge, &tree, root, &mut text);
    assert!(
        node(&hidden, access_id(&bridge, left))
            .labelled_by()
            .is_empty()
    );
    assert!(
        node(&hidden, access_id(&bridge, right))
            .children()
            .is_empty()
    );
    assert!(!contains(&bridge, &hidden, branch) && !contains(&bridge, &hidden, label));
    assert!(hidden.nodes.iter().all(|(id, _)| id.0 >> 63 == 0));

    tree.node_mut(branch)
        .and_then(|mut node| node.set_semantics(None))
        .unwrap();
    let shown = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&shown, access_id(&bridge, right)).children(),
        &[access_id(&bridge, branch)]
    );
    assert_eq!(
        node(&shown, access_id(&bridge, left)).labelled_by(),
        &[access_id(&bridge, label)]
    );
    assert_eq!(
        node(&shown, access_id(&bridge, label)).value(),
        Some("Debug only")
    );

    tree.node_mut(branch)
        .and_then(|mut node| {
            node.set_style(NodeStyle::default().with(|style| {
                style.display = Display::None;
            }))
        })
        .unwrap();
    let hidden = update(&mut bridge, &tree, root, &mut text);
    assert!(
        node(&hidden, access_id(&bridge, right))
            .children()
            .is_empty()
    );
    assert!(!contains(&bridge, &hidden, branch));
    tree.node_mut(branch)
        .and_then(|mut node| node.set_style(NodeStyle::default()))
        .unwrap();
    update(&mut bridge, &tree, root, &mut text);

    assert!(tree.remove_subtree(branch));
    let removed = update(&mut bridge, &tree, root, &mut text);
    assert!(
        node(&removed, access_id(&bridge, left))
            .labelled_by()
            .is_empty()
    );
    assert!(
        node(&removed, access_id(&bridge, right))
            .children()
            .is_empty()
    );
    assert!(!contains(&bridge, &removed, branch) && !contains(&bridge, &removed, label));
    assert!(tree.remove_subtree(root));
    let removed_root = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(removed_root.nodes.len(), 1);
    assert!(node(&removed_root, window_id(&first)).children().is_empty());
}

#[test]
fn scroll_updates_preserve_child_topology_and_labels_in_the_same_frame() {
    use fret_core::{
        PointerId,
        layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    };

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let panel = spawn_box(&mut tree);
    let label = tree.spawn(NodeKind::Text("Panel name".into()), NodeStyle::default());
    let child = spawn_box(&mut tree);
    let spacer = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.height = Length::Px(100.0);
            style.flex_shrink = 0.0;
        }),
    );
    tree.append_child(root, panel).unwrap();
    tree.append_child(root, label).unwrap();
    tree.append_child(panel, spacer).unwrap();
    tree.append_child(panel, child).unwrap();
    tree.node_mut(panel)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(SemanticsRole::Button).with(
                |node| {
                    node.labelled_by = Some(label);
                },
            )))
        })
        .unwrap();
    tree.node_mut(panel)
        .and_then(|mut node| {
            node.set_style(NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(50.0);
                style.flex_direction = FlexDirection::Column;
                (style.overflow_x, style.overflow_y) = (Overflow::Scroll, Overflow::Scroll);
            }))
        })
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 100.0])));
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let window = window_id(&initial);
    let panel_id = access_id(&bridge, panel);
    let mut child_id = access_id(&bridge, child);
    let scroll = node(&initial, panel_id).children()[0];
    let contents = node(&initial, scroll).children()[0];
    let mut consumer = Tree::new(initial, true);

    let mut publish = |bridge: &mut Accessibility, tree: &UiTree, consumer: &mut Tree| {
        let delta = update(bridge, tree, root, &mut text);
        let ids: std::collections::HashSet<_> = delta.nodes.iter().map(|(id, _)| id).collect();
        assert_eq!(ids.len(), delta.nodes.len());
        consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    };
    let scroll_to = |tree: &mut UiTree, offset: f32| {
        let mut cursor = tree.subscribe_a11y();
        let delta = offset - tree.scroll_offset(panel)[1];
        let _ = tree.dispatch(
            root,
            InputEvent::Wheel {
                id: PointerId::Mouse,
                delta: [0.0, delta],
                modifiers: Default::default(),
                point: [5.0, 5.0],
            },
            Default::default(),
        );
        assert_eq!(tree.scroll_offset(panel), [0.0, offset]);
        assert_eq!(
            cursor
                .pull(tree)
                .unwrap()
                .find_map(|(id, change)| (id == panel).then_some(change)),
            Some(fret_core::semantics::A11yChange::Transform)
        );
    };
    let parent = |consumer: &Tree, id| {
        consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .and_then(|node| node.parent())
            .map(|node| node.locate().0)
    };
    let projected_label = |consumer: &Tree| {
        consumer
            .state()
            .node_by_tree_local_id(panel_id, TreeId::ROOT)
            .unwrap()
            .label()
    };

    for (display, offset, expected_parent) in [
        (Display::None, 1.0, None),
        (Display::Flex, 2.0, Some(contents)),
    ] {
        tree.node_mut(child)
            .and_then(|mut node| {
                node.set_style(NodeStyle::default().with(|style| {
                    style.display = display;
                }))
            })
            .unwrap();
        scroll_to(&mut tree, offset);
        publish(&mut bridge, &tree, &mut consumer);
        if expected_parent.is_some() {
            child_id = access_id(&bridge, child);
        }
        assert_eq!(parent(&consumer, child_id), expected_parent);
        assert_eq!(projected_label(&consumer).as_deref(), Some("Panel name"));
    }

    scroll_to(&mut tree, 3.0);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(child, LayerKind::Popover),
    ))
    .unwrap();
    publish(&mut bridge, &tree, &mut consumer);
    assert_eq!(parent(&consumer, access_id(&bridge, child)), Some(window));
    assert!(tree.close_layer(child));
    publish(&mut bridge, &tree, &mut consumer);

    for (flag, offset) in [(SemanticsFlags::SECRET, 4.0), (SemanticsFlags::HIDDEN, 6.0)] {
        tree.node_mut(label)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::default().with(|node| {
                    node.flags = flag;
                })))
            })
            .unwrap();
        scroll_to(&mut tree, offset);
        publish(&mut bridge, &tree, &mut consumer);
        assert_eq!(projected_label(&consumer), None);
        tree.node_mut(label)
            .and_then(|mut node| node.set_semantics(None))
            .unwrap();
        scroll_to(&mut tree, offset + 1.0);
        publish(&mut bridge, &tree, &mut consumer);
        assert_eq!(projected_label(&consumer).as_deref(), Some("Panel name"));
    }
    let label_id = access_id(&bridge, label);
    assert!(tree.remove_subtree(label));
    scroll_to(&mut tree, 8.0);
    publish(&mut bridge, &tree, &mut consumer);
    assert_eq!(projected_label(&consumer), None);
    assert_eq!(parent(&consumer, label_id), None);
}

#[test]
fn a_declined_factory_does_not_advance_the_cursor_and_interrupted_grafts_rebuild() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let label = spawn_input(&mut tree, root, "initial");
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let target = GraftTarget::new(TreeId(Uuid::from_u128(2)), 1.0);
    let mut calls = 0;
    bridge.update_if_active(&tree, root, &mut text, target, |_| calls += 1);
    assert_eq!(calls, 1);

    calls = 0;
    bridge.update_if_active(&tree, root, &mut text, target, |produce| {
        calls += 1;
        if calls == 1 {
            let first = produce();
            assert_eq!(first.tree_id, TreeId::ROOT);
            assert!(first.tree.is_some());
        }
    });
    assert_eq!(calls, 2);
    tree.node_mut(label)
        .and_then(|mut node| node.set_text("latest"))
        .unwrap();
    let mut applied = Vec::new();
    bridge.update_if_active(&tree, root, &mut text, target, |produce| {
        applied.push(produce())
    });
    assert_eq!(
        applied
            .iter()
            .map(|update| update.tree_id)
            .collect::<Vec<_>>(),
        [TreeId::ROOT, target.tree_id, TreeId::ROOT]
    );
    assert_eq!(
        node(&applied[1], access_id(&bridge, label)).value(),
        Some("latest")
    );
    tree.node_mut(label)
        .and_then(|mut node| node.set_text("queued"))
        .unwrap();
    bridge.update_if_active(&tree, root, &mut text, target, |_| {});
    tree.node_mut(label)
        .and_then(|mut node| node.set_text("coalesced"))
        .unwrap();
    let [delta]: [TreeUpdate; 1] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();
    assert_eq!(
        node(&delta, access_id(&bridge, label)).value(),
        Some("coalesced")
    );
    bridge.update_if_active(&tree, root, &mut text, target, |_| {
        panic!("the accepted update advanced the cursor");
    });
}

#[test]
fn independent_cursors_preserve_order_through_bursts_and_recover_after_exact_limit() {
    use fret_core::{
        DirtyFlags,
        semantics::{A11yChange::*, A11yLagged},
    };
    let mut tree = UiTree::new();
    let ids = [spawn_box(&mut tree), spawn_box(&mut tree)];
    let mut fast = tree.subscribe_a11y();
    let mut exact = tree.subscribe_a11y();
    let mut slow = tree.subscribe_a11y();
    let record = |i: usize| (ids[i % 2], Full);
    for range in [0..10_000, 10_000..65_536] {
        for i in range.clone() {
            tree.mark_dirty(record(i).0, DirtyFlags::A11Y);
        }
        assert!(fast.changes(&tree).unwrap().eq(range.map(record)));
    }
    assert!(exact.changes(&tree).unwrap().eq((0..65_536).map(record)));
    tree.mark_dirty(ids[0], DirtyFlags::A11Y);
    assert!(matches!(slow.changes(&tree), Err(A11yLagged)));
    assert!(!slow.has_pending(&tree));
    assert!(fast.pull(&tree).unwrap().eq([record(0)]));
    for id in ids {
        tree.node_mut(id)
            .unwrap()
            .set_bounds(Rect::new(1., 2., 3., 4.))
            .unwrap();
        tree.mark_dirty(id, DirtyFlags::A11Y);
    }
    assert!(tree.remove_subtree(ids[1]));
    let changes: Vec<_> = slow.pull(&tree).unwrap().collect();
    assert_eq!(changes.len(), 2);
    assert!(changes.contains(&(ids[0], Full)));
    assert!(changes.contains(&(ids[1], Removed)));
}
