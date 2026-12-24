use super::*;

#[test]
fn oracle_covers_clips_transforms_text_icons_themes_layers_and_side_payloads() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 300.0, 180.0));
    let clip = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.clip_children = true;
                style.corners = Corners::all(7.0);
                style.border_color = Color::WHITE;
                style.border_width = 1.0;
                style.opacity = 0.75;
                style.isolation = Isolation::Isolate;
                style.blend_mode = BlendMode::Screen;
                style.clip_path =
                    ClipPath::parse("polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%)").unwrap();
                style.decoration = Some(QuadDecoration::default().with(|decoration| {
                    decoration.shadows = smallvec::smallvec![BoxShadow {
                        blur: 3.0,
                        color: Color::BLACK,
                        ..Default::default()
                    }];
                    decoration.gradient = Some(Gradient::Linear {
                        angle: 0.5,
                        stops: smallvec::smallvec![
                            GradientStop {
                                color: Color::WHITE,
                                offset: 0.0
                            },
                            GradientStop {
                                color: Color::BLACK,
                                offset: 1.0
                            }
                        ],
                        color_space: Default::default(),
                    });
                }));
            }),
        )
        .unwrap();
    place(&mut tree, clip, Rect::new(8.0, 12.0, 200.0, 130.0));
    tree.node_mut(clip)
        .unwrap()
        .set_transform(Transform2d {
            translate: [10.0, 4.0],
            ..Default::default()
        })
        .unwrap();
    tree.set_color_matrix(clip, Some(ColorMatrix::grayscale(0.25)))
        .unwrap();

    let text_node = tree
        .spawn_child(
            clip,
            NodeKind::Text("cache oracle".into()),
            NodeStyle::default(),
        )
        .unwrap();
    place(&mut tree, text_node, Rect::new(24.0, 40.0, 160.0, 24.0));
    let icon = tree
        .spawn_child(
            clip,
            NodeKind::Icon(Icon::new([IconPath::new("M0 0H24V24Z", IconStyle::Fill)])),
            NodeStyle::default(),
        )
        .unwrap();
    place(&mut tree, icon, Rect::new(24.0, 72.0, 24.0, 24.0));
    let material = tree
        .spawn_child(clip, NodeKind::custom(MaterialId(12)), NodeStyle::default())
        .unwrap();
    place(&mut tree, material, Rect::new(60.0, 72.0, 24.0, 24.0));
    tree.node_mut(material)
        .unwrap()
        .set_material_parameters(Some(&[1, 2, 3, 4]))
        .unwrap();
    let sprite = tree
        .spawn_child(
            clip,
            NodeKind::Sprite {
                texture: TextureId(3),
                uv: UvRect::FULL,
                nine_slice: None,
            },
            NodeStyle::default().with(|style| {
                style.corners = Corners::all(4.0);
                style.backdrop_blur = 3.0;
            }),
        )
        .unwrap();
    place(&mut tree, sprite, Rect::new(96.0, 72.0, 24.0, 24.0));

    let day = ThemeContextId(1);
    let night = ThemeContextId(2);
    let tag = PaintTemplateId(4);
    let ink = PaintInkRef(7);
    tree.set_themed_paint_ink(Some(day), ink, Color::WHITE);
    tree.set_themed_paint_ink(Some(night), ink, Color::BLACK);
    tree.set_gradient_template(
        tag,
        GradientRomTemplate {
            kind: 0,
            stop_count: 2,
            flags: 0,
            angle_or_from_rad: 0.0,
            center: [0.5; 2],
            stops_ink: [ink; 8],
            stops_pos: [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        },
    );
    let scope = tree.mount_theme_scope(root, day, [0; 4]).unwrap();
    for _ in 0..4 {
        tree.spawn_child(clip, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }

    let mut text = TextLayoutCache::new();
    text.register_font_bytes(font_test_data::AHEM);
    let (mut cache, mut list) = (PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    assert!(
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list).is_full()
    );
    assert!(!list.glyphs().is_empty());
    assert_eq!(list.icons().len(), 1);
    assert!(list.is_balanced());
    assert!(
        list.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushClip(ClipShape::Polygon(_))))
    );
    assert!(list.commands().iter().any(|cmd| matches!(
        cmd,
        DrawCmd::PushLayer {
            effect: Some(_),
            ..
        }
    )));
    assert!(
        list.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::BackdropBlur { .. }))
    );
    assert!(list.commands().iter().any(|cmd| matches!(cmd, DrawCmd::CustomMaterial { payload, .. } if list.material_payload(*payload) == Some(&[1, 2, 3, 4]))));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 1);
    assert!(cache.damage_region().is_empty());
    assert!(tree.set_node_themed_background(
        sprite,
        ThemedBackground {
            gradient: Some(tag),
            image: None
        }
    ));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::DirtyPaint),
        1
    );
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(cache.last_stats().subtree_hits, 1);
    assert!(cache.damage_region().is_empty());
    let before = list.fingerprint();
    assert!(tree.switch_theme_scope(scope, night, ThemeScopeDiff::PAINT));
    tree.clear_dirty();
    let damage = extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::DirtyPaint),
        1
    );
    assert!(!damage.is_empty());
    assert_ne!(before, list.fingerprint());
}

#[test]
fn previews_and_overlays_bypass_the_cache_and_scope_removal_preserves_damage() {
    struct Overlay {
        root: NodeId,
        calls: usize,
    }
    impl PaintOverlay for Overlay {
        fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
            (node == self.root).then_some(bounds)
        }
        fn paint(&mut self, _: &UiTree, _: PaintOverlayContext, _: &mut DrawList) {
            self.calls += 1;
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    place(&mut tree, root, Rect::new(0.0, 0.0, 300.0, 180.0));
    let source = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    place(&mut tree, source, Rect::new(10.0, 10.0, 60.0, 40.0));
    for index in 0..8 {
        let leaf = tree
            .spawn_child(source, NodeKind::Box, NodeStyle::default())
            .unwrap();
        place(
            &mut tree,
            leaf,
            Rect::new(12.0 + 5.0 * index as f32, 12.0, 5.0, 5.0),
        );
        color(&mut tree, leaf, Color::WHITE);
    }
    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    let mut overlay = Overlay { root, calls: 0 };
    extract_draw_list_with_overlay(
        &tree,
        root,
        &mut text,
        &mut cache,
        1.0,
        &mut list,
        &mut overlay,
    );
    assert_eq!(overlay.calls, 1);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::OverlayOrPreviewActive),
        1
    );

    tree.set_drag_source(source, Some(DragPayload::new(DragKindId(1), 42)));
    assert!(tree.set_drag_preview(source, Some(DragPreview::subtree(source))));
    let key = PointerSequenceKey {
        device: InputDeviceId(1),
        pointer: PointerId::Touch(5),
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(7),
    };
    let gesture = tree
        .begin_pointer_sequence(root, SeatId::PRIMARY, key, [12.0; 2], 1)
        .unwrap();
    tree.register_transfer_drag_candidate(gesture, source, 1, 6.0, false)
        .unwrap();
    assert!(tree.seal_pointer_sequence(gesture).is_empty());
    assert!(
        !tree
            .advance_pointer_sequence(key, [160.0, 90.0], 2)
            .is_empty()
    );
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert_eq!(
        cache
            .last_stats()
            .subtree_misses(SubtreeMissReason::OverlayOrPreviewActive),
        1
    );
    assert!(
        list.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
    );

    assert!(tree.remove_subtree(root));
    extract_draw_list_with_damage(&tree, other, &mut text, &mut cache, 1.0, &mut list);
    assert!(
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list).is_full()
    );
    assert_eq!(
        cache.last_stats().damage,
        PaintDamagePath::Full(FullDamageReason::SurfaceForgotten)
    );
}
