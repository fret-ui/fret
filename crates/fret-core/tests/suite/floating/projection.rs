use fret_core::behaviors::{
    FloatingSpec, Layer, LayerKind, OpenPresentation, Placement, PlacementStatus, PlacementTarget,
    PresentationUpdate,
};
use fret_core::input::PointerPhase;
use fret_core::layout::{AnchorPlacement, AxisSizing, Length};
use fret_core::{
    ActionId, ActiveInputDevice, InputEvent, KeyCode, KeyStroke, PointerButton, PointerId, SeatId,
    Transform2d, TreeError, UiAction, UiTree,
};
use fret_render::{Color, Rect};

use super::fixtures::{
    VIEW, child, floating, floating_layer, full_pass, move_node, paint_fills, pass,
    positioned_layer, surface,
};

#[test]
fn a_retained_popup_keeps_its_projection_when_detached_and_remeasures_when_reattached() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Persistent).with(|layer| {
            layer.anchor = Some(anchor);
            layer.placement = Some(Placement::default());
        }),
    ))
    .unwrap();
    tree.layout(full_pass());
    let before = tree.layer_placement(popup).unwrap();
    assert_eq!(before.bounds, Rect::new(20.0, 30.0, 17.0, 12.0));
    let opening = tree.opening_id(popup).unwrap();

    tree.detach_subtree(anchor).unwrap();
    tree.node_mut(popup)
        .unwrap()
        .edit_style(|style| style.w = Some(AxisSizing::Length(Length::Px(54.0))))
        .unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.layer_placement(popup), Some(before));
    assert_eq!(tree.opening_id(popup), Some(opening));

    tree.append_child(root, anchor).unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.local_bounds(popup).unwrap().width, 54.0);
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(20.0, 30.0, 54.0, 12.0))
    );
    assert_eq!(tree.opening_id(popup), Some(opening));
}

#[test]
fn retiring_two_overlays_at_one_detached_anchor_publishes_metrics_once() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let popups = std::array::from_fn::<_, 2, _>(|_| {
        let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
        let layer = positioned_layer(
            popup,
            LayerKind::Persistent,
            PlacementTarget::Anchor(anchor),
        )
        .with(|layer| layer.hide_when_detached = true);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
            .unwrap();
        popup
    });
    tree.layout(full_pass());
    for popup in popups {
        assert!(tree.layer_placement(popup).is_some());
    }
    let revision = tree.placement_metrics_revision();

    move_node(&mut tree, anchor, [VIEW[0], 0.0]);
    tree.layout(full_pass());
    for popup in popups {
        assert!(tree.opening_id(popup).is_none());
    }
    assert_eq!(tree.placement_metrics_revision(), revision + 1);
}

#[test]
fn an_initially_offscreen_anchor_retires_its_popup_on_the_first_layout() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [260.0, 20.0, 30.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(popup, LayerKind::Persistent).with(|layer| layer.hide_when_detached = true),
            floating(anchor),
        ))
        .unwrap();
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));

    tree.layout(full_pass());
    assert!(tree.opening_id(popup).is_none());
    assert!(tree.layer_placement(popup).is_none());
}

#[test]
fn detachment_checks_see_the_upstream_projection_from_the_same_pass() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let trigger = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let upstream = child(&mut tree, root, [0.0, 0.0, 35.0, 25.0]);
    let anchor = child(&mut tree, upstream, [2.0, 2.0, 8.0, 10.0]);
    let downstream = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    let parent = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(upstream, LayerKind::Persistent),
            floating(trigger),
        ))
        .unwrap();
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(downstream, LayerKind::Popover)
                .with(|layer| layer.hide_when_detached = true),
            floating(anchor),
        ))
        .unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.opening_id(downstream), Some(opening));
    assert_eq!(tree.visual_bounds(anchor).unwrap().x, 22.0);
    assert_eq!(
        tree.layers()
            .paint_order()
            .map(|layer| layer.root)
            .collect::<Vec<_>>(),
        [downstream, upstream]
    );

    move_node(&mut tree, trigger, [250.0, 0.0]);
    tree.layout(full_pass());
    assert_eq!(tree.visual_bounds(anchor).unwrap().x, 272.0);
    assert_eq!(tree.opening_id(upstream), Some(parent));
    assert!(tree.opening_id(downstream).is_none());
}

#[test]
fn a_flow_layers_detach_check_can_read_its_positioned_dependent() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let flow = child(&mut tree, root, [10.0, 10.0, 35.0, 25.0]);
    let flow_anchor = child(&mut tree, flow, [2.0, 2.0, 8.0, 10.0]);
    let positioned = child(&mut tree, root, [0.0, 0.0, 35.0, 25.0]);
    let positioned_anchor = child(&mut tree, positioned, [2.0, 2.0, 8.0, 10.0]);
    let flow_opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(flow, LayerKind::Persistent)
                .with(|layer| layer.anchor = Some(positioned_anchor)),
        ))
        .unwrap();
    let positioned_opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(positioned, LayerKind::Persistent),
            floating(flow_anchor),
        ))
        .unwrap();
    tree.layout(full_pass());
    let initial = tree.placement_status(positioned).unwrap();
    assert!(matches!(initial, PlacementStatus::Placed(_)));
    assert!(
        tree.overlay_anchor_bounds(root, positioned_anchor)
            .is_some()
    );

    tree.update_presentation(
        flow_opening,
        PresentationUpdate {
            hide_when_detached: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.opening_id(positioned), Some(positioned_opening));
    assert_eq!(tree.placement_status(positioned), Some(initial));
    assert_eq!(tree.opening_id(flow), Some(flow_opening));
    assert!(matches!(
        tree.placement_status(flow),
        Some(PlacementStatus::Placed(_))
    ));
}

#[test]
fn a_virtual_popup_checks_detachment_after_its_positioned_anchor_settles() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let trigger = child(&mut tree, root, [260.0, 20.0, 30.0, 10.0]);
    let upstream = child(&mut tree, root, [0.0, 0.0, 35.0, 25.0]);
    let anchor = child(&mut tree, upstream, [2.0, 2.0, 8.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    let upstream_opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(upstream, LayerKind::Persistent),
            floating(trigger),
        ))
        .unwrap();
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(popup, LayerKind::Popover).with(|layer| layer.anchor = Some(anchor)),
            FloatingSpec::new(PlacementTarget::ViewportCenter, AnchorPlacement::Bottom),
        ))
        .unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.visual_bounds(anchor).unwrap().x, 262.0);
    assert!(tree.overlay_anchor_bounds(root, anchor).is_none());
    assert!(tree.layer_placement(popup).is_some());
    assert_eq!(
        tree.layers()
            .paint_order()
            .map(|layer| layer.root)
            .collect::<Vec<_>>(),
        [popup, upstream]
    );

    tree.update_presentation(
        opening,
        PresentationUpdate {
            hide_when_detached: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    move_node(&mut tree, trigger, [-240.0, 0.0]);
    tree.layout(full_pass());
    assert_eq!(tree.visual_bounds(anchor).unwrap().x, 22.0);
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(
        tree.layer_placement(popup).unwrap().target,
        PlacementTarget::ViewportCenter
    );

    assert_eq!(
        tree.update_presentation(
            upstream_opening,
            PresentationUpdate {
                floating: Some(Some(floating(popup))),
                ..Default::default()
            },
        ),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(tree.opening_id(upstream), Some(upstream_opening));
}

#[test]
fn enabling_hide_when_detached_schedules_a_visibility_check() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [260.0, 20.0, 30.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(popup, LayerKind::Persistent),
            floating(anchor),
        ))
        .unwrap();
    tree.layout(full_pass());
    assert!(tree.layer_placement(popup).is_some());
    assert!(!tree.needs_layout(&full_pass()));

    tree.update_presentation(
        opening,
        PresentationUpdate {
            hide_when_detached: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(tree.needs_layout(&full_pass()));
    tree.layout(full_pass());
    assert!(tree.opening_id(popup).is_none());
    assert!(!tree.needs_layout(&full_pass()));
}

#[test]
fn an_unprojectable_surface_popup_neither_paints_nor_hits_but_a_frozen_popup_still_paints() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [60.0, 40.0, 25.0, 20.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 30.0, 20.0]);
    let frozen = child(&mut tree, root, [0.0, 0.0, 25.0, 15.0]);
    let frozen_color = Color::from_linear(0.4, 0.1, 0.8, 1.0);
    for (node, color) in [(popup, Color::WHITE), (frozen, frozen_color)] {
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.background = color)
            .unwrap();
        let mut request = OpenPresentation::surface(root, Layer::new(node, LayerKind::Popover));
        request.floating = Some(floating(anchor));
        tree.open_presentation(request).unwrap();
    }
    tree.layout(pass(root));
    assert!(tree.layer_placement(popup).is_some());
    assert_eq!(paint_fills(&tree, root, Color::WHITE), 1);
    assert_eq!(paint_fills(&tree, root, frozen_color), 1);
    assert!(tree.reserve_exit_snapshots(1));
    assert!(tree.begin_exit_snapshot(frozen, 1).is_some());
    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            translate_z: 120.0,
            perspective: 100.0,
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.placement_status(popup),
        Some(PlacementStatus::Unprojectable)
    );
    assert_eq!(paint_fills(&tree, root, Color::WHITE), 0);
    assert_eq!(paint_fills(&tree, root, frozen_color), 1);
    let bounds = tree.bounds(popup).unwrap();
    let unshifted = [bounds.x + 5.0, bounds.y + 5.0];
    assert_eq!(tree.hit_test(root, unshifted), Some(root));
    assert_eq!(tree.inspect_hit_test(root, unshifted), Some(root));
}

#[test]
fn an_unprojectable_menu_releases_pointer_and_tab_routing_without_closing() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let first = child(&mut tree, root, [10.0, 10.0, 24.0, 24.0]);
    let second = child(&mut tree, root, [40.0, 10.0, 24.0, 24.0]);
    let anchor = child(&mut tree, root, [100.0, 60.0, 20.0, 20.0]);
    let menu = child(&mut tree, root, [0.0, 0.0, 40.0, 32.0]);
    let item = child(&mut tree, menu, [0.0, 0.0, 30.0, 24.0]);
    let action = ActionId(1);
    tree.set_click_action(first, Some(action));
    tree.layout(pass(root));
    assert!(tree.set_focus_in(root, first));
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(menu, LayerKind::Menu).with(|layer| {
                layer.initial_focus = Some(item);
                layer.managed_dismissal = true;
                layer.dismiss_on_escape = true;
            }),
            floating(anchor),
        ))
        .unwrap();
    tree.layout(pass(root));
    let point = [15.0, 15.0];
    assert_eq!(tree.hit_test(root, point), None);
    assert_eq!(tree.focused(), Some(item));
    let context = tree
        .capture_command_context(root, SeatId::PRIMARY, Some(item))
        .unwrap();
    assert!(context.is_valid_in(&tree));

    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            translate_z: 120.0,
            perspective: 100.0,
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.placement_status(menu),
        Some(PlacementStatus::Unprojectable)
    );
    assert_eq!(tree.opening_id(menu), Some(opening));
    assert_eq!(tree.focused(), Some(first));
    assert!(!context.is_valid_in(&tree));
    assert!(!tree.set_focus_in(root, item));
    let _ = tree.dispatch(
        root,
        InputEvent::Cancel {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        },
        Default::default(),
    );
    assert!(tree.drain_dismiss_attempts().next().is_none());
    let tab = tree.dispatch(
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Tab, Default::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(tab.consumed);
    assert_eq!(tree.focused(), Some(second));
    assert_eq!(tree.hit_test(root, point), Some(first));
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let response = tree.dispatch_surface_pointer(
            root,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
        assert_eq!(response.target, Some(first));
    }
    assert!(tree.drain_actions().any(|event| matches!(event, UiAction::Trigger { source, action: activated, .. } if source == first && activated == action)));
    assert_eq!(tree.opening_id(menu), Some(opening));

    let modal = child(&mut tree, root, [0.0, 0.0, 40.0, 32.0]);
    tree.open_presentation(floating_layer(
        root,
        Layer::new(modal, LayerKind::Modal),
        floating(anchor),
    ))
    .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.placement_status(modal),
        Some(PlacementStatus::Unprojectable)
    );
    assert_eq!(tree.active_modal_for(root, first).unwrap().root, modal);
    assert_ne!(tree.hit_test(root, point), Some(first));
    assert!(!tree.set_focus_in(root, first));
}
