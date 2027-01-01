use super::*;
use AxisSizing::Length as Len;
use LayoutAxis::{X, Y};
use fret_core::layout::{AlignContent, Display, FlexWrap, GridLanesDirection, Position};

// The second coordinate selects the flex main axis or the perpendicular
// direction to stretch in a two-dimensional grid.
const PARENTS: [(ContainerTopology, LayoutAxis); 10] = [
    (Row, X),
    (Col, Y),
    (Flow, X),
    (Flow, Y),
    (Frame, X),
    (Frame, Y),
    (Stack, X),
    (Stack, Y),
    (Grid, X),
    (Grid, Y),
];

fn surface(kind: ContainerTopology, main: LayoutAxis, stretch: bool) -> NodeStyle {
    topology(kind, Len(Px(300.)), Len(Px(160.))).with(|s| {
        s.flow_axis = main;
        s.flex_wrap = FlexWrap::NoWrap;
        if stretch {
            if main == X || matches!(kind, Col | Flow) {
                s.align_items = AlignItems::STRETCH;
            } else {
                s.justify_items = Some(AlignItems::STRETCH);
            }
        }
        if kind == Grid {
            s.grid_template_columns = vec![GridTrack::fr(1.)];
            s.grid_template_rows = vec![GridTrack::fr(1.)];
        }
    })
}

fn watch(tree: &mut UiTree, host: NodeId, expected: [f32; 2]) {
    let predicate =
        |axis, threshold| ContainerPredicate::new(axis, ContainerComparison::Equal, threshold);
    tree.set_container_query_scope(
        host,
        Some(ContainerQueryScope::new(
            vec![ContainerBreakpoint::new(
                predicate(X, expected[0]),
                Some(predicate(Y, expected[1])),
            )],
            vec![],
        )),
    )
    .unwrap();
}

#[test]
fn ratio_sources_and_query_extents_across_containers() {
    let mut failures = Vec::new();
    for (kind, main) in PARENTS {
        for cell in [Frame, Stack] {
            for stretch in [false, true] {
                let (both_auto, published) = match (stretch, main) {
                    (true, X) => ([240., 160.], [true; 2]),
                    (true, Y) => ([300., 200.], [true; 2]),
                    (false, _) => ([42., 56.], [false; 2]),
                };
                // A zero automatic minimum on the derived axis lets the 200px
                // basis shrink to the vertical flex container's 160px height.
                let fill_height = if main == Y && matches!(kind, Col | Flow) {
                    160.
                } else {
                    200.
                };
                for (w, h, expected, available) in [
                    (Auto, Auto, both_auto, published),
                    (Len(Px(180.)), Auto, [180., 120.], [true; 2]),
                    (Auto, Len(Px(120.)), [180., 120.], [true; 2]),
                    (Len(Px(180.)), Len(Px(80.)), [180., 80.], [true; 2]),
                    (Len(Length::Percent(60.)), Auto, [180., 120.], [true; 2]),
                    (Fr(1.), Auto, [300., fill_height], [true; 2]),
                    (Auto, Fr(1.), [240., 160.], [true; 2]),
                    (Len(Px(180.)), Fit, [180., 56.], [true, false]),
                    (Fit, Len(Px(120.)), [42., 120.], [false, true]),
                    (
                        AxisSizing::Clamp {
                            min: Px(50.),
                            value: Px(180.),
                            max: Some(Px(f32::INFINITY)),
                        },
                        Auto,
                        [180., 120.],
                        [true; 2],
                    ),
                    (
                        AxisSizing::ClampFr {
                            min: Px(50.),
                            fr: 1.,
                            max: Some(Px(150.)),
                        },
                        Auto,
                        [150., 100.],
                        [true; 2],
                    ),
                ] {
                    let mut tree = UiTree::new();
                    let root = tree.spawn(NodeKind::Box, surface(kind, main, stretch));
                    let host = child(
                        &mut tree,
                        root,
                        topology(cell, w, h).with(|s| s.aspect_ratio = Some(1.5)),
                    );
                    child(&mut tree, host, fixed(42., 56.));
                    watch(&mut tree, host, expected);
                    tree.layout(pass(800., 600.));
                    let rect = geometry(&tree, host);
                    let extents = tree.container_query_extents(host);
                    let mask = tree.container_query_matches(host);
                    if [rect.width, rect.height] != expected
                        || extents != [0, 1].map(|i| available[i].then_some(expected[i]))
                        || mask != Some(u8::from(available == [true; 2]))
                        || tree.needs_layout(&pass(800., 600.))
                    {
                        failures.push(format!("{kind:?}/{main:?} {cell:?} stretch={stretch} {w:?} {h:?}: expected {expected:?}, got {rect:?}, queries {extents:?} {mask:?}"));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn wrapped_lines_never_supply_cross_axis_but_main_fractions_still_lock() {
    for (kind, main) in [(Row, X), (Col, Y), (Flow, X), (Flow, Y)] {
        for wrap in [
            FlexWrap::Wrap,
            FlexWrap::WrapReverse,
            FlexWrap::Balance,
            FlexWrap::BalanceReverse,
        ] {
            for fraction in [false, true] {
                let mut tree = UiTree::new();
                let root = tree.spawn(
                    NodeKind::Box,
                    surface(kind, main, true).with(|s| s.flex_wrap = wrap),
                );
                let host = child(
                    &mut tree,
                    root,
                    topology(Frame, Auto, Auto).with(|s| {
                        s.aspect_ratio = Some(1.5);
                        if fraction {
                            if main == X {
                                s.w = Some(Fr(1.));
                            } else {
                                s.h = Some(Fr(1.));
                            }
                        }
                    }),
                );
                child(&mut tree, host, fixed(42., 56.));
                let expected = if main == X {
                    [300., 200.]
                } else {
                    [240., 160.]
                };
                watch(&mut tree, host, expected);
                tree.layout(pass(800., 600.));
                let rect = geometry(&tree, host);
                if fraction {
                    assert_eq!([rect.width, rect.height], expected);
                    assert_eq!(tree.container_query_extents(host), expected.map(Some));
                } else {
                    assert_eq!(tree.container_query_extents(host), [None; 2]);
                    assert_eq!(
                        if main == X { rect.width } else { rect.height },
                        if main == X { 42. } else { 56. }
                    );
                }
                assert_eq!(tree.container_query_matches(host), Some(u8::from(fraction)));
            }
        }
    }
}

#[test]
fn changing_stretch_basis_updates_nested_queries_in_the_same_layout() {
    for w in [Auto, Fr(1.)] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            topology(Col, Fr(1.), Len(Px(600.))).with(|s| s.align_items = AlignItems::STRETCH),
        );
        let host = child(
            &mut tree,
            root,
            topology(Stack, w, Auto).with(|s| s.aspect_ratio = Some(1.5)),
        );
        let nested = child(&mut tree, host, topology(Frame, Fr(1.), Fr(1.)));
        let item = child(&mut tree, nested, fixed(40., 56.));
        let mut scope = query(
            ContainerComparison::AtLeast,
            200.,
            item,
            query_layout(|l| l.h = Some(Len(Px(260.)))),
        );
        scope.breakpoints[0] =
            scope.breakpoints[0].with_predicate(scope.breakpoints[0].predicate().with_axis(Y));
        tree.set_container_query_scope(nested, Some(scope)).unwrap();
        for width in [300., 297., 300., 360., 240.] {
            tree.layout(pass(width, 600.));
            let height = width / 1.5;
            for id in [host, nested] {
                assert_eq!(geometry(&tree, id), Rect::new(0., 0., width, height));
                assert_eq!(
                    tree.container_query_extents(id),
                    [Some(width), Some(height)]
                );
            }
            assert_eq!(
                tree.container_query_matches(nested),
                Some(u8::from(height >= 200.))
            );
            assert_eq!(
                geometry(&tree, item).height,
                if height >= 200. { 260. } else { 56. }
            );
            assert!(!tree.needs_layout(&pass(width, 600.)));
        }
    }
}

#[test]
fn ratio_clamps_each_border_box_without_reverse_transfer() {
    for (kind, main) in PARENTS {
        for (min, max, expected) in [(0., 100., 60.), (90., 100., 90.), (0., 30., 60.)] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, surface(kind, main, true));
            let host = child(
                &mut tree,
                root,
                NodeStyle::default().with(|s| {
                    s.topology = Some(Frame);
                    s.width = Px(80.);
                    s.min_height = Px(min);
                    s.max_height = Px(max);
                    s.aspect_ratio = Some(2.);
                    s.padding = EdgeInsets::all(Px(28.));
                    s.border_width = 2.;
                }),
            );
            watch(&mut tree, host, [80., expected]);
            tree.layout(pass(800., 600.));
            assert_eq!(
                geometry(&tree, host),
                Rect::new(0., 0., 80., expected),
                "{kind:?}/{main:?}"
            );
            assert_eq!(
                tree.container_query_extents(host),
                [Some(80.), Some(expected)]
            );
            assert_eq!(tree.container_query_matches(host), Some(1));
        }
    }
}

#[test]
fn auto_margins_and_out_of_flow_items_do_not_acquire_a_stretch_basis() {
    for absolute in [false, true] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, surface(Col, Y, true));
        let host = child(
            &mut tree,
            root,
            topology(Frame, Auto, Auto).with(|s| {
                s.aspect_ratio = Some(1.5);
                if absolute {
                    s.position = fret_core::layout::Position::Absolute;
                } else {
                    s.margin.start = Length::Auto;
                }
            }),
        );
        child(&mut tree, host, fixed(42., 56.));
        tree.layout(pass(800., 600.));
        assert_eq!(tree.container_query_extents(host), [None; 2]);
        assert_eq!(geometry(&tree, host).height, 56.);
    }
}

#[test]
fn self_padding_cannot_feed_back_into_a_derived_height() {
    for kind in [Col, Stack] {
        for w in [Auto, Fr(1.), Len(Length::Percent(100.))] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                surface(kind, Y, true).with(|s| {
                    s.w = Some(Fr(1.));
                    s.h = Some(Len(Px(600.)));
                }),
            );
            let host = child(
                &mut tree,
                root,
                topology(Frame, w, Auto).with(|s| s.aspect_ratio = Some(1.5)),
            );
            let mut scope = query(
                ContainerComparison::Less,
                220.,
                host,
                query_layout(|l| {
                    l.padding = Some(EdgeInsets {
                        top: Px(140.),
                        bottom: Px(140.),
                        ..EdgeInsets::ZERO
                    });
                }),
            );
            scope.breakpoints[0] =
                scope.breakpoints[0].with_predicate(scope.breakpoints[0].predicate().with_axis(Y));
            tree.set_container_query_scope(host, Some(scope)).unwrap();
            for width in [300., 303., 300., 330., 300.] {
                tree.layout(pass(width, 600.));
                let height = width / 1.5;
                assert_eq!(
                    tree.container_query_matches(host),
                    Some(u8::from(height < 220.)),
                    "{kind:?} {w:?} {width}"
                );
                assert_eq!(
                    tree.container_query_extents(host),
                    [Some(width), Some(height)],
                    "{kind:?} {w:?} {width}"
                );
                assert!(!tree.needs_layout(&pass(width, 600.)));
            }
        }
    }
}

#[test]
fn settled_flex_shrink_beats_the_ratio_basis() {
    for (kind, main) in [(Row, X), (Col, Y), (Flow, X), (Flow, Y)] {
        for count in [1, 2] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                topology(kind, Len(Px(150.)), Len(Px(150.))).with(|s| {
                    s.flow_axis = main;
                    s.flex_wrap = FlexWrap::NoWrap;
                }),
            );
            let mut items = Vec::new();
            for _ in 0..count {
                let mut sizes = [Len(Px(100.)); 2];
                sizes[usize::from(main == Y)] = Auto;
                let host = child(
                    &mut tree,
                    root,
                    topology(Frame, sizes[0], sizes[1]).with(|s| {
                        s.aspect_ratio = Some(if main == X { 2. } else { 0.5 });
                    }),
                );
                let expected = if main == X {
                    [150. / count as f32, 100.]
                } else {
                    [100., 150. / count as f32]
                };
                watch(&mut tree, host, expected);
                items.push((host, expected));
            }
            tree.layout(pass(300., 300.));
            for (id, expected) in items {
                let rect = geometry(&tree, id);
                assert_eq!(
                    [rect.width, rect.height],
                    expected,
                    "{kind:?} {main:?} {count}"
                );
                assert_eq!(tree.container_query_extents(id), expected.map(Some));
                assert_eq!(tree.container_query_matches(id), Some(1));
            }
        }
    }
}

#[test]
fn explicit_stretch_wins_while_inherited_stretch_yields() {
    for (kind, main) in PARENTS {
        for explicit in [false, true] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, surface(kind, main, true));
            let (w, h) = if main == X {
                (Len(Px(180.)), Auto)
            } else {
                (Auto, Len(Px(120.)))
            };
            let host = child(
                &mut tree,
                root,
                topology(Frame, w, h).with(|s| {
                    s.aspect_ratio = Some(1.5);
                    if explicit {
                        if main == X || matches!(kind, Col | Flow) {
                            s.align_self = Some(AlignItems::STRETCH);
                        } else {
                            s.justify_self = Some(AlignItems::STRETCH);
                        }
                    }
                }),
            );
            let expected = match (main, explicit) {
                (X, true) => [180., 160.],
                (Y, true) => [300., 120.],
                _ => [180., 120.],
            };
            watch(&mut tree, host, expected);
            tree.layout(pass(300., 160.));
            let rect = geometry(&tree, host);
            assert_eq!(
                [rect.width, rect.height],
                expected,
                "{kind:?} {main:?} {explicit}"
            );
            assert_eq!(tree.container_query_extents(host), expected.map(Some));
            assert_eq!(tree.container_query_matches(host), Some(1));
        }
    }
}

#[test]
fn absolute_ratio_needs_opposing_definite_insets() {
    for kind in [Row, Col, Stack] {
        for axis in [X, Y] {
            for paired in [true, false] {
                let mut tree = UiTree::new();
                let root = tree.spawn(NodeKind::Box, surface(kind, X, false));
                let host = child(
                    &mut tree,
                    root,
                    topology(Frame, Auto, Auto).with(|s| {
                        s.position = Position::Absolute;
                        s.aspect_ratio = Some(2.);
                        s.inset = EdgeInsets::all(Length::Auto);
                        let end = if paired { Px(10.) } else { Length::Auto };
                        if axis == X {
                            s.inset.start = Px(10.);
                            s.inset.end = end;
                        } else {
                            s.inset.top = Px(10.);
                            s.inset.bottom = end;
                        }
                    }),
                );
                child(&mut tree, host, fixed(42., 56.));
                watch(&mut tree, host, [280., 140.]);
                tree.layout(pass(300., 160.));
                let rect = geometry(&tree, host);
                assert_eq!(
                    [rect.width, rect.height],
                    if paired { [280., 140.] } else { [42., 56.] },
                    "{kind:?} {axis:?} {paired}"
                );
                assert_eq!(
                    tree.container_query_extents(host),
                    if paired {
                        [Some(280.), Some(140.)]
                    } else {
                        [None; 2]
                    }
                );
                assert_eq!(tree.container_query_matches(host), Some(u8::from(paired)));
            }
        }
    }
}

fn vertical_padding(value: Length) -> EdgeInsets {
    EdgeInsets {
        top: value,
        bottom: value,
        ..EdgeInsets::ZERO
    }
}

#[test]
fn ancestor_padding_sets_the_floor_even_when_self_padding_wins_inside() {
    for (threshold, priority, inner) in [(200., 0, 40.), (80., 0, 5.), (80., 2, 40.)] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(200.))));
        let host = child(
            &mut tree,
            root,
            topology(Frame, Len(Px(100.)), Auto).with(|s| s.aspect_ratio = Some(2.)),
        );
        let item = child(&mut tree, host, fixed(10., 10.));
        let mut outer = query(
            ContainerComparison::AtLeast,
            250.,
            host,
            query_layout(|l| l.padding = Some(vertical_padding(Px(40.)))),
        );
        outer.rules[0] = outer.rules[0].with_priority(priority);
        tree.set_container_query_scope(root, Some(outer)).unwrap();
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::AtLeast,
                threshold,
                host,
                query_layout(|l| l.padding = Some(vertical_padding(Px(5.)))),
            )),
        )
        .unwrap();
        for width in [300., 200., 300.] {
            tree.layout(pass(width, 200.));
            let height = if width >= 250. { 80. } else { 50. };
            assert_eq!(
                tree.container_query_extents(host),
                [Some(100.), Some(height)]
            );
            assert_eq!(
                geometry(&tree, item).y,
                if width >= 250. {
                    inner
                } else if threshold <= 100. {
                    5.
                } else {
                    0.
                }
            );
        }
    }
}

#[test]
fn self_padding_preserves_external_unit_dependencies() {
    fn fixture(pad: Length) -> (UiTree, NodeId) {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(300.))));
        let host = child(
            &mut tree,
            root,
            topology(Frame, Len(Px(100.)), Auto).with(|s| {
                let padding = if pad == Length::Auto {
                    s.calc_length("calc(5% + 1rem)").unwrap()
                } else {
                    pad
                };
                s.padding = vertical_padding(padding);
                s.aspect_ratio = Some(2.);
            }),
        );
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::AtLeast,
                80.,
                host,
                query_layout(|l| l.padding = Some(EdgeInsets::ZERO)),
            )),
        )
        .unwrap();
        (tree, host)
    }
    for pad in [
        Length::Rem(2.),
        Length::Percent(10.),
        Length::SafeInset(fret_core::layout::SafeEdge::Top, 30.),
        Length::Auto,
    ] {
        let (mut tree, host) = fixture(pad);
        for (font, width, safe) in [
            (16., 320., 2.),
            (24., 320., 2.),
            (24., 480., 2.),
            (24., 480., 18.),
            (16., 320., 2.),
        ] {
            let mut metrics = ViewportMetrics::new([width, 300.]).with_root_font_size(font);
            metrics = metrics.with_safe_area(fret_core::layout::Edges {
                top: safe,
                ..metrics.safe_area()
            });
            tree.layout(LayoutPass::new(metrics));
            let (mut cold, id) = fixture(pad);
            cold.layout(LayoutPass::new(metrics));
            let height = match pad {
                Length::Rem(_) => 4. * font,
                Length::Percent(_) => 0.2 * width,
                Length::SafeInset(..) => 2. * (safe + 30.),
                _ => 0.1 * width + 2. * font,
            };
            assert_eq!(geometry(&tree, host), geometry(&cold, id));
            assert_eq!(
                tree.container_query_extents(host),
                [Some(100.), Some(height)]
            );
            assert_eq!(tree.layout_box_model(host).unwrap().content().y, 0.);
        }
    }
}

#[test]
fn self_padding_never_enters_a_siblings_fraction_allocation() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Row, Fr(1.), Len(Px(60.))));
    let [first, second] =
        [(); 2].map(|_| child(&mut tree, root, topology(Frame, Fr(1.), Len(Px(50.)))));
    let item = child(&mut tree, first, fixed(5., 5.));
    tree.set_container_query_scope(
        first,
        Some(query(
            ContainerComparison::Less,
            105.,
            first,
            query_layout(|l| l.padding = Some(EdgeInsets::all(Px(10.)))),
        )),
    )
    .unwrap();
    for width in [200., 202., 200., 202., 220., 202.] {
        tree.layout(pass(width, 60.));
        for id in [first, second] {
            assert_eq!(geometry(&tree, id).width, width / 2.);
        }
        assert_eq!(geometry(&tree, second).x, width / 2.);
        assert_eq!(
            tree.container_query_matches(first),
            Some(u8::from(width < 210.))
        );
        assert_eq!(geometry(&tree, item).x, if width < 210. { 10. } else { 0. });
    }
}

#[test]
fn identical_pixels_republish_descendant_supply_on_wrap_changes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        surface(Row, X, true).with(|s| s.align_content = Some(AlignContent::STRETCH)),
    );
    let cell = child(&mut tree, root, topology(Frame, Fr(1.), Auto));
    let host = child(&mut tree, cell, topology(Frame, Fr(1.), Fr(1.)));
    watch(&mut tree, host, [300., 160.]);
    for wrap in [
        FlexWrap::NoWrap,
        FlexWrap::Wrap,
        FlexWrap::NoWrap,
        FlexWrap::Balance,
        FlexWrap::BalanceReverse,
        FlexWrap::NoWrap,
    ] {
        tree.node_mut(root)
            .unwrap()
            .edit_style(|s| s.flex_wrap = wrap)
            .unwrap();
        tree.layout(pass(300., 160.));
        let supplied = wrap == FlexWrap::NoWrap;
        assert_eq!(geometry(&tree, cell).height, 160.);
        assert_eq!(
            tree.container_query_extents(host),
            [Some(300.), supplied.then_some(160.)],
            "{wrap:?}"
        );
        assert_eq!(tree.container_query_matches(host), Some(u8::from(supplied)));
    }
}

#[test]
fn direct_grid_displays_check_each_track_before_supplying_space() {
    for display in [Display::Grid, Display::GridLanes] {
        for axis in [X, Y] {
            for fixed_track in [false, true] {
                let mut tree = UiTree::new();
                let root = tree.spawn(
                    NodeKind::Box,
                    fixed(300., 160.).with(|s| {
                        s.display = display;
                        s.grid_lanes_direction = if axis == X {
                            GridLanesDirection::Column
                        } else {
                            GridLanesDirection::Row
                        };
                        let track = |a, n| {
                            GridTrack::length(if a == axis && !fixed_track {
                                Length::MaxContent
                            } else {
                                Px(n)
                            })
                        };
                        if display == Display::Grid || axis == X {
                            s.grid_template_columns = vec![track(X, 300.)];
                        }
                        if display == Display::Grid || axis == Y {
                            s.grid_template_rows = vec![track(Y, 160.)];
                        }
                        s.justify_items = Some(AlignItems::STRETCH);
                        s.align_items = AlignItems::STRETCH;
                    }),
                );
                let host = child(&mut tree, root, topology(Frame, Auto, Auto));
                child(&mut tree, host, fixed(42., 56.));
                tree.layout(pass(300., 160.));
                let extents = tree.container_query_extents(host);
                let i = usize::from(axis == Y);
                assert_eq!(
                    extents[i],
                    fixed_track.then_some([300., 160.][i]),
                    "{display:?} {axis:?} {fixed_track}"
                );
                if display == Display::GridLanes {
                    assert_eq!(extents[1 - i], None);
                }
            }
        }
    }
}

#[test]
fn manual_and_authored_split_leads_share_the_active_scope_only() {
    for manual in [true, false] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(300.))));
        let host = child(
            &mut tree,
            root,
            topology(
                Frame,
                if manual { Auto } else { AxisSizing::SplitLead },
                Auto,
            )
            .with(|s| s.aspect_ratio = Some(2.)),
        );
        if manual {
            tree.set_split_lead(host, true).unwrap();
        }
        child(&mut tree, host, fixed(42., 56.));
        watch(&mut tree, host, [150., 75.]);
        for active in [true, false, true] {
            tree.set_split_scope(
                root,
                active.then_some(SplitScopeConfig::new(0.5, 0., 300., 0., 0.)),
            )
            .unwrap();
            tree.layout(pass(300., 300.));
            assert_eq!(tree.container_query_matches(host), Some(u8::from(active)));
            assert_eq!(
                tree.container_query_extents(host),
                if active {
                    [Some(150.), Some(75.)]
                } else {
                    [None; 2]
                }
            );
            if !active {
                assert_eq!(geometry(&tree, host), Rect::new(0., 0., 42., 56.));
            }
        }
    }
}

#[test]
fn nonfinite_auto_is_cleared_before_deferred_ratio_returns() {
    use fret_core::runtime::{AspectRatioSizing, derive_aspect_ratio_known_dimensions};
    for external_axis in [X, Y] {
        for pending in [true, false] {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut known = [None; 2];
                known[usize::from(external_axis == X)] = Some(value);
                let sizing = AspectRatioSizing::default().with(|sizing| {
                    sizing.ratio = Some(2.);
                    sizing.external_axis = external_axis;
                    sizing.pending_flex_main_fraction = pending;
                });
                derive_aspect_ratio_known_dimensions(
                    sizing,
                    [pending.then_some(300.); 2],
                    &mut known,
                );
                assert_eq!(known, [None; 2]);
            }
        }
    }
}

#[test]
fn five_nested_queries_reuse_storage_on_continuous_resize() {
    let mut tree = UiTree::new();
    let mut host = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Fr(1.)));
    for _ in 0..5 {
        let next = child(&mut tree, host, topology(Col, Fr(1.), Fr(1.)));
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::AtLeast,
                10.,
                next,
                query_layout(|l| l.gap = Some(Px(1.))),
            )),
        )
        .unwrap();
        host = next;
    }
    let mut resize = |width| {
        tree.layout(pass(width, 160.));
        tree.clear_dirty();
    };
    for width in 300..320 {
        resize(width as f32);
    }
    let allocations = measure(|| {
        for width in 320..340 {
            resize(width as f32);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(geometry(&tree, host).width, 339.);
}

#[test]
fn opposing_insets_with_content_alignment_never_supply_the_measured_width() {
    for align in [AlignItems::CENTER, AlignItems::START, AlignItems::END] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, surface(Row, X, false));
        let host = child(
            &mut tree,
            root,
            topology(Frame, Auto, Auto).with(|s| {
                s.position = Position::Absolute;
                s.justify_self = Some(align);
                s.inset = EdgeInsets::all(Length::Auto);
                s.inset.start = Px(10.);
                s.inset.end = Px(10.);
            }),
        );
        let item = child(&mut tree, host, fixed(42., 20.));
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::AtLeast,
                40.,
                item,
                query_layout(|l| l.w = Some(Len(Px(120.)))),
            )),
        )
        .unwrap();
        for width in [42., 64., 32., 42.] {
            tree.node_mut(item)
                .unwrap()
                .edit_style(|s| s.w = Some(Len(Px(width))))
                .unwrap();
            tree.layout(pass(300., 160.));
            assert_eq!(tree.container_query_extents(host), [None; 2], "{align:?}");
            assert_eq!(tree.container_query_matches(host), Some(0));
            assert_eq!(geometry(&tree, host).width, width);
            assert_eq!(geometry(&tree, item).width, width);
        }
    }
}

#[test]
fn grid_explicit_stretch_drives_the_other_inherited_auto_axis() {
    for (axis, expected) in [(X, [300., 150.]), (Y, [320., 160.])] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, surface(Grid, axis, true));
        let host = child(
            &mut tree,
            root,
            topology(Frame, Auto, Auto).with(|s| {
                s.aspect_ratio = Some(2.);
                if axis == X {
                    s.justify_self = Some(AlignItems::STRETCH);
                } else {
                    s.align_self = Some(AlignItems::STRETCH);
                }
            }),
        );
        let fill = child(&mut tree, host, topology(Frame, Fr(1.), Fr(1.)));
        watch(&mut tree, host, expected);
        tree.layout(pass(300., 160.));
        for id in [host, fill] {
            let rect = geometry(&tree, id);
            assert_eq!([rect.width, rect.height], expected, "{axis:?}");
            assert_eq!(tree.container_query_extents(id), expected.map(Some));
        }
        assert_eq!(tree.container_query_matches(host), Some(1));
    }
}

#[test]
fn wrapped_explicit_stretch_locks_line_height_without_publishing_it() {
    for wrap in [FlexWrap::Wrap, FlexWrap::WrapReverse] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            topology(Row, Len(Px(300.)), Auto).with(|s| s.flex_wrap = wrap),
        );
        let host = child(
            &mut tree,
            root,
            topology(Frame, Len(Px(180.)), Auto).with(|s| {
                s.aspect_ratio = Some(1.5);
                s.align_self = Some(AlignItems::STRETCH);
            }),
        );
        let fill = child(&mut tree, host, topology(Frame, Fr(1.), Fr(1.)));
        child(&mut tree, root, fixed(60., 150.));
        watch(&mut tree, host, [180., 150.]);
        tree.layout(pass(300., 160.));
        assert_eq!(geometry(&tree, root).height, 150.);
        for id in [host, fill] {
            assert_eq!(geometry(&tree, id).height, 150.);
            assert_eq!(tree.container_query_extents(id), [Some(180.), None]);
        }
        assert_eq!(tree.container_query_matches(host), Some(0));
    }
}

#[test]
fn contained_grid_relayout_replays_the_parent_placement_proof() {
    fn fixture(width: f32) -> (UiTree, NodeId, NodeId, NodeId) {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, surface(Grid, X, false));
        let host = child(&mut tree, root, topology(Frame, Fr(1.), Fr(1.)));
        let item = child(&mut tree, host, fixed(width, 20.));
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::Equal,
                300.,
                item,
                query_layout(|l| l.h = Some(Len(Px(40.)))),
            )),
        )
        .unwrap();
        tree.layout(pass(300., 160.));
        (tree, root, host, item)
    }
    let (mut tree, root, host, item) = fixture(42.);
    for width in [64., 42.] {
        tree.track_layout_solves(true);
        tree.node_mut(item)
            .unwrap()
            .edit_style(|s| s.w = Some(Len(Px(width))))
            .unwrap();
        tree.layout(pass(300., 160.));
        assert_eq!(tree.layout_root_solve_count(host), 1);
        assert_eq!(tree.layout_root_solve_count(root), 0);
        let (cold, _, panel, content) = fixture(width);
        assert_eq!(tree.container_query_matches(host), Some(1));
        assert_eq!(tree.container_query_extents(host), [Some(300.), Some(160.)]);
        for (a, b) in [(host, panel), (item, content)] {
            assert_eq!(geometry(&tree, a), geometry(&cold, b));
            assert_eq!(
                tree.container_query_extents(a),
                cold.container_query_extents(b)
            );
            assert_eq!(
                tree.container_query_matches(a),
                cold.container_query_matches(b)
            );
        }
    }
}

fn pad_at(tree: &mut UiTree, host: NodeId, width: f32, pad: f32) {
    tree.set_container_query_scope(
        host,
        Some(query(
            ContainerComparison::AtLeast,
            width,
            host,
            query_layout(|l| l.padding = Some(EdgeInsets::all(Px(pad)))),
        )),
    )
    .unwrap();
}

#[test]
fn self_padding_shares_the_auto_scrollbar_correction() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Col, Len(Px(200.)), Len(Px(100.))).with(|s| s.overflow_y = Overflow::Auto),
    );
    let item = child(&mut tree, root, topology(Frame, Fr(1.), Len(Px(180.))));
    pad_at(&mut tree, root, 150., 10.);
    for height in [180., 40., 180.] {
        tree.node_mut(item)
            .unwrap()
            .edit_style(|s| s.h = Some(Len(Px(height))))
            .unwrap();
        tree.layout(pass(200., 100.));
        let gutter = if height > 80. { 12. } else { 0. };
        assert_eq!(
            tree.scroll_viewport_rect(root).unwrap().width,
            200. - gutter
        );
        assert_eq!(
            geometry(&tree, item),
            Rect::new(10., 10., 180. - gutter, height)
        );
    }
}

#[test]
fn self_padding_uses_live_percent_borders() {
    use fret_core::layout::CalcOp;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(200.))));
    let host = child(
        &mut tree,
        root,
        topology(Col, Fr(1.), Len(Px(120.))).with(|s| {
            s.set_border_box_length("border_width", &[CalcOp::Length(Length::Percent(5.))])
                .unwrap();
        }),
    );
    let item = child(&mut tree, host, topology(Frame, Fr(1.), Len(Px(20.))));
    pad_at(&mut tree, host, 180., 10.);
    for width in [200., 300., 160., 200.] {
        tree.layout(pass(width, 200.));
        let inset = width * 0.05 + if width >= 180. { 10. } else { 0. };
        assert_eq!(
            geometry(&tree, item),
            Rect::new(inset, inset, width - 2. * inset, 20.)
        );
    }
}

#[test]
fn self_padding_isolates_natural_size_before_reveal() {
    for axis in [X, Y] {
        for matched in [false, true] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, surface(Col, Y, false));
            let host = child(
                &mut tree,
                root,
                fixed(100., 80.).with(|s| {
                    if axis == X {
                        s.reveal_width = Some(0.5);
                    } else {
                        s.reveal_height = Some(0.5);
                    }
                }),
            );
            let item = child(&mut tree, host, fixed(10., 10.));
            pad_at(&mut tree, host, if matched { 90. } else { 110. }, 8.);
            tree.layout(pass(300., 160.));
            let i = usize::from(axis == Y);
            let mut size = [100., 80.];
            assert_eq!(tree.reveal_natural_extent(host, i), Some(size[i]));
            size[i] *= 0.5;
            assert_eq!(tree.container_query_matches(host), Some(u8::from(matched)));
            assert_eq!(geometry(&tree, host), Rect::new(0., 0., size[0], size[1]));
            assert_eq!(geometry(&tree, item).x, if matched { 8. } else { 0. });
        }
    }
}

#[test]
fn split_scope_uses_inner_padding_at_entry_and_on_descent() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(200.))));
    let panel = child(&mut tree, root, topology(Col, Fr(1.), Len(Px(100.))));
    let lead = child(
        &mut tree,
        panel,
        topology(Frame, AxisSizing::SplitLead, Len(Px(20.))),
    );
    tree.set_split_scope(root, Some(SplitScopeConfig::new(0.5, 0., 500., 0., 0.)))
        .unwrap();
    pad_at(&mut tree, root, 300., 20.);
    pad_at(&mut tree, panel, 260., 10.);
    for width in [300., 240., 280., 300.] {
        tree.layout(pass(width, 200.));
        let inner = width - if width >= 300. { 40. } else { 0. };
        let offset = if inner >= 260. { 10. } else { 0. };
        assert_eq!(tree.container_query_extents(root)[0], Some(width));
        assert_eq!(tree.container_query_extents(panel)[0], Some(inner));
        assert_eq!(geometry(&tree, lead).width, inner * 0.5 - offset);
    }
}

#[test]
fn named_grid_placements_reuse_storage_across_self_padding_breakpoints() {
    use fret_core::layout::{GridPlacement, Line};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(160.))));
    let host = child(
        &mut tree,
        root,
        topology(Col, Fr(1.), Len(Px(100.))).with(|s| {
            s.grid_column = Some(Line {
                start: GridPlacement::NamedLine("start".into(), 1),
                end: GridPlacement::NamedSpan("end".into(), 1),
            });
        }),
    );
    let item = child(&mut tree, host, fixed(20., 20.));
    pad_at(&mut tree, host, 300., 10.);
    let cross = || {
        for width in [300., 280.] {
            tree.layout(pass(width, 160.));
            assert_eq!(
                tree.container_query_matches(host),
                Some(u8::from(width >= 300.))
            );
            assert_eq!(
                geometry(&tree, item).x,
                if width >= 300. { 10. } else { 0. }
            );
            tree.clear_dirty();
        }
    };
    assert_warmed_crossings(cross);
}

#[test]
fn contained_named_grid_item_crosses_breakpoints_without_allocating() {
    use fret_core::layout::{GridPlacement, Line};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, surface(Grid, X, false));
    let host = child(
        &mut tree,
        root,
        topology(Col, Len(Px(120.)), Len(Px(80.))).with(|s| {
            s.grid_column = Some(Line {
                start: GridPlacement::NamedLine("start".into(), 1),
                end: GridPlacement::NamedSpan("end".into(), 1),
            });
        }),
    );
    let item = child(&mut tree, host, fixed(20., 20.));
    pad_at(&mut tree, host, 100., 10.);
    tree.layout(pass(300., 160.));
    let cross = || {
        for threshold in [130., 100.] {
            let breakpoint = ContainerBreakpoint::new(
                ContainerPredicate::new(X, ContainerComparison::AtLeast, threshold),
                None,
            );
            assert!(
                tree.update_container_query_breakpoints(host, &[breakpoint])
                    .unwrap()
            );
            tree.layout(pass(300., 160.));
            let matched = threshold <= 120.;
            assert_eq!(tree.container_query_matches(host), Some(u8::from(matched)));
            assert_eq!(
                geometry(&tree, item).x - geometry(&tree, host).x,
                if matched { 10. } else { 0. }
            );
            tree.clear_dirty();
        }
    };
    assert_warmed_crossings(cross);
}

fn assert_warmed_crossings(mut cross: impl FnMut()) {
    for _ in 0..4 {
        cross();
    }
    let allocations = measure(|| {
        for _ in 0..16 {
            cross();
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn combined_padding_and_gap_preserve_live_borders_and_reveal() {
    use fret_core::layout::CalcOp;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.), Len(Px(200.))));
    let host = child(
        &mut tree,
        root,
        topology(Col, Fr(1.), Len(Px(100.))).with(|s| {
            s.reveal_height = Some(0.5);
            s.set_border_box_length("border_width", &[CalcOp::Length(Length::Percent(5.))])
                .unwrap();
        }),
    );
    child(&mut tree, host, fixed(10., 10.));
    let item = child(&mut tree, host, fixed(10., 10.));
    tree.set_container_query_scope(
        host,
        Some(query(
            ContainerComparison::AtLeast,
            200.,
            host,
            query_layout(|l| {
                l.padding = Some(EdgeInsets::all(Px(4.)));
                l.gap = Some(Px(3.));
            }),
        )),
    )
    .unwrap();
    for width in [200., 160., 200.] {
        tree.layout(pass(width, 200.));
        let border = width * 0.05;
        let (padding, gap) = if width >= 200. { (4., 3.) } else { (0., 0.) };
        assert_eq!(tree.reveal_natural_extent(host, 1), Some(100.));
        assert_eq!(geometry(&tree, host).height, 50.);
        assert_eq!(geometry(&tree, item).y, border + padding + 10. + gap);
    }
}
