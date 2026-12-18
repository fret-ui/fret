use std::sync::Arc;

use fret_core::behaviors::{
    FloatingSpec, Layer, LayerKind, OpenPresentation, PlacementStatus, PlacementTarget,
    PresentationSource,
};
use fret_core::layout::AnchorPlacement;
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::semantics::SemanticsFlags;
use fret_core::text::TextLayoutCache;
use fret_core::{SeatId, Transform2d, TreeError, UiTree};
use fret_render::{Color, DrawCmd, DrawList, Rect};

use super::fixtures::{
    child, floating, host, managed, overlay, paint_fills, pass, receipt, snapshot, surface,
};

#[test]
fn modal_flag_survives_a_popover_in_its_active_boundary() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let modal = child(&mut tree, surface, [0.0, 0.0, 100.0, 100.0]);
    let popup = child(&mut tree, modal, [10.0, 10.0, 30.0, 20.0]);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert!(tree.semantic_flags(modal).contains(SemanticsFlags::MODAL));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(popup, LayerKind::Popover).with(|layer| layer.parent_layer = Some(modal)),
    ))
    .unwrap();
    assert_eq!(tree.active_modal_for(surface, popup).unwrap().root, modal);
    assert!(tree.semantic_flags(modal).contains(SemanticsFlags::MODAL));
    assert!(!tree.semantic_flags(popup).contains(SemanticsFlags::MODAL));
}

#[test]
fn a_live_panel_contains_an_unprojectable_modal_and_an_exiting_parent_rejects_new_children() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let outside = child(&mut tree, surface, [160.0, 0.0, 65.0, 60.0]);
    let panel = child(&mut tree, surface, [10.0, 10.0, 120.0, 100.0]);
    let anchor = child(&mut tree, panel, [20.0, 20.0, 25.0, 20.0]);
    let parent = child(&mut tree, surface, [0.0, 115.0, 80.0, 40.0]);
    let candidate = child(&mut tree, surface, [0.0, 0.0, 25.0, 20.0]);
    let modal = child(&mut tree, surface, [0.0, 0.0, 40.0, 20.0]);
    tree.node_mut(modal)
        .unwrap()
        .edit_style(|style| style.background = Color::WHITE)
        .unwrap();
    let parent_opening = tree
        .open_presentation(OpenPresentation::surface(
            surface,
            Layer::new(parent, LayerKind::Persistent),
        ))
        .unwrap();
    tree.layout(pass(surface));
    assert!(tree.reserve_exit_snapshots(1));
    let snapshot_id = tree.begin_exit_snapshot(parent, 1).unwrap();
    let mut child_request =
        OpenPresentation::surface(surface, Layer::new(candidate, LayerKind::Popover));
    child_request.parent_opening = Some(parent_opening);
    let before = snapshot(&tree);
    assert_eq!(
        tree.open_presentation(child_request),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert!(tree.is_exiting_snapshot(parent));

    let host = host(&tree, surface, panel);
    assert!(tree.set_focus_in(surface, anchor));
    let scrim = Color::from_linear(0.0, 0.0, 0.0, 0.3);
    let mut request = overlay(
        &tree,
        host,
        Layer::new(modal, LayerKind::Modal).with(|layer| {
            layer.scrim_color = scrim;
            layer.initial_focus_or_root = true;
            layer.initial_focus = Some(modal);
            layer.hide_when_detached = true;
        }),
    );
    request.floating = Some(floating(anchor));
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(pass(surface));
    assert!(tree.layer_placement(modal).is_some());
    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            translate_z: 120.0,
            perspective: 100.0,
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(surface));
    assert_eq!(
        tree.placement_status(modal),
        Some(PlacementStatus::Unprojectable)
    );
    assert_eq!(tree.opening_id(modal), Some(opening));
    assert_eq!(tree.focused(), Some(modal));
    assert_eq!(
        tree.visual_bounds(modal),
        Some(Rect::new(50.0, 50.0, 40.0, 20.0))
    );
    assert_eq!(paint_fills(&tree, surface, Color::WHITE), 1);
    assert_eq!(tree.hit_test(surface, [60.0, 60.0]), Some(modal));
    assert_eq!(
        tree.pointer_modal_shield_at(surface, [20.0, 20.0])
            .unwrap()
            .root,
        modal
    );
    assert!(
        tree.pointer_modal_shield_at(surface, [170.0, 20.0])
            .is_none()
    );
    assert!(!tree.semantic_flags(modal).contains(SemanticsFlags::HIDDEN));
    assert!(
        !tree
            .semantic_flags(outside)
            .contains(SemanticsFlags::HIDDEN)
    );
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        surface,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert!(draw.commands().iter().any(
        |command| matches!(command, DrawCmd::SdfQuad { bounds, fill, .. }
        if *fill == scrim && *bounds == Rect::new(10.0, 10.0, 120.0, 100.0))
    ));
    assert!(tree.cancel_exit_snapshot(snapshot_id));
    assert_ne!(tree.opening_id(parent), Some(parent_opening));
    assert!(tree.remove_subtree(panel));
    assert!(tree.opening_id(modal).is_none());
    assert_eq!(tree.placement_status(modal), None);
    assert!(
        tree.pointer_modal_shield_at(surface, [20.0, 20.0])
            .is_none()
    );
    assert_ne!(tree.focused(), Some(modal));
}

#[test]
fn same_root_replacement_keeps_modal_visible_and_old_credentials_inert() {
    for retire in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let mount = child(&mut tree, root, [0.0, 0.0, 160.0, 140.0]);
        let modal = child(&mut tree, mount, [30.0, 30.0, 80.0, 80.0]);
        let first = child(&mut tree, modal, [5.0, 5.0, 20.0, 20.0]);
        let next = child(&mut tree, modal, [40.0, 40.0, 20.0, 20.0]);
        tree.node_mut(modal)
            .unwrap()
            .edit_style(|style| style.background = Color::WHITE)
            .unwrap();
        let lifetime = Arc::new(());
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        let layer = managed(modal, LayerKind::Modal).with(|layer| {
            layer.hide_on_close = true;
            layer.initial_focus = Some(first);
        });
        let opening = tree
            .open_presentation(OpenPresentation::surface(root, layer))
            .unwrap();
        tree.layout(pass(root));
        assert_eq!(tree.focused(), Some(first));
        let old_receipt = receipt(&mut tree, root, SeatId::PRIMARY);
        let replacement = tree
            .replace_presentation(
                opening,
                OpenPresentation::surface(
                    root,
                    layer.with(|layer| layer.initial_focus = Some(next)),
                ),
            )
            .unwrap();
        assert_ne!(opening, replacement);
        assert!(tree.is_available(modal));
        assert_eq!(tree.focused(), Some(next));
        assert!(!tree.close_presentation(opening));
        assert!(!tree.retire_presentation(opening));
        assert!(!tree.resolve_dismiss_attempt(old_receipt, true));
        assert_eq!(tree.opening_id(modal), Some(replacement));
        tree.layout(pass(root));
        assert_eq!(paint_fills(&tree, root, Color::WHITE), 1);
        assert_eq!(tree.hit_test(root, [75.0, 75.0]), Some(next));
        if retire {
            tree.set_exit_transition(modal, true);
            assert!(tree.retire_presentation(replacement));
            assert!(tree.is_exiting_snapshot(modal));
        } else {
            assert!(tree.close_presentation(replacement));
            assert!(!tree.layers().contains(modal));
        }
        assert!(tree.opening_id(modal).is_none());
    }
}

#[test]
fn a_modal_with_a_virtual_floating_reference_survives_opener_retirement() {
    for (target, recycle) in [
        (PlacementTarget::ViewportCenter, false),
        (
            PlacementTarget::Rect(Rect::new(55.0, 65.0, 10.0, 8.0)),
            true,
        ),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let invoker = child(&mut tree, root, [0.0, 0.0, 30.0, 30.0]);
        let modal = child(&mut tree, root, [0.0, 0.0, 30.0, 25.0]);
        let mut request = OpenPresentation::surface(root, Layer::new(modal, LayerKind::Modal));
        request.source = PresentationSource::Anchor(invoker);
        request.floating = Some(FloatingSpec::new(target, AnchorPlacement::BottomStart));
        let opening = tree.open_presentation(request).unwrap();
        tree.layout(pass(root));
        let placed = tree.layer_placement(modal).unwrap();
        let prior_invoker = tree.occupant_id(invoker).unwrap();
        if recycle {
            tree.retire_occupant(invoker).unwrap();
        } else {
            assert!(tree.remove_subtree(invoker));
        }
        assert!(!prior_invoker.is_live_in(&tree));
        assert_eq!(tree.layer_logical_opener(modal), None);
        assert_eq!(tree.opening_id(modal), Some(opening));
        tree.layout(pass(root));
        assert_eq!(tree.layer_placement(modal), Some(placed));
    }
}
