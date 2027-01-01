use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{
        self, PaintCache, PaintOverlay, PaintOverlayContext, ScrollPaintPath,
        ScrollPaintUpdate::OffsetsOnly,
    },
    text::TextLayoutCache,
};
use fret_render::{Color, DrawList, PaintInkRef, Rect, UiSurface};

const SURFACE: UiSurface = UiSurface::ScreenOverlay {
    width: 160.,
    height: 120.,
    scale_factor: 1.,
};

fn port(tree: &mut UiTree, root: NodeId, count: usize) -> NodeId {
    let id = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.);
                s.height = Length::Px(60.);
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.clip_children = true;
                s.flex_shrink = 0.;
            }),
        )
        .unwrap();
    for i in 0..count {
        tree.spawn_child(
            id,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(60.);
                s.height = Length::Px(20.);
                s.flex_shrink = 0.;
                s.background = if i % 2 == 0 {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
            }),
        )
        .unwrap();
    }
    id
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([160., 120.])));
}

struct Overlay;
impl PaintOverlay for Overlay {
    fn bounds(&self, _: NodeId, _: Rect) -> Option<Rect> {
        None
    }
    fn paint(&mut self, _: &UiTree, _: PaintOverlayContext, _: &mut DrawList) {}
}

#[test]
fn color_and_theme_changes_preserve_warm_index_and_stream_storage() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 10_000);
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    let leaf = tree.children(owner)[0];
    tree.set_themed_paint_ink(None, PaintInkRef::new(1), Color::WHITE);
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut frame = |tree: &UiTree| {
        paint::extract_scroll_draw_list(
            tree,
            root,
            &mut text,
            &mut cache,
            SURFACE,
            &mut out,
            OffsetsOnly,
        );
        cache.last_stats()
    };
    assert_eq!(frame(&tree).indexed_nodes(), 10_002);
    tree.set_pseudo_state(leaf, fret_core::PseudoState::HOVERED, true);
    tree.set_pseudo_state(leaf, fret_core::PseudoState::HOVERED, false);
    tree.clear_dirty();
    assert_eq!(frame(&tree).indexed_nodes(), 0);
    assert!(tree.set_scroll_offset(owner, [0., 1.]));
    assert_eq!(frame(&tree).scroll, ScrollPaintPath::Hit);
    let counts = allocation_counter::measure(|| {
        for color in [Color::BLACK, Color::WHITE] {
            tree.node_mut(other).unwrap().set_background(color).unwrap();
            assert_eq!(frame(&tree).scroll, ScrollPaintPath::Hit);
            tree.set_pseudo_state(leaf, fret_core::PseudoState::HOVERED, color == Color::BLACK);
            tree.node_mut(leaf).unwrap().set_background(color).unwrap();
            let stats = frame(&tree);
            assert_eq!(stats.indexed_nodes(), 0);
            assert_ne!(stats.scroll, ScrollPaintPath::Hit);
            tree.set_themed_paint_ink(None, PaintInkRef::new(1), color);
            let stats = frame(&tree);
            assert_eq!(stats.indexed_nodes(), 0);
            assert_ne!(stats.scroll, ScrollPaintPath::Hit);
        }
    });
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
}

#[test]
fn fallback_visits_skip_transparent_descendants_and_count_each_replayed_group() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let a = port(&mut tree, root, 10);
    let b = port(&mut tree, root, 10);
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    paint::extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        SURFACE,
        &mut out,
        OffsetsOnly,
    );
    assert_eq!(cache.last_stats().visited_nodes(), 23);
    for id in [a, b] {
        assert!(tree.set_scroll_offset(id, [0., 1.]));
    }
    paint::extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        SURFACE,
        &mut out,
        OffsetsOnly,
    );
    assert_eq!(cache.last_stats().replayed_subtrees(), 2);
    assert_eq!(cache.last_stats().visited_nodes(), 0);
    let hidden = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.opacity = 0.),
        )
        .unwrap();
    for _ in 0..500 {
        tree.spawn_child(hidden, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    layout(&mut tree);
    cache.enable_damage_tracking();
    paint::extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut cache,
        SURFACE,
        &mut out,
        OffsetsOnly,
    );
    assert!(matches!(
        cache.last_stats().scroll,
        ScrollPaintPath::Visible(_)
    ));
    assert_eq!(cache.last_stats().visited_nodes(), 24);
    paint::extract_draw_list_with_overlay(
        &tree,
        root,
        &mut text,
        &mut cache,
        1.,
        &mut out,
        &mut Overlay,
    );
    assert_eq!(cache.last_stats().visited_nodes(), 24);
    tree.node_mut(hidden).unwrap().set_opacity(1.).unwrap();
    paint::extract_public_draw_list(&tree, root, &mut text, &mut cache, 1., &mut out);
    assert_eq!(cache.last_stats().visited_nodes(), 524);
}

#[test]
fn large_clipped_rows_bound_paint_and_reverse_hit_work() {
    use fret_core::observe::{CoreFrameStats, UiObserver};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Default)]
    struct Visits(AtomicUsize);
    impl UiObserver for Visits {
        fn on_frame(&self, stats: CoreFrameStats) {
            self.0.store(stats.hit_visits, Ordering::Relaxed);
        }
    }
    fn send_sync<T: Send + Sync>() {}
    send_sync::<UiTree>();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 3000);
    let other = port(&mut tree, root, 64);
    // One exceptional branch must not defeat the index or be lost to z sorting.
    let floating = tree.children(owner)[2999];
    tree.node_mut(floating)
        .unwrap()
        .edit_style(|s| s.z_index = 1)
        .unwrap();
    tree.node_mut(floating)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            translate: [0., -59980.],
            ..Default::default()
        })
        .unwrap();
    for i in 0..3000 {
        let row = tree.children(owner)[i];
        for j in 0..6 {
            tree.spawn_child(
                row,
                if j == 0 {
                    NodeKind::Text("Row".into())
                } else {
                    NodeKind::Box
                },
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(6.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        }
    }
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([160., 120.])).with_text(&mut text, 1.));
    assert!(tree.len() > 21_000);
    let observer = Arc::new(Visits::default());
    tree.set_observer(Some(observer.clone()));
    let mut frame = |tree: &UiTree, row| {
        assert_eq!(tree.hit_test(root, [50., 10.]), Some(row));
        paint::extract_draw_list(tree, root, &mut text, &mut cache, 1., &mut out);
        let stats = cache.last_stats();
        assert!(stats.visited_nodes() < 128, "{stats:?}");
        assert!(stats.culled_subtrees() > 3000, "{stats:?}");
        let hits = observer.0.load(Ordering::Relaxed);
        assert!((1..=48).contains(&hits), "{hits} hit visits");
        stats.indexed_nodes()
    };
    let first = tree.children(owner)[0];
    assert!(frame(&tree, floating) > 21000);
    tree.set_pseudo_state(first, fret_core::PseudoState::HOVERED, true);
    tree.node_mut(first)
        .unwrap()
        .set_background(Color::BLACK)
        .unwrap();
    assert_eq!(frame(&tree, floating), 0);
    assert!(tree.set_scroll_offset(other, [0., 80.]));
    for i in [1500, 2997, 0] {
        assert!(tree.set_scroll_offset(owner, [0., i as f32 * 20.]));
        let row = if i == 0 {
            floating
        } else {
            tree.children(owner)[i]
        };
        assert_eq!(frame(&tree, row), 0);
        let alloc = allocation_counter::measure(|| {
            assert_eq!(frame(&tree, row), 0);
        });
        assert_eq!(alloc.bytes_total, 0);
    }
}

#[test]
fn newly_expanded_ink_reaches_the_clip_without_reindexing_color_changes() {
    use fret_render::QuadDecoration;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 320);
    let row = tree.children(owner)[5];
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut frame = |tree: &UiTree| {
        paint::extract_draw_list_unobserved(tree, root, &mut text, &mut cache, 1., &mut out);
        (out.commands().len(), cache.last_stats().indexed_nodes())
    };
    let before = frame(&tree).0;
    tree.node_mut(row)
        .unwrap()
        .edit_style(|s| {
            s.decoration = Some(QuadDecoration::default().with(|d| {
                d.ring_width = 50.;
                d.ring_color = Color::WHITE;
            }))
        })
        .unwrap();
    let expanded = frame(&tree);
    assert!(expanded.0 > before && expanded.1 > 0);
    tree.node_mut(row)
        .unwrap()
        .set_background(Color::WHITE)
        .unwrap();
    assert_eq!(frame(&tree), (expanded.0, 0));
}

#[test]
fn nine_nested_clipped_groups_allocate_nothing_after_warmup() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut parent = root;
    for _ in 0..9 {
        let scope = port(&mut tree, parent, 32);
        parent = tree.children(scope)[0];
        tree.node_mut(parent)
            .unwrap()
            .edit_style(|s| s.height = Length::Px(60.))
            .unwrap();
    }
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut draw = |color| {
        // Force traversal through all nine cursors instead of replaying a cached wrapper.
        tree.node_mut(parent)
            .unwrap()
            .set_background(color)
            .unwrap();
        paint::extract_draw_list(&tree, root, &mut text, &mut cache, 1., &mut out);
        assert!(cache.last_stats().culled_subtrees() >= 9 * 26);
        assert_eq!(tree.hit_test(root, [5., 5.]), Some(parent));
    };
    draw(Color::BLACK);
    draw(Color::WHITE);
    let alloc = allocation_counter::measure(|| draw(Color::BLACK));
    assert_eq!(alloc.bytes_total, 0);
}

#[test]
fn sprite_uv_respects_ancestor_pixel_snap_opt_out() {
    use fret_render::{TextureId, UvRect};
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.pixel_snap = Some(false)),
    );
    let sprite = tree
        .spawn_child(
            root,
            NodeKind::Sprite {
                texture: TextureId(1),
                uv: UvRect {
                    u0: 0.,
                    v0: 0.,
                    u1: 1.,
                    v1: 1.,
                },
                nine_slice: None,
            },
            NodeStyle::default(),
        )
        .unwrap();
    let bounds = Rect::new(0., 0., 10.4, 10.4);
    for id in [root, sprite] {
        tree.node_mut(id).unwrap().set_bounds(bounds).unwrap();
    }
    tree.set_screen_pixel_grid(root, 1., [0.; 2]);
    assert_eq!(tree.snapped_paint_bounds(sprite), Some(bounds));
    let uv = tree
        .sprite_point_to_uv(sprite, [10.2, 5.2], [10., 10.], None)
        .unwrap();
    assert!((uv[0] - 10.2 / 10.4).abs() < 1e-5);
}
