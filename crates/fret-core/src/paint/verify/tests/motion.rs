use super::*;

#[test]
fn auto_isolation_opacity_transitions_verify_and_warm_without_allocating() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 200.0, 120.0));
    let group = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, group, Rect::new(8.0, 8.0, 120.0, 60.0));
    color(&mut tree, group, Color::WHITE);
    let mut leaves = Vec::new();
    for index in 0..8 {
        let leaf = tree
            .spawn_child(group, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(
            &mut tree,
            leaf,
            Rect::new(12.0 + 4.0 * index as f32, 12.0, 20.0, 20.0),
        );
        color(&mut tree, leaf, Color::BLACK);
        leaves.push(leaf);
    }
    let fader = leaves[0];

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);

    // Group-level Isolation::Auto with overlapping children switches PushLayer on/off across opacity.
    for (opacity, expect_layer) in [
        (0.0, false),
        (0.25, true),
        (0.25, true),
        (1.0, false),
        (1.0, false),
        (0.5, true),
        (0.0, false),
    ] {
        tree.node_mut(group)
            .unwrap()
            .edit_style(|style| style.opacity = opacity)
            .unwrap();
        tree.clear_dirty();
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        assert_eq!(
            list.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::PushLayer { .. })),
            expect_layer,
            "group opacity {opacity}"
        );
    }
    tree.node_mut(group)
        .unwrap()
        .edit_style(|style| style.opacity = 1.0)
        .unwrap();

    // Leaf fading from 0.0 -> 0.25 (warmup) -> 1.0 must warm the RichCache entry upfront
    // and allocate nothing when reaching full opacity.
    cache.set_verify_cache(false);
    tree.node_mut(fader)
        .unwrap()
        .edit_style(|style| style.opacity = 0.0)
        .unwrap();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    tree.node_mut(fader)
        .unwrap()
        .edit_style(|style| style.opacity = 0.25)
        .unwrap();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    tree.clear_dirty();

    let allocations = measure(|| {
        for step in 1..=16 {
            let opacity = step as f32 / 16.0;
            tree.node_mut(fader)
                .unwrap()
                .edit_style(|style| style.opacity = opacity)
                .unwrap();
            extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
            tree.clear_dirty();
        }
    });
    assert_eq!(
        (allocations.count_total, allocations.bytes_total),
        (0, 0),
        "{allocations:?}"
    );
}

#[test]
fn active_translation_transition_keeps_static_sibling_cached_and_verifies() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 300.0, 160.0));
    let spawn_branch = |tree: &mut UiTree, x: f32| {
        let branch = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(tree, branch, Rect::new(x, 10.0, 100.0, 100.0));
        color(tree, branch, Color::WHITE);
        for index in 0..8 {
            let leaf = tree
                .spawn_child(branch, NodeKind::Box, NodeStyle::default())
                .unwrap();
            place(
                tree,
                leaf,
                Rect::new(x + 4.0 * index as f32, 16.0, 8.0, 8.0),
            );
            color(tree, leaf, Color::BLACK);
        }
        branch
    };
    let animated = spawn_branch(&mut tree, 10.0);
    let _static_sibling = spawn_branch(&mut tree, 140.0);
    for _ in 0..257 {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    let spec = TransitionSpec {
        duration: 0.5,
        curve: Curve::Linear,
    };
    tree.set_transitions(animated, &[(MotionProperty::TranslateX, spec)]);
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);

    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(
        tree.node_mut(animated)
            .unwrap()
            .apply_property("translate-x", &UiValue::F64(24.0))
    );
    assert!(tree.tick_animations(0.15));
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::UnsupportedFeature),
        1
    );

    // On subsequent mid-transition frames, the static sibling stays cached in RichCache
    // while the actively gliding sibling stays bypassed cleanly.
    assert!(tree.tick_animations(0.15));
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 1);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::UnsupportedFeature),
        1
    );

    let _ = tree.tick_animations(0.30);
    assert!(!tree.has_active_animations());
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 2);
}

#[test]
fn retargeting_translation_before_first_tick_invalidates_rich_cache_on_pixel_grid() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 200.0, 120.0));
    let group = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, group, Rect::new(8.0, 8.0, 120.0, 60.0));
    color(&mut tree, group, Color::WHITE);
    let mut leaves = Vec::new();
    for index in 0..8 {
        let leaf = tree
            .spawn_child(group, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(
            &mut tree,
            leaf,
            Rect::new(12.0 + 4.0 * index as f32, 12.0, 16.0, 16.0),
        );
        color(&mut tree, leaf, Color::BLACK);
        leaves.push(leaf);
    }
    let mover = leaves[0];
    assert!(
        tree.node_mut(mover)
            .unwrap()
            .apply_property("translate-x", &UiValue::F64(0.25))
    );
    let spec = TransitionSpec {
        duration: 0.5,
        curve: Curve::Linear,
    };
    tree.set_transitions(mover, &[(MotionProperty::TranslateX, spec)]);

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 1);

    // Start an implicit translation transition and extract immediately BEFORE the first tick.
    assert!(
        tree.node_mut(mover)
            .unwrap()
            .apply_property("translate-x", &UiValue::F64(24.25))
    );
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 0);
}

#[test]
fn deep_chain_batch_paint_mutations_coalesce_within_one_epoch() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 100.0, 100.0));
    let mut chain = Vec::with_capacity(2_000);
    let mut parent = root;
    for _ in 0..2_000 {
        let child = tree
            .spawn_child(parent, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(&mut tree, child, Rect::new(0.0, 0.0, 10.0, 10.0));
        color(&mut tree, child, Color::WHITE);
        chain.push(child);
        parent = child;
    }

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    tree.clear_dirty();

    // Mutating every node in a depth-2,000 chain in one batch coalesces ancestor stamps.
    for &node in &chain {
        color(&mut tree, node, Color::BLACK);
    }
    tree.clear_dirty();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.commands().iter().any(|cmd| matches!(
        cmd,
        DrawCmd::SdfQuad { fill, .. } if *fill == Color::BLACK
    )));
}
