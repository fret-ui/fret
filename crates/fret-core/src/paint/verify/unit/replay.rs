use super::*;

#[test]
fn ten_thousand_nodes_reuse_clean_rows_and_rebuild_after_dirty_flags_are_cleared() {
    let (mut tree, root, last) = grid();
    assert_eq!(tree.len(), 10_000);
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    cache.set_verify_cache(true);

    for fill in [Color::WHITE, Color::BLACK, Color::TRANSPARENT, Color::WHITE] {
        color(&mut tree, last, fill);
        tree.clear_dirty();
        let damage =
            extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        let stats = cache.last_stats();
        if stats.subtree_misses(SubtreeMissReason::FirstExtraction) == 99 {
            assert_eq!(
                stats.damage,
                PaintDamagePath::Full(FullDamageReason::FirstFrame)
            );
        } else {
            assert_eq!(stats.subtree_hits, 98);
            assert_eq!(stats.subtree_misses(SubtreeMissReason::DirtyPaint), 1);
            assert_eq!(stats.subtree_probed_nodes(), 101);
            assert_eq!(damage, DamageRegion::from(tree.bounds(last).unwrap()));
        }
        assert_eq!(
            list.commands().len(),
            if fill == Color::TRANSPARENT {
                9_899
            } else {
                9_900
            }
        );
    }

    let parent = tree.parent(last).unwrap();
    place(&mut tree, parent, Rect::new(1.0, 1.0, 900.0, 7.0));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::DirtyLayout)
            > 0
    );

    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 2.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::ScaleOrSurfaceChanged),
        99
    );
    assert_eq!(
        cache.last_stats().damage,
        PaintDamagePath::Full(FullDamageReason::ScaleChanged)
    );

    assert!(text.register_font_bytes(font_test_data::AHEM) > 0);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 2.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::FontScopeChanged),
        99
    );

    assert!(tree.remove_subtree(last));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 2.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::DirtyOrder),
        99
    );
    let replacement = tree
        .spawn_child(parent, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, replacement, Color::BLACK);
    place(&mut tree, replacement, Rect::new(10.0, 10.0, 8.0, 7.0));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 2.0, &mut list);
    assert_eq!(list.commands().len(), 9_900);
}

#[test]
fn verifier_replays_sampling_border_colors_and_pixel_snap_after_dirty_flags_clear() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 80.0, 32.0));
    assert!(tree.set_screen_pixel_grid(root, 1.0, [0.0; 2]));
    let texture = TextureId(1);
    let sprite = tree
        .spawn_child(
            root,
            NodeKind::Sprite {
                texture,
                uv: UvRect::FULL,
                nine_slice: None,
            },
            NodeStyle::default(),
        )
        .unwrap();
    let viewport = tree
        .spawn_child(
            root,
            NodeKind::viewport(Some(texture), UvRect::FULL, false),
            NodeStyle::default(),
        )
        .unwrap();
    let border = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.paint_border = Some(BorderWidths::all(2.0));
            }),
        )
        .unwrap();
    let snap = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.background = Color::BLACK),
        )
        .unwrap();
    for (index, node) in [sprite, viewport, border, snap].into_iter().enumerate() {
        place(
            &mut tree,
            node,
            Rect::new(index as f32 * 16.0 + 0.25, 0.75, 12.25, 16.5),
        );
    }
    for _ in 0..3 {
        let leaf = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(&mut tree, leaf, Rect::default());
    }

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    let mut frame = |tree: &mut UiTree| {
        tree.clear_dirty();
        extract_draw_list_with_damage(tree, root, &mut text, &mut cache, 1.0, &mut list);
        let stats = cache.last_stats();
        (
            list.fingerprint(),
            stats.subtree_misses(SubtreeMissReason::DirtyPaint),
            stats.subtree_hits,
        )
    };
    let mut previous = frame(&mut tree).0;
    assert_eq!(frame(&mut tree), (previous, 0, 1));
    type StyleEdit = fn(&mut NodeStyle);
    let edits: [(NodeId, StyleEdit); 5] = [
        (sprite, |style| {
            style.texture_sampling = TextureSampling::Nearest
        }),
        (viewport, |style| {
            style.texture_sampling = TextureSampling::Nearest
        }),
        (border, |style| {
            style.border_color_overrides[2] = Some(Color::WHITE)
        }),
        (border, |style| {
            style.border_inline_colors[0] = Some(Color::BLACK)
        }),
        (snap, |style| style.pixel_snap = Some(false)),
    ];
    for (node, edit) in edits {
        tree.node_mut(node).unwrap().edit_style(edit).unwrap();
        let (fingerprint, misses, hits) = frame(&mut tree);
        assert_ne!(fingerprint, previous);
        assert_eq!((misses, hits), (1, 0));
        assert_eq!(frame(&mut tree), (fingerprint, 0, 1));
        previous = fingerprint;
    }
}

#[test]
fn verifier_rejects_plain_box_replay_when_pixel_snap_is_disabled() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 24.0, 24.0));
    let mut leaf = root;
    for i in 0..7 {
        leaf = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(
            &mut tree,
            leaf,
            Rect::new(2.0 * i as f32 + 0.25, 0.75, 1.5, 8.75),
        );
        color(&mut tree, leaf, Color::BLACK);
    }
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    for _ in 0..2 {
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    }
    assert_eq!(cache.last_stats().subtree_hits, 1);
    assert_eq!(list.commands().len(), 7);
    tree.node_mut(leaf)
        .unwrap()
        .edit_style(|style| style.pixel_snap = Some(false))
        .unwrap();
    tree.clear_dirty();
    for _ in 0..2 {
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        let DrawCmd::PushTransform(transform) = list.commands()[6] else {
            panic!("expected a preserve scope");
        };
        assert_eq!(list.transform_snap(transform), Some(SnapMode::Preserve));
    }
    assert_eq!(cache.last_stats().subtree_hits, 1);
}

#[test]
fn changing_an_unused_icon_stroke_cap_does_not_reuse_a_stale_icon_value() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 100.0, 100.0));
    let original = Icon::new([IconPath::new("M0 0H24V24Z", IconStyle::Fill)]);
    let (_, icon) = icon_branch(&mut tree, root, original.clone());
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    for _ in 0..2 {
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    }
    assert_eq!(cache.last_stats().subtree_hits, 1);
    assert_eq!(list.icons(), std::slice::from_ref(&original));

    let mut edited = original.clone();
    assert!(!edited.set_stroke_line_cap(StrokeLineCap::Square));
    assert_eq!(edited.id(), original.id());
    assert_ne!(edited, original);
    tree.node_mut(icon)
        .unwrap()
        .set_kind(NodeKind::Icon(edited.clone()))
        .unwrap();
    tree.clear_dirty();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::DirtyPaint),
        1
    );
    assert_eq!(list.icons(), std::slice::from_ref(&edited));
}

#[test]
fn manual_ancestor_bounds_invalidate_icon_content_with_a_rounded_anchor() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 100.0, 100.0));
    let parent = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let icon = Icon::new([IconPath::new("M0 0H24V24Z", IconStyle::Fill)]);
    let (branch, icon) = icon_branch(&mut tree, parent, icon);
    place(&mut tree, branch, Rect::new(1.0, 0.0, 32.0, 32.0));
    place(&mut tree, icon, Rect::new(2.0, 0.0, 24.0, 24.0));
    for _ in 0..257 {
        tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    place(
        &mut tree,
        parent,
        Rect::new(33_554_432.0, 0.0, 100.0, 100.0),
    );
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    for _ in 0..2 {
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    }
    assert_eq!(cache.last_stats().subtree_hits, 1);
    let anchor = tree.bounds(branch);
    let content = tree.content_bounds(icon);
    let before = list.fingerprint();

    // The branch's rounded anchor stays put, while the icon sums both ancestors.
    place(&mut tree, root, Rect::new(1.0, 0.0, 100.0, 100.0));
    assert_eq!(tree.bounds(branch), anchor);
    assert_ne!(tree.content_bounds(icon), content);
    tree.clear_dirty();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 0);
    assert_ne!(list.fingerprint(), before);
}
