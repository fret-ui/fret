use super::*;

#[test]
fn stable_layout_reuses_warmed_storage_without_allocating() {
    let (mut tree, surface, panel, anchor, overlay) = portal_fixture();
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            Layer::new(overlay, LayerKind::Persistent),
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        )
        .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(
            AnchorPlacementSpec {
                target: anchor,
                placement: AnchorPlacement::Bottom,
                offset: [0.; 2],
                flip: true,
                clamp_to_viewport: true,
            },
        )),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    tree.clear_dirty();
    let allocs = measure(|| {
        for _ in 0..10 {
            tree.layout(pass(200., 160.));
        }
    });
    assert_eq!(allocs.count_total, 0);
    assert_eq!(allocs.count_current, 0);
}

#[test]
fn a_twenty_level_transformed_clip_chain_projects_exactly_without_allocating() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let clip_style = || {
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.overflow_x = Overflow::Clip;
            style.overflow_y = Overflow::Clip;
        })
    };
    let translate = |distance| Transform2d {
        translate: [distance; 2],
        ..Transform2d::default()
    };
    let outer_clip = child(&mut tree, surface, clip_style());
    let mut deepest = outer_clip;
    for depth in 0..20 {
        if depth != 0 {
            deepest = child(&mut tree, deepest, clip_style());
        }
        tree.node_mut(deepest)
            .unwrap()
            .set_transform(translate(1.))
            .unwrap();
    }
    let anchor = child(
        &mut tree,
        deepest,
        fixed(16., 20.).with(|style| {
            style.offset_x = Some(Px(75.));
            style.offset_y = Some(Px(75.));
        }),
    );
    let popup = child(&mut tree, surface, fixed(12., 10.));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    let mut spec = bottom_start_floating(PlacementTarget::Anchor(anchor), &[PlacementStep::Hide]);
    spec.policy.placement = Some(AnchorPlacement::BottomEnd);
    request.floating = Some(spec);
    tree.open_presentation(request).unwrap();
    tree.layout(pass(240., 180.));

    let mut sample = |distance| {
        assert!(
            tree.node_mut(outer_clip)
                .unwrap()
                .set_transform(translate(distance))
                .unwrap()
        );
        tree.reconcile_pointer_hover(surface);
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.anchor_point, [100. + distance; 2]);
        assert_eq!(
            placed.surface_bounds(),
            Rect::new(88. + distance, 100. + distance, 12., 10.)
        );
        assert!(!placed.visibility().reference_hidden);
    };
    sample(2.);
    sample(1.);
    let allocs = measure(|| {
        for _ in 0..10 {
            sample(2.);
            sample(1.);
        }
    });
    assert_eq!(allocs.bytes_total, 0);
    assert_eq!(allocs.count_total, 0);
}
