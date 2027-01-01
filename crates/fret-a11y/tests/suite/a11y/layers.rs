use crate::fixtures::{
    IgnoreChanges, access_id, contains, node, request, spawn_box, spawn_input, update, window_id,
};
use accesskit_consumer::Tree;
use fret_a11y::accesskit::{
    Action, ActionData, Affine, NodeId as AccessId, Role, TreeId, TreeUpdate, Uuid,
};
use fret_a11y::{Accessibility, ActionResult, GraftTarget};
use fret_core::behaviors::{Layer, LayerKind};
use fret_core::layout::Display;
use fret_core::semantics::{SemanticsFlags, SemanticsNode, SemanticsRole};
use fret_core::text::TextLayoutCache;
use fret_core::{NodeKind, NodeStyle, UiTree};
use fret_render::Rect;

#[test]
fn layers_are_not_published_while_their_surface_is_hidden_or_disabled() {
    for (display, flags) in [
        (Display::None, SemanticsFlags::empty()),
        (Display::Flex, SemanticsFlags::HIDDEN),
        (Display::Flex, SemanticsFlags::DISABLED),
    ] {
        let mut tree = UiTree::new();
        let root = spawn_box(&mut tree);
        let popup = spawn_box(&mut tree);
        let item = spawn_input(&mut tree, popup, "inside");
        tree.node_mut(root)
            .and_then(|mut node| node.edit_style(|style| style.display = display))
            .unwrap();
        tree.node_mut(root)
            .and_then(|mut node| {
                node.set_semantics(Some(
                    SemanticsNode::default().with(|node| node.flags = flags),
                ))
            })
            .unwrap();
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(popup, LayerKind::Modal),
        ))
        .unwrap();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut text = TextLayoutCache::new();

        let unavailable = update(&mut bridge, &tree, root, &mut text);
        assert!(!contains(&bridge, &unavailable, popup) && !contains(&bridge, &unavailable, item));
        assert_eq!(unavailable.focus, AccessId(0));
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, item, Action::Focus, None)),
            ActionResult::Ignored
        );

        tree.node_mut(root)
            .and_then(|mut node| node.edit_style(|style| style.display = Display::Flex))
            .unwrap();
        tree.node_mut(root)
            .and_then(|mut node| node.set_semantics(None))
            .unwrap();
        let available = update(&mut bridge, &tree, root, &mut text);
        assert!(contains(&bridge, &available, popup) && contains(&bridge, &available, item));
    }
}

#[test]
fn an_open_layer_inherits_privacy_from_its_physical_owner() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let owner = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let popup = tree
        .spawn_child(owner, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(popup)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|sem| sem.label = Some("private panel".into())),
            ))
        })
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover),
    ))
    .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let initial = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&initial, access_id(&bridge, popup)).label(),
        Some("private panel")
    );

    tree.node_mut(owner)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|sem| sem.flags = SemanticsFlags::SECRET),
            ))
        })
        .unwrap();
    let redacted = update(&mut bridge, &tree, root, &mut text);
    assert!(
        contains(&bridge, &redacted, popup),
        "the layer must lose its old public label"
    );
    assert_eq!(node(&redacted, access_id(&bridge, popup)).label(), None);

    tree.node_mut(owner)
        .and_then(|mut node| node.set_semantics(None))
        .unwrap();
    let restored = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&restored, access_id(&bridge, popup)).label(),
        Some("private panel")
    );
}

#[test]
fn an_unblocking_popover_accepts_accesskit_actions_above_a_trapped_modal_or_menu() {
    use fret_core::behaviors::FocusScope;

    for kind in [LayerKind::Modal, LayerKind::Menu] {
        let mut tree = UiTree::new();
        let root = spawn_box(&mut tree);
        let background = spawn_input(&mut tree, root, "background");
        let modal = spawn_box(&mut tree);
        let blocked = spawn_input(&mut tree, modal, "behind");
        tree.set_focus_scope(
            modal,
            Some(FocusScope {
                trap: true,
                ..Default::default()
            }),
        );
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(modal, kind).with(|layer| {
                layer.block_shortcuts = true;
            }),
        ))
        .unwrap();
        assert_eq!(tree.focused(), Some(blocked));
        let popover = spawn_box(&mut tree);
        let editor = spawn_input(&mut tree, popover, "front");
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(popover, LayerKind::Popover).with(|layer| {
                layer.anchor = Some(blocked);
            }),
        ))
        .unwrap();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
        assert_eq!(
            bridge.action(&mut tree, request(&bridge, editor, Action::Focus, None)),
            ActionResult::Handled
        );
        assert_eq!(tree.focused(), Some(editor));
        assert!(tree.is_text_editing(editor));
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    editor,
                    Action::SetValue,
                    Some(ActionData::Value("new".into()))
                )
            ),
            ActionResult::TextEdited(editor)
        );
        assert_eq!(tree.kind(editor), Some(&NodeKind::Text("new".into())));
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    background,
                    Action::SetValue,
                    Some(ActionData::Value("unexpected".into()))
                )
            ),
            ActionResult::Ignored
        );
        assert_eq!(
            tree.kind(background),
            Some(&NodeKind::Text("background".into()))
        );
        assert!(tree.close_layer(popover));
        assert_eq!(tree.focused(), Some(blocked));
    }
}

#[test]
fn detached_modal_enters_and_leaves_the_native_root() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let dialog = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, dialog, "modal");
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut text);
    assert!(!contains(&bridge, &first, dialog));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(dialog, LayerKind::Modal).with(|layer| {
            layer.block_shortcuts = true;
        }),
    ))
    .unwrap();
    let opened = update(&mut bridge, &tree, root, &mut text);
    let window = window_id(&first);
    assert_eq!(
        node(&opened, window).children(),
        &[access_id(&bridge, dialog)]
    );
    assert!(node(&opened, access_id(&bridge, dialog)).is_modal());
    assert_eq!(opened.focus, access_id(&bridge, input));
    assert!(tree.close_layer(dialog));
    let closed = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&closed, window).children(),
        &[access_id(&bridge, root)]
    );
    assert_eq!(closed.focus, window);
    assert!(!contains(&bridge, &closed, dialog) && !contains(&bridge, &closed, input));
}

#[test]
fn submenu_layers_follow_their_logical_menu_item_in_incremental_updates() {
    use fret_core::{
        Transform2d,
        behaviors::{Placement, PlacementTarget},
        layout::{LayoutPass, Length, ViewportMetrics},
        semantics::ControlSemantics,
    };

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let dialog = spawn_box(&mut tree);
    let menu = spawn_box(&mut tree);
    let trigger = spawn_box(&mut tree);
    let submenu = spawn_box(&mut tree);
    let item = spawn_input(&mut tree, submenu, "submenu item");
    tree.append_child(menu, trigger).unwrap();
    tree.append_child(trigger, submenu).unwrap();
    tree.park_layer(submenu).unwrap();
    let set_role = |tree: &mut UiTree, id, role| {
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(role).with(|sem| {
                if id == trigger {
                    sem.controls = vec![submenu];
                }
            })))
            .unwrap();
    };
    set_role(&mut tree, menu, SemanticsRole::Menu);
    set_role(&mut tree, submenu, SemanticsRole::Menu);
    set_role(&mut tree, trigger, SemanticsRole::MenuItem);
    for id in [dialog, menu, trigger, submenu] {
        tree.node_mut(id)
            .unwrap()
            .edit_style(|style| {
                style.width = Length::Px(80.0);
                style.height = Length::Px(60.0);
            })
            .unwrap();
    }
    tree.node_mut(trigger)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 2.0],
            ..Default::default()
        })
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(dialog, LayerKind::Modal),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(menu, LayerKind::Menu).with(|layer| layer.parent_layer = Some(dialog)),
    ))
    .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    let viewport = ViewportMetrics::new([320.0, 240.0]);
    tree.layout(LayoutPass::new(viewport));
    let initial = update(&mut bridge, &tree, root, &mut text);
    let window = window_id(&initial);
    let mut consumer = Tree::new(initial, true);
    let submenu_layer = Layer::new(submenu, LayerKind::Menu).with(|layer| {
        layer.parent_layer = Some(menu);
        layer.anchor = Some(trigger);
        layer.placement = Some(Placement::default());
        layer.placement_target = Some(PlacementTarget::Point([120.0, 80.0]));
        layer.initial_focus = Some(item);
    });
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        submenu_layer,
    ))
    .unwrap();
    tree.layout(LayoutPass::new(viewport));

    let opened = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(opened.focus, access_id(&bridge, item));
    assert_eq!(
        node(&opened, window).children(),
        [dialog, menu].map(|id| access_id(&bridge, id))
    );
    assert_eq!(
        node(&opened, access_id(&bridge, trigger)).children(),
        [access_id(&bridge, submenu)]
    );
    assert_eq!(
        node(&opened, access_id(&bridge, trigger)).controls(),
        [access_id(&bridge, submenu)]
    );
    consumer.update_and_process_changes(opened, &mut IgnoreChanges);
    let popup = consumer
        .state()
        .node_by_tree_local_id(access_id(&bridge, submenu), TreeId::ROOT)
        .unwrap();
    assert_eq!(
        popup.parent().unwrap().locate().0,
        access_id(&bridge, trigger)
    );
    let rect = tree.visual_bounds(submenu).unwrap();
    assert_eq!(
        popup.bounding_box(),
        Some(fret_a11y::accesskit::Rect::new(
            f64::from(rect.x),
            f64::from(rect.y),
            f64::from(rect.x + rect.width),
            f64::from(rect.y + rect.height),
        ))
    );

    set_role(&mut tree, trigger, SemanticsRole::Group);
    let reparented = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(reparented.focus, access_id(&bridge, item));
    assert!(!contains(&bridge, &reparented, item));
    consumer.update_and_process_changes(reparented, &mut IgnoreChanges);
    let popup = consumer
        .state()
        .node_by_tree_local_id(access_id(&bridge, submenu), TreeId::ROOT)
        .unwrap();
    assert_eq!(popup.parent().unwrap().locate().0, access_id(&bridge, menu));

    set_role(&mut tree, trigger, SemanticsRole::MenuItem);
    let restored = update(&mut bridge, &tree, root, &mut text);
    consumer.update_and_process_changes(restored, &mut IgnoreChanges);

    tree.set_control_semantics(
        trigger,
        Some(ControlSemantics {
            role: SemanticsRole::MenuItem,
            aria_disabled: true,
            controls: vec![submenu],
            ..Default::default()
        }),
    );
    assert_eq!(tree.focused(), Some(item));
    let disabled_ancestor = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(disabled_ancestor.focus, access_id(&bridge, menu));
    consumer.update_and_process_changes(disabled_ancestor, &mut IgnoreChanges);

    let submenu_id = access_id(&bridge, submenu);
    assert!(tree.close_layer(submenu));
    let closed = update(&mut bridge, &tree, root, &mut text);
    assert!(
        node(&closed, access_id(&bridge, trigger))
            .children()
            .is_empty()
    );
    assert!(
        node(&closed, access_id(&bridge, trigger))
            .controls()
            .is_empty()
    );
    consumer.update_and_process_changes(closed, &mut IgnoreChanges);
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(submenu_id, TreeId::ROOT)
            .is_none()
    );
}

#[test]
fn mapped_native_and_grafted_envelopes_use_content_scale_and_origin() {
    use fret_core::{UiScalePolicy, UiScaleSnap, layout::LayoutPass};

    for (policy, top) in [
        (
            UiScalePolicy::ContainAspect {
                reference: [320.0, 180.0],
            },
            75.0,
        ),
        (
            UiScalePolicy::MatchReference {
                reference: [320.0, 180.0],
                match_height: 0.0,
            },
            0.0,
        ),
    ] {
        let dpi = 1.5;
        let mapping = policy.resolve(
            [800.0, 600.0],
            dpi,
            1.0,
            UiScaleSnap::Continuous,
            Default::default(),
        );
        let mut tree = UiTree::new();
        let root = spawn_box(&mut tree);
        tree.layout(
            LayoutPass::new(mapping.into())
                .with_mapping(mapping)
                .for_root(root, Default::default()),
        );
        let mut text = TextLayoutCache::new();
        for tree_id in [TreeId::ROOT, TreeId(Uuid::from_u128(1))] {
            let mut bridge = Accessibility::default();
            bridge.set_active(true);
            let target = GraftTarget::new(tree_id, f64::from(dpi));
            let updates = bridge.update(&tree, root, &mut text, target);
            let native = &updates[0];
            assert_eq!(native.tree_id, TreeId::ROOT);
            assert_eq!(
                node(native, window_id(native)).transform(),
                Some(&Affine::new([2.5, 0.0, 0.0, 2.5, 0.0, top]))
            );
            let only_dpi_changed = GraftTarget::new(target.tree_id, 3.0);
            assert!(
                bridge
                    .update(&tree, root, &mut text, only_dpi_changed)
                    .is_empty()
            );
        }
    }
}

#[test]
fn native_root_grafts_a_logical_surface_before_focusing_it() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "floating");
    tree.set_focus(Some(input));
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let tree_id = TreeId(Uuid::from_u128(1));
    let target = GraftTarget::new(tree_id, 2.0);
    let [native, subtree, focus]: [TreeUpdate; 3] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();
    let native_root = window_id(&native);
    let window = node(&native, native_root);
    let &[graft] = window.children() else {
        panic!("expected a graft")
    };
    assert_eq!((native.tree_id, native.focus), (TreeId::ROOT, native_root));
    assert_eq!(window.role(), Role::Window);
    assert_eq!(window.transform(), Some(&Affine::scale(2.0)));
    assert_eq!(node(&native, graft).tree_id(), Some(tree_id));
    assert!(node(&native, graft).children().is_empty());
    assert_eq!(
        (subtree.tree_id, subtree.focus),
        (tree_id, access_id(&bridge, input))
    );
    assert_eq!(
        node(&subtree, window_id(&subtree)).children(),
        &[access_id(&bridge, root)]
    );
    assert_eq!((focus.tree_id, focus.focus), (TreeId::ROOT, graft));
    assert!(focus.tree.is_none() && focus.nodes.is_empty());
    let mut consumer = Tree::new(native, true);
    consumer.update_and_process_changes(subtree, &mut IgnoreChanges);
    assert_eq!(
        consumer.state().focus().unwrap().locate(),
        (native_root, TreeId::ROOT)
    );
    consumer.update_and_process_changes(focus, &mut IgnoreChanges);
    assert_eq!(
        consumer.state().focus().unwrap().locate(),
        (access_id(&bridge, input), tree_id)
    );

    tree.node_mut(input)
        .and_then(|mut node| node.set_bounds(Rect::new(4.0, 6.0, 80.0, 20.0)))
        .unwrap();
    let [delta]: [TreeUpdate; 1] = bridge
        .update(&tree, root, &mut text, target)
        .try_into()
        .unwrap();
    assert_eq!(delta.tree_id, tree_id);
    assert!(delta.tree.is_none());
    assert!(contains(&bridge, &delta, input));
    consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    let [scaled]: [TreeUpdate; 1] = bridge
        .update(
            &tree,
            root,
            &mut text,
            GraftTarget::new(target.tree_id, 3.0),
        )
        .try_into()
        .unwrap();
    assert_eq!(scaled.tree_id, TreeId::ROOT);
    consumer.update_and_process_changes(scaled, &mut IgnoreChanges);
    let focused = consumer.state().focus().unwrap();
    assert_eq!(focused.locate(), (access_id(&bridge, input), tree_id));
    assert_eq!(
        focused.bounding_box(),
        Some(accesskit::Rect::new(12.0, 18.0, 252.0, 78.0))
    );

    let replacement_id = TreeId(Uuid::from_u128(2));
    let [new_native, new_subtree, new_focus]: [TreeUpdate; 3] = bridge
        .update(
            &tree,
            root,
            &mut text,
            GraftTarget::new(replacement_id, 2.0),
        )
        .try_into()
        .unwrap();
    assert_eq!(new_native.focus, native_root);
    assert_eq!(node(&new_native, graft).tree_id(), Some(replacement_id));
    assert_eq!(new_subtree.tree_id, replacement_id);
    for update in [new_native, new_subtree, new_focus] {
        consumer.update_and_process_changes(update, &mut IgnoreChanges);
    }
    assert_eq!(
        consumer.state().focus().unwrap().locate(),
        (access_id(&bridge, input), replacement_id)
    );
    let mut stale = request(&bridge, input, Action::Focus, None);
    stale.target_tree = tree_id;
    assert_eq!(bridge.action(&mut tree, stale), ActionResult::Ignored);
}

#[test]
fn virtual_menu_owns_the_open_submenu_while_its_anchor_is_filtered() {
    use fret_a11y::{VirtualItem, VirtualViewport};
    use fret_core::behaviors::OpenPresentation;
    for budget in [None, std::num::NonZeroUsize::new(1)] {
        let mut tree = UiTree::new();
        let [root, menu, trigger, submenu] = std::array::from_fn(|_| spawn_box(&mut tree));
        tree.append_child(menu, trigger).unwrap();
        tree.append_child(trigger, submenu).unwrap();
        tree.park_layer(submenu).unwrap();
        for (id, role) in [
            (menu, SemanticsRole::Menu),
            (trigger, SemanticsRole::MenuItem),
            (submenu, SemanticsRole::Menu),
        ] {
            tree.node_mut(id)
                .unwrap()
                .set_semantics(Some(SemanticsNode::new(role)))
                .unwrap();
        }
        tree.open_presentation(OpenPresentation::surface(
            root,
            Layer::new(menu, LayerKind::Menu),
        ))
        .unwrap();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        bridge.set_frame_node_budget(budget);
        let mut text = TextLayoutCache::new();
        let stage = |bridge: &mut Accessibility, tree: &UiTree, visible| {
            bridge.set_virtual_viewport(tree, VirtualViewport::new(menu, 1, visible), |_| {
                Some(VirtualItem::new("trigger", Some(trigger)))
            });
        };
        stage(&mut bridge, &tree, 0..0);
        let mut consumer = Tree::new(update(&mut bridge, &tree, root, &mut text), true);
        tree.open_presentation(OpenPresentation::surface(
            root,
            Layer::new(submenu, LayerKind::Menu).with(|layer| {
                layer.parent_layer = Some(menu);
                layer.anchor = Some(trigger);
            }),
        ))
        .unwrap();
        for visible in [false, true, false, true] {
            stage(&mut bridge, &tree, 0..usize::from(visible));
            consumer.update_and_process_changes(
                update(&mut bridge, &tree, root, &mut text),
                &mut IgnoreChanges,
            );
            let popup = consumer
                .state()
                .node_by_tree_local_id(access_id(&bridge, submenu), TreeId::ROOT)
                .unwrap();
            let parent = if visible { trigger } else { menu };
            assert_eq!(
                popup.parent().unwrap().locate().0,
                access_id(&bridge, parent)
            );
            assert_eq!(bridge.published_id(trigger).is_some(), visible);
            assert!(!bridge.has_pending_projection());
        }
    }
}
