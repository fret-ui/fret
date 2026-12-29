use super::*;

#[test]
fn split_prepass_updates_flex_and_grid_before_child_width_is_read() {
    for kind in [Row, Col, Flow, Grid, Stack, Frame] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            topology(kind, Fr(1.0), AxisSizing::Length(Px(60.))).with(|style| {
                style.padding = EdgeInsets::all(Px(10.));
                style.gap = Px(5.);
                if kind == Grid {
                    style.grid_template_columns = vec![GridTrack::length(Length::MaxContent)];
                }
            }),
        );
        let wrapper = child(
            &mut tree,
            root,
            NodeStyle::default().with(|style| style.display_mode = DisplayMode::Contents),
        );
        let has_prefix = matches!(kind, Row | Flow);
        if has_prefix {
            child(&mut tree, wrapper, fixed(20., 10.));
        }
        let lead = child(
            &mut tree,
            wrapper,
            fixed(0., 25.).with(|style| {
                style.w = Some(AxisSizing::SplitLead);
                style.margin.start = Px(5.);
            }),
        );
        tree.set_split_scope(
            root,
            Some(SplitScopeConfig {
                ratio: 0.5,
                min_split: 20.,
                max_split: 300.,
                min_field: 50.,
                leaf_min: 12.,
            }),
        )
        .unwrap();
        for width in [
            320., 460., 260., 280., 300., 340., 360., 380., 400., 420., 440., 480., 460., 320.,
        ] {
            tree.layout(pass(width, 90.));
            let expected = (width - 20.) * 0.5 - 5. - if has_prefix { 25. } else { 0. };
            assert_eq!(geometry(&tree, lead).width, expected, "{kind:?} {width}");
            assert_eq!(geometry(&tree, lead).x + expected, width * 0.5);
        }
        tree.node_mut(lead)
            .unwrap()
            .edit_style(|style| style.display_mode = DisplayMode::None)
            .unwrap();
        tree.layout(pass(460., 90.));
        assert_eq!(geometry(&tree, lead).width, 0.);
        tree.node_mut(lead)
            .unwrap()
            .edit_style(|style| style.display_mode = DisplayMode::Auto)
            .unwrap();
        tree.layout(pass(460., 90.));
        assert_eq!(geometry(&tree, lead).x + geometry(&tree, lead).width, 230.);
    }
}

#[test]
fn query_activates_a_hoisted_split_lead_in_the_current_probe() {
    let mut tree = UiTree::new();
    let scope = tree.spawn(
        NodeKind::Box,
        topology(Stack, Fr(1.0), AxisSizing::Length(Px(60.))),
    );
    let host = child(
        &mut tree,
        scope,
        topology(
            Stack,
            AxisSizing::Length(Length::Percent(100.)),
            AxisSizing::Length(Px(40.)),
        ),
    );
    let fragment = child(
        &mut tree,
        host,
        NodeStyle::default().with(|style| style.display_mode = DisplayMode::Contents),
    );
    let lead = child(&mut tree, fragment, fixed(15., 20.));
    tree.set_split_scope(
        scope,
        Some(SplitScopeConfig {
            ratio: 0.5,
            min_split: 20.,
            max_split: 200.,
            min_field: 30.,
            leaf_min: 12.,
        }),
    )
    .unwrap();
    tree.set_container_query_scope(
        host,
        Some(query(
            ContainerComparison::AtLeast,
            200.,
            lead,
            query_layout(|layout| layout.w = Some(AxisSizing::SplitLead)),
        )),
    )
    .unwrap();
    for (width, active, lead_width) in [
        (160., 0, 15.),
        (200., 1, 100.),
        (160., 0, 15.),
        (240., 1, 120.),
    ] {
        tree.layout(pass(width, 60.));
        assert_eq!(tree.container_query_matches(host), Some(active));
        assert_eq!(
            geometry(&tree, lead).width,
            lead_width,
            "viewport width {width}"
        );
    }
}

#[test]
fn query_crosses_breakpoint_in_preorder_and_reveals_hidden_subscribers() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Col, Fr(1.0), AxisSizing::Length(Px(80.))),
    );
    let host = child(
        &mut tree,
        root,
        topology(
            Row,
            AxisSizing::Length(Length::Percent(75.)),
            AxisSizing::Length(Px(60.)),
        ),
    );
    let group = child(
        &mut tree,
        host,
        topology(Row, Fit, AxisSizing::Length(Px(30.)))
            .with(|s| s.display_mode = DisplayMode::None),
    );
    let item = child(&mut tree, group, fixed(30., 20.));
    let tail = child(&mut tree, host, fixed(20., 20.));
    let rule = |target, layout| ContainerQueryRule {
        breakpoint: 0,
        priority: 0,
        target,
        layout,
    };
    tree.set_container_query_scope(
        host,
        Some(ContainerQueryScope {
            breakpoints: vec![ContainerBreakpoint {
                predicate: ContainerPredicate {
                    axis: LayoutAxis::X,
                    comparison: ContainerComparison::AtLeast,
                    threshold: 150.,
                },
                and: Some(ContainerPredicate {
                    axis: LayoutAxis::Y,
                    comparison: ContainerComparison::AtLeast,
                    threshold: 60.,
                }),
            }],
            rules: vec![
                rule(
                    item,
                    query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(45.)))),
                ),
                rule(
                    group,
                    query_layout(|layout| layout.display = Some(DisplayMode::Auto)),
                ),
                rule(host, query_layout(|layout| layout.gap = Some(Px(9.)))),
            ],
        }),
    )
    .unwrap();
    for (width, active) in [
        (180., false),
        (200., true),
        (240., true),
        (180., false),
        (200., true),
    ] {
        tree.layout(pass(width, 80.));
        assert_eq!(tree.container_query_matches(host), Some(u8::from(active)));
        assert_eq!(tree.is_available(item), active);
        assert_eq!(geometry(&tree, tail).x, if active { 54. } else { 0. });
        assert_eq!(geometry(&tree, item).width, if active { 45. } else { 0. });
        assert!(!tree.needs_layout(&pass(width, 80.)));
    }
    tree.set_container_query_scope(host, None).unwrap();
    tree.layout(pass(200., 80.));
    assert!(!tree.is_available(group));
    assert_eq!(geometry(&tree, tail).x, 0.);
}

#[test]
fn outer_query_reprojects_a_nested_query_before_its_children_are_measured() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Col, Fr(1.0), AxisSizing::Length(Px(80.))),
    );
    let nested = child(
        &mut tree,
        root,
        topology(
            Row,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(50.)),
        ),
    );
    let item = child(&mut tree, nested, fixed(12., 10.));
    let scope = |threshold, rules| ContainerQueryScope {
        breakpoints: vec![ContainerBreakpoint {
            predicate: ContainerPredicate {
                axis: LayoutAxis::X,
                comparison: ContainerComparison::AtLeast,
                threshold,
            },
            and: None,
        }],
        rules,
    };
    let rule = |target, layout| ContainerQueryRule {
        breakpoint: 0,
        priority: 0,
        target,
        layout,
    };
    tree.set_container_query_scope(
        nested,
        Some(scope(
            140.,
            vec![
                rule(
                    item,
                    query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(22.)))),
                ),
                rule(
                    nested,
                    query_layout(|layout| layout.padding = Some(EdgeInsets::all(Px(6.)))),
                ),
            ],
        )),
    )
    .unwrap();
    tree.set_container_query_scope(
        root,
        Some(scope(
            200.,
            vec![rule(
                nested,
                query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(160.)))),
            )],
        )),
    )
    .unwrap();
    for (width, active) in [
        (180., false),
        (200., true),
        (210., true),
        (180., false),
        (240., true),
    ] {
        tree.layout(pass(width, 80.));
        assert_eq!(tree.container_query_matches(nested), Some(u8::from(active)));
        assert_eq!(
            geometry(&tree, nested),
            Rect::new(0., 0., if active { 160. } else { 100. }, 50.)
        );
        assert_eq!(
            geometry(&tree, item),
            if active {
                Rect::new(6., 6., 22., 10.)
            } else {
                Rect::new(0., 0., 12., 10.)
            }
        );
        assert!(!tree.needs_layout(&pass(width, 80.)));
    }
    tree.append_child(root, item).unwrap();
    tree.layout(pass(240., 80.));
    assert_eq!(geometry(&tree, item), Rect::new(0., 50., 12., 10.));
}

#[test]
fn self_query_padding_does_not_oscillate_the_host_breakpoint() {
    for parent in [Row, Stack] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(parent, Fr(1.0), Fr(1.0)));
        let host = child(
            &mut tree,
            surface,
            topology(
                Row,
                AxisSizing::Length(Length::Percent(50.)),
                AxisSizing::Length(Px(40.)),
            ),
        );
        let item = child(&mut tree, host, fixed(10., 10.));
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::Less,
                120.,
                host,
                query_layout(|layout| {
                    layout.padding = Some(EdgeInsets {
                        start: Px(70.),
                        end: Px(70.),
                        ..EdgeInsets::ZERO
                    })
                }),
            )),
        )
        .unwrap();
        for (width, active) in [
            (200., 1),
            (201., 1),
            (200., 1),
            (250., 0),
            (200., 1),
            (240., 0),
            (239., 1),
            (240., 0),
        ] {
            tree.layout(pass(width, 60.));
            assert_eq!(
                tree.container_query_matches(host),
                Some(active),
                "{parent:?} at {width}px"
            );
            let shift = if active == 1 { 70. } else { 0. };
            assert_eq!(geometry(&tree, item).x, shift);
            assert_eq!(tree.layout_box_model(host).unwrap().content.x, shift);
        }
    }
}

#[test]
fn cancelling_exit_restores_the_latest_query_layout_on_descendants() {
    let mut tree = UiTree::new();
    let host = tree.spawn(
        NodeKind::Box,
        topology(Row, Fr(1.0), AxisSizing::Length(Px(50.))),
    );
    let branch = child(
        &mut tree,
        host,
        topology(Row, Fit, AxisSizing::Length(Px(20.))),
    );
    let item = child(&mut tree, branch, fixed(15., 10.));
    tree.set_container_query_scope(
        host,
        Some(query(
            ContainerComparison::AtLeast,
            200.,
            item,
            query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(45.)))),
        )),
    )
    .unwrap();
    tree.layout(pass(180., 50.));
    assert_eq!(geometry(&tree, item).width, 15.);
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(branch, 1).unwrap();
    tree.layout(pass(200., 50.));
    assert_eq!(tree.container_query_matches(host), Some(1));
    assert_eq!(geometry(&tree, item).width, 15.);
    assert!(tree.cancel_exit_snapshot(exit));
    tree.layout(pass(200., 50.));
    assert_eq!(geometry(&tree, item), Rect::new(0., 0., 45., 10.));
    assert_eq!(geometry(&tree, branch).width, 45.);
}
