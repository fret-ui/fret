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

fn relative_ink_resize(kind: NodeKind, widths: [f32; 2], scroll: f32) -> DrawList {
    use crate::{
        layout::JustifyContent,
        runtime::{InkSlotId, LayoutNodeFlags, MetricField, TextMetrics},
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Px(60.);
            s.flex_direction = FlexDirection::Column;
            s.overflow_y = Overflow::Scroll;
        }),
    );
    for _ in 0..BAND_THRESHOLD {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Px(20.);
                s.flex_shrink = 0.;
                s.flex_direction = FlexDirection::Row;
                s.justify_content = JustifyContent::END;
            }),
        )
        .unwrap();
    }
    let row = tree.children(root)[0];
    let text = matches!(kind, NodeKind::Text(_));
    let width = if text { 100. } else { 20. };
    let leaf = tree
        .spawn_child(
            row,
            kind,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(width);
                s.height = Length::Px(20.);
                s.flex_shrink = 0.;
                s.text_color = Color::WHITE;
                if !text {
                    s.padding.start = Length::Vw(10.);
                }
            }),
        )
        .unwrap();
    if text {
        assert!(tree.set_node_typography(
            row,
            TextMetrics {
                font_size: MetricField::Literal(Length::Vw(5.)),
                ..TextMetrics::default()
            },
            InkSlotId::default(),
            LayoutNodeFlags::OVERRIDE_FONT_SIZE
        ));
    }
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(font_test_data::AHEM);
    for (pass, viewport) in widths.into_iter().enumerate() {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([viewport, 60.]))
                .for_surface(UiSurface::Offscreen {
                    width: viewport,
                    height: 60.,
                    scale_factor: 1.,
                })
                .with_text(&mut frame.text, 1.),
        );
        assert_eq!(
            tree.local_bounds(leaf),
            Some(Rect::new(viewport - width, 0., width, 20.))
        );
        if pass == 0 {
            assert!(tree.set_scroll_offset(root, [0., scroll]));
        }
        frame.draw(&tree, root);
        let order = &frame.cache.orders[&(tree.id(), root)];
        let mut cold = ClipChildBands::default();
        cold.refresh(&tree, root, &order.nodes, 1., frame.text.font_scope());
        let bands = &order.bands.groups[&root].intervals;
        assert_eq!(*bands, cold.groups[&root].intervals);
        assert_eq!(
            bands.window(scroll - 2., scroll + 62.).contains(&0),
            pass == 1
        );
        if pass == 0 {
            assert!(order.bands.local.contains_key(&row));
        }
    }
    frame.out
}

#[test]
fn relative_ink_stroke_enters_clip_after_horizontal_translation() {
    use fret_render::{Icon, IconPath, IconStyle};
    let icon = Icon::new([IconPath::new("M0 10H10", IconStyle::Stroke { width: 10. })])
        .with_view_box(Rect::new(0., 0., 10., 10.));
    let out = relative_ink_resize(NodeKind::Icon(icon), [180., 40.], 24.);
    assert_eq!(out.icons().len(), 1);
}

#[test]
fn relative_ink_inherited_font_enters_clip_after_horizontal_translation() {
    let out = relative_ink_resize(NodeKind::Text("A\nB\nC\nD".into()), [200., 600.], 100.);
    assert!(
        out.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
    );
    assert!(!out.glyphs().is_empty());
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
                d.shadows
                    .push(fret_render::BoxShadow::default().with_color(Color::BLACK));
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

const UNSNAPPED: UiSurface = UiSurface::Offscreen {
    width: 160.,
    height: 120.,
    scale_factor: 1.,
};

#[test]
fn restored_cap_ink_crosses_both_scroll_edges() {
    use crate::{
        semantics::{SemanticsNode, SemanticsRole},
        text::{RichText, TextBoxTrim, TextStyle},
    };
    for (trim, rich, selectable) in [
        (TextBoxTrim::CapAlphabetic, false, false),
        (TextBoxTrim::Auto, false, false),
        (TextBoxTrim::Auto, false, true),
        (TextBoxTrim::CapAlphabetic, true, false),
    ] {
        let (mut tree, root, owner) = clipped_rows();
        let id = tree.children(owner)[12];
        let kind = if rich {
            NodeKind::RichText(std::sync::Arc::new(RichText {
                text: "Ég".into(),
                ..Default::default()
            }))
        } else {
            NodeKind::Text("Ég".into())
        };
        tree.set_kind(id, kind).unwrap();
        tree.node_mut(id)
            .unwrap()
            .edit_style(|s| {
                s.height = Length::Auto;
                s.overflow_y = Overflow::Hidden;
                s.text_color = Color::WHITE;
            })
            .unwrap();
        tree.set_text_style(
            id,
            Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(28.);
                s.text_box_trim = trim;
            })),
        )
        .unwrap();
        if trim == TextBoxTrim::Auto {
            tree.node_mut(owner)
                .unwrap()
                .set_semantics(Some(
                    SemanticsNode::default().with(|s| s.role = SemanticsRole::Button),
                ))
                .unwrap();
        }
        tree.set_text_selectable(id, selectable);
        let mut frame = CheckedFrame::default();
        assert_eq!(frame.text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160., 120.]))
                .for_surface(UNSNAPPED)
                .with_text(&mut frame.text, 1.),
        );
        let rect = tree.bounds(id).unwrap();
        // Paint the leaf directly so the reference bypasses both band and leaf culling.
        let mut reference = DrawList::new();
        frame.text.paint(
            &tree,
            root,
            (id, rect, None),
            (
                tree.shaping_text_content(id).unwrap(),
                1.,
                tree.layout_font_size(root),
                None,
            ),
            1.,
            &mut reference,
        );
        assert_eq!(reference.glyphs().len(), 2);
        let scissor = reference
            .commands()
            .iter()
            .find_map(|cmd| match cmd {
                DrawCmd::PushClip(ClipShape::Box(clip)) => Some(clip.resolve(None).bounds),
                _ => None,
            })
            .unwrap();
        assert!(
            scissor.y < rect.y - 1. && scissor.y + scissor.height > rect.y + rect.height + 1.,
            "{trim:?} {rect:?} {scissor:?}"
        );
        for scroll in [rect.y - 61., rect.y + rect.height + 1.] {
            assert!(tree.set_scroll_offset(owner, [0., scroll]));
            frame.draw(&tree, root);
            assert_eq!(frame.out.glyphs(), reference.glyphs());
            assert!(frame.cache.last_stats().culled_subtrees() > 40);
        }
    }
}

#[test]
fn changing_fixed_trimmed_text_reindexes_ink_without_relayout() {
    use crate::text::{TextBoxTrim, TextStyle};
    let (mut tree, root, owner) = clipped_rows();
    let id = tree.children(owner)[12];
    tree.set_kind(id, NodeKind::Text("a".into())).unwrap();
    tree.node_mut(id)
        .unwrap()
        .edit_style(|s| {
            s.overflow_x = Overflow::Hidden;
            s.overflow_y = Overflow::Hidden;
        })
        .unwrap();
    tree.set_text_style(
        id,
        Some(TextStyle::default().with(|s| {
            s.font_size = Length::Px(28.);
            s.text_box_trim = TextBoxTrim::CapAlphabetic;
            s.wrap = false;
        })),
    )
    .unwrap();
    let mut frame = CheckedFrame::default();
    assert_eq!(frame.text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([160., 120.]))
            .for_surface(UNSNAPPED)
            .with_text(&mut frame.text, 1.),
    );
    let rect = tree.bounds(id).unwrap();
    assert!(tree.set_scroll_offset(owner, [0., rect.y + rect.height + 1.]));
    frame.draw(&tree, root);
    tree.clear_dirty();
    tree.set_text_decorative_fixed(id, "Ég").unwrap();
    assert!(!tree.dirty_flags(id).contains(crate::DirtyFlags::LAYOUT));
    frame.draw(&tree, root);
    assert!(frame.cache.last_stats().indexed_nodes() > 0);
    assert_eq!(frame.out.glyphs().len(), 2);
}

#[test]
fn invalid_text_effects_leave_finite_ink_and_cull_distant_siblings() {
    use crate::text::{TextShadow, TextStroke, TextStyle};
    for (offset, width) in [
        ([0., f32::NAN], 0.),
        ([0., f32::INFINITY], f32::INFINITY),
        ([f32::NAN, 999.], f32::NAN),
        ([0., f32::MAX], f32::MAX),
    ] {
        let (mut tree, root, owner) = clipped_rows();
        let id = tree.children(owner)[20];
        tree.set_kind(id, NodeKind::Text("Ég".into())).unwrap();
        tree.set_text_style(
            id,
            Some(TextStyle::default().with(|s| {
                s.font_size = Length::Px(28.);
                s.shadow = Some(TextShadow {
                    offset,
                    color: Color::WHITE,
                });
                s.stroke = Some(TextStroke {
                    width,
                    color: Color::WHITE,
                });
            })),
        )
        .unwrap();
        let mut frame = CheckedFrame::default();
        assert_eq!(frame.text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160., 120.]))
                .for_surface(UNSNAPPED)
                .with_text(&mut frame.text, 1.),
        );
        let rect = tree.bounds(id).unwrap();
        let interval = tree.text_ink_interval(root, id, rect, 1., frame.text.font_scope(), None);
        if width == f32::MAX {
            assert_eq!(interval, None);
        } else {
            let [top, bottom] = interval.unwrap();
            assert!(top.is_finite() && bottom.is_finite() && bottom - top < 200.);
        }
        assert!(tree.set_scroll_offset(owner, [0., rect.y + rect.height + 1.]));
        frame.draw(&tree, root);
        assert!(!frame.out.glyphs().is_empty());
        assert!(frame.cache.last_stats().culled_subtrees() > 50);
    }
}

#[test]
fn redraw_without_snap_uses_animated_height_for_overflowing_text() {
    use crate::{
        FlipMode,
        text::{TextBoxTrim, TextStyle, TextVerticalAlign},
    };
    let (mut tree, root, owner) = clipped_rows();
    let id = tree.children(owner)[12];
    tree.set_kind(id, NodeKind::Text("Ég".into())).unwrap();
    tree.set_text_style(
        id,
        Some(TextStyle::default().with(|s| {
            s.font_size = Length::Px(28.);
            s.text_box_trim = TextBoxTrim::CapAlphabetic;
        })),
    )
    .unwrap();
    tree.set_text_vertical_align(id, Some(TextVerticalAlign::Bottom));
    let mut frame = CheckedFrame::default();
    assert_eq!(frame.text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let resize = |tree: &mut UiTree, text: &mut TextLayoutCache, height| {
        tree.node_mut(id)
            .unwrap()
            .edit_style(|s| s.height = Length::Px(height))
            .unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160., 120.]))
                .for_surface(UNSNAPPED)
                .with_text(text, 1.),
        );
    };
    resize(&mut tree, &mut frame.text, 180.);
    tree.set_layout_transition_with_mode(id, Some(LINEAR), FlipMode::Redraw);
    resize(&mut tree, &mut frame.text, 20.);
    assert!(tree.tick_animations(0.25));
    assert!(tree.screen_snap(root).is_none());
    let animated = tree.paint_bounds(id).unwrap();
    assert!(animated.height > tree.bounds(id).unwrap().height + 80.);
    assert!(tree.set_scroll_offset(owner, [0., animated.y + animated.height + 1.]));
    frame.draw(&tree, root);
    assert_eq!(frame.out.glyphs().len(), 2);
}

#[test]
fn replayed_layout_keeps_its_text_envelope_after_a_third_width() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Vw(100.);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let id = tree
        .spawn_child(
            root,
            NodeKind::Text("Order".into()),
            NodeStyle::default().with(|s| s.width = Length::Percent(100.)),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    for width in [120., 180., 120., 240., 120.] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 100.])).with_text(&mut text, 1.));
        assert_eq!(tree.content_bounds(id).unwrap().width, width);
        assert!(
            tree.measured_text_envelope(root, id, width, 1., text.font_scope())
                .is_some(),
            "width {width}"
        );
    }
    assert!(
        tree.measured_text_envelope(root, id, 240., 1., text.font_scope())
            .is_some()
    );
    assert!(
        tree.measured_text_envelope(root, id, 180., 1., text.font_scope())
            .is_none()
    );
}

#[test]
fn measured_text_tracks_content_width_scale_fonts_and_native_layout() {
    let (mut tree, root, owner) = clipped_rows();
    let id = tree.children(owner)[12];
    tree.set_kind(id, NodeKind::Text("Order 0".into())).unwrap();
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    let metrics = ViewportMetrics::new([160., 120.]);
    let measured = |tree: &UiTree, text: &TextLayoutCache, scale| {
        let width = tree.content_bounds(id).unwrap().width;
        tree.measured_text_envelope(root, id, width, scale, text.font_scope())
    };
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 1.));
    let initial = measured(&tree, &frame.text, 1.).unwrap();
    assert!(
        tree.measured_text_envelope(root, id, 59., 1., frame.text.font_scope())
            .is_none()
    );
    frame.draw(&tree, root);
    assert!(measured(&tree, &frame.text, 2.).is_none());
    paint::extract_draw_list(
        &tree,
        root,
        &mut frame.text,
        &mut frame.cache,
        2.,
        &mut frame.out,
    );
    assert!(frame.cache.last_stats().indexed_nodes() > 0);
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 2.));
    assert!(measured(&tree, &frame.text, 2.).is_some());
    paint::extract_draw_list(
        &tree,
        root,
        &mut frame.text,
        &mut frame.cache,
        2.,
        &mut frame.out,
    );
    frame.text.register_font_bytes(font_test_data::AHEM);
    assert!(measured(&tree, &frame.text, 2.).is_none());
    paint::extract_draw_list(
        &tree,
        root,
        &mut frame.text,
        &mut frame.cache,
        2.,
        &mut frame.out,
    );
    assert!(frame.cache.last_stats().indexed_nodes() > 0);
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 1.));
    assert!(measured(&tree, &frame.text, 1.).is_some());
    tree.node_mut(id)
        .unwrap()
        .set_text("Order 0 — Check delivery address...")
        .unwrap();
    assert!(measured(&tree, &frame.text, 1.).is_none());
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 1.));
    assert!(measured(&tree, &frame.text, 1.).unwrap().block.height > initial.block.height);
    tree.layout(
        LayoutPass::new(metrics).with_measure(&mut |_, _, _, _, _| crate::layout::Size {
            width: 60.,
            height: 20.,
        }),
    );
    assert!(measured(&tree, &frame.text, 1.).is_none());
    frame.draw(&tree, root);

    use crate::semantics::{SemanticsFlags, SemanticsNode};
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 1.));
    assert!(measured(&tree, &frame.text, 1.).is_some());
    tree.node_mut(owner)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    assert!(measured(&tree, &frame.text, 1.).is_none());
    tree.layout(LayoutPass::new(metrics).with_text(&mut frame.text, 1.));
    assert!(measured(&tree, &frame.text, 1.).is_none());
    frame.draw(&tree, root);
}

#[test]
fn order_table_bounds_paint_hit_and_warm_allocations() {
    use crate::{
        PseudoState,
        observe::{CoreFrameStats, UiObserver},
        text::TextStyle,
    };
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
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Column;
            s.width = Length::Px(640.);
            s.height = Length::Px(720.);
            s.overflow_y = Overflow::Scroll;
        }),
    );
    for i in 0..3000 {
        let row = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = FlexDirection::Row;
                    s.height = Length::Px(72.);
                    s.flex_shrink = 0.;
                    s.background = Color::BLACK;
                }),
            )
            .unwrap();
        for (width, value) in [
            (90., format!("ID {i}")),
            (120., "Web store".into()),
            (80., if i % 2 == 0 { "Open" } else { "Sent" }.into()),
            (
                180.,
                format!("Order {i} — Check delivery address before sending the package..."),
            ),
        ] {
            let label = tree
                .spawn_child(
                    row,
                    NodeKind::Text(value.into()),
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(width);
                        s.text_color = Color::WHITE;
                    }),
                )
                .unwrap();
            if width == 180. {
                tree.set_text_style(
                    label,
                    Some(TextStyle::default().with(|s| s.max_lines = std::num::NonZeroU32::new(3))),
                )
                .unwrap();
            }
        }
        for _ in 0..2 {
            tree.spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.width = Length::Px(12.)),
            )
            .unwrap();
        }
    }
    assert_eq!(tree.len(), 21_001);
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    let layout = |tree: &mut UiTree, text: &mut TextLayoutCache| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([640., 720.])).with_text(text, 1.));
    };
    layout(&mut tree, &mut frame.text);
    let labels = tree.children(tree.children(root)[0]);
    let height = |id| {
        tree.measured_text_envelope(
            root,
            id,
            tree.content_bounds(id).unwrap().width,
            1.,
            frame.text.font_scope(),
        )
        .unwrap()
        .block
        .height
    };
    assert!(height(labels[3]) > height(labels[0]));
    let observer = Arc::new(Visits::default());
    tree.set_observer(Some(observer.clone()));
    let draw = |tree: &UiTree, frame: &mut CheckedFrame| {
        paint::extract_draw_list(
            tree,
            root,
            &mut frame.text,
            &mut frame.cache,
            1.,
            &mut frame.out,
        );
        let stats = frame.cache.last_stats();
        assert!(
            stats.visited_nodes() <= 120 && stats.culled_subtrees() >= 2950,
            "{stats:?}"
        );
        assert!(
            frame
                .out
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
        );
        stats.indexed_nodes()
    };
    frame.cache.set_verify_cache(true);
    assert_eq!(draw(&tree, &mut frame), tree.len());
    assert_eq!(draw(&tree, &mut frame), 0);
    let hover = |tree: &mut UiTree, row, active| {
        tree.set_pseudo_state(row, PseudoState::HOVERED, active);
        tree.node_mut(row)
            .unwrap()
            .set_background(if active { Color::WHITE } else { Color::BLACK })
            .unwrap();
    };
    let first = tree.children(root)[0];
    hover(&mut tree, first, true);
    assert_eq!(draw(&tree, &mut frame), 0);
    assert!(tree.set_scroll_offset(root, [0., 1500. * 72.]));
    assert_eq!(draw(&tree, &mut frame), 0);
    let mut order = tree.children(root).to_vec();
    order.reverse();
    tree.reorder_children(root, &order).unwrap();
    layout(&mut tree, &mut frame.text);
    // Visit the root and row headers. Only the hovered row has a fresh revision.
    assert_eq!(
        draw(&tree, &mut frame),
        1 + order.len() + tree.children(first).len()
    );
    // Reordering can preserve an anchor from the previous viewport.
    let _ = tree.set_scroll_offset(root, [0., 1500. * 72.]);
    assert_eq!(tree.hit_test(root, [550., 24.]), Some(order[1500]));
    tree.observe_frame(&frame.out);
    let hits = observer.0.load(Ordering::Relaxed);
    tree.set_observer(None);
    assert!((1..=80).contains(&hits), "{hits} hit visits");

    // The independent reference clones the list. Measure only the production path.
    frame.cache.set_verify_cache(false);
    let mut cycle = || {
        for active in [true, false] {
            hover(&mut tree, order[1501], active);
            assert_eq!(draw(&tree, &mut frame), 0);
            assert!(
                tree.set_scroll_offset(root, [0., if active { 1501. * 72. } else { 1500. * 72. }])
            );
            assert_eq!(draw(&tree, &mut frame), 0);
        }
    };
    cycle();
    let counts = allocation_counter::measure(cycle);
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
}

#[test]
fn large_list_reuses_sibling_index_and_permuted_row_spans() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let chart = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    for _ in 0..8 {
        tree.spawn_child(
            chart,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(4.);
                s.height = Length::Px(8.);
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    }
    let owner = port(&mut tree, root, 3000);
    let mut rows = tree.children(owner).to_vec();
    for &row in &rows {
        for _ in 0..7 {
            tree.spawn_child(row, NodeKind::Box, NodeStyle::default())
                .unwrap();
        }
    }
    assert_eq!(tree.len(), 24_011);
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    // The verifier serializes every command and side table against a new
    // PaintCache with both subtree replay and range culling bypassed.
    let draw = |frame: &mut CheckedFrame, tree: &UiTree| {
        frame.draw(tree, root);
        let stats = frame.cache.last_stats();
        assert!(stats.culled_subtrees() >= 2995, "{stats:?}");
        assert!(stats.visited_nodes() < 64, "{stats:?}");
        frame.cache.orders[&(tree.id(), root)].bands.evaluations
    };
    assert!(draw(&mut frame, &tree) > 20_000);
    for i in 0..6 {
        let bar = tree.children(chart)[i];
        tree.node_mut(bar)
            .unwrap()
            .edit_style(|s| s.height = Length::Px(11.))
            .unwrap();
    }
    layout(&mut tree);
    assert!(draw(&mut frame, &tree) < 10);
    assert!(frame.cache.last_stats().indexed_nodes() < 32);
    assert_eq!(frame.cache.orders[&(tree.id(), root)].nodes[10].id, owner);
    let extra = tree
        .spawn_child(chart, NodeKind::Box, NodeStyle::default())
        .unwrap();
    layout(&mut tree);
    assert!(draw(&mut frame, &tree) < 10);
    assert!(frame.cache.last_stats().indexed_nodes() < 32);
    assert_eq!(frame.cache.orders[&(tree.id(), root)].nodes[11].id, owner);
    rows.reverse();
    tree.reorder_children(owner, &rows).unwrap();
    layout(&mut tree);
    assert!(draw(&mut frame, &tree) < 10);
    let order = &frame.cache.orders[&(tree.id(), root)];
    assert_eq!(order.nodes[12].id, rows[0]);
    assert!(
        order.eligibility_checks < 32,
        "{} eligibility checks",
        order.eligibility_checks
    );
    assert!(tree.remove_subtree(extra));
    layout(&mut tree);
    assert!(draw(&mut frame, &tree) < 10);
    assert!(frame.cache.last_stats().indexed_nodes() < 32);
    assert_eq!(frame.cache.orders[&(tree.id(), root)].nodes[11].id, rows[0]);
    tree.layout(LayoutPass::new(ViewportMetrics::new([198., 128.])));
    draw(&mut frame, &tree);
    tree.node_mut(chart)
        .unwrap()
        .edit_style(|s| s.background = Color::BLACK)
        .unwrap();
    draw(&mut frame, &tree);
}

#[test]
fn large_surface_lazy_subtree_cache_invalidates_inherited_text_decoration_on_lexical_parent_change()
{
    use crate::text::{TextDecorationLine, TextDecorationOverride};
    let box_style = |w, h| {
        NodeStyle::default().with(|s| {
            s.width = Length::Px(w);
            s.height = Length::Px(h);
            s.flex_shrink = 0.;
        })
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, box_style(200., 128.));
    let decorated_host = tree
        .spawn_child(root, NodeKind::Box, box_style(1., 1.))
        .unwrap();
    tree.set_node_text_decoration(
        decorated_host,
        Some(TextDecorationOverride {
            line: Some(TextDecorationLine::UNDERLINE),
            ..Default::default()
        }),
    );
    let owner = tree
        .spawn_child(
            root,
            NodeKind::Box,
            box_style(200., 120.).with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.clip_children = true;
            }),
        )
        .unwrap();
    let mut first_row = None;
    for row_idx in 0..2_100 {
        let row = tree
            .spawn_child(owner, NodeKind::Box, box_style(200., 20.))
            .unwrap();
        if row_idx == 0 {
            first_row = Some(row);
        }
        let mut cursor = row;
        for _ in 0..6 {
            cursor = tree
                .spawn_child(cursor, NodeKind::Box, box_style(180., 16.))
                .unwrap();
        }
        let _ = tree
            .spawn_child(
                cursor,
                NodeKind::Text("hello".into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(100.);
                    s.height = Length::Px(16.);
                    s.text_color = Color::BLACK;
                }),
            )
            .unwrap();
    }
    let first_row = first_row.unwrap();
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(font_test_data::AHEM);
    frame.cache.enable_damage_tracking();
    frame.cache.set_verify_cache(true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200., 128.])).with_text(&mut frame.text, 1.));

    let extract_internal = |frame: &mut CheckedFrame, tree: &UiTree| {
        paint::extract_draw_list_unobserved(
            tree,
            root,
            &mut frame.text,
            &mut frame.cache,
            1.,
            &mut frame.out,
        );
    };
    extract_internal(&mut frame, &tree);
    assert!(frame.cache.orders[&(tree.id(), root)].nodes.len() > 16_384);
    // Attach lexical parent carrying TextDecorationOverride and verify cache matches uncached draw list.
    assert!(tree.set_node_theme_parent(first_row, Some(decorated_host)));
    extract_internal(&mut frame, &tree);
    // Detach lexical parent and verify reverse transition also invalidates cached subtree.
    assert!(tree.set_node_theme_parent(first_row, None));
    extract_internal(&mut frame, &tree);
}

fn outer_shadow(y: f32, blur: f32, spread: f32) -> QuadDecoration {
    QuadDecoration::default().with(|d| {
        d.shadows.push(fret_render::BoxShadow::new(
            [0., y],
            blur,
            spread,
            Color::BLACK,
            false,
        ))
    })
}

fn card(s: &mut NodeStyle) {
    s.corners = fret_render::Corners::all(12.);
    s.background = Color::WHITE;
    s.decoration = Some(outer_shadow(4., 12., 0.));
}

#[test]
fn message_dashboard_resize_reuses_ink() {
    let (mut tree, root, cards) = UiTree::message_dashboard(3000);
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut prev = vec![0.; cards.len()];
    let mut resize = |w: f32, verify: bool| {
        let mut changed = 0;
        let shapes = frame.text.shape_count();
        frame.cache.set_verify_cache(verify);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([
                w,
                if w == 1280. { 800. } else { 720. },
            ]))
            .with_text(&mut frame.text, 1.),
        );
        paint::extract_draw_list(
            &tree,
            root,
            &mut frame.text,
            &mut frame.cache,
            1.,
            &mut frame.out,
        );

        for (card, last) in cards.iter().zip(&mut prev) {
            let h = tree.local_bounds(card[7]).unwrap().height;
            changed += usize::from(h != *last);
            *last = h;
        }
        let indexed = frame.cache.last_stats().indexed_nodes();
        if shapes == 0 {
            assert_eq!(indexed, tree.len());
        } else {
            assert_eq!(tree.take_resized_rows(), cards.len());
            assert_eq!(frame.text.shape_count(), shapes, "{w}");
            // Only the changed rows need the avatar, column, header and body.
            assert_eq!(indexed, 2 + cards.len() + 4 * changed, "{w} {changed}");
        }
        if verify {
            let points = [[53., 50.], [100., 72.], [w - 48., 150.]];
            let hits = points.map(|point| tree.hit_test(root, point));
            tree.dirty_hit_bands();
            assert_eq!(hits, points.map(|point| tree.hit_test(root, point)));
            tree.refresh_hit_bands();
        }
        changed
    };
    resize(1280., true);
    assert_eq!(resize(1200., true), 0);
    resize(900., true);
    resize(1280., true);
    let partial = resize(720., true);
    assert!((1..cards.len()).contains(&partial));
    resize(640., true);
    let mut cycle = || {
        for w in [1280., 1200., 900., 720.] {
            resize(w, false);
        }
    };
    cycle();
    cycle();
    let allocations = allocation_counter::measure(cycle);
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));

    // Each change must invalidate the edited card even at a previously
    // measured width, while its siblings retain their independent proofs.
    let row = cards[0][0];
    for (step, width) in [721., 720., 721., 720.].into_iter().enumerate() {
        match step {
            0 => tree
                .node_mut(row)
                .unwrap()
                .edit_style(|s| s.decoration = Some(outer_shadow(-80., 12., 0.)))
                .unwrap(),
            1 => tree
                .node_mut(row)
                .unwrap()
                .edit_style(|s| s.clip_children = true)
                .unwrap(),
            2 => tree
                .node_mut(row)
                .unwrap()
                .edit_style(|s| s.clip_children = false)
                .unwrap(),
            _ => {
                tree.set_paint_transform(row, Some(Affine2d::translation([0., -30.])));
            }
        }
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 720.])).with_text(&mut frame.text, 1.),
        );
        frame.draw(&tree, root);
        let order = &frame.cache.orders[&(tree.id(), root)];
        let list = tree.children(root)[0];
        let mut cold = ClipChildBands::default();
        cold.refresh(&tree, root, &order.nodes, 1., frame.text.font_scope());
        assert_eq!(
            order.bands.groups[&list].intervals,
            cold.groups[&list].intervals
        );
        let hits = [[50., 40.], [120., 65.]].map(|p| tree.hit_test(root, p));
        tree.dirty_hit_bands();
        assert_eq!(
            hits,
            [[50., 40.], [120., 65.]].map(|p| tree.hit_test(root, p))
        );
        tree.refresh_hit_bands();
    }
}

#[test]
fn dashboard_sibling_edits_and_sort_reuse_order_bands() {
    let mut tree = UiTree::new();
    let column = |height| {
        NodeStyle::default().with(|s| {
            s.width = Length::Percent(100.);
            s.height = Length::Px(height);
            s.flex_direction = FlexDirection::Column;
            s.flex_shrink = 0.;
        })
    };
    let root = tree.spawn(NodeKind::Box, column(120.));
    let top = tree.spawn_child(root, NodeKind::Box, column(20.)).unwrap();
    let scroll = tree
        .spawn_child(
            root,
            NodeKind::Box,
            column(100.).with(|s| s.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let content = tree
        .spawn_child(scroll, NodeKind::Box, column(156_252.))
        .unwrap();
    let chart = tree
        .spawn_child(content, NodeKind::Box, column(200.))
        .unwrap();
    let orders = tree
        .spawn_child(
            content,
            NodeKind::Box,
            column(156_052.).with(|s| {
                card(s);
                s.overflow_x = Overflow::Clip;
                s.overflow_y = Overflow::Clip;
            }),
        )
        .unwrap();
    for i in 0..=3000 {
        let row = tree
            .spawn_child(
                orders,
                NodeKind::Box,
                column(52.).with(|s| {
                    s.flex_direction = FlexDirection::Row;
                    s.background = if i % 2 == 0 {
                        Color::WHITE
                    } else {
                        Color::BLACK
                    };
                }),
            )
            .unwrap();
        for cell in 0..12 {
            tree.spawn_child(
                row,
                if cell == 0 {
                    NodeKind::Text("A".into())
                } else {
                    NodeKind::Box
                },
                NodeStyle::default().with(|s| s.width = Length::Px(8.)),
            )
            .unwrap();
        }
    }
    let layout = |tree: &mut UiTree, frame: &mut CheckedFrame| {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([160., 120.])).with_text(&mut frame.text, 1.),
        );
    };
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    layout(&mut tree, &mut frame);
    assert!(tree.set_scroll_offset(scroll, [0., 78_200.]));
    frame.draw(&tree, root);
    let key = (tree.id(), root);
    let original = frame.cache.orders[&key].bands.groups[&orders].key.unwrap();
    let check = |tree: &mut UiTree, frame: &mut CheckedFrame| {
        layout(tree, frame);
        frame.draw(tree, root);
        let stats = frame.cache.last_stats();
        let bands = &frame.cache.orders[&key].bands;
        assert!(
            stats.indexed_nodes() < 128 && bands.evaluations < 64,
            "{stats:?} evaluations {}",
            bands.evaluations
        );
        assert_eq!(bands.groups[&orders].key, Some(original));
        assert!(stats.culled_subtrees() >= 2990);
    };
    for (parent, count) in [(top, 1), (chart, 12)] {
        for _ in 0..count {
            tree.spawn_child(
                parent,
                NodeKind::Text("Live".into()),
                column(4.).with(|s| s.text_color = Color::WHITE),
            )
            .unwrap();
        }
        check(&mut tree, &mut frame);
        for child in tree.children(parent).to_vec() {
            assert!(tree.remove_subtree(child));
        }
        check(&mut tree, &mut frame);
    }
    let mut rows = tree.children(orders).to_vec();
    rows[1..].reverse();
    tree.reorder_children(orders, &rows).unwrap();
    layout(&mut tree, &mut frame);
    frame.draw(&tree, root);
    let order = &frame.cache.orders[&key];
    assert_eq!(order.bands.evaluations, 0);
    assert_eq!(frame.cache.last_stats().indexed_nodes(), 6 + rows.len());
    assert!(order.eligibility_checks < 128);
}

#[test]
fn scrolled_shadow_cards_cull_only_outside_the_ink_interval() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 3000);
    for row in tree.children(owner).to_vec() {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| {
                card(s);
                s.height = Length::Px(72.);
            })
            .unwrap();
        for _ in 0..7 {
            tree.spawn_child(row, NodeKind::Box, NodeStyle::default())
                .unwrap();
        }
    }
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    for y in [7200., 108035.] {
        assert!(tree.set_scroll_offset(owner, [0., y]));
        frame.draw(&tree, root);
        let stats = frame.cache.last_stats();
        assert!(
            stats.culled_subtrees() >= 2990 && stats.visited_nodes() < 256,
            "{stats:?}"
        );
    }
}

#[test]
fn distant_shadows_cross_both_scroll_edges_with_negative_spread() {
    let (mut tree, root, owner) = clipped_rows();
    assert!(tree.set_scroll_offset(owner, [0., 400.]));
    let mut frame = CheckedFrame::default();
    let base = frame.draw(&tree, root);
    for (i, y) in [(0, 378.), (42, -378.)] {
        let row = tree.children(owner)[i];
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| s.decoration = Some(outer_shadow(y, 6., -2.)))
            .unwrap();
        assert_eq!(frame.draw(&tree, root), base + 1);
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| s.decoration = None)
            .unwrap();
        assert_eq!(frame.draw(&tree, root), base);
    }
}

#[test]
fn transitioning_shadow_enters_and_leaves_the_scroll_clip() {
    use crate::behaviors::MotionProperty;
    let (mut tree, root, owner) = clipped_rows();
    let row = tree.children(owner)[12];
    tree.node_mut(row)
        .unwrap()
        .edit_style(|s| s.decoration = Some(outer_shadow(0., 1., -2.)))
        .unwrap();
    tree.set_transitions(
        row,
        &[
            (MotionProperty::ShadowOffsetY, LINEAR),
            (MotionProperty::ShadowBlur, LINEAR),
            (MotionProperty::ShadowSpread, LINEAR),
        ],
    );
    let mut frame = CheckedFrame::default();
    let base = frame.draw(&tree, root);
    for (target, visible) in [
        (outer_shadow(-200., 12., 8.), [false, false, true, true]),
        (outer_shadow(0., 1., -2.), [true, false, false, false]),
    ] {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| s.decoration = Some(target))
            .unwrap();
        for expected in visible {
            assert!(tree.tick_animations(0.25));
            assert_eq!(frame.draw(&tree, root), base + usize::from(expected));
        }
    }
}

#[test]
fn swapping_equal_length_viewports_keeps_both_indices() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let first = port(&mut tree, root, 100);
    let second = port(&mut tree, root, 100);
    // Give the two viewports distinct row heights and shadows so swapping
    // their ClipGroups would immediately fail CheckedFrame verification.
    for row in tree.children(second).to_vec() {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|s| {
                s.height = Length::Px(36.);
                s.decoration = Some(outer_shadow(8., 4., 0.));
            })
            .unwrap();
    }
    let mut frame = CheckedFrame::default();
    layout(&mut tree);
    assert!(tree.set_scroll_offset(first, [0., 125.]));
    assert!(tree.set_scroll_offset(second, [0., 210.]));
    frame.draw(&tree, root);
    tree.reorder_children(root, &[second, first]).unwrap();
    layout(&mut tree);
    frame.draw(&tree, root);
    assert_eq!(frame.cache.last_stats().indexed_nodes(), 3);
}

#[test]
fn typography_reset_invalidates_lexically_projected_text_underline_envelope() {
    use crate::text::{TextDecorationLine, TextDecorationOverride};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let decorated_host = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_node_text_decoration(
        decorated_host,
        Some(TextDecorationOverride {
            line: Some(TextDecorationLine::UNDERLINE),
            offset: Some(100.0),
            ..Default::default()
        }),
    );
    let reset_anchor = tree
        .spawn_child(decorated_host, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert!(tree.set_node_typography_reset(reset_anchor, true));
    let owner = port(&mut tree, root, 40);
    let projected = tree.children(owner)[0];
    let text = tree
        .spawn_child(
            projected,
            NodeKind::Text("Projected".into()),
            NodeStyle::default(),
        )
        .unwrap();
    assert!(tree.set_node_theme_parent(text, Some(reset_anchor)));
    layout(&mut tree);
    assert!(tree.set_scroll_offset(owner, [0., 100.]));
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);
    assert!(tree.set_node_typography_reset(reset_anchor, false));
    frame.draw(&tree, root);
    assert!(tree.set_node_typography_reset(reset_anchor, true));
    frame.draw(&tree, root);
}

#[test]
fn text_render_mode_leaf_precedence_reparent_invalidation_and_portal_reset() {
    use crate::text::TextStyle;
    use fret_render::TextRenderMode;

    let crisp = TextRenderMode::PixelCrisp {
        base_ppem: 0,
        world_aa: false,
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let crisp_box = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let sdf_box = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_node_text_render_mode(crisp_box, Some(crisp));
    tree.set_node_text_render_mode(sdf_box, Some(TextRenderMode::Sdf));

    // Direct non-Auto TextStyle::render_mode on a leaf overrides ancestor render_modes,
    // while the leaf's own set_node_text_render_mode overrides TextStyle::render_mode.
    let direct_leaf = tree
        .spawn_child(
            crisp_box,
            NodeKind::Text("Direct".into()),
            NodeStyle::default(),
        )
        .unwrap();
    tree.set_text_style(
        direct_leaf,
        Some(TextStyle::default().with(|s| s.render_mode = TextRenderMode::Mtsdf)),
    )
    .unwrap();
    assert_eq!(
        tree.resolve_node_text_render_mode(direct_leaf),
        TextRenderMode::Mtsdf
    );
    tree.set_node_text_render_mode(direct_leaf, Some(TextRenderMode::Coverage));
    assert_eq!(
        tree.resolve_node_text_render_mode(direct_leaf),
        TextRenderMode::Coverage
    );
    tree.set_node_text_render_mode(direct_leaf, None);
    assert_eq!(
        tree.resolve_node_text_render_mode(direct_leaf),
        TextRenderMode::Mtsdf
    );

    // Reparenting a text leaf between two containers that only set text_render_mode
    // must invalidate retained paint and switch its resolved mode cleanly.
    let moving = tree
        .spawn_child(
            crisp_box,
            NodeKind::Text("Moving".into()),
            NodeStyle::default(),
        )
        .unwrap();
    assert_eq!(tree.resolve_node_text_render_mode(moving), crisp);
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);

    tree.append_child(sdf_box, moving).unwrap();
    assert_eq!(
        tree.resolve_node_text_render_mode(moving),
        TextRenderMode::Sdf
    );
    layout(&mut tree);
    frame.draw(&tree, root);

    // Portal boundary stops rendered-host text_render_mode inheritance.
    let portal_host = tree
        .spawn_child(crisp_box, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let portal_text = tree
        .spawn_child(
            portal_host,
            NodeKind::Text("Portal".into()),
            NodeStyle::default(),
        )
        .unwrap();
    assert_eq!(tree.resolve_node_text_render_mode(portal_text), crisp);
    tree.set_theme_portal_root(portal_host, true);
    assert_eq!(
        tree.resolve_node_text_render_mode(portal_text),
        TextRenderMode::Auto
    );
}

#[test]
fn horizontal_clip_branch_with_shadow_preserves_command_stream_parity() {
    let (mut tree, root, owner) = clipped_rows();
    let offscreen = tree.children(owner)[40];
    tree.node_mut(offscreen)
        .unwrap()
        .edit_style(|s| {
            s.overflow_x = Overflow::Clip;
            s.overflow_y = Overflow::Visible;
            s.decoration = Some(outer_shadow(2., 4., 0.));
        })
        .unwrap();
    tree.spawn_child(
        offscreen,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(20.);
            s.height = Length::Px(10.);
            s.background = Color::WHITE;
        }),
    )
    .unwrap();
    layout(&mut tree);
    let mut frame = CheckedFrame::default();
    frame.draw(&tree, root);
}

#[test]
fn large_coordinate_cancellation_does_not_cull_visible_shadow() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = port(&mut tree, root, 36);
    let last = *tree.children(owner).last().unwrap();
    let child = tree
        .spawn_child(
            last,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.background = Color::WHITE;
                s.decoration = Some(outer_shadow(-4., 0., 0.));
            }),
        )
        .unwrap();
    layout(&mut tree);
    tree.set_bounds(root, Rect::new(0., 0., 200., 61.));
    tree.set_bounds(owner, Rect::new(0., 0., 200., 61.));
    let rows = tree.children(owner).to_vec();
    for (i, &row) in rows.iter().enumerate() {
        let y = if row == last {
            134_217_728.0
        } else {
            (i as f32) * 20.0
        };
        tree.set_bounds(row, Rect::new(0., y, 100., 20.));
    }
    tree.set_bounds(child, Rect::new(0., 64.0, 40., 20.));
    assert_eq!(tree.local_bounds(child).unwrap().y, -134_217_664.0);
    let mut frame = CheckedFrame::default();
    // Verify both cold index build and warm LocalBands cache hit on `last`,
    // and confirm the shadow actually enters the [0, 61] viewport.
    let with_shadow = frame.draw(&tree, root);
    tree.set_bounds(rows[0], Rect::new(0., 1., 100., 20.));
    assert_eq!(frame.draw(&tree, root), with_shadow);
    tree.node_mut(child)
        .unwrap()
        .edit_style(|s| s.decoration = None)
        .unwrap();
    assert!(frame.draw(&tree, root) < with_shadow);
}

fn dashboard() -> (UiTree, NodeId, NodeId) {
    use crate::layout::{AlignItems, AxisSizing};
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Column;
            s.width = Length::Percent(100.);
            s.height = Length::Percent(100.);
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let mut last = root;
    for _ in 0..3000 {
        let row = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = FlexDirection::Row;
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(52.);
                    s.align_items = AlignItems::CENTER;
                    s.padding.left = Some(Length::Px(24.));
                    s.padding.right = Some(Length::Px(24.));
                    s.border_width_overrides[3] = Some(1.);
                    s.flex_shrink = 0.;
                    s.background = Color::WHITE;
                }),
            )
            .unwrap();
        let mut cell = |parent, width, height, label: &str| {
            let kind = if label.is_empty() {
                NodeKind::Box
            } else {
                NodeKind::Text(label.into())
            };
            tree.spawn_child(
                parent,
                kind,
                NodeStyle::default().with(|s| {
                    s.w = Some(if width == 0. {
                        AxisSizing::Fr(1.)
                    } else {
                        AxisSizing::Length(Length::Px(width))
                    });
                    if let Some(height) = height {
                        s.height = Length::Px(height);
                    }
                    if width == 300. {
                        s.gap = Length::Px(12.);
                    }
                    s.flex_direction = FlexDirection::Row;
                    s.align_items = AlignItems::CENTER;
                }),
            )
            .unwrap()
        };
        cell(row, 116., None, "Order 42");
        let account = cell(row, 300., None, "");
        let avatar = cell(account, 28., Some(28.), "");
        cell(avatar, 28., None, "AB");
        cell(account, 200., None, "Account");
        let status = cell(row, 160., None, "");
        let pill = cell(status, 100., Some(24.), "");
        cell(pill, 90., None, "Pending");
        let progress = cell(row, 0., None, "");
        let bar = cell(progress, 120., Some(6.), "");
        cell(bar, 60., Some(6.), "");
        last = cell(row, 120., None, "$123.00");
    }
    assert_eq!(tree.len(), 39_001);
    (tree, root, last)
}

#[test]
fn dashboard_resize_matches_clean_rows_across_clamps_and_scrolling() {
    use crate::layout::Direction;
    let (mut tree, root, _) = dashboard();
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    frame.cache.set_verify_cache(true);
    for (direction, widths) in [
        (
            Direction::Ltr,
            &[1024., 1025., 1026., 1024., 696., 320., 1024.][..],
        ),
        (Direction::Rtl, &[1024., 1120., 1024., 320.][..]),
    ] {
        for &width in widths {
            let metrics = ViewportMetrics::new([width, 720.]);
            tree.layout(
                LayoutPass::new(metrics)
                    .with_direction(direction)
                    .with_text(&mut frame.text, 1.),
            );
            assert_eq!(tree.scroll_limit(root)[1], 3000. * 52. - 720.);
            let _ = tree.set_scroll_offset(root, [0., 78_000.]);
            let mut cold = TextLayoutCache::new();
            cold.register_font_bytes(ttf_noto_sans::REGULAR);
            for (id, expected) in tree.clean_layout_rects(Some(root), metrics, &mut cold, 1.) {
                let actual = tree.local_bounds(id).unwrap();
                assert_eq!(
                    [actual.x, actual.y, actual.width, actual.height].map(f32::to_bits),
                    [expected.x, expected.y, expected.width, expected.height].map(f32::to_bits),
                    "{direction:?} {width} {id:?}"
                );
            }
            paint::extract_draw_list(
                &tree,
                root,
                &mut frame.text,
                &mut frame.cache,
                1.,
                &mut frame.out,
            );
            let points = [[60., 26.], [width - 60., 26.], [width / 2., 78.]];
            let indexed = points.map(|point| tree.hit_test(root, point));
            tree.dirty_hit_bands();
            assert_eq!(indexed, points.map(|point| tree.hit_test(root, point)));
            tree.refresh_hit_bands();
        }
    }
}

#[test]
fn dashboard_resize_reuses_vertical_bands_without_allocating() {
    let (mut tree, root, last) = dashboard();
    let mut frame = CheckedFrame::default();
    frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut resize = |width, verify, cold| {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 720.])).with_text(&mut frame.text, 1.),
        );
        frame.cache.set_verify_cache(verify);
        paint::extract_draw_list(
            &tree,
            root,
            &mut frame.text,
            &mut frame.cache,
            1.,
            &mut frame.out,
        );
        let stats = frame.cache.last_stats();
        assert_eq!(tree.local_bounds(last).unwrap().x, width - 24. - 120.);
        assert_eq!(tree.take_resized_rows(), if cold { 0 } else { 3000 });
        if cold {
            let mut fixed = Vec::new();
            for &row in tree.children(root) {
                for &i in &[0, 1, 2, 4] {
                    fixed.push(tree.children(row)[i]);
                }
            }
            while let Some(id) = fixed.pop() {
                tree.watch_layout_probes(id);
                fixed.extend_from_slice(tree.children(id));
            }
            assert_eq!(stats.indexed_nodes(), tree.len());
        } else {
            tree.assert_no_watched_probes();
            assert!(stats.indexed_nodes() <= 4000, "{stats:?}");
            assert!(
                tree.hit_band_evaluations() <= 4000,
                "{}",
                tree.hit_band_evaluations()
            );
        }
        assert!(stats.culled_subtrees() >= 2950);
        assert_eq!(
            tree.hit_test(root, [width - 60., 26.]),
            Some(tree.children(tree.children(root)[0])[4])
        );
    };
    resize(1280., true, true);
    resize(1200., true, false);
    resize(1240., true, false);
    let mut cycle = || {
        resize(1280., false, false);
        resize(1200., false, false);
    };
    cycle();
    let allocations = allocation_counter::measure(cycle);
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
}

#[test]
fn horizontal_resize_hazards_match_cold_ink_and_linear_hits() {
    use crate::{
        FlipMode,
        layout::Position,
        text::{TextBoxTrim, TextOverflow, TextStyle},
    };
    use fret_render::{Icon, IconPath, IconStyle};
    for case in [
        "wrap",
        "trim",
        "ellipsis",
        "font",
        "scale",
        "padding",
        "margin",
        "aspect",
        "icon",
        "stroke",
        "shadow",
        "ring",
        "backdrop",
        "filter",
        "transform",
        "sticky",
        "flip",
        "reveal",
        "clip",
        "group",
        "unknown ink",
        "animated shadow",
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Px(60.);
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
            }),
        );
        for _ in 0..BAND_THRESHOLD + 2 {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(20.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        }
        let row = tree.children(root)[5];
        let kind = match case {
            "wrap" | "trim" | "ellipsis" | "font" | "scale" | "unknown ink" => {
                NodeKind::Text("Ég Check delivery address".into())
            }
            "icon" | "stroke" => NodeKind::Icon(
                Icon::new([IconPath::new(
                    "M0 0H10V10Z",
                    IconStyle::Stroke {
                        width: if case == "stroke" { 4. } else { 0. },
                    },
                )])
                .with_view_box(Rect::new(0., 0., 10., 2.)),
            ),
            _ => NodeKind::Box,
        };
        let leaf = tree
            .spawn_child(
                row,
                kind,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(20.);
                    s.background = Color::WHITE;
                    match case {
                        "padding" => s.padding.top = Length::Percent(20.),
                        "margin" => s.margin.top = Length::Percent(20.),
                        "aspect" => {
                            s.height = Length::Auto;
                            s.aspect_ratio = Some(2.);
                        }
                        "shadow" | "animated shadow" => {
                            s.decoration = Some(outer_shadow(-25., 6., 2.))
                        }
                        "ring" => {
                            s.decoration = Some(QuadDecoration::default().with(|d| {
                                d.ring_width = 12.;
                                d.ring_color = Color::BLACK;
                            }))
                        }
                        "backdrop" => s.backdrop_blur = 6.,
                        "filter" => s.filter_blur = 6.,
                        "sticky" => {
                            s.position = Position::Sticky;
                            s.inset.top = Length::Px(0.);
                        }
                        "reveal" => s.reveal_height = Some(0.5),
                        "clip" => s.clip_children = true,
                        "group" => s.isolation = Isolation::Isolate,
                        _ => {}
                    }
                }),
            )
            .unwrap();
        if case == "clip" {
            for _ in 0..BAND_THRESHOLD {
                tree.spawn_child(leaf, NodeKind::Box, NodeStyle::default())
                    .unwrap();
            }
        }
        if tree.text_content(leaf).is_some() {
            tree.set_text_style(
                leaf,
                Some(TextStyle::default().with(|s| {
                    s.wrap = case != "ellipsis";
                    if case == "trim" {
                        s.text_box_trim = TextBoxTrim::CapAlphabetic;
                    }
                    if case == "ellipsis" {
                        s.text_overflow = TextOverflow::Ellipsis;
                    }
                })),
            )
            .unwrap();
        }
        if case == "transform" {
            tree.set_paint_transform(leaf, Some(Affine2d::translation([0., -45.])));
        }
        let mut frame = CheckedFrame::default();
        frame.text.register_font_bytes(ttf_noto_sans::REGULAR);
        frame.cache.set_verify_cache(true);
        for (pass, width) in [180., 48., 112., 180.].into_iter().enumerate() {
            if pass == 1 {
                match case {
                    "font" => {
                        frame.text.register_font_bytes(font_test_data::AHEM);
                    }
                    "flip" => {
                        tree.set_layout_transition_with_mode(leaf, Some(LINEAR), FlipMode::Redraw)
                    }
                    "animated shadow" => {
                        tree.set_transitions(
                            leaf,
                            &[(crate::behaviors::MotionProperty::ShadowOffsetY, LINEAR)],
                        );
                        assert!(
                            tree.node_mut(leaf)
                                .unwrap()
                                .apply_property("shadow-offset-y", &crate::UiValue::F64(-80.))
                        );
                    }
                    _ => {}
                }
            }
            let scale = if case == "scale" && pass == 1 { 2. } else { 1. };
            let layout = LayoutPass::new(ViewportMetrics::new([width, 60.])).for_surface(
                UiSurface::Offscreen {
                    width,
                    height: 60.,
                    scale_factor: scale,
                },
            );
            if case == "unknown ink" {
                tree.layout(layout);
            } else {
                tree.layout(layout.with_text(&mut frame.text, scale));
            }
            let _ = tree.tick_animations(0.2);
            for scroll in [30., 80., 122.] {
                assert!(tree.set_scroll_offset(root, [0., scroll]));
                tree.refresh_hit_bands();
                paint::extract_draw_list(
                    &tree,
                    root,
                    &mut frame.text,
                    &mut frame.cache,
                    scale,
                    &mut frame.out,
                );
                let order = &frame.cache.orders[&(tree.id(), root)];
                let mut cold = ClipChildBands::default();
                cold.refresh(&tree, root, &order.nodes, scale, frame.text.font_scope());
                assert_eq!(cold.groups.len(), order.bands.groups.len(), "{case}");
                for (id, group) in cold.groups {
                    assert_eq!(
                        group.intervals, order.bands.groups[&id].intervals,
                        "{case} {width}"
                    );
                }
                assert!(tree.hit_bands(root).is_some());
                let points = [
                    [1., 0.5],
                    [12., 19.5],
                    [width - 1., 20.5],
                    [4., 39.],
                    [40., 59.],
                    [width + 1., 25.],
                ];
                let indexed = points.map(|point| tree.hit_test(root, point));
                tree.dirty_hit_bands();
                assert_eq!(
                    indexed,
                    points.map(|point| tree.hit_test(root, point)),
                    "{case} {width} {scroll}"
                );
                tree.refresh_hit_bands();
            }
        }
    }
}
