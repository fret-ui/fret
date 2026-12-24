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

#[path = "../../../src/paint/verify/tests/fixtures.rs"]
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
