use super::*;

struct RichGroup {
    branch: NodeId,
    tile: NodeId,
    icon: NodeId,
    text: NodeId,
}

const GROUP_NODES: u32 = 16;

fn rich_group(tree: &mut UiTree, root: NodeId, x: f32, y: f32) -> RichGroup {
    let sized = |width, height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(width);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
        })
    };
    let branch = tree
        .spawn_child(root, NodeKind::Box, sized(112.0, 80.0))
        .unwrap();
    place(tree, branch, Rect::new(x, y, 112.0, 80.0));

    let mut leaf = |kind, style, bounds: Rect| {
        let node = tree.spawn_child(branch, kind, style).unwrap();
        place(tree, node, bounds.translated([x, y]));
        node
    };
    let tile = leaf(
        NodeKind::Box,
        sized(24.0, 20.0).with(|style| {
            style.border_width = 1.0;
            style.border_color = Color::BLACK;
            style.background = Color::WHITE;
        }),
        Rect::new(2.0, 2.0, 24.0, 20.0),
    );
    let icon = leaf(
        NodeKind::Icon(Icon::new([IconPath::new("M0 0H24V24Z", IconStyle::Fill)])),
        sized(16.0, 16.0),
        Rect::new(28.0, 2.0, 16.0, 16.0),
    );
    let text = leaf(
        NodeKind::Text("label".into()),
        sized(100.0, 24.0).with(|style| style.focus_mode = FocusMode::All),
        Rect::new(2.0, 26.0, 100.0, 24.0),
    );
    leaf(
        NodeKind::Box,
        sized(16.0, 16.0).with(|style| {
            style.decoration = Some(
                QuadDecoration::default()
                    .with(|decoration| decoration.gradient = Some(linear_gradient(0.5))),
            );
        }),
        Rect::new(46.0, 2.0, 16.0, 16.0),
    );
    for i in 0..GROUP_NODES - 5 {
        leaf(
            NodeKind::Box,
            sized(4.0, 4.0),
            Rect::new(i as f32 * 6.0, 54.0, 4.0, 4.0),
        );
    }
    RichGroup {
        branch,
        tile,
        icon,
        text,
    }
}

#[test]
fn changing_one_rich_group_probes_only_its_sixteen_nodes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 1_200.0, 480.0));
    let groups: Vec<_> = (0..50)
        .map(|i| {
            rich_group(
                &mut tree,
                root,
                (i % 10) as f32 * 120.0,
                (i / 10) as f32 * 90.0,
            )
        })
        .collect();
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    text.register_font_bytes(font_test_data::AHEM);
    cache.set_verify_cache(true);
    let mut extract = |tree: &UiTree| {
        extract_draw_list_with_damage(tree, root, &mut text, &mut cache, 1.0, &mut list);
        cache.last_stats()
    };
    let first = extract(&tree);
    assert_eq!(first.subtree_misses(SubtreeMissReason::FirstExtraction), 50);
    assert_eq!(first.subtree_probed_nodes(), 50 * GROUP_NODES);
    let warm = extract(&tree);
    assert_eq!(warm.subtree_hits, 50);
    assert_eq!(warm.subtree_probed_nodes(), 0);

    color(&mut tree, groups[0].tile, Color::BLACK);
    tree.clear_dirty();
    let edited = extract(&tree);
    assert_eq!(edited.subtree_hits, 49);
    assert_eq!(edited.subtree_misses(SubtreeMissReason::DirtyPaint), 1);
    assert_eq!(edited.subtree_probed_nodes(), GROUP_NODES);

    assert!(tree.project_node_typography(
        root,
        TextMetrics::default(),
        LayoutNodeFlags::OVERRIDE_COLOR
    ));
    extract(&tree);
    assert_eq!(extract(&tree).subtree_hits, 50);
    tree.node_mut(root)
        .unwrap()
        .set_text_color(Color::WHITE)
        .unwrap();
    tree.clear_dirty();
    assert_eq!(
        extract(&tree).subtree_misses(SubtreeMissReason::DirtyPaint),
        50
    );
}

#[test]
fn rich_revision_rebuilds_after_visual_mutations_and_editor_transitions() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 240.0, 160.0));
    let RichGroup {
        branch,
        tile,
        icon,
        text: label,
    } = rich_group(&mut tree, root, 0.0, 0.0);
    for _ in 0..257 {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    text.register_font_bytes(font_test_data::AHEM);
    cache.set_verify_cache(true);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    let mut fingerprint = list.fingerprint();
    let mut check = |tree: &mut UiTree, name, changes_pixels, admits| {
        tree.clear_dirty();
        extract_draw_list_with_damage(tree, root, &mut text, &mut cache, 1.0, &mut list);
        assert_eq!(cache.last_stats().subtree_hits, 0, "{name}");
        if changes_pixels {
            assert_ne!(fingerprint, list.fingerprint(), "{name}");
        }
        fingerprint = list.fingerprint();
        extract_draw_list_with_damage(tree, root, &mut text, &mut cache, 1.0, &mut list);
        assert_eq!(cache.last_stats().subtree_hits, u32::from(admits), "{name}");
    };

    color(&mut tree, tile, Color::BLACK);
    check(&mut tree, "background", true, true);
    tree.node_mut(tile)
        .unwrap()
        .set_border(3.0, Color::WHITE)
        .unwrap();
    check(&mut tree, "border", true, true);
    tree.node_mut(tile)
        .unwrap()
        .set_corners(Corners::all(4.0))
        .unwrap();
    check(&mut tree, "radius", true, true);
    tree.node_mut(tile).unwrap().set_opacity(0.6).unwrap();
    check(&mut tree, "opacity", true, true);
    tree.node_mut(tile)
        .unwrap()
        .edit_style(|style| {
            style.decoration = Some(QuadDecoration::default().with(|decoration| {
                decoration.shadows = smallvec::smallvec![BoxShadow {
                    color: Color::BLACK,
                    blur: 4.0,
                    ..Default::default()
                }];
            }));
        })
        .unwrap();
    check(&mut tree, "shadow", true, true);
    tree.node_mut(tile)
        .unwrap()
        .edit_style(|style| {
            style
                .decoration
                .get_or_insert_with(QuadDecoration::default)
                .gradient = Some(linear_gradient(1.0));
        })
        .unwrap();
    check(&mut tree, "gradient", true, true);

    assert!(
        tree.node_mut(icon)
            .unwrap()
            .apply_property("stroke-width", &UiValue::F64(2.0))
    );
    check(&mut tree, "icon stroke", true, true);
    tree.node_mut(label).unwrap().set_text("edit").unwrap();
    check(&mut tree, "text", true, true);
    tree.node_mut(label)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|style| {
            style.font_size = Length::Px(14.0);
        })))
        .unwrap();
    check(&mut tree, "text style", true, true);
    tree.node_mut(label)
        .unwrap()
        .set_text_color(Color::WHITE)
        .unwrap();
    check(&mut tree, "text color", true, true);
    for (state, name) in [
        (PseudoState::HOVERED, "hover"),
        (PseudoState::ACTIVE, "active"),
    ] {
        tree.set_pseudo_state(tile, state, true);
        assert!(tree.pseudo_state(tile).contains(state));
        check(&mut tree, name, false, true);
    }

    tree.node_mut(tile)
        .unwrap()
        .edit_style(|style| {
            let ring = style.decoration.get_or_insert_with(QuadDecoration::default);
            ring.ring_width = 3.0;
            ring.ring_color = Color::WHITE;
        })
        .unwrap();
    check(&mut tree, "focus ring", true, true);
    tree.node_mut(branch)
        .unwrap()
        .set_transform(Transform2d {
            translate: [2.0, 1.0],
            ..Default::default()
        })
        .unwrap();
    check(&mut tree, "transform", true, true);
    tree.node_mut(branch)
        .unwrap()
        .edit_style(|style| {
            style.clip_path =
                ClipPath::parse("polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%)").unwrap();
        })
        .unwrap();
    check(&mut tree, "clip", true, true);

    tree.set_transitions(
        tile,
        &[(
            MotionProperty::Opacity,
            TransitionSpec {
                duration: 1.0,
                curve: Curve::Linear,
            },
        )],
    );
    tree.node_mut(tile).unwrap().set_opacity(1.0).unwrap();
    assert!(tree.tick_animations(0.25));
    check(&mut tree, "animation tick", true, true);

    let extra = tree
        .spawn_child(branch, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, extra, Rect::new(5.0, 12.0, 9.0, 9.0));
    color(&mut tree, extra, Color::WHITE);
    check(&mut tree, "child insertion", true, true);
    tree.node_mut(extra)
        .unwrap()
        .edit_style(|style| style.z_index = -1)
        .unwrap();
    check(&mut tree, "z-index", true, true);
    tree.append_child(root, extra).unwrap();
    check(&mut tree, "child reparent", true, true);
    assert!(tree.remove_subtree(extra));
    check(&mut tree, "child removal", true, true);

    assert!(tree.set_text_vertical_align(label, Some(TextVerticalAlign::Center)));
    check(&mut tree, "explicit text alignment", true, true);
    tree.node_mut(label)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(SemanticsRole::Button)))
        .unwrap();
    check(&mut tree, "button optical trim", true, false);
    tree.node_mut(label).unwrap().set_semantics(None).unwrap();
    check(&mut tree, "button optical trim cleared", true, true);

    tree.node_mut(root)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|node| {
            node.flags = SemanticsFlags::SECRET;
        })))
        .unwrap();
    check(&mut tree, "inherited text masking", true, false);
    tree.node_mut(root).unwrap().set_semantics(None).unwrap();
    check(&mut tree, "inherited text masking removed", true, true);

    tree.set_focus(Some(label));
    assert_eq!(tree.focused(), Some(label));
    check(&mut tree, "focused", false, false);
    tree.set_text_input(label, Some(TextEditConfig::default()));
    check(&mut tree, "editor attaches", false, false);
    assert!(tree.set_text_selection_utf16(label, [0, 2]));
    check(&mut tree, "selected text", true, false);
    assert!(tree.set_text_selection_utf16(label, [2, 2]));
    check(&mut tree, "caret", true, false);
    assert!(tree.tick_caret(0.6));
    check(&mut tree, "caret blink", true, false);
    tree.set_focus(None);
    tree.set_text_input(label, None);
    check(&mut tree, "editor detaches", false, true);
}

#[test]
fn published_text_insets_and_scroll_offsets_invalidate_a_warm_rich_subtree() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let RichGroup {
        branch,
        text: label,
        ..
    } = rich_group(&mut tree, root, 0.0, 0.0);
    tree.node_mut(branch)
        .unwrap()
        .edit_style(|style| {
            style.flex_direction = FlexDirection::Column;
            style.overflow_y = Overflow::Scroll;
        })
        .unwrap();
    let viewport = ViewportMetrics::new([240.0, 160.0]);
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    text.register_font_bytes(font_test_data::AHEM);
    cache.set_verify_cache(true);
    tree.layout(LayoutPass::new(viewport).with_text(&mut text, 1.0));
    let bounds = tree.bounds(label);
    let mut render = |tree: &mut UiTree, text: &mut TextLayoutCache| {
        tree.clear_dirty();
        extract_draw_list_with_damage(tree, root, text, &mut cache, 1.0, &mut list);
        (list.fingerprint(), cache.last_stats().subtree_hits)
    };
    let (initial, _) = render(&mut tree, &mut text);
    assert_eq!(render(&mut tree, &mut text), (initial, 1));
    tree.node_mut(label)
        .unwrap()
        .edit_style(|style| {
            style.padding = EdgeInsets::all(Length::Px(3.0));
        })
        .unwrap();
    render(&mut tree, &mut text);
    tree.layout(LayoutPass::new(viewport).with_text(&mut text, 1.0));
    assert_eq!(tree.bounds(label), bounds);
    let (padded, hits) = render(&mut tree, &mut text);
    assert_eq!(hits, 0);
    assert_ne!(padded, initial);
    assert_eq!(render(&mut tree, &mut text), (padded, 1));

    assert!(tree.set_scroll_offset(branch, [0.0, 5.0]));
    let (scrolled, hits) = render(&mut tree, &mut text);
    assert_eq!(hits, 0);
    assert_ne!(scrolled, padded);
    assert_eq!(render(&mut tree, &mut text), (scrolled, 1));
}
