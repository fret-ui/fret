use fret_core::{
    NodeKind, NodeStyle, OverlayHostScope, PointerButton, PointerId, ScopeKind, SeatId, TreeError,
    UiTree,
};
use fret_core::{
    behaviors::{
        Layer, LayerKind, Placement, PlacementAdjustments, PlacementTarget, PortalClip, PortalModal,
    },
    input::PointerPhase,
    layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_render::{ClipShape, Color, DrawCmd, DrawList, Rect};
use std::sync::Arc;

#[test]
fn world_scope_contains_parked_branches_and_reconciles_reparenting() {
    let mut tree = UiTree::new();
    let screen = tree.spawn(NodeKind::Box, NodeStyle::default());
    let world = tree.spawn(NodeKind::Box, NodeStyle::default());
    let parked = tree
        .spawn_child(world, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let nested = tree
        .spawn_child(parked, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let tooltip = tree.spawn(NodeKind::Box, NodeStyle::default());
    let opener = tree
        .spawn_child(screen, NodeKind::Box, NodeStyle::default())
        .unwrap();

    tree.set_overlay_host_scope(world, OverlayHostScope::WorldSpace3D)
        .unwrap();
    tree.park_layer(parked).unwrap();
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            screen,
            Layer::new(nested, LayerKind::Tooltip)
        )),
        Err(TreeError::InvalidLayer),
    );
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            parked,
            Layer::new(tooltip, LayerKind::Tooltip)
        )),
        Err(TreeError::InvalidLayer),
    );
    let detached = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        screen,
        Layer::new(detached, LayerKind::Tooltip),
    ))
    .unwrap();
    tree.append_child(world, detached).unwrap();
    assert!(
        tree.surface_layers(screen)
            .all(|layer| layer.root != detached)
    );
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([100.0; 2])).for_root(screen, RootSizing::Surface),
    );
    assert_eq!(tree.layer_surface(detached), None);

    let context = tree
        .capture_command_context(world, SeatId::PRIMARY, Some(world))
        .unwrap();
    assert!(tree.set_next_layer_command_context(tooltip, Arc::new(context)));
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            screen,
            Layer::new(tooltip, LayerKind::Tooltip)
        )),
        Err(TreeError::InvalidLayer),
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        world,
        Layer::new(tooltip, LayerKind::Tooltip),
    ))
    .unwrap();
    assert!(tree.close_layer(tooltip));

    let anchored =
        Layer::new(tooltip, LayerKind::Tooltip).with(|layer| layer.anchor = Some(opener));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        screen, anchored,
    ))
    .unwrap();
    tree.append_child(world, opener).unwrap();
    assert_eq!(tree.layer_surface(tooltip), None);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        world, anchored,
    ))
    .unwrap();

    tree.append_child(screen, world).unwrap();
    assert_eq!(tree.layer_surface(tooltip), None);
    assert_eq!(tree.overlay_host_scope(world), OverlayHostScope::Surface);
    assert_eq!(
        tree.set_overlay_host_scope(world, OverlayHostScope::WorldSpace3D),
        Err(TreeError::InvalidLayer),
    );
}

#[test]
fn world_menu_clips_paint_and_input_to_its_own_viewport() {
    let mut tree = UiTree::new();
    let screen = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
        }),
    );
    let panel = tree.spawn(NodeKind::Box, NodeStyle::default());
    let menu = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(40.0);
                style.height = Length::Px(12.0);
                style.background = Color::WHITE;
            }),
        )
        .unwrap();
    tree.park_layer(menu).unwrap();
    tree.set_overlay_host_scope(panel, OverlayHostScope::WorldSpace3D)
        .unwrap();
    assert_eq!(tree.park_layer(panel), Err(TreeError::InvalidLayer));
    assert_eq!(
        tree.set_overlay_host_scope(menu, OverlayHostScope::WorldSpace3D),
        Err(TreeError::InvalidLayer),
    );

    let layer = Layer::new(menu, LayerKind::Menu).with(|layer| {
        layer.dismiss_on_backdrop = true;
        layer.placement_target = Some(PlacementTarget::Point([80.0, 20.0]));
        layer.placement = Some(
            Placement::default()
                .with(|placement| placement.adjustments = PlacementAdjustments::empty()),
        );
    });
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            screen, layer
        )),
        Err(TreeError::InvalidLayer)
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        panel, layer,
    ))
    .unwrap();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([300.0, 200.0])).for_root(screen, RootSizing::Surface),
    );

    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::default();
    let mut draw = DrawList::default();
    for width in [100.0, 90.0] {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 80.0]))
                .for_root(panel, RootSizing::Surface),
        );
        assert_eq!(
            tree.layer_placement(menu).unwrap().bounds,
            Rect::new(80.0, 20.0, 40.0, 12.0)
        );
        assert_eq!(tree.hit_test(panel, [85.0, 25.0]), Some(menu));
        let outside = [width + 1.0, 25.0];
        assert_eq!(tree.inspect_hit_test(panel, outside), None);
        let outside_press =
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, outside);
        assert!(
            !tree
                .dispatch_surface_pointer(panel, outside_press, Default::default())
                .consumed
        );
        assert_eq!(tree.hit_test(screen, outside), Some(screen));

        extract_draw_list(&tree, panel, &mut text, &mut paint, 1.0, &mut draw);
        let viewport = ClipShape::rect(Rect::new(0.0, 0.0, width, 80.0));
        let mut clips = Vec::new();
        let mut menu_painted = false;
        for command in draw.commands() {
            match *command {
                DrawCmd::PushClip(clip) => clips.push(clip),
                DrawCmd::PopClip => {
                    clips.pop().unwrap();
                }
                DrawCmd::SdfQuad { fill, .. } if fill == Color::WHITE => {
                    assert!(clips.contains(&viewport));
                    menu_painted = true;
                }
                _ => {}
            }
        }
        assert!(menu_painted && clips.is_empty());
    }
    extract_draw_list(&tree, screen, &mut text, &mut paint, 1.0, &mut draw);
    assert!(
        !draw.commands().iter().any(
            |command| matches!(command, DrawCmd::SdfQuad { fill, .. } if *fill == Color::WHITE)
        )
    );
}

#[test]
fn a_parked_root_can_switch_between_overlay_and_portal_presentations() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let opener = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let popup = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let host = tree
        .capture_portal_host(surface, surface, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    tree.park_layer(popup).unwrap();
    let parked = tree
        .scope_tree()
        .scope_for(popup, ScopeKind::Overlay)
        .unwrap();
    assert!(!tree.scope_record(parked).unwrap().active);

    let layer = Layer::new(popup, LayerKind::Popover).with(|layer| layer.anchor = Some(opener));
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_panel(
            host,
            layer,
            tree.capture_presentation_seat(SeatId::PRIMARY),
        )
        .with_source(fret_core::behaviors::PresentationSource::Anchor(opener)),
    )
    .unwrap();
    let portal_scope = tree.nearest_scope(popup).unwrap();
    assert_eq!(
        tree.scope_record(portal_scope).unwrap().kind,
        ScopeKind::Portal
    );
    assert!(tree.scope_tree().get(parked).is_none());
    let portal_hop = tree.popup_hop_credential(surface, popup).unwrap();

    assert!(tree.close_layer(popup));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    let overlay_scope = tree.nearest_scope(popup).unwrap();
    assert_eq!(
        tree.scope_record(overlay_scope).unwrap().kind,
        ScopeKind::Overlay
    );
    assert!(tree.scope_tree().get(portal_scope).is_none());
    assert!(!tree.validate_popup_hop(portal_hop));
    assert!(tree.popup_hop_credential(surface, popup).is_some());
}
