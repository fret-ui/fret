use super::*;

#[test]
fn rtl_inherits_lexically_and_relative_offsets_use_the_parent_inline_axis() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        topology(Stack, Fr(1.0), AxisSizing::Length(Px(60.))),
    );
    let wrapper = child(
        &mut tree,
        root,
        NodeStyle::default().with(|s| s.display_mode = DisplayMode::Contents),
    );
    let row = child(
        &mut tree,
        wrapper,
        topology(
            Row,
            AxisSizing::Length(Px(80.)),
            AxisSizing::Length(Px(40.)),
        )
        .with(|s| {
            s.direction = LayoutDirection::Ltr;
            s.offset_x = Some(Px(7.));
            s.offset_y = Some(Px(4.));
        }),
    );
    let a = child(&mut tree, row, fixed(20., 15.));
    let b = child(&mut tree, row, fixed(30., 15.));
    tree.layout(pass(160., 80.).with_direction(Direction::Rtl));
    assert_eq!(tree.resolved_layout_direction(wrapper), Direction::Rtl);
    assert_eq!(tree.resolved_layout_direction(a), Direction::Ltr);
    assert_eq!(geometry(&tree, row), Rect::new(73., 4., 80., 40.));
    assert_eq!(geometry(&tree, a).x, 73.);
    assert_eq!(geometry(&tree, b).x, 93.);
    tree.node_mut(row)
        .unwrap()
        .edit_style(|style| style.direction = LayoutDirection::Inherit)
        .unwrap();
    tree.layout(pass(160., 80.).with_direction(Direction::Rtl));
    assert_eq!(tree.resolved_layout_direction(b), Direction::Rtl);
    assert_eq!(geometry(&tree, a).x, 133.);
    assert_eq!(geometry(&tree, b).x, 103.);
    tree.layout(pass(160., 80.).with_direction(Direction::Ltr));
    assert_eq!(geometry(&tree, row).x, 7.);
    assert_eq!(geometry(&tree, a).x, 7.);
}

#[test]
fn scoped_and_full_layout_restore_the_requested_direction_on_shared_nodes() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Row, Fr(1.0), Fr(1.0)));
    let first = child(&mut tree, surface, fixed(20., 10.));
    let second = child(&mut tree, surface, fixed(30., 10.));
    let scoped = || {
        pass(100., 60.)
            .for_root(surface, RootSizing::Surface)
            .with_direction(Direction::Ltr)
    };
    let full = || pass(100., 60.).with_direction(Direction::Rtl);
    tree.layout(scoped());
    assert_eq!([first, second].map(|id| geometry(&tree, id).x), [0., 20.]);
    tree.layout(full());
    assert_eq!([first, second].map(|id| geometry(&tree, id).x), [80., 50.]);
    assert!(tree.needs_layout(&scoped()));
    tree.layout(scoped());
    assert_eq!([first, second].map(|id| geometry(&tree, id).x), [0., 20.]);
    assert!(!tree.needs_layout(&scoped()));
    assert!(tree.needs_layout(&full()));
    tree.layout(full());
    assert_eq!([first, second].map(|id| geometry(&tree, id).x), [80., 50.]);
    assert_eq!(tree.resolved_layout_direction(first), Direction::Rtl);
    #[cfg(feature = "test-support")]
    {
        let mut text = TextLayoutCache::new();
        let live = [first, second].map(|node| (node, tree.local_bounds(node).unwrap()));
        let clean = tree.clean_layout_rects(
            Some(surface),
            ViewportMetrics::new([100., 60.]),
            &mut text,
            1.,
        );
        assert!(live.into_iter().all(|entry| clean.contains(&entry)));
    }
}

#[cfg(feature = "test-support")]
#[test]
fn clean_layout_bypasses_bulk_projection_and_single_line_flex_in_external_builds() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, topology(Row, Fr(1.), Fr(1.)));
    for _ in 0..32 {
        child(&mut tree, root, fixed(12., 15.));
    }
    let metrics = ViewportMetrics::new([512., 60.]);
    let mut text = TextLayoutCache::new();
    for direction in [Direction::Ltr, Direction::Rtl] {
        tree.layout(
            LayoutPass::new(metrics)
                .for_root(root, RootSizing::Surface)
                .with_direction(direction),
        );
        // clean_layout_rects also checks that both optimization counters stayed at zero.
        let clean = tree.clean_layout_rects(Some(root), metrics, &mut text, 1.);
        assert_eq!(clean.len(), 33);
        for (node, rect) in clean {
            assert_eq!(tree.local_bounds(node), Some(rect));
        }
    }
}

#[cfg(feature = "test-support")]
#[test]
fn clean_layout_uses_current_root_language_unless_the_surface_overrode_it() {
    for override_direction in [false, true] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, topology(Row, Fr(1.0), Fr(1.0)));
        let first = child(&mut tree, surface, fixed(20., 10.));
        let _second = child(&mut tree, surface, fixed(30., 10.));
        let layout_pass = || {
            let pass = pass(100., 60.).for_root(surface, RootSizing::Surface);
            if override_direction {
                pass.with_direction(Direction::Ltr)
            } else {
                pass
            }
        };
        tree.layout(layout_pass());
        assert_eq!(geometry(&tree, first).x, 0.);

        tree.set_root_language(Direction::Rtl, None);
        let clean = tree.clean_layout_rects(
            Some(surface),
            ViewportMetrics::new([100., 60.]),
            &mut TextLayoutCache::new(),
            1.,
        );
        let (_, clean_first) = clean.into_iter().find(|(node, _)| *node == first).unwrap();
        assert_eq!(clean_first.x, if override_direction { 0. } else { 80. });
        assert_eq!(geometry(&tree, first).x, 0.);
        tree.layout(layout_pass());
        assert_eq!(tree.local_bounds(first), Some(clean_first));
    }
}

fn directional_surface_pass(surface: NodeId, direction: Direction) -> LayoutPass<'static> {
    pass(160., 100.)
        .for_root(surface, RootSizing::Surface)
        .with_direction(direction)
}

fn cross_surface_direction_fixture() -> (UiTree, NodeId, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let lexical_surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let presenting_surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let ancestor = child(&mut tree, lexical_surface, fixed(80., 40.));
    let popup = child(
        &mut tree,
        ancestor,
        topology(
            Row,
            AxisSizing::Length(Px(60.)),
            AxisSizing::Length(Px(20.)),
        ),
    );
    let first = child(&mut tree, popup, fixed(10., 10.));
    child(&mut tree, popup, fixed(20., 10.));
    let request =
        OpenPresentation::surface(presenting_surface, Layer::new(popup, LayerKind::Persistent))
            .with_floating(bottom_start_floating(
                PlacementTarget::Point([80., 30.]),
                &[],
            ));
    tree.open_presentation(request).unwrap();
    tree.layout(directional_surface_pass(lexical_surface, Direction::Ltr));
    tree.layout(directional_surface_pass(presenting_surface, Direction::Rtl));
    (tree, lexical_surface, presenting_surface, ancestor, first)
}

#[test]
fn an_explicit_direction_equal_to_the_lexical_default_reaches_the_presented_layer() {
    let (mut tree, lexical_surface, presenting_surface, ancestor, first) =
        cross_surface_direction_fixture();
    let presenting_pass = || directional_surface_pass(presenting_surface, Direction::Rtl);
    assert_eq!(tree.resolved_layout_direction(ancestor), Direction::Ltr);
    assert_eq!(tree.resolved_layout_direction(first), Direction::Rtl);
    assert_eq!(tree.local_bounds(first).map(|bounds| bounds.x), Some(50.));
    assert!(!tree.needs_layout(&presenting_pass()));

    tree.node_mut(ancestor)
        .unwrap()
        .edit_style(|style| style.direction = LayoutDirection::Ltr)
        .unwrap();
    assert!(tree.needs_layout(&presenting_pass()));
    tree.layout(directional_surface_pass(lexical_surface, Direction::Ltr));
    assert_eq!(tree.resolved_layout_direction(ancestor), Direction::Ltr);
    assert!(tree.needs_layout(&presenting_pass()));

    tree.layout(presenting_pass());
    assert_eq!(tree.resolved_layout_direction(first), Direction::Ltr);
    assert_eq!(tree.local_bounds(first).map(|bounds| bounds.x), Some(0.));
}

#[test]
fn a_surface_default_change_does_not_dirty_a_layer_on_another_surface() {
    let (mut tree, lexical_surface, presenting_surface, ancestor, first) =
        cross_surface_direction_fixture();
    let presenting_pass = || directional_surface_pass(presenting_surface, Direction::Rtl);
    assert!(!tree.needs_layout(&presenting_pass()));
    let before = tree.local_bounds(first);

    tree.layout(directional_surface_pass(lexical_surface, Direction::Rtl));
    assert_eq!(tree.resolved_layout_direction(ancestor), Direction::Rtl);
    assert_eq!(tree.resolved_layout_direction(first), Direction::Rtl);
    assert!(!tree.needs_layout(&presenting_pass()));

    tree.track_layout_solves(true);
    tree.layout(presenting_pass());
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(tree.local_bounds(first), before);
}

#[test]
fn lexical_reparenting_restores_the_presenting_surfaces_direction_fallback() {
    let (mut tree, lexical_surface, presenting_surface, explicit_parent, first) =
        cross_surface_direction_fixture();
    let popup = tree.parent(first).unwrap();
    let wrapper = child(&mut tree, explicit_parent, fixed(75., 30.));
    let inheriting_parent = child(&mut tree, lexical_surface, fixed(80., 40.));
    tree.append_child(wrapper, popup).unwrap();
    tree.node_mut(explicit_parent)
        .unwrap()
        .edit_style(|style| style.direction = LayoutDirection::Ltr)
        .unwrap();
    let lexical = || directional_surface_pass(lexical_surface, Direction::Ltr);
    let presenting = || directional_surface_pass(presenting_surface, Direction::Rtl);
    tree.layout(lexical());
    tree.layout(presenting());
    let opening = tree.opening_id(popup).unwrap();
    assert_eq!(tree.resolved_layout_direction(wrapper), Direction::Ltr);
    assert_eq!(tree.resolved_layout_direction(first), Direction::Ltr);
    assert_eq!(tree.local_bounds(first).unwrap().x, 0.);

    tree.append_child(inheriting_parent, wrapper).unwrap();
    tree.layout(lexical());
    assert_eq!(tree.resolved_layout_direction(wrapper), Direction::Ltr);
    assert!(tree.needs_layout(&presenting()));
    tree.layout(presenting());
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(tree.resolved_layout_direction(first), Direction::Rtl);
    assert_eq!(tree.local_bounds(first).unwrap().x, 50.);
}
