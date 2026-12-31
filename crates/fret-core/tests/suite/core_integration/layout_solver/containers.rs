use super::*;

#[test]
fn row_col_and_both_flow_axes_place_children_with_logical_gaps() {
    for (kind, axis, expected) in [
        (Row, LayoutAxis::Y, [[0., 0.], [35., 0.], [70., 0.]]),
        (Col, LayoutAxis::X, [[0., 0.], [0., 35.], [0., 70.]]),
        (Flow, LayoutAxis::X, [[0., 0.], [35., 0.], [0., 35.]]),
        (Flow, LayoutAxis::Y, [[0., 0.], [0., 35.], [35., 0.]]),
    ] {
        let mut tree = UiTree::new();
        let container = tree.spawn(
            NodeKind::Box,
            topology(
                kind,
                AxisSizing::Length(Px(65.)),
                AxisSizing::Length(Px(65.)),
            )
            .with(|style| {
                style.flow_axis = axis;
                style.gap = Px(5.);
                style.align_content = Some(fret_core::layout::AlignContent::START);
            }),
        );
        let children = [(); 3].map(|()| child(&mut tree, container, fixed(30., 30.)));
        tree.layout(pass(200., 200.));
        for (node, [x, y]) in children.into_iter().zip(expected) {
            assert_eq!(
                geometry(&tree, node),
                Rect::new(x, y, 30., 30.),
                "{kind:?} {axis:?}"
            );
        }
    }
}

#[test]
fn grid_places_explicit_tracks_and_hoists_contents() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(
            Grid,
            AxisSizing::Length(Px(140.)),
            AxisSizing::Length(Px(60.)),
        )
        .with(|style| {
            style.grid_template_columns = vec![GridTrack::length(Px(40.)), GridTrack::fr(1.)];
            style.grid_template_rows = vec![GridTrack::length(Px(60.))];
            style.column_gap = Some(Px(5.));
        }),
    );
    let fragment = child(
        &mut tree,
        root,
        fixed(500., 500.).with(|style| style.display_mode = DisplayMode::Contents),
    );
    let first = child(&mut tree, fragment, fixed(20., 20.));
    let second = child(
        &mut tree,
        fragment,
        NodeStyle::default().with(|style| {
            style.w = Some(Fr(1.));
            style.h = Some(Fr(1.0));
            assert!(style.apply_property("grid-column", &UiValue::I64(2)));
            assert!(style.apply_property("grid-row", &UiValue::I64(1)));
        }),
    );
    tree.layout(pass(140., 60.));
    assert_eq!(geometry(&tree, first), Rect::new(0., 0., 20., 20.));
    assert_eq!(geometry(&tree, second), Rect::new(45., 0., 95., 60.));
    assert!(tree.layout_box_model(fragment).is_none());
}

#[test]
fn fractional_grid_tracks_keep_zero_minima_and_supply_automatic_slots() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(
            Grid,
            AxisSizing::Length(Px(120.)),
            AxisSizing::Length(Px(40.)),
        )
        .with(|style| {
            style.grid_template_columns = vec![GridTrack::fr(1.); 2];
            style.grid_template_rows = vec![GridTrack::length(Px(40.))];
        }),
    );
    let overflowing = child(&mut tree, root, fixed(130., 20.));
    let slot = child(
        &mut tree,
        root,
        topology(
            Row,
            AxisSizing::Length(Length::Percent(100.)),
            AxisSizing::Length(Px(20.)),
        ),
    );
    let item = child(&mut tree, slot, fixed(5., 10.));
    tree.set_container_query_scope(
        slot,
        Some(ContainerQueryScope {
            breakpoints: vec![ContainerBreakpoint {
                predicate: ContainerPredicate {
                    axis: LayoutAxis::X,
                    comparison: ContainerComparison::AtLeast,
                    threshold: 60.,
                },
                and: None,
            }],
            rules: vec![ContainerQueryRule {
                breakpoint: 0,
                priority: 0,
                target: item,
                layout: query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(18.)))),
            }],
        }),
    )
    .unwrap();
    tree.layout(pass(120., 40.));
    assert_eq!(geometry(&tree, overflowing).width, 130.);
    assert_eq!(geometry(&tree, slot), Rect::new(60., 0., 60., 20.));
    assert_eq!(tree.container_query_matches(slot), Some(1));
    assert_eq!(geometry(&tree, item).width, 18.);
}

#[test]
fn hidden_and_exiting_grid_items_do_not_consume_definite_slots() {
    for exiting in [false, true] {
        let mut tree = UiTree::new();
        let grid = tree.spawn(
            NodeKind::Box,
            topology(
                Grid,
                AxisSizing::Length(Px(100.)),
                AxisSizing::Length(Px(40.)),
            )
            .with(|style| {
                style.grid_template_columns = vec![GridTrack::length(Px(100.))];
                style.grid_template_rows = vec![GridTrack::length(Px(40.))];
            }),
        );
        let fragment = child(
            &mut tree,
            grid,
            NodeStyle::default().with(|style| style.display_mode = DisplayMode::Contents),
        );
        let host = child(
            &mut tree,
            fragment,
            topology(
                Row,
                AxisSizing::Length(Length::Percent(100.)),
                AxisSizing::Length(Px(20.)),
            ),
        );
        let item = child(&mut tree, host, fixed(10., 10.));
        let other = child(
            &mut tree,
            fragment,
            fixed(20., 10.).with(|style| {
                if !exiting {
                    style.display_mode = DisplayMode::None;
                }
                assert!(style.apply_property("grid-column", &UiValue::I64(3)));
                assert!(style.apply_property("grid-row", &UiValue::I64(2)));
            }),
        );
        if exiting {
            tree.layout(pass(100., 40.));
            assert!(tree.reserve_exit_snapshots(1));
            tree.begin_exit_snapshot(other, 1).unwrap();
        }
        tree.set_container_query_scope(
            host,
            Some(query(
                ContainerComparison::AtLeast,
                100.,
                item,
                query_layout(|layout| layout.w = Some(AxisSizing::Length(Px(25.)))),
            )),
        )
        .unwrap();
        tree.layout(pass(100., 40.));
        assert_eq!(geometry(&tree, host).width, 100.);
        assert_eq!(
            tree.container_query_matches(host),
            Some(1),
            "exiting={exiting}"
        );
        assert_eq!(geometry(&tree, item).width, 25.);
    }
}

#[test]
fn stack_and_frame_use_the_four_single_cell_tracks() {
    for kind in [Stack, Frame] {
        for (w, track, expected) in [
            (Fit, AUTO_TRACK_SLICE, 40.),
            (
                AxisSizing::BoundedFit {
                    min: Px(0.),
                    max: Some(Px(28.)),
                },
                CLAMPED_FIT_TRACK_SLICE,
                28.,
            ),
            (
                AxisSizing::Length(Px(55.)),
                MINMAX_ZERO_FR1_TRACK_SLICE,
                55.,
            ),
            (Fr(1.0), MINMAX_ZERO_FR1_TRACK_SLICE, 140.),
        ] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                topology(kind, w, AxisSizing::Length(Px(30.))),
            );
            let item = child(
                &mut tree,
                root,
                NodeStyle::default().with(|style| {
                    style.w = Some(Fr(1.0));
                    style.h = Some(AxisSizing::Length(Px(12.)));
                }),
            );
            let mut measure =
                |_, _: &NodeKind, _: ResolvedTextStyle<'_>, _, available: Size<AvailableSpace>| {
                    Size::new(available.width.into_option().unwrap_or(40.).min(40.), 12.)
                };
            tree.layout(pass(140., 60.).with_measure(&mut measure));
            assert_eq!(single_cell_track(w, true, false, false), track);
            assert_eq!(geometry(&tree, root).width, expected, "{kind:?} {w:?}");
            assert_eq!(
                geometry(&tree, item),
                Rect::new(0., 0., expected, 12.),
                "{kind:?} {w:?}"
            );
        }
    }
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(80.)),
        ),
    );
    let bottom = child(&mut tree, root, fixed(30., 25.));
    let top = child(
        &mut tree,
        root,
        fixed(22., 15.).with(|style| {
            style.justify_self = Some(AlignItems::END);
            style.align_self = Some(AlignItems::END);
            assert!(style.apply_property("grid-column", &UiValue::I64(5)));
        }),
    );
    tree.layout(pass(100., 80.));
    assert_eq!(geometry(&tree, bottom), Rect::new(0., 0., 30., 25.));
    assert_eq!(geometry(&tree, top), Rect::new(78., 65., 22., 15.));
}

#[test]
fn fixed_stack_track_aligns_to_the_box_when_another_child_overflows() {
    let mut tree = UiTree::new();
    let stack = tree.spawn(
        NodeKind::Box,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(40.)),
        ),
    );
    let overflowing = child(&mut tree, stack, fixed(200., 20.));
    let aligned = child(
        &mut tree,
        stack,
        fixed(20., 20.).with(|style| {
            style.justify_self = Some(AlignItems::END);
        }),
    );
    tree.layout(pass(250., 80.));
    assert_eq!(geometry(&tree, stack).width, 100.);
    assert_eq!(geometry(&tree, overflowing).width, 200.);
    assert_eq!(geometry(&tree, aligned).x, 80.);
}

#[test]
fn contents_projection_preserves_fractional_offsets_below_a_large_origin() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Row, Fr(1.0), Fr(1.0)));
    let sibling = child(&mut tree, root, fixed(0.125, 10.0));
    let wrapper = child(
        &mut tree,
        root,
        fixed(10., 10.).with(|s| s.display_mode = DisplayMode::Contents),
    );
    let item = child(&mut tree, wrapper, fixed(10., 10.));
    tree.layout(pass(150., 80.));
    let mut bounds = tree.bounds(root).unwrap();
    bounds.x = 16_777_216.0;
    tree.node_mut(root).unwrap().set_bounds(bounds).unwrap();
    for parent in [root, sibling] {
        let point = tree
            .parent_affine(item, Some(parent))
            .unwrap()
            .point([0.0; 2]);
        assert_eq!(point[0], 0.125);
    }
}

#[test]
fn display_contents_uses_one_layout_paint_hit_and_semantics_geometry() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Row, Fr(1.0), Fr(1.0)));
    let make = |style: &mut NodeStyle| style.background = Color::WHITE;
    let first = child(&mut tree, root, fixed(20., 20.).with(make));
    let fragment = child(
        &mut tree,
        root,
        fixed(100., 100.).with(|style| {
            style.display_mode = DisplayMode::Contents;
            style.background = Color::BLACK;
            style.padding = EdgeInsets::all(Px(40.));
        }),
    );
    let item = child(&mut tree, fragment, fixed(30., 20.).with(make));
    let hidden = child(
        &mut tree,
        fragment,
        fixed(10., 20.).with(|style| {
            style.display_mode = DisplayMode::None;
            style.background = Color::BLACK;
        }),
    );
    let last = child(&mut tree, root, fixed(25., 20.).with(make));
    for node in [item, hidden] {
        tree.node_mut(node)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(SemanticsRole::Button)))
            .unwrap();
    }
    tree.layout(pass(150., 80.));
    assert_eq!(geometry(&tree, first).x, 0.);
    assert_eq!(geometry(&tree, item).x, 20.);
    assert_eq!(geometry(&tree, last).x, 50.);
    assert_eq!(tree.hit_test(root, [30., 10.]), Some(item));
    assert!(tree.semantic_flags(hidden).contains(SemanticsFlags::HIDDEN));
    assert!(!tree.semantic_flags(item).contains(SemanticsFlags::HIDDEN));
    assert!(tree.layout_box_model(fragment).is_none());
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    assert_eq!(list.commands().len(), 3);
}

#[test]
fn reparenting_reprojects_boxes_hoisted_through_nested_contents() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Col, Fr(1.0), Fr(1.0)));
    let row = child(
        &mut tree,
        root,
        topology(
            Row,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(40.)),
        ),
    );
    let stack = child(
        &mut tree,
        root,
        topology(
            Stack,
            AxisSizing::Length(Px(100.)),
            AxisSizing::Length(Px(40.)),
        ),
    );
    child(&mut tree, row, fixed(10., 10.));
    child(&mut tree, stack, fixed(10., 10.));
    let contents = || NodeStyle::default().with(|s| s.display_mode = DisplayMode::Contents);
    let fragment = child(&mut tree, row, contents());
    let nested = child(&mut tree, fragment, contents());
    let moved = child(
        &mut tree,
        nested,
        fixed(20., 10.).with(|s| s.offset_x = Some(Px(13.))),
    );
    let direct = child(
        &mut tree,
        row,
        fixed(15., 10.).with(|s| s.offset_x = Some(Px(28.))),
    );

    tree.layout(pass(100., 80.));
    assert_eq!(geometry(&tree, moved), Rect::new(10., 0., 20., 10.));
    assert_eq!(geometry(&tree, direct), Rect::new(30., 0., 15., 10.));
    tree.append_child(stack, fragment).unwrap();
    tree.append_child(stack, direct).unwrap();
    tree.layout(pass(100., 80.));
    assert_eq!(geometry(&tree, moved), Rect::new(13., 40., 20., 10.));
    assert_eq!(geometry(&tree, direct), Rect::new(28., 40., 15., 10.));
    tree.append_child(row, fragment).unwrap();
    tree.append_child(row, direct).unwrap();
    tree.layout(pass(100., 80.));
    assert_eq!(geometry(&tree, moved), Rect::new(10., 0., 20., 10.));
    assert_eq!(geometry(&tree, direct), Rect::new(30., 0., 15., 10.));
}

#[test]
fn structured_lengths_share_the_calc_table_and_reject_non_units() {
    let mut style = NodeStyle::default();
    let terms = [Length::Rem(1.0), Px(4.0)];
    let sum = style.linear_length(terms).unwrap();
    assert_eq!(style.calc_length("calc(1rem + 4px)"), Some(sum));
    assert_eq!(style.linear_length([]), None);
    assert_eq!(style.linear_length([Px(1.0); 65]), None);
    assert!(style.linear_length([Px(1.0); 64]).is_some());
    for invalid in [Length::Auto, Length::MaxContent, Px(f32::INFINITY), sum] {
        assert_eq!(style.linear_length([Px(1.0), invalid]), None);
    }
    let allocations = measure(|| {
        assert_eq!(style.linear_length(terms), Some(sum));
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn editing_placement_keeps_a_single_calc_without_allocating() {
    let mut tree = UiTree::new();
    let mut style = fixed(100., 20.);
    let height = style.calc_length("calc(max(24px, 1.4rem))").unwrap();
    style.h = Some(AxisSizing::Length(height));
    let row = tree.spawn(NodeKind::Box, style);
    let mut place = |y| {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|style| style.inset.top = Px(y))
            .unwrap();
    };
    place(10.);
    let allocations = measure(|| place(20.));
    assert_eq!(allocations.count_total, 0);
    let style = tree.style(row).unwrap();
    assert_eq!(style.h, Some(AxisSizing::Length(height)));
    assert_eq!(style.inset.top, Px(20.));
}

#[test]
fn absolute_calc_cells_under_intrinsic_parents_align_against_the_definite_axis() {
    for kind in [Frame, Stack] {
        let mut tree = UiTree::new();
        let parent = tree.spawn(NodeKind::Box, topology(Col, Fit, Fit));
        let mut cell = topology(kind, Auto, AxisSizing::Length(Px(40.)));
        let width = cell.linear_length([Length::Vh(100.), Px(-24.)]).unwrap();
        cell.w = Some(AxisSizing::Length(width));
        let cell = child(&mut tree, parent, cell);
        let item = child(
            &mut tree,
            cell,
            fixed(200., 20.).with(|s| s.justify_self = Some(AlignItems::END)),
        );
        for height in [124., 164., 124.] {
            tree.layout(pass(400., height));
            assert_eq!(geometry(&tree, cell).width, height - 24.);
            assert_eq!(tree.local_bounds(item).unwrap().x, height - 224.);
        }
    }
}
