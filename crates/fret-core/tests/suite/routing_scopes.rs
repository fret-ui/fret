use fret_core::behaviors::{Layer, LayerKind};
use fret_core::{InputRoutePolicy, NodeId, NodeKind, NodeStyle, PopupHopCredential, UiTree};
use std::sync::Arc;

fn child(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
        .unwrap()
}

#[test]
fn scope_generations_follow_boundary_and_occupant_lifetimes() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let branch = child(&mut tree, surface);
    let surface_id = tree.register_surface_scope(surface).unwrap();
    let stack_id = tree
        .set_active_stack_scope(branch, Some(InputRoutePolicy::UiOnly))
        .unwrap();
    assert_eq!(
        tree.scope_record(stack_id).unwrap().logical_parent,
        Some(surface_id)
    );
    assert_eq!(
        tree.set_active_stack_scope(branch, Some(InputRoutePolicy::EngineOnly)),
        Some(stack_id)
    );

    let epoch = tree.retire_occupant(branch).unwrap();
    assert!(tree.scope_record(stack_id).is_none());
    assert_eq!(tree.nearest_scope(branch), Some(surface_id));
    let rebound = tree
        .set_active_stack_scope(branch, Some(InputRoutePolicy::UiThenEngine))
        .unwrap();
    assert_ne!(rebound, stack_id);
    assert!(tree.scope_tree().get(stack_id).is_none());
    assert_eq!(tree.scope_record(rebound).unwrap().occupant, epoch);

    assert!(tree.remove_subtree(branch));
    assert!(tree.scope_tree().get(rebound).is_none());
    assert_eq!(tree.nearest_scope(branch), None);
    assert_eq!(tree.nearest_scope(surface), Some(surface_id));
}

#[test]
fn popup_hops_follow_the_modal_opener_chain_and_each_opening() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let pane = child(&mut tree, surface);
    let lease = Arc::new(());
    tree.set_mount_interaction_limits(pane, Arc::downgrade(&lease), 4, 4)
        .unwrap();

    let underlay_opener = child(&mut tree, pane);
    let sibling = child(&mut tree, pane);
    let sibling_item = child(&mut tree, sibling);
    let popover = |root, opener| {
        Layer::new(root, LayerKind::Popover).with(|layer| layer.anchor = Some(opener))
    };
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        popover(sibling, underlay_opener),
    ))
    .unwrap();
    let sibling_hop = tree.popup_hop_credential(surface, sibling).unwrap();
    assert!(tree.validate_popup_hop(sibling_hop));

    let modal = child(&mut tree, pane);
    let p_opener = child(&mut tree, modal);
    let p = child(&mut tree, pane);
    let q_opener = child(&mut tree, p);
    let q = child(&mut tree, pane);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert!(!tree.validate_popup_hop(sibling_hop));
    assert!(!tree.popup_opener_is_authorized(surface, tree.occupant_id(sibling_item).unwrap()));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        popover(p, p_opener),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        popover(q, q_opener),
    ))
    .unwrap();
    let p_hop = tree.popup_hop_credential(surface, p).unwrap();
    let q_hop = tree.popup_hop_credential(surface, q).unwrap();
    assert_eq!(p_hop.logical_opener(), tree.occupant_id(p_opener).unwrap());
    assert_eq!(q_hop.logical_opener(), tree.occupant_id(q_opener).unwrap());
    assert!(tree.validate_popup_hop(p_hop));
    assert!(tree.validate_popup_hop(q_hop));
    assert!(!tree.validate_popup_hop(PopupHopCredential::new(
        q_hop.presented(),
        q_hop.tree(),
        q_hop.surface_root(),
        tree.occupant_id(sibling_item).unwrap(),
        q_hop.opening_generation()
    )));
    assert!(!tree.validate_popup_hop(PopupHopCredential::new(
        false,
        q_hop.tree(),
        q_hop.surface_root(),
        q_hop.logical_opener(),
        q_hop.opening_generation()
    )));

    assert!(tree.close_layer(q));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        popover(q, q_opener),
    ))
    .unwrap();
    let reopened = tree.popup_hop_credential(surface, q).unwrap();
    assert_ne!(q_hop.opening_generation(), reopened.opening_generation());
    assert_eq!(q_hop.logical_opener(), reopened.logical_opener());
    assert!(!tree.validate_popup_hop(q_hop));
    assert!(tree.validate_popup_hop(reopened));

    // Retiring the modal's opener immediately closes the detached popup chain and
    // invalidates every hop credential in it.
    assert_ne!(
        tree.retire_occupant(p_opener),
        Some(p_hop.logical_opener().epoch())
    );
    assert_eq!(tree.layer_open_generation(p), None);
    assert_eq!(tree.layer_open_generation(q), None);
    assert!(!tree.validate_popup_hop(p_hop));
    assert!(!tree.validate_popup_hop(reopened));
}

#[test]
fn moving_the_opener_out_of_a_modal_retires_its_popup_chain() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let modal = child(&mut tree, surface);
    let opener = child(&mut tree, modal);
    let p = child(&mut tree, surface);
    let q = child(&mut tree, surface);
    let item = child(&mut tree, q);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    for (popup, opener) in [(p, opener), (q, p)] {
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(popup, LayerKind::Popover).with(|layer| layer.anchor = Some(opener)),
        ))
        .unwrap();
    }
    let hop = tree.popup_hop_credential(surface, q).unwrap();
    assert!(tree.modal_allows(surface, item));

    tree.append_child(surface, opener).unwrap();
    assert!(tree.layers().contains(modal));
    assert!(!tree.layers().contains(p));
    assert!(!tree.layers().contains(q));
    assert!(!tree.modal_allows(surface, item));
    assert!(!tree.validate_popup_hop(hop));
}
