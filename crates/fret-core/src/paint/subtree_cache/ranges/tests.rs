use super::*;
use crate::{
    NodeStyle,
    layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    paint::{self, PaintOverlay, PaintOverlayContext, ScrollPaintUpdate::OffsetsOnly},
};
use fret_render::{Color, QuadDecoration};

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
    // Four rows touch the port. Removing the other 296 moves the second
    // sibling onto the first sibling's original array index.
    port(&mut tree, root, 300);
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
            if filtered { 296 } else { 0 }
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
fn spatial_bands_survive_opacity_and_command_arena_ceiling() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 640);
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut frame = |tree: &UiTree, id| {
        paint::extract_draw_list_unobserved(tree, id, &mut text, &mut cache, 1., &mut out);
        let sub = &cache.orders[&(tree.id(), root)].subtrees;
        let groups = &cache.orders[&(tree.id(), root)].bands.groups;
        (
            groups.len(),
            groups.values().map(|g| g.starts.len() - 1).sum::<usize>(),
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
    assert!(large.0 == 1 && large.1 == 640 && large.2 >= 640);
    assert_eq!(frame(&tree, other), large);
    tree.node_mut(owner).unwrap().set_opacity(0.5).unwrap();
    let rejected = frame(&tree, root);
    assert_eq!(rejected, large);
    tree.node_mut(owner).unwrap().set_opacity(1.).unwrap();
    assert_eq!(frame(&tree, root), large);
    let removed = tree.children(owner)[2..].to_vec();
    for id in removed {
        assert!(tree.remove_subtree(id));
    }
    layout(&mut tree);
    let small = frame(&tree, root);
    assert_eq!((small.0, small.1), (0, 0));
    assert!(small.2 < large.2 / 4);
    for _ in 0..super::super::MAX_SURFACE_NODES {
        tree.spawn_child(owner, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    assert_eq!(
        frame(&tree, root),
        (1, super::super::MAX_SURFACE_NODES + 2, 0)
    );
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

const LINEAR: crate::behaviors::TransitionSpec = crate::behaviors::TransitionSpec {
    duration: 1.,
    curve: crate::behaviors::Curve::Linear,
};

fn clipped_rows() -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 64);
    layout(&mut tree);
    (tree, root, owner)
}

#[derive(Default)]
struct CheckedFrame {
    cache: PaintCache,
    text: TextLayoutCache,
    out: DrawList,
}

impl CheckedFrame {
    fn draw(&mut self, tree: &UiTree, root: NodeId) -> usize {
        self.cache.set_verify_cache(true);
        paint::extract_draw_list(
            tree,
            root,
            &mut self.text,
            &mut self.cache,
            1.,
            &mut self.out,
        );
        self.out.commands().len()
    }
}

#[test]
fn overflowing_lines_above_clip_survive_fixed_manual_and_flex_shrunk_heights() {
    use crate::{layout::AxisSizing, text::TextStyle};
    for mode in 0..3 {
        let (mut tree, root, owner) = clipped_rows();
        let row = tree.children(owner)[0];
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| s.flex_direction = FlexDirection::Column)
            .unwrap();
        let label = tree
            .spawn_child(
                row,
                NodeKind::Text("x\n".repeat(14).into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(50.);
                    s.min_height = Length::Px(0.);
                    if mode == 0 {
                        s.h = Some(AxisSizing::Length(Length::Px(16.)));
                    }
                    s.flex_shrink = if mode == 2 { 1. } else { 0. };
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        tree.set_text_style(
            label,
            Some(TextStyle::default().with(|s| s.font_family = "Ahem".into())),
        )
        .unwrap();
        let mut frame = CheckedFrame::default();
        frame.text.register_font_bytes(font_test_data::AHEM);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160., 120.])).with_text(&mut frame.text, 1.),
        );
        if mode == 1 {
            tree.set_bounds(label, Rect::new(0., 0., 50., 16.));
        }
        assert!(tree.bounds(label).unwrap().height <= 20.);
        assert!(tree.set_scroll_offset(owner, [0., 100.]));
        frame.draw(&tree, root);
        assert!(
            frame
                .out
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. })),
            "mode {mode}"
        );
    }
}

#[test]
fn fitted_stroke_enters_clip_in_logical_pixels() {
    use fret_render::{Icon, IconPath, IconStyle};
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[5];
    let icon = Icon::new([IconPath::new("M0 0H10", IconStyle::Stroke { width: 2. })])
        .with_view_box(Rect::new(0., 0., 10., 10.));
    tree.set_kind(row, NodeKind::Icon(icon)).unwrap();
    tree.set_text_color(row, Color::WHITE).unwrap();
    tree.set_bounds(row, Rect::new(0., 66., 100., 100.));
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);
    assert!(!frame.out.icons().is_empty());
}

#[test]
fn text_shadow_changes_extent_without_reindexing_color() {
    use crate::text::{TextShadow, TextStyle};
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[8];
    tree.set_kind(row, NodeKind::Text("x".into())).unwrap();
    tree.set_text_style(
        row,
        Some(TextStyle::default().with(|s| s.font_family = "Ahem".into())),
    )
    .unwrap();
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(font_test_data::AHEM);
    let before = frame.draw(&tree, root);
    for color in [Color::WHITE, Color::BLACK] {
        tree.set_node_text_paints(
            row,
            None,
            Some(TextShadow {
                offset: [0., -140.],
                color,
            }),
        );
        assert!(frame.draw(&tree, root) > before);
        assert_eq!(
            frame.cache.last_stats().indexed_nodes() > 0,
            color == Color::WHITE
        );
    }
}

#[test]
fn animated_outer_shadow_reaches_clip_from_a_distant_row() {
    use crate::behaviors::MotionProperty;
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[8];
    tree.node_mut(row)
        .unwrap()
        .edit_style(|s| {
            s.decoration = Some(QuadDecoration::default().with(|d| {
                d.shadows.push(fret_render::BoxShadow {
                    color: Color::BLACK,
                    ..Default::default()
                });
            }))
        })
        .unwrap();
    let mut frame = CheckedFrame::default();
    let before = frame.draw(&tree, root);
    tree.set_transitions(row, &[(MotionProperty::ShadowOffsetY, LINEAR)]);
    assert!(
        tree.node_mut(row)
            .unwrap()
            .apply_property("shadow-offset-y", &crate::UiValue::F64(-150.))
    );
    assert!(tree.tick_animations(0.9));
    assert!(frame.draw(&tree, root) > before);
}

#[test]
fn shared_arrival_on_a_clean_layout_updates_both_indices_once() {
    use crate::{FlipMode, SharedElementKey};
    let (mut tree, root, owner) = clipped_rows();
    let from = tree.children(owner)[0];
    let to = tree.children(owner)[8];
    let key = SharedElementKey::new(42);
    tree.set_shared_element_key(from, Some(key));
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);
    tree.set_shared_element_key(from, None);
    tree.set_shared_element_transition(to, key, LINEAR, FlipMode::Redraw);
    tree.refresh_hit_bands();
    frame.draw(&tree, root);
    layout(&mut tree);
    assert!(tree.flip_state(to).is_some());
    assert!(tree.hit_bands(owner).is_some());
    assert_eq!(tree.hit_test(root, [10., 10.]), Some(to));
    frame.draw(&tree, root);
    assert!(frame.cache.last_stats().indexed_nodes() > 0);
    assert!(tree.tick_animations(0.125));
    frame.draw(&tree, root);
    assert_eq!(frame.cache.last_stats().indexed_nodes(), 0);
    assert!(tree.tick_animations(1.));
    assert_eq!(tree.hit_test(root, [10., 10.]), Some(from));
    frame.draw(&tree, root);
    assert!(frame.cache.last_stats().indexed_nodes() > 0);
}

#[test]
fn non_clipping_scene_origin_moves_children_and_invalidates_bands() {
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[8];
    let child = tree
        .spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(40.);
                s.height = Length::Px(20.);
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    let before = frame.draw(&tree, root);
    for (origin, expected) in [(-160., child), (0., tree.children(owner)[0])] {
        assert!(tree.set_scroll_scene_origin(row, [0., origin]));
        assert!(tree.hit_bands(owner).is_none());
        tree.refresh_hit_bands();
        assert_eq!(tree.hit_test(root, [10., 10.]), Some(expected));
        assert_eq!(frame.draw(&tree, root) > before, origin != 0.);
    }
}

#[test]
fn scaled_glide_matches_linear_hit_at_fractional_edges() {
    use crate::{Transform2d, behaviors::MotionProperty};
    let (mut tree, root, owner) = clipped_rows();
    tree.set_transform(
        root,
        Transform2d {
            scale: [0.1; 2],
            origin: [0.; 2],
            ..Default::default()
        },
    )
    .unwrap();
    tree.set_screen_pixel_grid(root, 1., [0.; 2]);
    let row = tree.children(owner)[1];
    tree.set_bounds(row, Rect::new(0., 24.5, 60., 16.));
    tree.set_transitions(owner, &[(MotionProperty::TranslateX, LINEAR)]);
    assert!(
        tree.node_mut(owner)
            .unwrap()
            .apply_property("translate-x", &crate::UiValue::F64(5.))
    );
    assert!(tree.tick_animations(0.5));
    let point = [2., 2.05];
    tree.dirty_hit_bands();
    let linear = tree.hit_test(root, point);
    assert_eq!(linear, Some(row));
    tree.refresh_hit_bands();
    assert!(tree.hit_bands(owner).is_some());
    assert_eq!(tree.hit_test(root, point), linear);
}

#[test]
fn offscreen_isolation_keeps_structural_commands() {
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[12];
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);
    tree.node_mut(row)
        .unwrap()
        .edit_style(|s| s.isolation = Isolation::Isolate)
        .unwrap();
    frame.draw(&tree, root);
    assert!(
        frame
            .out
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushLayer { .. }))
    );
}

#[test]
fn ordinary_presentation_releases_scroll_stream_arenas() {
    let (tree, root, _) = clipped_rows();
    let mut frame = CheckedFrame::default();
    paint::extract_scroll_draw_list(
        &tree,
        root,
        &mut frame.text,
        &mut frame.cache,
        SURFACE,
        &mut frame.out,
        OffsetsOnly,
    );
    let ranges = &frame.cache.orders[&(tree.id(), root)].subtrees.ranges;
    assert!(ranges.bounds.capacity() >= 64 && ranges.bands.capacity() >= 64);
    frame.draw(&tree, root);
    let ranges = &frame.cache.orders[&(tree.id(), root)].subtrees.ranges;
    assert_eq!((ranges.bounds.capacity(), ranges.bands.capacity()), (0, 0));
    assert!(ranges.stream.is_none());
}
