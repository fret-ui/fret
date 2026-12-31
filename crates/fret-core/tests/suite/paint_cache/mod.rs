use allocation_counter::measure;
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, SubtreeMissReason, extract_draw_list_unobserved},
    text::TextLayoutCache,
};
use fret_render::{
    Color, DrawCmd, DrawList, Icon, IconPath, IconStyle, Isolation, MaterialId, Rect,
};

#[path = "../../../src/paint/verify/unit/fixtures.rs"]
mod fixtures;
mod scroll_ranges;
use fixtures::*;

#[test]
fn warmed_grid_reuses_paint_and_damage_storage_without_allocating() {
    let (mut tree, root, last) = grid();
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    for tracking in [false, true] {
        if tracking {
            cache.enable_damage_tracking();
        }
        for _ in 0..3 {
            extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        }
        let allocation = measure(|| {
            for frame in 0..16 {
                color(
                    &mut tree,
                    last,
                    if frame % 2 == 0 {
                        Color::BLACK
                    } else {
                        Color::WHITE
                    },
                );
                extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
                assert_eq!(cache.last_stats().subtree_hits, 98);
                assert_eq!(list.commands().len(), 9_900);
                tree.clear_dirty();
            }
        });
        assert_eq!(
            (allocation.count_total, allocation.bytes_total),
            (0, 0),
            "{tracking}: {allocation:?}"
        );
    }
}

#[test]
fn alternating_z_order_reuses_warmed_rich_entries_without_allocations() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 100.0, 100.0));
    let first = Icon::new([IconPath::new("M0 0H24V24Z", IconStyle::Fill)]);
    let second = Icon::new([IconPath::new("M0 0H12V12Z", IconStyle::Fill)]);
    let (branch, _) = icon_branch(&mut tree, root, first.clone());
    icon_branch(&mut tree, root, second.clone());
    for _ in 0..257 {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.enable_damage_tracking();
    let mut extract = |frame: usize| {
        let z = if frame.is_multiple_of(2) { 1 } else { -1 };
        tree.node_mut(branch)
            .unwrap()
            .edit_style(|style| style.z_index = z)
            .unwrap();
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        assert_eq!(list.icons().len(), 2);
        assert_eq!(&list.icons()[0], if z < 0 { &first } else { &second });
        if frame > 0 {
            assert_eq!(
                cache
                    .last_stats()
                    .subtree_misses(SubtreeMissReason::DirtyOrder),
                2
            );
        }
        tree.clear_dirty();
    };
    for frame in 0..8 {
        extract(frame);
    }
    let allocations = measure(|| {
        for frame in 8..32 {
            extract(frame);
        }
    });
    assert_eq!(
        (allocations.count_total, allocations.bytes_total),
        (0, 0),
        "{allocations:?}"
    );
}

#[test]
fn coarse_capture_reuses_storage_and_preserves_every_command() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0., 0., 300., 200.));
    color(&mut tree, root, Color::WHITE);
    for (i, kind) in [
        NodeKind::Box,
        NodeKind::Box,
        NodeKind::custom(MaterialId(12)),
        NodeKind::RenderSlot { id: 7 },
    ]
    .into_iter()
    .enumerate()
    {
        let node = tree
            .spawn_child(
                root,
                kind,
                NodeStyle::default().with(|style| match i {
                    0 => style.isolation = Isolation::Isolate,
                    1 => style.backdrop_blur = 3.,
                    _ => (),
                }),
            )
            .unwrap();
        place(&mut tree, node, Rect::new(40. * i as f32, 0., 32., 32.));
        color(&mut tree, node, Color::BLACK);
        tree.node_mut(node)
            .unwrap()
            .set_key(format!("capture-boundary-with-a-long-label-{i}"))
            .unwrap();
    }
    let (mut cache, mut text, mut out) =
        (PaintCache::new(), TextLayoutCache::new(), DrawList::new());
    let mut frame = |out: &mut DrawList| {
        fret_core::paint::extract_draw_list(&tree, root, &mut text, &mut cache, 1., out)
    };
    frame(&mut out);
    let expected = out.commands().to_vec();
    for enabled in [false, true, false] {
        out.set_debug_labels_enabled(enabled);
        for _ in 0..4 {
            frame(&mut out);
        }
        let allocations = measure(|| {
            for _ in 0..16 {
                frame(&mut out);
                assert_eq!(out.commands(), expected);
            }
        });
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
        let mut seen = [false; 4];
        for (index, cmd) in out.commands().iter().enumerate() {
            let label = out.debug_label(index as u32);
            let slot = match cmd {
                DrawCmd::PushLayer { .. } => 0,
                DrawCmd::BackdropBlur { .. } => 1,
                DrawCmd::CustomMaterial { .. } => 2,
                DrawCmd::RenderSlot { .. } => 3,
                _ => {
                    assert!(label.is_none());
                    continue;
                }
            };
            seen[slot] = true;
            assert_eq!(label.is_some(), enabled);
            if let Some(label) = label {
                assert!(label.ends_with(&format!("#capture-boundary-with-a-long-label-{slot}")));
            }
        }
        assert_eq!(seen, [true; 4]);
    }
}

#[test]
fn local_geometry_and_open_popover_preserve_other_rows() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};
    let (mut tree, root, last) = grid();
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    paint.enable_damage_tracking();
    let mut draw = |tree: &UiTree| {
        extract_draw_list_unobserved(tree, root, &mut text, &mut paint, 1., &mut list);
        let mut fresh = DrawList::new();
        extract_draw_list_unobserved(
            tree,
            root,
            &mut text,
            &mut PaintCache::new(),
            1.,
            &mut fresh,
        );
        assert_eq!(list.fingerprint(), fresh.fingerprint());
        paint.last_stats().subtree_hits
    };
    draw(&tree);
    tree.node_mut(last)
        .unwrap()
        .edit_style(|s| s.width = Length::Px(5.))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([960., 768.])));
    assert_eq!(draw(&tree), 98);
    let popover = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(popover, LayerKind::Popover),
    ))
    .unwrap();
    place(&mut tree, popover, Rect::new(20., 20., 60., 80.));
    color(&mut tree, popover, Color::BLACK);
    assert_eq!(draw(&tree), 99);
    place(&mut tree, popover, Rect::new(25., 21., 60., 80.));
    assert_eq!(draw(&tree), 99);
}

#[test]
fn clean_extraction_preserves_only_the_matching_list() {
    use fret_core::paint::extract_draw_list;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0., 0., 100., 100.));
    color(&mut tree, root, Color::WHITE);
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let mut draw = |tree: &UiTree, text: &mut TextLayoutCache, list: &mut DrawList, scale| {
        extract_draw_list(tree, root, text, &mut paint, scale, list);
        assert_eq!(list.commands().len(), 1);
        list.cache_key()
    };
    let first = draw(&tree, &mut text, &mut list, 1.);
    assert_eq!(draw(&tree, &mut text, &mut list, 1.), first);
    color(&mut tree, root, Color::BLACK);
    tree.clear_dirty();
    let second = draw(&tree, &mut text, &mut list, 1.);
    assert_ne!(first, second);
    list.clear();
    let third = draw(&tree, &mut text, &mut list, 1.);
    assert_ne!(second, third);
    let scaled = draw(&tree, &mut text, &mut list, 1.25);
    assert_ne!(third, scaled);
    text.register_font_bytes(font_test_data::AHEM);
    assert_ne!(scaled, draw(&tree, &mut text, &mut list, 1.25));
    assert_ne!(
        scaled.id(),
        draw(&tree, &mut text, &mut DrawList::new(), 1.25).id()
    );
}
