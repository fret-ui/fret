use super::*;

#[test]
fn a_scoped_pass_settles_a_layer_presented_on_an_ordinary_child_surface() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let surface = child(
        &mut tree,
        root,
        topology(
            Stack,
            AxisSizing::Length(Px(120.)),
            AxisSizing::Length(Px(80.)),
        ),
    );
    let popup = child(&mut tree, surface, fixed(30., 12.));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Point([20., 30.]),
        &[],
    ));
    tree.open_presentation(request).unwrap();
    assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));

    tree.layout(pass(160., 100.).for_root(surface, RootSizing::Surface));
    assert_eq!(tree.layer_surface(popup), Some(surface));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.surface_bounds(), Rect::new(20., 30., 30., 12.));
}

#[test]
fn a_full_pass_uses_its_shorter_viewport_instead_of_the_previous_scoped_viewport() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let anchor = child(
        &mut tree,
        surface,
        fixed(20., 10.).with(|style| {
            style.offset_x = Some(Px(20.));
            style.offset_y = Some(Px(70.));
        }),
    );
    let popup = child(&mut tree, surface, fixed(30., 40.));
    let mut request = OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(anchor),
        &[PlacementStep::Flip {
            cross_axis: false,
            fallback: FallbackStrategy::OppositeOnly,
        }],
    ));
    tree.open_presentation(request).unwrap();

    tree.layout(pass(160., 200.).for_root(surface, RootSizing::Surface));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.side, PlacementSide::Below);
    assert_eq!(placed.surface_bounds(), Rect::new(20., 80., 30., 40.));

    tree.layout(pass(160., 100.));
    let placed = tree.layer_placement(popup).unwrap();
    assert_eq!(placed.side, PlacementSide::Above);
    assert_eq!(placed.surface_bounds(), Rect::new(20., 30., 30., 40.));
}

#[test]
fn full_layout_replaces_scoped_letterbox_geometry_even_when_the_viewport_is_unchanged() {
    for width in [100., 200.] {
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
        let opening = open_reference_visibility_popup(
            &mut tree,
            surface,
            None,
            Layer::new(popup, LayerKind::Persistent),
            anchor,
        );
        let mapping = SurfaceMapping::new(
            [440., 240.],
            Rect::new(20.25, 15.25, width * 2., 200.),
            2.,
            2.,
            [0.; 4],
        );
        tree.layout(pass(200., 100.));
        tree.layout(
            pass(width, 100.)
                .for_root(surface, RootSizing::Surface)
                .with_mapping(mapping),
        );
        assert!(mapping.has_letterbox());
        assert_eq!(tree.surface_mapping(anchor), Some(mapping));
        assert_eq!(
            tree.layer_placement(popup)
                .unwrap()
                .visibility()
                .reference_hidden,
            width == 100.
        );
        assert!(tree.needs_layout(&pass(200., 100.)));
        tree.update_presentation(
            opening,
            PresentationUpdate {
                hide_when_detached: Some(true),
                ..Default::default()
            },
        )
        .unwrap();

        tree.layout(pass(200., 100.));
        assert_eq!(tree.surface_mapping(anchor), None);
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert!(
            !tree
                .layer_placement(popup)
                .unwrap()
                .visibility()
                .reference_hidden
        );
        assert!(!tree.needs_layout(&pass(200., 100.)));
    }
}

#[cfg(feature = "test-support")]
#[test]
fn clean_layout_oracle_uses_floating_specs_and_fresh_geometry_in_dependency_order() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let upstream = child(&mut tree, surface, fixed(17., 14.));
    let dependent = child(&mut tree, surface, fixed(19., 10.));
    let match_width = [PlacementStep::Size(PlacementSize::MATCH_ANCHOR_WIDTH)];
    let upstream_spec = |width| {
        bottom_start_floating(
            PlacementTarget::Rect(Rect::new(30., 20., width, 10.)),
            &match_width,
        )
    };
    let mut request =
        OpenPresentation::surface(surface, Layer::new(upstream, LayerKind::Persistent));
    request.floating = Some(upstream_spec(60.));
    let opening = tree.open_presentation(request).unwrap();
    let mut request = OpenPresentation::surface(surface, Layer::new(dependent, LayerKind::Popover));
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(upstream),
        &match_width,
    ));
    tree.open_presentation(request).unwrap();

    let metrics = ViewportMetrics::new([240., 180.]);
    tree.layout(LayoutPass::new(metrics));
    let roots = [upstream, dependent];
    let live_before = roots.map(|root| geometry(&tree, root));
    assert_eq!(live_before.map(|bounds| bounds.width), [60., 60.]);

    tree.update_presentation(
        opening,
        PresentationUpdate {
            floating: Some(Some(upstream_spec(80.))),
            ..PresentationUpdate::default()
        },
    )
    .unwrap();
    let mut text = TextLayoutCache::new();
    let clean = tree.clean_layout_rects(Some(surface), metrics, &mut text, 1.);
    let clean_bounds = roots.map(|root| {
        clean
            .iter()
            .find_map(|&(node, bounds)| (node == root).then_some(bounds))
            .unwrap()
    });
    assert_eq!(
        clean_bounds,
        [Rect::new(0., 0., 80., 14.), Rect::new(0., 0., 80., 10.)]
    );
    assert_eq!(roots.map(|root| geometry(&tree, root)), live_before);

    tree.layout(LayoutPass::new(metrics));
    assert_eq!(roots.map(|root| geometry(&tree, root)), clean_bounds);
    assert_eq!(
        tree.visual_bounds(dependent),
        Some(Rect::new(30., 44., 80., 10.))
    );
}

#[cfg(feature = "test-support")]
#[test]
fn clean_layout_skips_the_dependents_of_a_detached_retained_layer() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let anchor = child(&mut tree, surface, fixed(60., 10.));
    let upstream = child(&mut tree, surface, fixed(17., 14.));
    let dependent = child(&mut tree, surface, fixed(19., 10.));
    let grandchild = child(&mut tree, dependent, fixed(7., 5.));
    let other = child(&mut tree, surface, fixed(24., 10.));
    for (root, target) in [(upstream, anchor), (dependent, upstream)] {
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(root, LayerKind::Persistent).with(|layer| {
                layer.placement_target = Some(PlacementTarget::Anchor(target));
                layer.placement_size = PlacementSize::MATCH_ANCHOR_WIDTH;
            }),
        ))
        .unwrap();
    }
    let viewport = ViewportMetrics::new([240., 180.]);
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(
        [upstream, dependent].map(|root| geometry(&tree, root).width),
        [60., 60.]
    );
    tree.detach_subtree(anchor).unwrap();
    tree.layout(LayoutPass::new(viewport));
    let live = [upstream, dependent].map(|root| tree.layer_placement(root).unwrap());
    assert_eq!(live.map(|placed| placed.bounds.width), [60., 60.]);

    let clean = tree.clean_layout_rects(Some(surface), viewport, &mut TextLayoutCache::new(), 1.);
    assert!(clean.contains(&(other, tree.local_bounds(other).unwrap())));
    for (node, bounds) in clean {
        assert!(![upstream, dependent, grandchild].contains(&node));
        assert_eq!(tree.local_bounds(node), Some(bounds));
    }
    assert_eq!(
        [upstream, dependent].map(|root| tree.layer_placement(root).unwrap()),
        live
    );
}
