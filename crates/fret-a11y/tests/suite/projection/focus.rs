use super::{Projection, ROOT, box_node, replay, request};
use crate::fixtures::{IgnoreChanges, node};
use accesskit_consumer::Tree;
use fret_a11y::ActionResult;
use fret_a11y::accesskit::{Action, ActionData, TreeId, Uuid};
use fret_core::behaviors::{Layer, LayerKind, Tooltip};
use fret_core::semantics::{A11yChange, ControlSemantics, SemanticsNode, SemanticsRole as R};
use fret_core::{
    ActionId, ChangeSource, EventKind, InputEvent, NodeKind, NodeStyle, UiAction, UiTree,
};
use fret_render::Rect;

#[test]
fn native_root_revokes_actions_when_the_source_tree_changes_or_the_bridge_resets() {
    let make_tree = |action| {
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let button = box_node(&mut tree, Some(root));
        tree.set_click_action(button, Some(ActionId(action)));
        (tree, root, button)
    };
    let (mut first, root, button) = make_tree(1);
    let (mut second, next_root, next_button) = make_tree(2);
    assert_eq!((root, button), (next_root, next_button));
    assert_eq!(first.semantics_id(button), second.semantics_id(button));

    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut first, root), true);
    let original = request(&consumer, projection.id(button), Action::Click);
    assert!(matches!(
        projection.bridge.action(&mut first, original.clone()),
        ActionResult::Widget(action) if action.target == button
    ));
    assert_eq!(
        projection.bridge.action(&mut second, original.clone()),
        ActionResult::Ignored
    );

    replay(&mut consumer, projection.update(&mut second, next_root));
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(original.target_node, TreeId::ROOT)
            .is_none()
    );
    assert_eq!(
        projection.bridge.action(&mut second, original),
        ActionResult::Ignored
    );
    let swapped = request(&consumer, projection.id(next_button), Action::Click);
    assert!(matches!(
        projection.bridge.action(&mut second, swapped.clone()),
        ActionResult::Widget(action) if action.target == next_button
    ));

    projection.bridge.reset();
    assert_eq!(
        projection.bridge.action(&mut second, swapped.clone()),
        ActionResult::Ignored
    );
    replay(&mut consumer, projection.update(&mut second, next_root));
    assert_eq!(
        projection.bridge.action(&mut second, swapped.clone()),
        ActionResult::Ignored
    );
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(swapped.target_node, TreeId::ROOT)
            .is_none()
    );
    let fresh = request(&consumer, projection.id(next_button), Action::Click);
    assert!(matches!(
        projection.bridge.action(&mut second, fresh),
        ActionResult::Widget(action) if action.target == next_button
    ));
}

#[test]
fn reopening_a_retained_dialog_revokes_actions_from_the_previous_opening() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let dialog = box_node(&mut tree, None);
    let button = box_node(&mut tree, Some(dialog));
    tree.set_click_action(button, Some(ActionId(1)));
    let layer = Layer::new(dialog, LayerKind::Modal);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
        .unwrap();

    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let dialog_id = projection.id(dialog);
    let stale = request(&consumer, projection.id(button), Action::Click);
    let occupant = tree.occupant_id(button).unwrap();
    let opening = tree.layer_open_generation(dialog).unwrap();

    tree.set_click_action(button, Some(ActionId(2)));
    for update in projection.updates(&mut tree, root) {
        replay(&mut consumer, update);
    }
    assert_eq!(projection.id(button), stale.target_node);
    assert!(matches!(
        projection.bridge.action(&mut tree, stale.clone()),
        ActionResult::Widget(action) if action.target == button
    ));

    assert!(tree.close_layer(dialog));
    assert_eq!(
        projection.bridge.action(&mut tree, stale.clone()),
        ActionResult::Ignored
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
        .unwrap();
    assert!(occupant.is_live_in(&tree));
    assert_ne!(tree.layer_open_generation(dialog), Some(opening));
    assert_eq!(
        projection.bridge.action(&mut tree, stale.clone()),
        ActionResult::Ignored
    );

    replay(&mut consumer, projection.update(&mut tree, root));
    for old in [dialog_id, stale.target_node] {
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(old, TreeId::ROOT)
                .is_none()
        );
    }
    assert_eq!(
        projection.bridge.action(&mut tree, stale),
        ActionResult::Ignored
    );
    let fresh = request(&consumer, projection.id(button), Action::Click);
    assert!(matches!(
        projection.bridge.action(&mut tree, fresh),
        ActionResult::Widget(action) if action.target == button
    ));
}

#[test]
fn focus_moves_between_nested_projections_without_changing_the_focused_node() {
    let mut tree = UiTree::new();
    let outer = box_node(&mut tree, None);
    let inner = box_node(&mut tree, Some(outer));
    let target = tree
        .spawn_child(
            inner,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();

    assert!(tree.set_focus_in(outer, target));
    let mut outer_projection = Projection::new(TreeId::ROOT);
    let mut inner_projection = Projection::new(TreeId::ROOT);
    let mut outer_consumer = Tree::new(outer_projection.update(&mut tree, outer), true);
    let mut inner_consumer = Tree::new(inner_projection.update(&mut tree, inner), true);
    let focus = |consumer: &Tree| consumer.state().focus().unwrap().locate().0;
    assert_eq!(focus(&outer_consumer), outer_projection.id(target));
    assert_eq!(focus(&inner_consumer), ROOT);

    for surface in [inner, outer] {
        assert!(tree.set_focus_in(surface, target));
        assert_eq!(tree.focused(), Some(target));
        let outer_update = outer_projection.update(&mut tree, outer);
        let inner_update = inner_projection.update(&mut tree, inner);
        assert!(outer_update.nodes.is_empty() && inner_update.nodes.is_empty());
        replay(&mut outer_consumer, outer_update);
        replay(&mut inner_consumer, inner_update);
        let mut expected = [ROOT, ROOT];
        expected[usize::from(surface == inner)] = if surface == inner {
            inner_projection.id(target)
        } else {
            outer_projection.id(target)
        };
        assert_eq!([focus(&outer_consumer), focus(&inner_consumer)], expected);
    }
}

#[test]
fn projected_focus_falls_back_through_eligible_containers_before_emission() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let group = box_node(&mut tree, Some(root));
    let target = tree
        .spawn_child(
            group,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    assert!(tree.set_focus_in(root, target));
    let tree_id = TreeId(Uuid::from_u128(1));
    let mut projection = Projection::new(tree_id);
    let [window, subtree, focus]: [_; 3] = projection.updates(&mut tree, root).try_into().unwrap();
    let graft = node(&window, ROOT).children()[0];
    assert_eq!(node(&window, graft).tree_id(), Some(tree_id));
    assert_eq!((window.tree_id, window.focus), (TreeId::ROOT, ROOT));
    assert_eq!(
        (subtree.tree_id, subtree.focus),
        (tree_id, projection.id(target))
    );
    assert_eq!((focus.tree_id, focus.focus), (TreeId::ROOT, graft));
    let mut consumer = Tree::new(window, true);
    replay(&mut consumer, subtree);
    assert_eq!(
        consumer.state().focus().unwrap().locate(),
        (ROOT, TreeId::ROOT)
    );
    replay(&mut consumer, focus);
    assert_eq!(
        consumer.state().focus().unwrap().locate(),
        (projection.id(target), tree_id)
    );

    for (disabled, expected) in [
        (target, projection.id(target)),
        (group, projection.id(root)),
        (root, ROOT),
    ] {
        tree.set_control_semantics(
            disabled,
            Some(ControlSemantics {
                aria_disabled: true,
                ..Default::default()
            }),
        );
        assert_eq!(tree.focused(), Some(target));
        let update = projection.update(&mut tree, root);
        assert_eq!((update.tree_id, update.focus), (tree_id, expected));
        replay(&mut consumer, update);
        assert_eq!(
            consumer.state().focus().unwrap().locate(),
            (expected, tree_id)
        );
        assert!(projection.updates(&mut tree, root).is_empty());

        tree.set_control_semantics(disabled, None);
        replay(&mut consumer, projection.update(&mut tree, root));
        assert_eq!(
            consumer.state().focus().unwrap().locate(),
            (projection.id(target), tree_id)
        );
    }
}

#[test]
fn attaching_a_layer_to_the_projection_dirties_its_authored_parent() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let group = box_node(&mut tree, Some(root));
    let popup = box_node(&mut tree, Some(group));
    let target = tree
        .spawn_child(
            popup,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    assert!(tree.set_focus_in(root, target));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let mut stream = tree.subscribe_a11y();

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover),
    ))
    .unwrap();
    assert!(
        stream
            .pull(&tree)
            .unwrap()
            .any(|change| change == (group, A11yChange::Full))
    );
    let delta = projection.update(&mut tree, root);
    assert_eq!(delta.focus, projection.id(target));
    assert!(node(&delta, projection.id(group)).children().is_empty());
    assert_eq!(
        node(&delta, ROOT).children(),
        [root, popup].map(|id| projection.id(id))
    );
    replay(&mut consumer, delta);
}

#[test]
fn accessibility_focus_is_exposed_for_all_and_accessibility_modes() {
    use fret_core::FocusMode;

    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let modes = [
        FocusMode::None,
        FocusMode::Click,
        FocusMode::All,
        FocusMode::Accessibility,
    ];
    let targets = modes.map(|mode| {
        let target = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| style.focus_mode = mode),
            )
            .unwrap();
        tree.node_mut(target)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::Button)))
            .unwrap();
        target
    });
    let mut projection = Projection::new(TreeId::ROOT);
    let first = projection.update(&mut tree, root);
    for (mode, target) in modes.into_iter().zip(targets) {
        let eligible = matches!(mode, FocusMode::All | FocusMode::Accessibility);
        assert_eq!(
            node(&first, projection.id(target)).supports_action(Action::Focus),
            eligible
        );
        assert_eq!(
            projection.act(&mut tree, target, Action::Focus, None),
            if eligible {
                ActionResult::Handled
            } else {
                ActionResult::Ignored
            }
        );
    }
    assert_eq!(tree.focused(), Some(targets[3]));
    assert_eq!(
        projection.update(&mut tree, root).focus,
        projection.id(targets[3])
    );
}

#[test]
fn modal_scope_blocks_stale_background_requests_and_keeps_its_descendant_overlays() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let background = box_node(&mut tree, Some(root));
    let unrelated = box_node(&mut tree, None);
    let unrelated_button = box_node(&mut tree, Some(unrelated));
    tree.set_click_action(background, Some(ActionId(1)));
    tree.set_click_action(unrelated_button, Some(ActionId(2)));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(unrelated, LayerKind::Popover),
    ))
    .unwrap();
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let covered = [root, background, unrelated, unrelated_button].map(|id| projection.id(id));

    assert!(tree.trigger(background, &EventKind::Click, ChangeSource::Mouse));
    let modal = box_node(&mut tree, None);
    let anchor = box_node(&mut tree, Some(modal));
    tree.node_mut(anchor)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(R::Button).with(|sem| {
                sem.described_by = Some(background);
            })))
        })
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    let popup = box_node(&mut tree, None);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(anchor);
        }),
    ))
    .unwrap();
    let nested = box_node(&mut tree, None);
    let nested_button = box_node(&mut tree, Some(nested));
    tree.set_click_action(nested_button, Some(ActionId(3)));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        popup,
        Layer::new(nested, LayerKind::Popover),
    ))
    .unwrap();
    let other_surface = box_node(&mut tree, None);
    let foreign = box_node(&mut tree, None);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        other_surface,
        Layer::new(foreign, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(anchor);
        }),
    ))
    .unwrap();

    assert!(tree.close_layer(unrelated));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(unrelated, LayerKind::Popover),
    ))
    .unwrap();
    assert!(!tree.can_interact_in(
        root,
        unrelated_button,
        fret_core::behaviors::Interaction::Activate
    ));
    for id in [background, unrelated_button] {
        assert_eq!(
            projection.act(&mut tree, id, Action::Click, None),
            ActionResult::Ignored
        );
    }
    assert_eq!(tree.pending_actions().len(), 1);

    let opened = projection.update(&mut tree, root);
    assert!(opened.tree.is_none());
    assert_eq!(
        node(&opened, ROOT).children(),
        [modal, popup, nested].map(|id| projection.id(id))
    );
    assert!(node(&opened, projection.id(modal)).is_modal());
    assert!(
        node(&opened, projection.id(anchor))
            .described_by()
            .is_empty()
    );
    consumer.update_and_process_changes(opened, &mut IgnoreChanges);
    assert!(projection.bridge.published_id(foreign).is_none());
    for hidden in covered {
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(hidden, TreeId::ROOT)
                .is_none()
        );
    }
    assert!(
        matches!(projection.act(&mut tree, nested_button, Action::Click, None), ActionResult::Widget(request) if request.target == nested_button)
    );

    let old_nested = projection.id(nested);
    assert!(tree.close_layer(modal));
    let restored = projection.update(&mut tree, root);
    assert!(restored.tree.is_none());
    assert_eq!(
        node(&restored, ROOT).children(),
        [root, unrelated].map(|id| projection.id(id))
    );
    consumer.update_and_process_changes(restored, &mut IgnoreChanges);
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(projection.id(background), TreeId::ROOT)
            .is_some()
    );
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(old_nested, TreeId::ROOT)
            .is_none()
    );
    assert!(projection.updates(&mut tree, root).is_empty());
}

#[test]
fn mount_modal_suppresses_its_background_and_preserves_sibling_actions() {
    use std::sync::Arc;

    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let left = box_node(&mut tree, Some(root));
    let right = box_node(&mut tree, Some(root));
    let left_button = box_node(&mut tree, Some(left));
    let right_button = box_node(&mut tree, Some(right));
    let lifetime = Arc::new(());
    for (mount, button) in [(left, left_button), (right, right_button)] {
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 1)
            .unwrap();
        tree.set_click_action(button, Some(ActionId(1)));
    }
    let dialog = box_node(&mut tree, Some(left));
    let dialog_button = box_node(&mut tree, Some(dialog));
    tree.set_click_action(dialog_button, Some(ActionId(2)));
    tree.park_layer(dialog).unwrap();
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(dialog, LayerKind::Modal),
    ))
    .unwrap();
    assert_eq!(
        tree.active_modal_for(root, left_button).unwrap().root,
        dialog
    );
    assert!(tree.active_modal_for(root, right_button).is_none());
    let activate = |projection: &Projection, tree: &mut UiTree, id| {
        projection.act(tree, id, Action::Click, None)
    };
    assert_eq!(
        activate(&projection, &mut tree, left_button),
        ActionResult::Ignored
    );
    assert!(matches!(
        activate(&projection, &mut tree, right_button),
        ActionResult::Widget(request) if request.target == right_button
    ));

    let opened = projection.update(&mut tree, root);
    assert!(node(&opened, projection.id(dialog)).is_modal());
    assert!(
        opened
            .nodes
            .iter()
            .all(|(id, _)| *id != projection.id(right_button))
    );
    replay(&mut consumer, opened);
    assert!(projection.published(&consumer, left_button).is_none());
    assert!(projection.published(&consumer, right_button).is_some());
    for button in [dialog_button, right_button] {
        assert!(matches!(
            activate(&projection, &mut tree, button),
            ActionResult::Widget(request) if request.target == button
        ));
    }

    assert!(tree.close_layer(dialog));
    replay(&mut consumer, projection.update(&mut tree, root));
    assert!(projection.published(&consumer, dialog).is_none());
    assert!(projection.published(&consumer, left_button).is_some());
    assert!(projection.published(&consumer, right_button).is_some());
}

#[test]
fn native_and_grafted_focus_follow_window_activation() {
    for tree_id in [TreeId::ROOT, TreeId(Uuid::from_u128(1))] {
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let target = box_node(&mut tree, Some(root));
        tree.node_mut(target)
            .and_then(|mut node| {
                node.edit_style(|style| style.focus_mode = fret_core::FocusMode::All)
            })
            .unwrap();
        assert!(tree.set_focus_in(root, target));
        let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
        let mut projection = Projection::new(tree_id);
        let mut initial = projection.updates(&mut tree, root).into_iter();
        let native = initial.next().unwrap();
        assert_eq!((native.tree_id, native.focus), (TreeId::ROOT, ROOT));
        let metadata = native.tree.as_ref().unwrap();
        assert_eq!(metadata.toolkit_name.as_deref(), Some("Fret"));
        assert_eq!(
            metadata.toolkit_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        let graft = (tree_id != TreeId::ROOT).then(|| node(&native, ROOT).children()[0]);
        let mut consumer = Tree::new(native, true);
        if graft.is_some() {
            let subtree = initial.next().unwrap();
            assert_eq!((subtree.tree_id, subtree.focus), (tree_id, ROOT));
            assert_eq!(
                subtree.tree.as_ref().unwrap().toolkit_name.as_deref(),
                Some("Fret")
            );
            consumer.update_and_process_changes(subtree, &mut IgnoreChanges);
        }
        assert!(initial.next().is_none());
        assert_eq!(
            consumer.state().focus().unwrap().locate(),
            (ROOT, TreeId::ROOT)
        );

        for active in [true, false, true] {
            let _ = tree.dispatch(root, InputEvent::WindowFocus(active), Default::default());
            let updates = projection.updates(&mut tree, root);
            let focus = if active { projection.id(target) } else { ROOT };
            if let Some(graft) = graft {
                let [first, second] = updates.as_slice() else {
                    panic!("expected native and graft updates");
                };
                let native = (TreeId::ROOT, if active { graft } else { ROOT });
                let subtree = (tree_id, focus);
                let expected = if active {
                    [subtree, native]
                } else {
                    [native, subtree]
                };
                assert_eq!(
                    [(first.tree_id, first.focus), (second.tree_id, second.focus)],
                    expected
                );
            } else {
                let [only] = updates.as_slice() else {
                    panic!("expected one native update");
                };
                assert_eq!((only.tree_id, only.focus), (TreeId::ROOT, focus));
            }
            for update in updates {
                assert!(update.tree.is_none());
                consumer.update_and_process_changes(update, &mut IgnoreChanges);
            }
            assert_eq!(tree.focused(), Some(target));
            assert_eq!(
                consumer.state().focus().unwrap().locate(),
                (focus, if active { tree_id } else { TreeId::ROOT })
            );
            assert!(projection.updates(&mut tree, root).is_empty());
        }

        tree.rotate_semantic_ids(root);
        let delta = projection.update(&mut tree, root);
        let new_root = projection.id(root);
        let new_focus = projection.id(target);
        assert_eq!(delta.tree_id, tree_id);
        assert_eq!(node(&delta, ROOT).children(), [new_root]);
        assert_eq!(delta.focus, new_focus);
        consumer.update_and_process_changes(delta, &mut IgnoreChanges);
        assert_eq!(
            consumer.state().focus().unwrap().locate(),
            (new_focus, tree_id)
        );
    }
}

#[test]
fn context_menu_blur_and_tooltip_actions_stay_in_the_projected_surface() {
    let mut tree = UiTree::new();
    let window = box_node(&mut tree, None);
    let layer = box_node(&mut tree, None);
    let surface = box_node(&mut tree, Some(layer));
    let anchor = box_node(&mut tree, Some(surface));
    let tooltip = box_node(&mut tree, None);
    tree.node_mut(anchor)
        .and_then(|mut node| node.edit_style(|style| style.focus_mode = fret_core::FocusMode::All))
        .unwrap();
    tree.node_mut(surface)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 100.0, 90.0)))
        .unwrap();
    tree.node_mut(anchor)
        .and_then(|mut node| node.set_bounds(Rect::new(10.0, 10.0, 50.0, 20.0)))
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        window,
        Layer::new(layer, LayerKind::Popover),
    ))
    .unwrap();
    tree.set_event_actions(layer, &[(EventKind::ContextMenu, ActionId(1))]);
    tree.set_tooltip(anchor, Some(Tooltip::new(tooltip)))
        .unwrap();

    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, surface);
    for action in [
        Action::Focus,
        Action::Blur,
        Action::ShowTooltip,
        Action::HideTooltip,
    ] {
        assert!(node(&initial, projection.id(anchor)).supports_action(action));
    }
    assert_eq!(
        projection.act(&mut tree, anchor, Action::ShowContextMenu, None),
        ActionResult::Ignored
    );
    assert_eq!(
        projection.act(&mut tree, anchor, Action::Blur, None),
        ActionResult::Ignored
    );
    assert!(tree.pending_actions().is_empty());

    tree.set_event_actions(surface, &[(EventKind::ContextMenu, ActionId(2))]);
    // The inherited capability already exists. Only its local routing changed.
    assert!(node(&initial, projection.id(surface)).supports_action(Action::ShowContextMenu));
    assert!(projection.updates(&mut tree, surface).is_empty());
    assert_eq!(
        projection.act(
            &mut tree,
            anchor,
            Action::ShowContextMenu,
            Some(ActionData::NumericValue(0.0))
        ),
        ActionResult::Ignored
    );
    assert!(tree.pending_actions().is_empty());
    assert_eq!(
        projection.act(&mut tree, anchor, Action::ShowContextMenu, None),
        ActionResult::Handled
    );
    assert!(
        matches!(tree.drain_actions().collect::<Vec<_>>().as_slice(), [UiAction::Trigger {
        source, action: ActionId(2), source_kind: ChangeSource::Programmatic, ..
    }] if *source == surface)
    );

    assert_eq!(
        projection.act(&mut tree, anchor, Action::Focus, None),
        ActionResult::Handled
    );
    assert_eq!(
        projection.act(&mut tree, anchor, Action::ShowTooltip, None),
        ActionResult::Handled
    );
    assert_eq!(tree.layer_surface(tooltip), Some(surface));
    let opened = projection.update(&mut tree, surface);
    assert_eq!(opened.focus, projection.id(anchor));
    assert_eq!(
        node(&opened, ROOT).children(),
        [surface, tooltip].map(|id| projection.id(id))
    );
    assert_eq!(
        projection.act(&mut tree, anchor, Action::Blur, None),
        ActionResult::Handled
    );
    assert_eq!(tree.focused(), None);
    assert_eq!(projection.update(&mut tree, surface).focus, ROOT);
    assert_eq!(
        projection.act(&mut tree, anchor, Action::HideTooltip, None),
        ActionResult::Handled
    );
    assert!(!tree.layers().contains(tooltip));
    let hidden = projection.update(&mut tree, surface);
    assert_eq!(node(&hidden, ROOT).children(), [projection.id(surface)]);

    assert!(tree.remove_subtree(anchor));
    assert_eq!(
        projection.act(&mut tree, anchor, Action::ShowTooltip, None),
        ActionResult::Ignored
    );
}
