use std::path::PathBuf;

use fret_core::behaviors::{Layer, LayerKind};
use fret_core::input::{DragKindId, DropTarget};
use fret_core::{InputEvent, NodeKind, NodeStyle, PseudoState, UiAction, UiTree};
use fret_render::Rect;

#[test]
fn external_file_hover_moves_and_clears_and_drop_rechecks_the_live_target() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let first = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let final_zone = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let label = tree
        .spawn_child(first, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(root)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 180.0, 40.0)))
        .unwrap();
    tree.node_mut(first)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 40.0, 40.0)))
        .unwrap();
    tree.node_mut(final_zone)
        .and_then(|mut node| node.set_bounds(Rect::new(50.0, 0.0, 40.0, 40.0)))
        .unwrap();
    tree.node_mut(label)
        .and_then(|mut node| node.set_bounds(Rect::new(2.0, 2.0, 20.0, 20.0)))
        .unwrap();
    let zone = DropTarget {
        accepts: [DragKindId::EXTERNAL_FILES].into_iter().collect(),
        zones: Default::default(),
        allow_ui_descendant: false,
    };
    tree.set_drop_target(first, Some(zone.clone()));
    tree.set_drop_target(final_zone, Some(zone));
    let paths = [
        PathBuf::from("第一张.png"),
        PathBuf::from("animated scene.fret"),
    ];
    let mut messages = tree.subscribe_a11y_announcements(root);
    for _ in 0..2 {
        assert_eq!(tree.external_file_target(root, [5.0, 5.0]), Some(first));
        assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
        assert!(messages.pull(&tree).is_empty());
    }
    for (path, rejected) in [("photos.png", None), ("photos.png/", Some("true"))] {
        let event = InputEvent::ExternalFileHover {
            paths: vec![path.into()],
            point: [5.0, 5.0],
        };
        assert_eq!(
            tree.dispatch(root, event, Default::default()).target,
            Some(first)
        );
        assert_eq!(tree.state_attr(first, "data-drop-rejected"), rejected);
        assert_eq!(messages.pull(&tree).len(), 1);
    }
    let hover = || InputEvent::ExternalFileHover {
        paths: paths.to_vec(),
        point: [5.0, 5.0],
    };
    assert_eq!(
        tree.dispatch(root, hover(), Default::default()).target,
        Some(first)
    );
    assert!(tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    assert_eq!(messages.pull(&tree).len(), 1);
    assert_eq!(
        tree.external_file_target(root, [60.0, 5.0]),
        Some(final_zone)
    );
    assert!(tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    assert!(messages.pull(&tree).is_empty());
    assert!(tree.pending_actions().is_empty());
    assert!(
        tree.dispatch(root, InputEvent::ExternalFileLeave, Default::default())
            .consumed
    );
    assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));

    let _ = tree.dispatch(root, hover(), Default::default());
    tree.set_active_stack_scope(first, Some(fret_core::InputRoutePolicy::EngineOnly));
    assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    tree.set_active_stack_scope(first, None);
    tree.reconcile_pointer_hover(root);
    assert!(tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    let drop = |x| InputEvent::ExternalFileDrop {
        paths: paths.to_vec(),
        point: [x, 5.0],
    };
    assert!(
        tree.dispatch(root, drop(5.0), Default::default())
            .target
            .is_none()
    );
    assert!(tree.pending_actions().is_empty());
    assert!(tree.close_layer(modal));

    let _ = tree.dispatch(root, hover(), Default::default());
    tree.set_pseudo_state(first, PseudoState::DISABLED, true);
    assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    assert!(
        tree.dispatch(root, drop(5.0), Default::default())
            .target
            .is_none()
    );
    assert!(tree.pending_actions().is_empty());
    tree.set_pseudo_state(first, PseudoState::DISABLED, false);
    let _ = tree.dispatch(root, hover(), Default::default());
    assert_eq!(
        tree.dispatch(root, drop(60.0), Default::default()).target,
        Some(final_zone)
    );
    assert!(!tree.pseudo_state(first).contains(PseudoState::DRAG_OVER));
    assert!(
        !tree
            .pseudo_state(final_zone)
            .contains(PseudoState::DRAG_OVER)
    );
    assert_eq!(
        tree.drain_actions().collect::<Vec<_>>(),
        [UiAction::ExternalFileDrop {
            target: final_zone,
            paths: paths.to_vec(),
            surface: tree.surface_origin(root),
        }]
    );
}

#[test]
fn external_mime_negotiation_observes_live_eligibility_without_hover() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let target = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let bounds = Rect::new(0.0, 0.0, 50.0, 50.0);
    for id in [root, target] {
        tree.node_mut(id).unwrap().set_bounds(bounds).unwrap();
    }
    tree.set_drop_target(
        target,
        Some(DropTarget {
            accepts: [DragKindId::EXTERNAL_FILES].into_iter().collect(),
            zones: Default::default(),
            allow_ui_descendant: false,
        }),
    );
    let channel = tree.intern_state_attr_channel("test");
    tree.set_state_attr(
        target,
        channel,
        "data-accept",
        Some("text/PLAIN; charset=utf-8, image/*"),
    );
    let probe = |tree: &UiTree, types: &[&str]| tree.accepts_external_mime(root, [5.0; 2], types);
    assert_eq!(probe(&tree, &["Text/plain; charset=UTF-8"]), Some(target));
    assert_eq!(probe(&tree, &["audio/mpeg", "IMAGE/png"]), Some(target));
    assert_eq!(probe(&tree, &["text/html", "image/*", "image/"]), None);
    tree.set_state_attr(target, channel, "data-multiple", Some("false"));
    let offer = fret_core::ExternalDragOffer::new()
        .with_mime("image/png")
        .with_file_count(2);
    assert_eq!(tree.accepts_external_offer(root, [5.0; 2], &offer), None);
    assert!(tree.pending_actions().is_empty());
    assert!(!tree.pseudo_state(target).contains(PseudoState::DRAG_OVER));
    tree.set_pseudo_state(target, PseudoState::DISABLED, true);
    assert_eq!(probe(&tree, &["image/png"]), None);
    tree.set_pseudo_state(target, PseudoState::DISABLED, false);
    assert_eq!(probe(&tree, &["image/png"]), Some(target));
    let cover = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.node_mut(cover).unwrap().set_bounds(bounds).unwrap();
    assert_eq!(probe(&tree, &["image/png"]), None);
}
