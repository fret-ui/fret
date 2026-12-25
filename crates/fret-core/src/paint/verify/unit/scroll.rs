use super::*;

#[test]
fn viewport_index_culls_ten_thousand_nodes_without_probing_hidden_rows() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(100.0);
            s.height = Length::Px(100.0);
            s.overflow_y = Overflow::Scroll;
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let sized = NodeStyle::default().with(|s| {
        s.width = Length::Px(100.0);
        s.height = Length::Px(10.0);
        s.flex_shrink = 0.0;
        s.background = Color::WHITE;
    });
    for _ in 0..1000 {
        let mut parent = root;
        for _ in 0..10 {
            parent = tree
                .spawn_child(parent, NodeKind::Box, sized.clone())
                .unwrap();
        }
    }
    tree.track_layout_solves(true);
    let layout = || LayoutPass::new(ViewportMetrics::new([100.0; 2]));
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(root)[1], 9900.0);
    let solves = tree.layout_solve_count();
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    for (i, y) in [0.0, 4500.5, 4501.5, 9900.0, 100.0].into_iter().enumerate() {
        assert_eq!(tree.set_scroll_offset(root, [0.0, y]), i != 0);
        tree.layout(layout());
        assert_eq!(tree.layout_solve_count(), solves);
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        let stats = cache.last_stats();
        assert_eq!(stats.indexed_nodes(), if i == 0 { 10001 } else { 0 });
        assert!(stats.culled_subtrees() >= 986, "{stats:?}");
        assert!((1..=141).contains(&stats.visited_nodes()), "{stats:?}");
        assert!(stats.subtree_probed_nodes() <= 141);
        assert!(list.commands().len() >= 100);
    }
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(cache.last_stats().replayed_subtrees() > 0);
    assert!(cache.damage_region().is_empty());
}

#[test]
fn decorated_scroll_reuses_live_transform_and_damages_only_the_port() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let port = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.height = Length::Px(80.0);
                s.clip_children = true;
                s.overflow_y = Overflow::Scroll;
                s.flex_direction = FlexDirection::Column;
                s.border_width = 2.0;
                s.border_color = Color::BLACK;
                s.border_color_overrides[0] = Some(Color::WHITE);
                s.decoration = Some(QuadDecoration::default().with(|d| {
                    d.ring_width = 1.0;
                    d.ring_color = Color::WHITE;
                }));
            }),
        )
        .unwrap();
    let ink = PaintInkRef(7);
    let tag = PaintTemplateId(4);
    tree.set_themed_paint_ink(None, ink, Color::WHITE);
    tree.set_gradient_template(
        tag,
        GradientRomTemplate {
            kind: 0,
            stop_count: 2,
            flags: 0,
            angle_or_from_rad: 0.0,
            center: [0.5; 2],
            stops_ink: [ink; 8],
            stops_pos: [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        },
    );
    assert!(tree.set_node_themed_background(
        port,
        ThemedBackground {
            gradient: Some(tag),
            image: None
        }
    ));
    for i in 0..100 {
        tree.spawn_child(
            port,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.height = Length::Px(20.0);
                s.flex_shrink = 0.0;
                s.background = if i % 2 == 0 {
                    Color::BLACK
                } else {
                    Color::WHITE
                };
                s.decoration = Some(
                    QuadDecoration::default().with(|d| d.gradient = Some(linear_gradient(0.5))),
                );
            }),
        )
        .unwrap();
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
    let surface = UiSurface::ScreenOverlay {
        width: 240.0,
        height: 160.0,
        scale_factor: 1.0,
    };
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    cache.enable_damage_tracking();
    for y in [0.0, 1.0, 21.25, 400.0, 401.0] {
        assert_eq!(tree.set_scroll_offset(port, [0.0, y]), y != 0.0);
        let stream = extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut cache,
            surface,
            &mut list,
            ScrollPaintUpdate::OffsetsOnly,
        );
        assert!(matches!(stream, ScrollDrawList::Visible(_)));
        assert!(list.paint_payloads().is_some());
        if y == 0.0 {
            assert!(cache.damage_region().is_full());
        } else {
            assert_eq!(cache.last_stats().damage, PaintDamagePath::Incremental);
            assert_eq!(
                cache.damage_region().iter().collect::<Vec<_>>(),
                [Rect::new(2.0, 2.0, 96.0, 76.0)]
            );
            if y != 400.0 {
                assert_eq!(cache.last_stats().scroll, ScrollPaintPath::Hit);
                assert_eq!(cache.last_stats().visited_nodes(), 0);
                assert_eq!(cache.last_stats().indexed_nodes(), 0);
            }
        }
    }
    extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        surface,
        &mut list,
        ScrollPaintUpdate::OffsetsOnly,
    );
    assert!(cache.damage_region().is_empty());
    cache.set_verify_cache(false);
    let steady = measure(|| {
        for y in 402..430 {
            assert!(tree.set_scroll_offset(port, [0.0, y as f32]));
            extract_scroll_draw_list(
                &tree,
                root,
                &mut text,
                &mut cache,
                surface,
                &mut list,
                ScrollPaintUpdate::OffsetsOnly,
            );
            assert_eq!(cache.last_stats().scroll, ScrollPaintPath::Hit);
        }
    });
    assert_eq!((steady.count_total, steady.bytes_total), (0, 0));
    cache.set_verify_cache(true);
    assert!(
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list).is_full()
    );
    tree.node_mut(port)
        .unwrap()
        .edit_style(|style| style.backdrop_blur = 3.0)
        .unwrap();
    let mut fallback = PaintCache::new();
    let stream = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut fallback,
        surface,
        &mut list,
        ScrollPaintUpdate::Rebuild,
    );
    assert!(matches!(stream, ScrollDrawList::Visible(_)));
    assert_eq!(
        fallback.last_stats().scroll,
        ScrollPaintPath::Visible(ScrollPaintFallback::UnsupportedFeature)
    );
}

#[test]
fn scroll_offsets_within_and_outside_overscan_have_distinct_attribution() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let scroll = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Scroll;
                style.width = Length::Px(100.0);
                style.height = Length::Px(100.0);
                style.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    for index in 0_usize..16 {
        tree.spawn_child(
            scroll,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(64.0);
                style.flex_shrink = 0.0;
                style.background = if index.is_multiple_of(2) {
                    Color::BLACK
                } else {
                    Color::WHITE
                };
            }),
        )
        .unwrap();
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    let surface = UiSurface::ScreenOverlay {
        width: 100.0,
        height: 100.0,
        scale_factor: 1.0,
    };
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    for (offset, expected) in [
        (
            0.0,
            ScrollPaintPath::Rebuilt(ScrollPaintFallback::FirstExtraction),
        ),
        (40.5, ScrollPaintPath::Hit),
        (
            410.0,
            ScrollPaintPath::Rebuilt(ScrollPaintFallback::OffsetOutsideOverscan),
        ),
    ] {
        assert_eq!(tree.set_scroll_offset(scroll, [0.0, offset]), offset != 0.0);
        let draw = extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut cache,
            surface,
            &mut list,
            ScrollPaintUpdate::OffsetsOnly,
        );
        assert!(
            matches!(draw, ScrollDrawList::Scroll { offsets, .. } if offsets[0].1[1] == -offset),
            "offset {offset}: {draw:?}"
        );
        assert_eq!(cache.last_stats().scroll, expected);
    }
    cache.enable_damage_tracking();
    let draw = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        surface,
        &mut list,
        ScrollPaintUpdate::OffsetsOnly,
    );
    assert!(matches!(draw, ScrollDrawList::Visible(_)));
    assert_eq!(
        cache.last_stats().scroll,
        ScrollPaintPath::Visible(ScrollPaintFallback::DamageTracking)
    );
}

#[test]
fn scroll_verifier_checks_visible_fallback_without_scroll_groups() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.clip_children = true;
            style.corners = Corners::all(4.0);
        }),
    );
    place(&mut tree, root, Rect::new(0.0, 0.0, 100.0, 100.0));
    let leaf = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, leaf, Rect::new(0.0, 0.0, 8.0, 8.0));
    color(&mut tree, leaf, Color::BLACK);

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    let draw = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        UiSurface::ScreenOverlay {
            width: 100.0,
            height: 100.0,
            scale_factor: 1.0,
        },
        &mut list,
        ScrollPaintUpdate::Rebuild,
    );
    let ScrollDrawList::Visible(visible) = draw else {
        panic!("expected ordinary visible paint")
    };
    assert_eq!(visible.commands().len(), 3);
    assert_eq!(
        cache.last_stats().scroll,
        ScrollPaintPath::Visible(ScrollPaintFallback::NoScrollGroups)
    );
}
