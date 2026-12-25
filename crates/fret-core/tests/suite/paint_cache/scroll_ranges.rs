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
    tree.set_themed_paint_ink(None, PaintInkRef(1), Color::WHITE);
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
            tree.set_themed_paint_ink(None, PaintInkRef(1), color);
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
