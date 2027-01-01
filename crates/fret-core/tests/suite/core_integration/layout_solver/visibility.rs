use super::*;

const CORNER_CUT: &str = "polygon(100% 0%, 100% 100%, 0% 100%)";

#[test]
fn disjoint_ancestor_polygons_hide_the_reference_and_retire_the_detached_popup() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let outer = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            assert!(style.apply_property(
                "clip-path",
                &UiValue::Str("polygon(0% 0%, 80% 0%, 0% 80%)".into())
            ));
        }),
    );
    let inner = child(
        &mut tree,
        outer,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        ),
    );
    let anchor = child(&mut tree, inner, fixed(100., 100.));
    let popup = child(&mut tree, surface, fixed(20., 12.));
    let auto_close = child(&mut tree, surface, fixed(20., 12.));
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(popup, LayerKind::Persistent),
        anchor,
    );
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(auto_close, LayerKind::Popover).with(|layer| layer.hide_when_detached = true),
        anchor,
    );
    tree.layout(pass(100., 100.));
    assert_eq!(
        tree.visual_bounds(anchor),
        Some(Rect::new(0., 0., 100., 100.))
    );
    assert!(
        !tree
            .layer_placement(popup)
            .unwrap()
            .visibility()
            .reference_hidden()
    );
    assert!(tree.opening_id(auto_close).is_some());

    assert!(tree.node_mut(inner).unwrap().apply_property(
        "clip-path",
        &UiValue::Str("polygon(20% 100%, 100% 20%, 100% 100%)".into()),
    ));
    tree.layout(pass(100., 100.));
    assert!(
        tree.layer_placement(popup)
            .unwrap()
            .visibility()
            .reference_hidden()
    );
    assert_eq!(tree.opening_id(auto_close), None);
    let warmed = measure(|| {
        for _ in 0..16 {
            assert_eq!(tree.overlay_anchor_bounds(surface, anchor), None);
        }
    });
    assert_eq!(warmed.count_total, 0);
    assert_eq!(warmed.bytes_total, 0);
}

#[test]
fn panel_local_hide_uses_rounded_and_polygonal_ancestor_contours() {
    for rounded in [true, false] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
        let panel = child(
            &mut tree,
            surface,
            topology(
                Stack,
                AxisSizing::Length(Px(100.)),
                AxisSizing::Length(Px(100.)),
            ),
        );
        let clipper = child(
            &mut tree,
            panel,
            topology(
                Stack,
                AxisSizing::Length(Px(100.)),
                AxisSizing::Length(Px(100.)),
            )
            .with(|style| {
                if rounded {
                    style.clip_children = true;
                    style.corners = Corners::all(50.);
                } else {
                    assert!(style.apply_property("clip-path", &UiValue::Str(CORNER_CUT.into())));
                }
            }),
        );
        let anchor = child(
            &mut tree,
            clipper,
            fixed(2., 2.).with(|style| {
                style.offset_x = Some(Px(2.));
                style.offset_y = Some(Px(2.));
            }),
        );
        let popup = child(&mut tree, panel, fixed(20., 12.));
        open_reference_visibility_popup(
            &mut tree,
            surface,
            Some(panel),
            Layer::new(popup, LayerKind::Persistent),
            anchor,
        );

        tree.layout(pass(100., 100.));
        assert_eq!(tree.visual_bounds(anchor), Some(Rect::new(2., 2., 2., 2.)));
        let visibility = tree.layer_placement(popup).unwrap().visibility();
        assert!(visibility.reference_hidden(), "rounded={rounded}");
        assert!(!visibility.escaped(), "rounded={rounded}");
    }
}

#[test]
fn editing_a_warm_clip_refreshes_visibility_and_detachment_during_hover() {
    for clip_path in [false, true] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
        let clipper = child(
            &mut tree,
            surface,
            topology(
                Stack,
                AxisSizing::Length(Px(100.)),
                AxisSizing::Length(Px(100.)),
            )
            .with(|style| style.clip_children = true),
        );
        let anchor = child(
            &mut tree,
            clipper,
            fixed(2., 2.).with(|style| {
                style.offset_x = Some(Px(2.));
                style.offset_y = Some(Px(2.));
            }),
        );
        let popup = child(&mut tree, surface, fixed(20., 12.));
        let auto_close = child(&mut tree, surface, fixed(20., 12.));
        open_reference_visibility_popup(
            &mut tree,
            surface,
            None,
            Layer::new(popup, LayerKind::Persistent),
            anchor,
        );
        open_reference_visibility_popup(
            &mut tree,
            surface,
            None,
            Layer::new(auto_close, LayerKind::Persistent)
                .with(|layer| layer.hide_when_detached = true),
            anchor,
        );
        tree.layout(pass(100., 100.));
        assert!(
            !tree
                .layer_placement(popup)
                .unwrap()
                .visibility()
                .reference_hidden()
        );
        assert!(tree.layer_placement(auto_close).is_some());

        tree.track_layout_solves(true);
        let mut clipper = tree.node_mut(clipper).unwrap();
        if clip_path {
            assert!(clipper.apply_property("clip-path", &UiValue::Str(CORNER_CUT.into())));
        } else {
            clipper.set_corners(Corners::all(50.)).unwrap();
        }
        tree.reconcile_pointer_hover(surface);
        assert!(
            tree.layer_placement(popup)
                .unwrap()
                .visibility()
                .reference_hidden()
        );
        assert!(tree.opening_id(auto_close).is_none());
        assert_eq!(tree.layout_solve_count(), 0);
    }
}

#[test]
fn a_deep_panel_with_identity_screen_projection_keeps_its_reference_visible() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.clip_children = true;
            style.corners = Corners::all(10.);
        }),
    );
    tree.node_mut(panel)
        .unwrap()
        .set_transform(Transform2d {
            perspective: 1.,
            translate_z: -20_000.,
            scale: [20_001.; 2],
            origin: [0.; 2],
            ..Default::default()
        })
        .unwrap();
    let anchor = child(
        &mut tree,
        panel,
        fixed(12., 10.).with(|style| {
            style.offset_x = Some(Px(20.));
            style.offset_y = Some(Px(20.));
        }),
    );
    for host in [Some(panel), None] {
        let popup = child(&mut tree, panel, fixed(20., 12.));
        open_reference_visibility_popup(
            &mut tree,
            surface,
            host,
            Layer::new(popup, LayerKind::Persistent),
            anchor,
        );
        tree.layout(pass(100., 100.));
        assert_eq!(
            tree.visual_bounds(anchor),
            Some(Rect::new(20., 20., 12., 10.))
        );
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(
            tree.placement_status(popup),
            Some(PlacementStatus::Placed(placed))
        );
        assert!(
            !placed.visibility().reference_hidden(),
            "panel-local={}",
            host.is_some()
        );
        assert_eq!(placed.surface_bounds(), Rect::new(20., 30., 20., 12.));
    }
}

#[test]
fn a_panel_local_popup_accepts_a_sibling_anchor_at_a_different_projective_depth() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let mount = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        ),
    );
    let panel = child(
        &mut tree,
        mount,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.clip_children = true;
            style.corners = Corners::all(10.);
        }),
    );
    let anchor = child(&mut tree, mount, fixed(12., 10.));
    let popup = child(&mut tree, panel, fixed(20., 12.));
    let lifetime = std::sync::Arc::new(());
    tree.set_mount_interaction_limits(mount, std::sync::Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    tree.node_mut(panel)
        .unwrap()
        .set_transform(Transform2d {
            perspective: 1.,
            translate_z: -32_767.,
            scale: [32_768.; 2],
            origin: [0.; 2],
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(100., 100.));
    assert_eq!(
        tree.world_homography(panel).unwrap().0,
        [[32768., 0., 0.], [0., 32768., 0.], [0., 0., 32768.]]
    );
    assert_eq!(
        tree.world_homography(anchor),
        Some(fret_render::Homography2d::IDENTITY)
    );

    let opening = open_reference_visibility_popup(
        &mut tree,
        surface,
        Some(panel),
        Layer::new(popup, LayerKind::Popover),
        anchor,
    );
    tree.layout(pass(100., 100.));
    assert_eq!(tree.opening_id(popup), Some(opening));
    let Some(PlacementStatus::Placed(placed)) = tree.placement_status(popup) else {
        panic!(
            "expected a placed popup, got {:?}",
            tree.placement_status(popup)
        );
    };
    assert!(!placed.visibility().reference_hidden());
    assert_eq!(placed.local_bounds(), Rect::new(0., 10., 20., 12.));
    assert_eq!(placed.surface_bounds(), placed.local_bounds());

    tree.append_child(panel, anchor).unwrap();
    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            translate: [20. / 32_768.; 2],
            scale: [1. / 32_768.; 2],
            translate_z: 32_767.,
            origin: [0.; 2],
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(100., 100.));
    assert_eq!(
        tree.world_homography(anchor).unwrap().0,
        [[1., 0., 0.], [0., 1., 0.], [20., 20., 1.]]
    );
    let placed = tree.layer_placement(popup).unwrap();
    assert!(!placed.visibility().reference_hidden());
    assert_eq!(placed.surface_bounds(), Rect::new(20., 30., 20., 12.));
}

#[test]
fn hide_when_detached_keeps_a_zero_width_caret_inside_the_viewport_and_on_its_edge() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let caret = child(
        &mut tree,
        surface,
        fixed(0., 12.).with(|style| {
            style.offset_x = Some(Px(20.));
            style.offset_y = Some(Px(30.));
        }),
    );
    let popup = child(&mut tree, surface, fixed(20., 12.));
    let request = OpenPresentation::surface(
        surface,
        Layer::new(popup, LayerKind::Persistent).with(|layer| layer.hide_when_detached = true),
    )
    .with_floating(bottom_start_floating(
        PlacementTarget::Anchor(caret),
        &[PlacementStep::Hide],
    ));
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(pass(100., 80.));
    assert_eq!(
        tree.visual_bounds(caret),
        Some(Rect::new(20., 30., 0., 12.))
    );
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.anchor_point, [20., 42.]);

    for x in [24., 100.] {
        assert!(
            tree.node_mut(caret)
                .unwrap()
                .set_transform(Transform2d {
                    translate: [x - 20., 0.],
                    ..Transform2d::default()
                })
                .unwrap()
        );
        tree.layout(pass(100., 80.));
        assert_eq!(tree.opening_id(popup), Some(opening));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.anchor_point, [x, 42.]);
        assert!(!placed.visibility().reference_hidden());
    }
}

#[test]
fn mixed_polygon_and_rounded_ancestor_clips_hide_and_retire_disjoint_anchor() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let circle = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.clip_children = true;
            style.corners = fret_render::Corners::all(50.0);
        }),
    );
    let triangle = child(
        &mut tree,
        circle,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            assert!(style.apply_property(
                "clip-path",
                &UiValue::Str("polygon(0% 0%, 24% 0%, 0% 24%)".into())
            ));
        }),
    );
    let anchor = child(&mut tree, triangle, fixed(100., 100.));
    let popup = child(&mut tree, surface, fixed(20., 12.));
    let auto_close = child(&mut tree, surface, fixed(20., 12.));
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(popup, LayerKind::Persistent),
        anchor,
    );
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(auto_close, LayerKind::Popover).with(|layer| layer.hide_when_detached = true),
        anchor,
    );
    tree.layout(pass(100., 100.));
    assert!(
        tree.layer_placement(popup)
            .unwrap()
            .visibility()
            .reference_hidden()
    );
    assert_eq!(tree.opening_id(auto_close), None);
}

#[test]
fn disjoint_nested_rounded_circles_with_polygon_clip_hide_and_retire_anchor() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let circle_a = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.clip_children = true;
            style.corners = fret_render::Corners::all(50.0);
        }),
    );
    let circle_b = child(
        &mut tree,
        circle_a,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(100.)),
        )
        .with(|style| {
            style.offset_x = Some(Px(80.));
            style.offset_y = Some(Px(80.));
            style.clip_children = true;
            style.corners = fret_render::Corners::all(50.0);
        }),
    );
    let poly = child(
        &mut tree,
        circle_b,
        topology(
            Stack,
            AxisSizing::Length(Px(20.)),
            AxisSizing::Length(Px(20.)),
        )
        .with(|style| {
            assert!(style.apply_property(
                "clip-path",
                &UiValue::Str("polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%)".into())
            ));
        }),
    );
    let anchor = child(&mut tree, poly, fixed(20., 20.));
    let popup = child(&mut tree, surface, fixed(20., 12.));
    let auto_close = child(&mut tree, surface, fixed(20., 12.));
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(popup, LayerKind::Persistent),
        anchor,
    );
    open_reference_visibility_popup(
        &mut tree,
        surface,
        None,
        Layer::new(auto_close, LayerKind::Popover).with(|layer| layer.hide_when_detached = true),
        anchor,
    );
    tree.layout(pass(200., 200.));
    assert!(
        tree.layer_placement(popup)
            .unwrap()
            .visibility()
            .reference_hidden()
    );
    assert_eq!(tree.opening_id(auto_close), None);
}

#[test]
fn polygonal_visibility_uses_smoothed_corner_boundaries() {
    for (smoothing, offset, visible) in [(0.0, 16.0, false), (0.6, 16.0, true), (0.6, 4.0, false)] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
        let polygon = child(
            &mut tree,
            surface,
            fixed(320., 240.).with(|style| {
                assert!(style.apply_property(
                    "clip-path",
                    &UiValue::Str("polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%)".into())
                ));
            }),
        );
        let mut parent = polygon;
        for _ in 0..2 {
            parent = child(
                &mut tree,
                parent,
                topology(
                    Stack,
                    AxisSizing::Length(Px(320.)),
                    AxisSizing::Length(Px(240.)),
                )
                .with(|style| {
                    style.clip_children = true;
                    style.corners = fret_render::Corners::all(80.0);
                    style.corner_smoothing = Some(smoothing);
                }),
            );
        }
        let anchor = child(
            &mut tree,
            parent,
            fixed(4., 4.).with(|style| {
                style.offset_x = Some(Px(offset));
                style.offset_y = Some(Px(offset));
            }),
        );
        let popup = child(&mut tree, surface, fixed(20., 12.));
        open_reference_visibility_popup(
            &mut tree,
            surface,
            None,
            Layer::new(popup, LayerKind::Persistent),
            anchor,
        );
        tree.layout(pass(320., 240.));
        assert_eq!(
            tree.layer_placement(popup)
                .unwrap()
                .visibility()
                .reference_hidden(),
            !visible
        );
    }
}
