use super::*;
use crate::{
    NodeStyle,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{self, PaintOverlay, PaintOverlayContext, ScrollPaintUpdate::OffsetsOnly},
};
use fret_render::{Color, PaintInkRef, QuadDecoration};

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
fn filtered_full_filtered_siblings_keep_disjoint_plain_arenas() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    // Four rows touch the port. Removing the other eight moves the second
    // sibling onto the first sibling's original array index.
    port(&mut tree, root, 12);
    let mut branches = Vec::new();
    for (len, fill) in [(8, Color::BLACK), (17, Color::WHITE)] {
        let branch = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = crate::layout::Position::Absolute;
                    s.width = Length::Px(12.);
                    s.height = Length::Px(12.);
                    s.background = fill;
                }),
            )
            .unwrap();
        for _ in 1..len {
            tree.spawn_child(branch, NodeKind::Box, NodeStyle::default())
                .unwrap();
        }
        branches.push(branch);
    }
    for _ in 0..256 {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    layout(&mut tree);
    assert_eq!(tree.bounds(branches[0]), tree.bounds(branches[1]));
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    cache.enable_damage_tracking();
    for filtered in [true, false, true] {
        cache.with_visible_order(&tree, root, filtered, |cache| {
            super::super::super::extract_draw_list_unobserved(
                &tree, root, &mut text, cache, 1., &mut out,
            );
        });
        assert_eq!(
            cache.last_stats().culled_subtrees(),
            if filtered { 8 } else { 0 }
        );
        let slices = &cache.orders[&(tree.id(), root)].subtrees.slices;
        assert_eq!(slices[&branches[0]].len, 8);
        assert_eq!(slices[&branches[1]].len, 17);
        if !filtered {
            tree.node_mut(branches[1])
                .unwrap()
                .set_background(Color::BLACK)
                .unwrap();
        }
    }
}

#[test]
fn alternating_lists_cannot_replay_an_earlier_presentation() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 400);
    layout(&mut tree);
    let (mut cache, mut text, mut a, mut b) = (
        PaintCache::new(),
        TextLayoutCache::new(),
        DrawList::new(),
        DrawList::new(),
    );
    cache.enable_damage_tracking();
    cache.set_verify_cache(true);
    for overlay in [true, false] {
        paint::extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut cache,
            SURFACE,
            &mut a,
            OffsetsOnly,
        );
        assert!(tree.set_scroll_offset(owner, [0., 20.]));
        if overlay {
            paint::extract_draw_list_with_overlay(
                &tree,
                root,
                &mut text,
                &mut cache,
                1.,
                &mut b,
                &mut Overlay,
            );
        } else {
            paint::extract_draw_list(&tree, root, &mut text, &mut cache, 1., &mut b);
        }
        let mut reference = PaintCache::new();
        reference.bypass_subtrees = true;
        let mut full = DrawList::new();
        super::super::super::extract_draw_list_with_damage(
            &tree,
            root,
            &mut text,
            &mut reference,
            1.,
            &mut full,
        );
        assert!(tree.set_scroll_offset(owner, [0., 0.]));
        let expected = super::super::super::extract_draw_list_with_damage(
            &tree,
            root,
            &mut text,
            &mut reference,
            1.,
            &mut full,
        );
        paint::extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut cache,
            SURFACE,
            &mut a,
            OffsetsOnly,
        );
        assert_ne!(cache.last_stats().scroll, ScrollPaintPath::Hit);
        // Ordinary damage includes one physical pixel of soft-clip fringe.
        assert_eq!(
            expected,
            fret_render::DamageRegion::from(Rect::new(-1., -1., 62., 62.))
        );
        assert_eq!(cache.damage_region(), expected);
        assert!(tree.set_scroll_offset(owner, [0., 1.]));
        paint::extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut cache,
            SURFACE,
            &mut a,
            OffsetsOnly,
        );
        assert_eq!(
            cache.damage_region(),
            fret_render::DamageRegion::from(Rect::new(0., 0., 60., 60.))
        );
    }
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
    tree.set_pseudo_state(leaf, crate::PseudoState::HOVERED, true);
    tree.set_pseudo_state(leaf, crate::PseudoState::HOVERED, false);
    tree.clear_dirty();
    assert_eq!(frame(&tree).indexed_nodes(), 0);
    assert!(tree.set_scroll_offset(owner, [0., 1.]));
    assert_eq!(frame(&tree).scroll, ScrollPaintPath::Hit);
    let counts = allocation_counter::measure(|| {
        for color in [Color::BLACK, Color::WHITE] {
            tree.node_mut(other).unwrap().set_background(color).unwrap();
            assert_eq!(frame(&tree).scroll, ScrollPaintPath::Hit);
            tree.set_pseudo_state(leaf, crate::PseudoState::HOVERED, color == Color::BLACK);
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
fn overlay_first_and_clipped_to_scroll_refresh_admission_and_sizes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 300);
    let row = tree.children(owner)[0];
    for _ in 0..8 {
        tree.spawn_child(row, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    tree.node_mut(owner)
        .unwrap()
        .edit_style(|s| s.overflow_y = Overflow::Visible)
        .unwrap();
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    paint::extract_draw_list_with_overlay(
        &tree,
        root,
        &mut text,
        &mut cache,
        1.,
        &mut out,
        &mut Overlay,
    );
    let sub = &cache.orders[&(tree.id(), root)].subtrees;
    assert_eq!(sub.rich.sizes[&row], 9);
    assert!(!sub.ranges.has_scroll);
    tree.node_mut(owner)
        .unwrap()
        .edit_style(|s| s.overflow_y = Overflow::Scroll)
        .unwrap();
    layout(&mut tree);
    paint::extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1., &mut out);
    assert!(cache.last_stats().culled_subtrees() > 290);
    let mut initial = PaintCache::new();
    paint::extract_draw_list_with_overlay(
        &tree,
        root,
        &mut text,
        &mut initial,
        1.,
        &mut out,
        &mut Overlay,
    );
    assert!(
        initial.orders[&(tree.id(), root)]
            .subtrees
            .ranges
            .has_scroll
    );
    paint::extract_draw_list_unobserved(&tree, root, &mut text, &mut initial, 1., &mut out);
    assert!(initial.last_stats().culled_subtrees() > 290);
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
fn retained_ranges_shrink_on_contraction_rejection_and_ceiling() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 640);
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut frame = |tree: &UiTree, id| {
        paint::extract_draw_list_unobserved(tree, id, &mut text, &mut cache, 1., &mut out);
        let sub = &cache.orders[&(tree.id(), root)].subtrees;
        let r = &sub.ranges;
        (
            r.bounds.capacity(),
            r.bands.capacity(),
            r.filtered.capacity(),
            sub.rich.sizes.capacity(),
        )
    };
    let rows = tree.children(owner).to_vec();
    for row in rows {
        for _ in 0..7 {
            tree.spawn_child(row, NodeKind::Box, NodeStyle::default())
                .unwrap();
        }
    }
    layout(&mut tree);
    let large = frame(&tree, root);
    assert!(large.0 >= 5120 && large.1 >= 640 && large.2 > 0 && large.3 >= 640);
    assert_eq!(frame(&tree, other), large);
    tree.node_mut(owner).unwrap().set_opacity(0.5).unwrap();
    let rejected = frame(&tree, root);
    assert_eq!((rejected.0, rejected.1, rejected.2), (0, 0, 0));
    tree.node_mut(owner).unwrap().set_opacity(1.).unwrap();
    assert_eq!(frame(&tree, root), large);
    let removed = tree.children(owner)[2..].to_vec();
    for id in removed {
        assert!(tree.remove_subtree(id));
    }
    layout(&mut tree);
    let small = frame(&tree, root);
    assert_eq!((small.0, small.1, small.2), (0, 0, 0));
    assert!(small.3 < large.3 / 4);
    for _ in 0..super::super::MAX_SURFACE_NODES {
        tree.spawn_child(owner, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    assert_eq!(frame(&tree, root), (0, 0, 0, 0));
}

// Exact pixel-center coverage for this fixture's integer, square, opaque rings.
// Bodies are transparent. A visible caster's outer ring escapes the soft clip.
fn ring_pixels(list: &DrawList) -> Vec<bool> {
    let mut pixels = vec![false; 160 * 120];
    let mut dy = 0.;
    for command in list.commands() {
        match *command {
            DrawCmd::PushTransform(id) => dy = list.transform(id).unwrap()[3][1],
            DrawCmd::PopTransform => dy = 0.,
            DrawCmd::SdfQuad {
                bounds,
                paint: Some(id),
                ..
            } => {
                let d = list
                    .decoration(list.quad_paint(id).unwrap().decoration.unwrap())
                    .unwrap();
                assert_eq!(d.ring_width, 4.);
                let rect = bounds.translated([0., dy]);
                if rect.intersection(Rect::new(0., 0., 60., 60.)).is_none() {
                    continue;
                }
                let outer = rect.outset(Default::default(), d.ring_width);
                for (i, pixel) in pixels.iter_mut().enumerate() {
                    let (x, y) = ((i % 160) as f32 + 0.5, (i / 160) as f32 + 0.5);
                    *pixel |= outer.contains(x, y) && !rect.contains(x, y);
                }
            }
            _ => {}
        }
    }
    pixels
}

#[test]
fn moving_rings_damage_every_changed_pixel_including_escaped_ink() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 16);
    let rows = tree.children(owner).to_vec();
    for row in rows {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| {
                s.background = Color::TRANSPARENT;
                s.decoration = Some(QuadDecoration::default().with(|d| {
                    d.ring_width = 4.;
                    d.ring_color = Color::WHITE;
                }));
            })
            .unwrap();
    }
    layout(&mut tree);
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    cache.enable_damage_tracking();
    cache.set_verify_cache(true);
    let mut previous = None;
    for offset in [0., 3., 12., 20., 23., 20., 7., 0.] {
        assert_eq!(
            tree.set_scroll_offset(owner, [0., offset]),
            previous.is_some()
        );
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
        let mut fresh = DrawList::new();
        paint::extract_draw_list_unobserved(
            &tree,
            root,
            &mut text,
            &mut PaintCache::new(),
            1.,
            &mut fresh,
        );
        let current = ring_pixels(&fresh);
        assert_eq!(ring_pixels(&out), current);
        if let Some(old) = previous.replace(current.clone()) {
            let damage = cache.damage_region();
            assert!(!damage.is_full());
            let mut outside = 0;
            for (i, (before, after)) in old.iter().zip(current).enumerate() {
                if *before == after {
                    continue;
                }
                let (x, y) = ((i % 160) as f32 + 0.5, (i / 160) as f32 + 0.5);
                assert!(
                    damage.iter().any(|r| r.contains(x, y)),
                    "{x},{y} {damage:?}"
                );
                outside += usize::from(x > 60. || y > 60.);
            }
            assert!(outside > 0, "{offset}");
        }
    }
}
