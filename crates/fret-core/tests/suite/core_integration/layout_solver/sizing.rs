use super::*;

#[test]
fn unbounded_percentage_clamp_tracks_parent_across_the_minimum() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.), Fr(1.)));
    let leaf = child(
        &mut tree,
        root,
        topology(
            Frame,
            AxisSizing::length_clamp(Px(240.), Length::Percent(50.), None),
            AxisSizing::Length(Px(20.)),
        ),
    );
    for (width, expected) in [(400., 240.), (800., 400.), (480., 240.)] {
        tree.layout(pass(width, 100.));
        assert_eq!(geometry(&tree, leaf).width, expected);
    }
}

#[test]
fn atomic_sizes_resolve_percent_calc_clamp_fill_and_weighted_fractions() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Row, Fr(1.0), AxisSizing::Length(Px(40.))),
    );
    let percent = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| style.w = Some(AxisSizing::Length(Length::Percent(10.)))),
    );
    let calc = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| {
            style.w = style
                .calc_length("calc(10% + 12px)")
                .map(AxisSizing::Length);
        }),
    );
    let inverted = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| {
            style.w = Some(AxisSizing::Clamp {
                min: Px(58.),
                value: Px(f32::NAN),
                max: Some(Px(15.)),
            });
            style.min_width = Px(300.);
        }),
    );
    let invalid = child(&mut tree, root, fixed(f32::INFINITY, f32::NEG_INFINITY));
    let a = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| style.w = Some(Fr(1.0))),
    );
    let b = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| style.w = Some(Fr(2.))),
    );
    let zero = child(
        &mut tree,
        root,
        fixed(0., 20.).with(|style| style.w = Some(Fr(f32::NAN))),
    );
    tree.layout(pass(300., 40.));
    for (id, expected) in [
        (percent, 30.),
        (calc, 42.),
        (inverted, 58.),
        (invalid, 0.),
        (a, 170. / 3.),
        (b, 340. / 3.),
        (zero, 0.),
    ] {
        assert!(
            (geometry(&tree, id).width - expected).abs() < 0.001,
            "{id:?}: {:?}",
            geometry(&tree, id)
        );
    }
    assert_eq!(geometry(&tree, invalid).height, 0.);
}

#[test]
fn auto_stretches_fit_hugs_and_bounded_intrinsic_probes_respect_the_border_box() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Col, AxisSizing::Length(Px(100.)), Fit)
            .with(|style| style.align_items = AlignItems::STRETCH),
    );
    let a = child(
        &mut tree,
        root,
        fixed(0., 8.).with(|style| style.w = Some(Auto)),
    );
    let b = child(
        &mut tree,
        root,
        fixed(0., 8.).with(|style| style.w = Some(Fit)),
    );
    let capped = tree.spawn(
        NodeKind::Box,
        topology(
            Frame,
            AxisSizing::BoundedFit {
                min: Px(50.),
                max: Some(Px(30.)),
            },
            Fit,
        )
        .with(|style| {
            style.padding = EdgeInsets::all(Px(5.));
            style.margin = EdgeInsets::all(Px(7.));
        }),
    );
    let mut measured_fit =
        |id, _: &NodeKind, _: ResolvedTextStyle<'_>, _, available: Size<AvailableSpace>| {
            if id == capped {
                assert_eq!(available.width, AvailableSpace::Definite(40.));
            }
            Size::new(22., 8.)
        };
    tree.layout(pass(180., 100.).with_measure(&mut measured_fit));
    assert_eq!(geometry(&tree, a).width, 100.);
    assert_eq!(geometry(&tree, b).width, 22.);
    assert_eq!(geometry(&tree, capped).width, 50.);
    tree.node_mut(root)
        .unwrap()
        .edit_style(|style| style.align_items = AlignItems::END)
        .unwrap();
    tree.layout(pass(180., 100.).with_measure(&mut measured_fit));
    assert_eq!(geometry(&tree, a).x, 78.);
    assert_eq!(geometry(&tree, b).x, 78.);
    let mut intrinsic =
        |_, _: &NodeKind, _: ResolvedTextStyle<'_>, _, space: Size<AvailableSpace>| {
            assert_eq!(space.width, AvailableSpace::MaxContent);
            Size::new(260., 10.)
        };
    let unbounded = tree.spawn(NodeKind::Box, topology(Frame, Fit, Fit));
    tree.layout(
        pass(180., 100.)
            .for_root(
                unbounded,
                fret_core::layout::RootSizing::Intrinsic { max: None },
            )
            .with_measure(&mut intrinsic),
    );
    assert_eq!(geometry(&tree, unbounded).width, 260.);
}

#[test]
fn revealing_a_node_projects_against_the_current_effective_parent() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Stack, Fr(1.0), AxisSizing::Length(Px(60.))).with(|style| {
            style.justify_items = Some(AlignItems::STRETCH);
        }),
    );
    let wrapper = child(
        &mut tree,
        root,
        NodeStyle::default().with(|style| style.display_mode = DisplayMode::Contents),
    );
    let item = child(
        &mut tree,
        wrapper,
        topology(Frame, Auto, AxisSizing::Length(Px(12.))).with(|style| {
            style.display_mode = DisplayMode::None;
        }),
    );
    child(&mut tree, item, fixed(24., 12.));
    tree.layout(pass(120., 60.));
    assert_eq!(geometry(&tree, item).width, 0.);
    tree.node_mut(root)
        .unwrap()
        .edit_style(|style| {
            style.topology = Some(Row);
            style.align_items = AlignItems::END;
        })
        .unwrap();
    tree.layout(pass(120., 60.));
    tree.node_mut(item)
        .unwrap()
        .edit_style(|style| style.display_mode = DisplayMode::Auto)
        .unwrap();
    tree.layout(pass(120., 60.));
    assert_eq!(geometry(&tree, item), Rect::new(0., 48., 24., 12.));
}

#[test]
fn aspect_ratio_padding_floor_never_inflates_the_external_dimension() {
    for parent in [Row, Grid, Stack, Frame] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, topology(parent, Fit, Fit));
        let child = child(
            &mut tree,
            root,
            topology(Frame, AxisSizing::Length(Px(80.)), Auto).with(|style| {
                style.aspect_ratio = Some(2.);
                style.padding = EdgeInsets {
                    top: Px(30.),
                    bottom: Px(30.),
                    ..EdgeInsets::ZERO
                };
            }),
        );
        tree.layout(pass(300., 230.));
        assert_eq!(
            geometry(&tree, child),
            Rect::new(0., 0., 80., 60.),
            "{parent:?}"
        );
        assert_eq!(geometry(&tree, root).width, 80., "{parent:?}");
    }
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Row, Fr(1.0), Fit));
    let preview = child(
        &mut tree,
        root,
        topology(Frame, Fr(1.), Auto).with(|style| style.aspect_ratio = Some(2.)),
    );
    tree.layout(pass(180., 240.));
    assert_eq!(geometry(&tree, preview), Rect::new(0., 0., 180., 90.));

    let root = tree.spawn(
        NodeKind::Box,
        topology(Stack, AxisSizing::Length(Px(160.)), Fit),
    );
    let preview = child(
        &mut tree,
        root,
        topology(
            Frame,
            AxisSizing::Clamp {
                min: Px(20.),
                value: Px(120.),
                max: Some(Px(80.)),
            },
            Auto,
        )
        .with(|style| style.aspect_ratio = Some(2.)),
    );
    tree.layout(pass(180., 240.));
    assert_eq!(geometry(&tree, preview), Rect::new(0., 0., 80., 40.));
}

#[test]
fn clamp_upper_limits_constrain_the_aspect_ratio() {
    for (max, width) in [
        (None, 120.),
        (Some(Px(80.)), 80.),
        (Some(Length::Percent(50.)), 100.),
        (Some(Length::Rem(5.)), 80.),
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            topology(Stack, AxisSizing::Length(Px(200.)), Fit),
        );
        let preview = child(
            &mut tree,
            root,
            topology(
                Frame,
                AxisSizing::Clamp {
                    min: Px(20.),
                    value: Px(120.),
                    max,
                },
                Auto,
            )
            .with(|s| s.aspect_ratio = Some(2.)),
        );
        tree.layout(pass(200., 200.));
        tree.layout(pass(220., 200.));
        tree.layout(pass(200., 200.));
        tree.clear_dirty();
        // Measure the retained steady-state path after both viewport sizes
        // have been solved. Viewport changes also exercise grid scratch space.
        let stats = measure(|| {
            for _ in 0..10 {
                tree.layout(pass(200., 200.));
            }
        });
        assert_eq!(stats.count_current, 0);
        assert_eq!(stats.count_total, 0, "{max:?} {stats:?}");
        assert_eq!(
            geometry(&tree, preview),
            Rect::new(0., 0., width, width / 2.),
            "{max:?}"
        );
    }
}
