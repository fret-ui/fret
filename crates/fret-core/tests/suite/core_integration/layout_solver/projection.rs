use super::*;

#[test]
fn portal_position_follows_anchor_transforms_and_retires_with_the_anchor() {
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
                flip: false,
                clamp_to_viewport: false,
            },
        )),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    assert_eq!(
        tree.visual_bounds(overlay),
        Some(Rect::new(95., 80., 20., 12.))
    );
    assert!(
        tree.node_mut(anchor)
            .unwrap()
            .set_transform(Transform2d {
                translate: [15., 7.],
                ..Transform2d::default()
            })
            .unwrap()
    );
    assert!(!tree.needs_layout(&pass(200., 160.)));
    tree.layout(pass(200., 160.));
    assert_eq!(
        tree.visual_bounds(overlay),
        Some(Rect::new(110., 87., 20., 12.))
    );
    assert_eq!(tree.hit_test(surface, [115., 90.]), Some(overlay));
    assert!(tree.remove_subtree(anchor));
    tree.layout(pass(200., 160.));
    assert!(tree.layer_placement(overlay).is_none());
    assert_ne!(tree.hit_test(surface, [115., 90.]), Some(overlay));
}

#[test]
fn unprojectable_anchor_hides_a_portal_until_the_anchor_returns() {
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
                flip: false,
                clamp_to_viewport: false,
            },
        )),
    )
    .unwrap();
    let mut list = DrawList::new();
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    for projectable in [true, false, true] {
        list.clear();
        let transform = if projectable {
            Transform2d::default()
        } else {
            Transform2d {
                translate_z: 120.,
                perspective: 100.,
                ..Transform2d::default()
            }
        };
        tree.node_mut(anchor)
            .unwrap()
            .set_transform(transform)
            .unwrap();
        tree.layout(pass(200., 160.));
        assert_eq!(tree.visual_bounds(anchor).is_some(), projectable);
        assert_eq!(tree.layer_surface(overlay), Some(surface));
        assert_eq!(tree.layer_placement(overlay).is_some(), projectable);
        assert_eq!(
            tree.hit_test(surface, [100., 85.]) == Some(overlay),
            projectable
        );
        assert_ne!(tree.hit_test(surface, [22., 12.]), Some(overlay));
        extract_draw_list(&tree, surface, &mut text, &mut paint, 1., &mut list);
        assert_eq!(
            list.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. })),
            projectable
        );
    }
}

#[test]
fn projective_portal_clamp_contains_the_reprojected_overlay() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(105.)),
            AxisSizing::Length(Px(100.)),
        ),
    );
    let angle = std::f32::consts::FRAC_PI_3;
    tree.node_mut(panel)
        .unwrap()
        .set_transform(Transform2d {
            origin: [0.; 2],
            scale: [angle.cos().recip(), 1.],
            rotate_y: -angle,
            perspective: 200. * angle.tan(),
            ..Transform2d::default()
        })
        .unwrap();
    let anchor = child(
        &mut tree,
        surface,
        fixed(25., 15.).with(|style| {
            style.offset_x = Some(Px(170.));
            style.offset_y = Some(Px(40.));
        }),
    );
    let overlay = child(&mut tree, panel, fixed(20., 12.));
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
                placement: AnchorPlacement::End,
                offset: [0.; 2],
                flip: false,
                clamp_to_viewport: true,
            },
        )),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    let sample = tree
        .world_homography(panel)
        .unwrap()
        .point([100., 0.])
        .unwrap();
    assert!((sample[0] - 200.).abs() < 0.001, "{sample:?}");
    let placed = tree.layer_placement(overlay).unwrap().bounds;
    let visual = tree.visual_bounds(overlay).unwrap();
    for bounds in [placed, visual] {
        assert!(
            bounds.x > 100. && bounds.x + bounds.width <= 200.,
            "{bounds:?}"
        );
        assert!(bounds.x + bounds.width > 199., "{bounds:?}");
        assert!(
            bounds.y >= 0. && bounds.y + bounds.height <= 160.,
            "{bounds:?}"
        );
    }
    assert_eq!(tree.hit_test(surface, [160., 48.]), Some(overlay));
}

#[test]
fn rotated_perspective_portal_clamps_to_a_feasible_origin_and_keeps_its_local_pivot() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(125.)),
            AxisSizing::Length(Px(100.)),
        ),
    );
    let angle = std::f32::consts::FRAC_PI_3;
    tree.node_mut(panel)
        .unwrap()
        .set_transform(Transform2d {
            origin: [0.; 2],
            translate: [100., 0.],
            rotation: std::f32::consts::FRAC_PI_2,
            scale: [angle.cos().recip(), 1.],
            rotate_x: angle,
            perspective: 200. * angle.tan(),
            ..Default::default()
        })
        .unwrap();
    let anchor = child(
        &mut tree,
        surface,
        fixed(8., 10.).with(|style| {
            style.offset_x = Some(Px(36.));
            style.offset_y = Some(Px(110.));
        }),
    );
    let overlay = child(
        &mut tree,
        panel,
        fixed(20., 12.).with(|style| style.background = Color::WHITE),
    );
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    let spec = AnchorPlacementSpec {
        target: anchor,
        placement: AnchorPlacement::BottomStart,
        offset: [0.; 2],
        flip: false,
        clamp_to_viewport: false,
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
    let close = |actual: f32, expected: f32| {
        assert!((actual - expected).abs() < 0.002, "{actual} != {expected}")
    };
    let panel_world = tree.world_homography(panel).unwrap();
    for [u, v] in [[0., 0.], [65., 70.], [75., 70.], [85., 82.]] {
        let [x, y] = panel_world.point([u, v]).unwrap();
        close(x, (100. - v) / (1. - u / 200.));
        close(y, u / (1. - u / 200.));
    }
    let before = tree.layer_placement(overlay).unwrap();
    close(before.local_bounds().x, 75.);
    close(before.local_bounds().y, 70.);
    assert!(before.overflowed_viewport());

    tree.set_anchor_placement(
        overlay,
        Some(AnchorPlacementSpec {
            clamp_to_viewport: true,
            ..spec
        }),
    )
    .unwrap();
    tree.layout(pass(200., 160.));
    let placed = tree.layer_placement(overlay).unwrap();
    let local = placed.local_bounds();
    close(local.x, 160. / 1.8 - 20.);
    close(local.y, 70.);
    assert_eq!((local.width, local.height), (20., 12.));
    assert_eq!(placed.available_size, [200., 40.]);
    assert_eq!(placed.bounds, placed.surface_bounds());
    assert!(!placed.overflowed_viewport());
    let world = tree.world_homography(overlay).unwrap();
    for point in [[0., 0.], [20., 0.], [20., 12.], [0., 12.]] {
        let [x, y] = world.point(point).unwrap();
        assert!(
            (0. ..=200.).contains(&x) && (0. ..=160.002).contains(&y),
            "{point:?} -> {x}, {y}"
        );
        assert!(placed.surface_bounds().contains(x, y) || (y - 160.).abs() < 0.002);
    }
    let hit = world.point([10., 6.]).unwrap();
    assert_eq!(tree.hit_test(surface, hit), Some(overlay));
    assert_eq!(tree.state_attr(overlay, "data-side"), Some("bottom"));
    assert_eq!(tree.state_attr(overlay, "data-align"), Some("start"));
    let arrow = placed.arrow.unwrap();
    assert_eq!(arrow.edge, PlacementSide::Left);
    assert!((0. ..12.).contains(&arrow.offset));
    assert_eq!(placed.transform_origin(), [0., arrow.offset / 12.]);
    let pivot = [0., arrow.offset];
    let [pivot_x, pivot_y] = world.point(pivot).unwrap();
    close(pivot_x, 40.);
    tree.node_mut(overlay)
        .unwrap()
        .set_transform(Transform2d {
            scale: [0.5; 2],
            ..Default::default()
        })
        .unwrap();
    let [scaled_x, scaled_y] = tree
        .world_homography(overlay)
        .unwrap()
        .point(pivot)
        .unwrap();
    close(scaled_x, pivot_x);
    close(scaled_y, pivot_y);
    tree.set_transform_origin_explicit(overlay, true).unwrap();
    let [center_x, center_y] = tree
        .world_homography(overlay)
        .unwrap()
        .point([10., 6.])
        .unwrap();
    close(center_x, hit[0]);
    close(center_y, hit[1]);
}
