use super::*;

#[test]
fn anchored_portal_uses_all_eight_viewport_placements_and_hit_order() {
    use AnchorPlacement::*;
    let (mut tree, surface, panel, anchor, overlay) = portal_fixture();
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::portal_overlay(
        host,
        Layer::new(overlay, LayerKind::Persistent),
        tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
    ))
    .unwrap();
    for (placement, [x, y]) in [
        (TopStart, [90., 48.]),
        (Top, [95., 48.]),
        (TopEnd, [100., 48.]),
        (BottomStart, [90., 80.]),
        (Bottom, [95., 80.]),
        (BottomEnd, [100., 80.]),
        (Start, [70., 64.]),
        (End, [120., 64.]),
    ] {
        tree.set_anchor_placement(
            overlay,
            Some(AnchorPlacementSpec {
                target: anchor,
                placement,
                offset: [0.; 2],
                flip: false,
                clamp_to_viewport: false,
            }),
        )
        .unwrap();
        tree.layout(pass(200., 160.));
        assert_eq!(
            tree.visual_bounds(overlay),
            Some(Rect::new(x, y, 20., 12.)),
            "{placement:?}"
        );
        assert_eq!(tree.hit_test(surface, [x + 2., y + 2.]), Some(overlay));
        assert_eq!(geometry(&tree, anchor), Rect::new(90., 60., 30., 20.));
        assert_eq!(geometry(&tree, panel).height, 108.);
    }
}

#[test]
fn anchored_portal_has_twelve_logical_placements_in_both_direction_islands() {
    use AnchorPlacement::*;
    use PlacementSide::{Above, Below, Left, Right};
    use fret_core::behaviors::PlacementAlign::{Center, End as AlignEnd, Start as AlignStart};

    let cases = [
        (
            TopStart,
            [87., 52.],
            [103., 52.],
            [Above, Above],
            AlignStart,
            "start",
        ),
        (
            Top,
            [92., 52.],
            [98., 52.],
            [Above, Above],
            Center,
            "center",
        ),
        (
            TopEnd,
            [97., 52.],
            [93., 52.],
            [Above, Above],
            AlignEnd,
            "end",
        ),
        (
            BottomStart,
            [87., 84.],
            [103., 84.],
            [Below, Below],
            AlignStart,
            "start",
        ),
        (
            Bottom,
            [92., 84.],
            [98., 84.],
            [Below, Below],
            Center,
            "center",
        ),
        (
            BottomEnd,
            [97., 84.],
            [93., 84.],
            [Below, Below],
            AlignEnd,
            "end",
        ),
        (
            StartStart,
            [67., 64.],
            [123., 64.],
            [Left, Right],
            AlignStart,
            "start",
        ),
        (
            Start,
            [67., 68.],
            [123., 68.],
            [Left, Right],
            Center,
            "center",
        ),
        (
            StartEnd,
            [67., 72.],
            [123., 72.],
            [Left, Right],
            AlignEnd,
            "end",
        ),
        (
            EndStart,
            [117., 64.],
            [73., 64.],
            [Right, Left],
            AlignStart,
            "start",
        ),
        (
            End,
            [117., 68.],
            [73., 68.],
            [Right, Left],
            Center,
            "center",
        ),
        (
            EndEnd,
            [117., 72.],
            [73., 72.],
            [Right, Left],
            AlignEnd,
            "end",
        ),
    ];
    for (rtl, direction, popup_direction) in [
        (false, LayoutDirection::Ltr, LayoutDirection::Rtl),
        (true, LayoutDirection::Rtl, LayoutDirection::Ltr),
    ] {
        let (mut tree, surface, panel, anchor, overlay) = portal_fixture();
        for (node, direction) in [(anchor, direction), (overlay, popup_direction)] {
            tree.node_mut(node)
                .unwrap()
                .edit_style(|style| style.direction = direction)
                .unwrap();
        }
        let host = tree
            .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
            .unwrap();
        tree.open_presentation(fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            Layer::new(overlay, LayerKind::Persistent),
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        ))
        .unwrap();
        for (logical, ltr, rtl_origin, sides, align, align_attr) in cases {
            let [x, y] = if rtl { rtl_origin } else { ltr };
            let side = sides[usize::from(rtl)];
            let (physical_side, physical_align) = logical.resolve_side_align(rtl);
            let expected_align = match (rtl, side, align) {
                (true, Above | Below, AlignStart) => AlignEnd,
                (true, Above | Below, AlignEnd) => AlignStart,
                _ => align,
            };
            assert_eq!((physical_side, physical_align), (side, expected_align));
            assert_eq!(
                AnchorPlacement::from_side_align(side, expected_align, rtl),
                logical
            );
            tree.set_anchor_placement(
                overlay,
                Some(AnchorPlacementSpec {
                    target: anchor,
                    placement: logical,
                    offset: [-3., 4.],
                    flip: false,
                    clamp_to_viewport: false,
                }),
            )
            .unwrap();
            tree.layout(pass(200., 160.));
            assert_eq!(
                tree.visual_bounds(anchor),
                Some(Rect::new(90., 60., 30., 20.))
            );
            let placed = tree.layer_placement(overlay).unwrap();
            let surface_bounds = Rect::new(x, y, 20., 12.);
            assert_eq!(placed.bounds, surface_bounds, "{logical:?} rtl={rtl}");
            assert_eq!(placed.surface_bounds(), surface_bounds);
            assert_eq!(placed.local_bounds(), Rect::new(x - 20., y - 10., 20., 12.));
            assert_eq!(tree.visual_bounds(overlay), Some(surface_bounds));
            assert_eq!((placed.side, placed.align), (side, align));
            assert_eq!(
                tree.state_attr(overlay, "data-side"),
                Some(match side {
                    Above => "top",
                    Below => "bottom",
                    Left => "left",
                    Right => "right",
                })
            );
            assert_eq!(tree.state_attr(overlay, "data-align"), Some(align_attr));
            assert_eq!(tree.hit_test(surface, [x + 2., y + 2.]), Some(overlay));
        }
    }
}

#[test]
fn virtual_caret_layers_use_popup_direction_without_a_live_anchor() {
    use fret_core::behaviors::{Placement, PlacementAlign, PlacementTarget};
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let caret = Rect::new(110., 52., 0., 12.);
    let popup = tree.spawn(
        NodeKind::Box,
        fixed(20., 12.).with(|style| style.direction = LayoutDirection::Rtl),
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.placement_target = Some(PlacementTarget::Rect(caret));
            layer.placement = Some(Placement::default());
        }),
    ))
    .unwrap();
    tree.layout(pass(200., 160.));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.target, PlacementTarget::Rect(caret));
    assert_eq!(placed.bounds, Rect::new(90., 64., 20., 12.));
    assert_eq!(placed.anchor_point, [110., 64.]);
    assert_eq!(placed.arrow.unwrap().offset, 20.);
    assert_eq!(
        (placed.side, placed.align),
        (PlacementSide::Below, PlacementAlign::Start)
    );
    assert_eq!(tree.state_attr(popup, "data-align"), Some("start"));
    assert_eq!(tree.hit_test(surface, [100., 70.]), Some(popup));
}

#[test]
fn floating_legacy_resize_caps_local_layout_in_a_scaled_portal() {
    use fret_core::behaviors::{
        FloatingSpec, OpenPresentation, Placement, PlacementAdjustments, PlacementPipeline,
        PlacementSize, PlacementTarget,
    };
    use fret_core::input::SeatId;

    for measurement in [
        MeasurementPolicy::SinglePass,
        MeasurementPolicy::FitAvailable,
    ] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
        let panel = child(&mut tree, surface, fixed(50., 80.));
        tree.node_mut(panel)
            .unwrap()
            .set_transform(Transform2d {
                origin: [0.; 2],
                scale: [2., 1.],
                ..Default::default()
            })
            .unwrap();
        let popup = child(&mut tree, panel, fixed(80., 10.));
        let host = tree
            .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
            .unwrap();
        let mut spec = FloatingSpec::new(
            PlacementTarget::Point([0., 0.]),
            AnchorPlacement::BottomStart,
        );
        spec.measurement = measurement;
        spec.policy.pipeline = PlacementPipeline::from_placement(
            Placement {
                adjustments: PlacementAdjustments::RESIZE_X,
                ..Placement::default()
            },
            PlacementSize::empty(),
            false,
        );
        let mut request = OpenPresentation::portal_overlay(
            host,
            Layer::new(popup, LayerKind::Persistent),
            tree.capture_presentation_seat(SeatId::PRIMARY),
        );
        request.floating = Some(spec);
        tree.open_presentation(request).unwrap();
        tree.layout(pass(100., 80.));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.local_bounds(), Rect::new(0., 0., 50., 10.));
        assert_eq!(placed.surface_bounds(), Rect::new(0., 0., 100., 10.));
        assert_eq!(tree.visual_bounds(popup), Some(placed.surface_bounds()));
    }
}

#[test]
fn floating_hide_reports_an_unclipped_anchor_outside_the_surface_viewport() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let anchor = child(
        &mut tree,
        surface,
        fixed(20., 10.).with(|style| {
            style.offset_x = Some(Px(150.));
            style.offset_y = Some(Px(20.));
        }),
    );
    let popup = child(&mut tree, surface, fixed(20., 12.));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(anchor),
        &[PlacementStep::Hide],
    ));
    let opening = tree.open_presentation(request).unwrap();

    tree.layout(pass(100., 80.));
    assert_eq!(
        tree.visual_bounds(anchor),
        Some(Rect::new(150., 20., 20., 10.))
    );
    assert_eq!(tree.opening_id(popup), Some(opening));
    let placed = tree.layer_placement(popup).unwrap();
    assert!(placed.visibility().reference_hidden);
}

#[test]
fn panel_local_floating_hide_and_flip_respect_the_inner_scrollport() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(150.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.offset_x = Some(Px(20.));
            style.offset_y = Some(Px(10.));
        }),
    );
    let scrollport = child(
        &mut tree,
        panel,
        topology(
            Stack,
            AxisSizing::Length(Px(70.)),
            AxisSizing::Length(Px(40.)),
        )
        .with(|style| {
            style.offset_x = Some(Px(10.));
            style.offset_y = Some(Px(10.));
            style.overflow_y = Overflow::Scroll;
        }),
    );
    let anchor = child(
        &mut tree,
        scrollport,
        fixed(12., 20.).with(|style| {
            style.offset_x = Some(Px(15.));
            style.offset_y = Some(Px(55.));
        }),
    );
    let popup = child(&mut tree, panel, fixed(20., 45.));
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let mut request = OpenPresentation::portal_panel(
        host,
        Layer::new(popup, LayerKind::Persistent),
        tree.capture_presentation_seat(SeatId::PRIMARY),
    );
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(anchor),
        &[
            PlacementStep::Flip {
                cross_axis: false,
                fallback: FallbackStrategy::OppositeOnly,
            },
            PlacementStep::Hide,
        ],
    ));
    tree.open_presentation(request).unwrap();

    tree.layout(pass(220., 160.));
    assert_eq!(
        tree.visual_bounds(anchor),
        Some(Rect::new(45., 75., 12., 20.))
    );
    let placed = tree.layer_placement(popup).unwrap();
    assert!(placed.visibility().reference_hidden);

    tree.node_mut(anchor)
        .unwrap()
        .edit_style(|style| style.offset_y = Some(Px(32.)))
        .unwrap();
    tree.layout(pass(220., 160.));
    let placed = tree.layer_placement(popup).unwrap();
    assert!(!placed.visibility().reference_hidden);
    assert_eq!(placed.side, PlacementSide::Below);
    assert_eq!(placed.local_bounds(), Rect::new(25., 50., 20., 45.));
    assert_eq!(placed.surface_bounds(), Rect::new(45., 60., 20., 45.));
}

#[test]
fn scaled_overlay_panel_matches_the_surface_anchor_in_popup_local_units() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let anchor = child(
        &mut tree,
        surface,
        fixed(40., 12.).with(|style| {
            style.offset_x = Some(Px(60.));
            style.offset_y = Some(Px(20.));
        }),
    );
    let panel = child(&mut tree, surface, fixed(100., 120.));
    tree.node_mut(panel)
        .unwrap()
        .set_transform(Transform2d {
            origin: [0.; 2],
            scale: [2., 1.],
            ..Transform2d::default()
        })
        .unwrap();
    let popup = child(&mut tree, panel, fixed(17., 12.));
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let mut request = OpenPresentation::portal_overlay(
        host,
        Layer::new(popup, LayerKind::Persistent),
        tree.capture_presentation_seat(SeatId::PRIMARY),
    );
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(anchor),
        &[PlacementStep::Size(PlacementSize::MATCH_ANCHOR_WIDTH)],
    ));
    tree.open_presentation(request).unwrap();

    tree.layout(pass(240., 180.));
    assert_eq!(tree.local_bounds(popup).unwrap().width, 20.);
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.local_bounds(), Rect::new(30., 32., 20., 12.));
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(60., 32., 40., 12.))
    );
}

#[test]
fn centered_floating_remeasures_to_fit_around_its_offset_center() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let popup = child(&mut tree, surface, fixed(30., 80.));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    let mut spec = bottom_start_floating(
        PlacementTarget::ViewportCenter,
        &[
            PlacementStep::Offset {
                main: 40.,
                cross: 0.,
            },
            PlacementStep::Size(PlacementSize::FIT_AVAILABLE_MAIN),
        ],
    );
    spec.measurement = MeasurementPolicy::FitAvailable;
    request.floating = Some(spec);
    tree.open_presentation(request).unwrap();

    tree.layout(pass(100., 100.));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.available_size[1], 20.);
    assert_eq!(placed.surface_bounds(), Rect::new(35., 80., 30., 20.));
    assert_eq!(tree.visual_bounds(popup), Some(placed.surface_bounds()));
}

#[test]
fn a_declarative_portal_preserves_its_intrinsic_cap_without_placement_caps() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(&mut tree, surface, fixed(200., 140.));
    let popup = child(&mut tree, panel, topology(Stack, Fit, Fit));
    child(&mut tree, popup, fixed(120., 20.));
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    tree.open_presentation(OpenPresentation::portal_overlay(
        host,
        Layer::new(popup, LayerKind::Persistent),
        tree.capture_presentation_seat(SeatId::PRIMARY),
    ))
    .unwrap();

    tree.layout(pass(240., 180.));
    assert_eq!(tree.local_bounds(popup).unwrap().width, 120.);
    tree.set_root_sizing(
        popup,
        RootSizing::Intrinsic {
            max: Some([50., 100.]),
        },
    )
    .unwrap();
    tree.layout(pass(240., 180.));
    assert_eq!(tree.local_bounds(popup).unwrap().width, 50.);
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.local_bounds().width, 50.);
}

#[test]
fn portal_mirrors_logical_alignment_and_flips_or_clamps_once() {
    use AnchorPlacement::*;
    let (mut tree, surface, panel, anchor, overlay) = portal_fixture();
    tree.node_mut(anchor)
        .unwrap()
        .edit_style(|s| s.direction = LayoutDirection::Rtl)
        .unwrap();
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let spec = AnchorPlacementSpec {
        target: anchor,
        placement: BottomStart,
        offset: [3., 0.],
        flip: true,
        clamp_to_viewport: true,
    };
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            Layer::new(overlay, LayerKind::Persistent),
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        )
        .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(spec)),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    assert_eq!(
        tree.visual_bounds(overlay),
        Some(Rect::new(97., 80., 20., 12.))
    );
    tree.node_mut(anchor)
        .unwrap()
        .edit_style(|s| s.offset_y = Some(Px(133.)))
        .unwrap();
    tree.layout(pass(200., 160.));
    assert_eq!(
        tree.layer_placement(overlay).unwrap().side,
        PlacementSide::Above
    );
    assert_eq!(
        tree.visual_bounds(overlay),
        Some(Rect::new(97., 131., 20., 12.))
    );
    tree.node_mut(anchor)
        .unwrap()
        .edit_style(|s| s.offset_x = Some(Px(169.)))
        .unwrap();
    tree.set_anchor_placement(
        overlay,
        Some(AnchorPlacementSpec {
            flip: false,
            ..spec
        }),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    assert_eq!(
        tree.visual_bounds(overlay),
        Some(Rect::new(180., 148., 20., 12.))
    );
    assert_eq!(
        tree.set_anchor_placement(
            overlay,
            Some(AnchorPlacementSpec {
                target: overlay,
                ..spec
            })
        ),
        Err(TreeError::InvalidLayer)
    );
}
