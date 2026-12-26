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

#[test]
fn modal_backdrop_scale_transforms_surface_before_layers_and_respects_noop_and_reduced_motion() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    color(&mut tree, root, Color::WHITE);
    place(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 300.0));
    let body = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, body, Color::from_srgb8(30, 60, 120, 255));
    place(&mut tree, body, Rect::new(16.0, 16.0, 368.0, 200.0));
    let modal_root = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, modal_root, Color::from_srgb8(240, 240, 245, 255));
    place(&mut tree, modal_root, Rect::new(0.0, 140.0, 400.0, 160.0));
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    place(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 300.0));
    place(&mut tree, body, Rect::new(16.0, 16.0, 368.0, 200.0));
    place(&mut tree, modal_root, Rect::new(0.0, 140.0, 400.0, 160.0));

    let base_layer = Layer::new(modal_root, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 128);
    });
    let opening = tree
        .open_presentation(OpenPresentation::surface(root, base_layer))
        .unwrap();

    let (mut text, mut cache, mut baseline) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut baseline);
    assert!(baseline.is_balanced());
    assert!(
        !baseline
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushTransform(_))),
        "default backdrop_scale == 1.0 must emit zero backdrop transforms"
    );
    let baseline_fp = baseline.fingerprint();

    // Enable backdrop scale, offset, radius, and solid backing fill.
    let scaled_layer = base_layer.with(|layer| {
        layer.backdrop_scale = 0.94;
        layer.backdrop_offset = [0.0, 14.0];
        layer.backdrop_radius = 8.0;
        layer.backdrop_fill = Color::BLACK;
    });
    assert!(tree.update_open_layer(root, scaled_layer).unwrap());

    let mut scaled = DrawList::new();
    let damage =
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut scaled);
    assert!(scaled.is_balanced());
    assert!(!damage.is_empty());
    assert_ne!(scaled.fingerprint(), baseline_fp);

    // Backing fill -> PushTransform(0.94) -> PushClip(rounded 8dp) -> surface quads -> PopClip -> PopTransform -> scrim -> modal.
    let cmds = scaled.commands();
    let push_t = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
        .expect("backdrop PushTransform");
    let pop_t = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PopTransform))
        .expect("backdrop PopTransform");
    let push_c = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PushClip(ClipShape::Box(_))))
        .expect("backdrop rounded PushClip");
    let pop_c = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PopClip))
        .expect("backdrop PopClip");
    assert!(push_t < push_c && push_c < pop_c && pop_c < pop_t);
    // Backing quad must precede PushTransform and modal quad must follow PopTransform.
    assert!(
        cmds[..push_t]
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::BLACK))
    );
    assert!(cmds[pop_t + 1..].iter().any(|cmd| matches!(
        cmd,
        DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(240, 240, 245, 255)
    )));
    if let DrawCmd::PushTransform(id) = cmds[push_t] {
        let matrix = scaled.transform(id).unwrap();
        assert!((matrix[0][0] - 0.94).abs() < 1e-5);
        assert!((matrix[1][1] - 0.94).abs() < 1e-5);
        assert!((matrix[3][0] - 12.0).abs() < 1e-4, "centered x inset");
        assert!((matrix[3][1] - 14.0).abs() < 1e-4, "top offset");
    }

    // Nested modal with lower presence must NOT un-scale the outer modal's 0.94 backdrop.
    let inner_root = tree
        .spawn_child(modal_root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, inner_root, Color::from_srgb8(255, 255, 255, 255));
    place(&mut tree, inner_root, Rect::new(0.0, 180.0, 400.0, 120.0));
    let inner_layer = Layer::new(inner_root, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 128);
        layer.scrim_opacity = 0.2;
        layer.backdrop_scale = 0.94;
        layer.backdrop_offset = [0.0, 14.0];
        layer.backdrop_radius = 8.0;
        layer.backdrop_fill = Color::BLACK;
    });
    let inner_opening = tree
        .open_presentation(OpenPresentation::surface(root, inner_layer))
        .unwrap();
    let mut nested = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut nested);
    assert!(nested.is_balanced());
    let nested_t = nested
        .commands()
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushTransform(id) => Some(*nested.transform(id).unwrap()),
            _ => None,
        })
        .expect("nested backdrop transform");
    assert!((nested_t[0][0] - 0.94).abs() < 1e-5);
    assert!(tree.close_presentation(inner_opening));

    // Reduced motion cleanly suppresses backdrop scaling to match baseline parity.
    tree.set_reduced_motion(true);
    let mut reduced = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut reduced);
    assert!(reduced.is_balanced());
    assert_eq!(reduced.fingerprint(), baseline_fp);

    // Restoring default backdrop_scale == 1.0 matches baseline exactly even without reduced_motion.
    tree.set_reduced_motion(false);
    assert!(tree.update_open_layer(root, base_layer).unwrap());
    let mut restored = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut restored);
    assert_eq!(restored.fingerprint(), baseline_fp);
    assert!(tree.close_presentation(opening));
}

#[test]
fn portal_local_modal_backdrop_scale_scopes_strictly_to_local_panel() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let panel_a = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let panel_b = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, panel_a, Color::from_srgb8(40, 80, 140, 255));
    color(&mut tree, panel_b, Color::from_srgb8(140, 80, 40, 255));
    let local_modal = tree
        .spawn_child(panel_a, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(
        &mut tree,
        local_modal,
        Color::from_srgb8(230, 230, 235, 255),
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));
    place(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 200.0));
    place(&mut tree, panel_a, Rect::new(0.0, 0.0, 200.0, 200.0));
    place(&mut tree, panel_b, Rect::new(200.0, 0.0, 200.0, 200.0));
    place(&mut tree, local_modal, Rect::new(0.0, 100.0, 200.0, 100.0));

    let host = tree
        .capture_portal_host(root, panel_a, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let layer = Layer::new(local_modal, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 96);
        layer.backdrop_scale = 0.92;
        layer.backdrop_offset = [0.0, 10.0];
        layer.backdrop_radius = 6.0;
        layer.backdrop_fill = Color::BLACK;
    });
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
        .unwrap();

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.is_balanced());
    let cmds = list.commands();
    let panel_a_quad = cmds
        .iter()
        .position(
            |cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(40, 80, 140, 255)),
        )
        .expect("panel_a quad");
    let panel_b_quad = cmds
        .iter()
        .position(
            |cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(140, 80, 40, 255)),
        )
        .expect("panel_b quad");
    let backdrop_push = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
        .expect("local backdrop push");
    let backdrop_pop = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::PopTransform))
        .expect("local backdrop pop");
    assert!(
        backdrop_push < panel_a_quad && panel_a_quad < backdrop_pop,
        "panel_a must be wrapped by the local backdrop transform"
    );
    assert!(
        backdrop_pop < panel_b_quad,
        "sibling panel_b must NOT be affected by panel_a's local modal backdrop scale"
    );
    assert!(tree.close_presentation(opening));
}

#[test]
fn portal_local_modal_backdrop_clips_and_aligns_under_transform_rotation_and_radius() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let panel_a = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.corners = Corners::all(16.0);
                style.background = Color::from_srgb8(40, 80, 140, 255);
            }),
        )
        .unwrap();
    let panel_b = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.background = Color::from_srgb8(140, 80, 40, 255);
            }),
        )
        .unwrap();
    let local_modal = tree
        .spawn_child(panel_a, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(
        &mut tree,
        local_modal,
        Color::from_srgb8(230, 230, 235, 255),
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([500.0, 300.0])));
    place(&mut tree, root, Rect::new(0.0, 0.0, 500.0, 300.0));
    // Non-origin panel_a right next to panel_b, translated AND rotated.
    place(&mut tree, panel_a, Rect::new(60.0, 40.0, 180.0, 140.0));
    place(&mut tree, panel_b, Rect::new(260.0, 40.0, 180.0, 140.0));
    place(&mut tree, local_modal, Rect::new(0.0, 60.0, 180.0, 80.0));
    tree.node_mut(panel_a)
        .unwrap()
        .set_transform(Transform2d {
            translate: [18.0, 12.0],
            rotation: 0.12,
            ..Default::default()
        })
        .unwrap();

    let host = tree
        .capture_portal_host(root, panel_a, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let base_layer = Layer::new(local_modal, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 96);
    });
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(host, base_layer, seat))
        .unwrap();

    let (mut text, mut cache, mut baseline) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    cache.set_verify_cache(true);
    let _ = extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut baseline);

    // Enable backdrop scale with strong offset that would bleed without fixed outer clip.
    let scaled_layer = base_layer.with(|layer| {
        layer.backdrop_scale = 0.92;
        layer.backdrop_offset = [14.0, 14.0];
        layer.backdrop_radius = 8.0;
        layer.backdrop_fill = Color::BLACK;
    });
    assert!(tree.update_open_layer(root, scaled_layer).unwrap());

    let mut scaled = DrawList::new();
    let damage =
        extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut scaled);
    assert!(scaled.is_balanced());
    assert!(!damage.is_empty());

    // Exact command ordering for transformed rounded local panel:
    // PushTransform(panel_local) -> PushClip(fixed panel_corners=16) -> SdfQuad(backing BLACK)
    // -> PushTransform(backdrop_affine) -> PushClip(inner radius=8) -> SdfQuad(panel_a)
    // -> PopClip -> PopTransform -> PopClip -> PopTransform -> SdfQuad(panel_b)
    let cmds = scaled.commands();
    let backing_idx = cmds
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::BLACK))
        .expect("backing quad");
    let panel_a_idx = cmds
        .iter()
        .position(
            |cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(40, 80, 140, 255)),
        )
        .expect("panel_a quad");
    let panel_b_idx = cmds
        .iter()
        .position(
            |cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(140, 80, 40, 255)),
        )
        .expect("panel_b quad");

    let panel_local_t = cmds[..backing_idx]
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushTransform(id) => Some(*scaled.transform(id).unwrap()),
            _ => None,
        })
        .expect("panel local transform must precede backing quad");
    assert!(
        panel_local_t[0][1].abs() > 0.05,
        "panel local rotation transform must wrap backing quad: {panel_local_t:?}"
    );
    let outer_clip = cmds[..backing_idx]
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => Some(clip),
            _ => None,
        })
        .expect("fixed panel outline clip must precede backing quad");
    assert_eq!(
        outer_clip.corners,
        Corners::all(16.0),
        "outer clip must preserve panel's fixed rounded corners"
    );
    assert!(
        (outer_clip.bounds.x - 60.0).abs() < 0.5 && (outer_clip.bounds.y - 40.0).abs() < 0.5,
        "outer clip must match panel local bounds: {:?}",
        outer_clip.bounds
    );
    let inner_backdrop_t = cmds[backing_idx + 1..panel_a_idx]
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushTransform(id) => Some(*scaled.transform(id).unwrap()),
            _ => None,
        })
        .expect("backdrop scale transform must sit between backing quad and panel_a");
    assert!((inner_backdrop_t[0][0] - 0.92).abs() < 1e-4);

    // Verify all backdrop clips & transforms close before sibling panel_b.
    let pushes_before_b = cmds[..panel_b_idx]
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
        .count();
    let pops_before_b = cmds[..panel_b_idx]
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PopTransform))
        .count();
    assert_eq!(pushes_before_b, pops_before_b);
    let clip_pushes_before_b = cmds[..panel_b_idx]
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PushClip(_)))
        .count();
    let clip_pops_before_b = cmds[..panel_b_idx]
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PopClip))
        .count();
    assert_eq!(clip_pushes_before_b, clip_pops_before_b);

    // Damage region must cover the transformed panel footprint and must NOT reach panel_b.
    let damage_bounds = damage
        .iter()
        .reduce(|a, b| {
            let x0 = a.x.min(b.x);
            let y0 = a.y.min(b.y);
            let x1 = (a.x + a.width).max(b.x + b.width);
            let y1 = (a.y + a.height).max(b.y + b.height);
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        })
        .expect("non-empty damage rect");
    assert!(
        damage_bounds.x >= 50.0 && damage_bounds.x + damage_bounds.width <= 275.0,
        "local backdrop damage should stay bounded around transformed panel_a, got {damage_bounds:?}"
    );
    assert!(tree.close_presentation(opening));
}

#[test]
fn backdrop_scale_preserves_scroll_area_culling_for_long_lists() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.clip_children = true;
                style.overflow_y = fret_core::layout::Overflow::Scroll;
            }),
        )
        .unwrap();
    let item_count = 300;
    let mut items = Vec::with_capacity(item_count);
    for idx in 0..item_count {
        let row = tree
            .spawn_child(
                scroller,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.background = Color::from_srgb8((idx % 200) as u8 + 30, 100, 180, 255);
                }),
            )
            .unwrap();
        items.push(row);
    }
    let modal = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    color(&mut tree, modal, Color::from_srgb8(245, 245, 248, 255));

    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    place(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 300.0));
    place(&mut tree, scroller, Rect::new(0.0, 0.0, 400.0, 200.0));
    for (idx, &row) in items.iter().enumerate() {
        place(
            &mut tree,
            row,
            Rect::new(0.0, (idx as f32) * 25.0, 400.0, 24.0),
        );
    }
    place(&mut tree, modal, Rect::new(0.0, 150.0, 400.0, 150.0));

    let base_layer = Layer::new(modal, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 96);
    });
    let opening = tree
        .open_presentation(OpenPresentation::surface(root, base_layer))
        .unwrap();

    let (mut text, mut cache, mut unscaled_list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut unscaled_list);
    let unscaled_quads = unscaled_list
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. }))
        .count();

    let scaled_layer = base_layer.with(|layer| {
        layer.backdrop_scale = 0.94;
        layer.backdrop_offset = [0.0, 14.0];
        layer.backdrop_radius = 8.0;
        layer.backdrop_fill = Color::BLACK;
    });
    assert!(tree.update_open_layer(root, scaled_layer).unwrap());

    let mut scaled_list = DrawList::new();
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut scaled_list);
    assert!(scaled_list.is_balanced());
    let scaled_quads = scaled_list
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. }))
        .count();

    assert!(
        unscaled_quads < 25,
        "expected unscaled scroll list to cull offscreen rows, got {unscaled_quads}"
    );
    assert!(
        scaled_quads <= unscaled_quads + 4,
        "backdrop_scale must preserve scroll-area culling instead of painting all {item_count} rows: unscaled={unscaled_quads} scaled={scaled_quads}"
    );
    assert!(tree.close_presentation(opening));
}

#[test]
fn three_local_backdrop_extents_extract_with_zero_steady_state_allocations() {
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut panels = Vec::new();
    let mut modals = Vec::new();
    for i in 0..4 {
        let panel = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        color(
            &mut tree,
            panel,
            Color::from_srgb8(40 + (i as u8) * 30, 80, 120, 255),
        );
        let modal = tree
            .spawn_child(panel, NodeKind::Box, NodeStyle::default())
            .unwrap();
        color(&mut tree, modal, Color::from_srgb8(240, 240, 245, 255));
        panels.push(panel);
        modals.push(modal);
    }
    tree.layout(LayoutPass::new(ViewportMetrics::new([800.0, 200.0])));
    place(&mut tree, root, Rect::new(0.0, 0.0, 800.0, 200.0));
    for i in 0..4 {
        place(
            &mut tree,
            panels[i],
            Rect::new((i as f32) * 200.0, 0.0, 200.0, 200.0),
        );
        place(&mut tree, modals[i], Rect::new(0.0, 100.0, 200.0, 100.0));
    }

    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let mut openings = Vec::new();
    for i in 0..4 {
        let host = tree
            .capture_portal_host(root, panels[i], PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let layer = Layer::new(modals[i], LayerKind::Modal).with(|layer| {
            layer.scrim_color = Color::from_srgb8(0, 0, 0, 96);
            layer.backdrop_scale = 0.92;
            layer.backdrop_offset = [0.0, 10.0];
            layer.backdrop_radius = 6.0;
            layer.backdrop_fill = Color::BLACK;
        });
        openings.push(
            tree.open_presentation(OpenPresentation::portal_panel(host, layer, seat))
                .unwrap(),
        );
    }

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    // Warm reusable PaintCache buffers (scrims, backdrops, scrim_regions).
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.is_balanced());
    assert!(cache.backdrops.len() == 4);

    let info = allocation_counter::measure(|| {
        for _ in 0..8 {
            extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        }
    });
    assert_eq!(
        info.count_total, 0,
        "4 local backdrop extents must reuse PaintCache scratch buffers with 0 allocations: {info:?}"
    );
    for opening in openings {
        assert!(tree.close_presentation(opening));
    }
}

#[test]
fn local_portal_panel_clips_paint_scrim_blur_exit_and_hits_to_scrolled_ancestor() {
    use fret_core::{
        behaviors::{Layer, LayerKind, MotionProperty, OpenPresentation, PortalClip, PortalModal},
        layout::{FlexDirection, Length, Overflow, Position},
    };

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(400.0);
            s.height = Length::Px(400.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let header_btn = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(80.0);
                s.flex_shrink = 0.0;
                s.background = Color::from_srgb8(30, 35, 45, 255);
            }),
        )
        .unwrap();
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(320.0);
                s.flex_shrink = 0.0;
                s.flex_direction = FlexDirection::Column;
                s.clip_children = true;
                s.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let panel = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(300.0);
                s.height = Length::Px(320.0);
                s.flex_shrink = 0.0;
                s.background = Color::from_srgb8(40, 80, 140, 255);
            }),
        )
        .unwrap();
    let _tall_spacer = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(300.0);
                s.height = Length::Px(500.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let local_modal = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.position = Position::Absolute;
                s.flex_direction = FlexDirection::Column;
                s.width = Length::Px(300.0);
                s.height = Length::Px(320.0);
                s.background = Color::from_srgb8(10, 12, 18, 220);
                s.backdrop_blur = 6.0;
            }),
        )
        .unwrap();
    let modal_btn = tree
        .spawn_child(
            local_modal,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(48.0);
                s.flex_shrink = 0.0;
                s.background = Color::from_srgb8(220, 60, 80, 255);
            }),
        )
        .unwrap();
    let _modal_gap = tree
        .spawn_child(
            local_modal,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(82.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let visible_btn = tree
        .spawn_child(
            local_modal,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(48.0);
                s.flex_shrink = 0.0;
                s.background = Color::from_srgb8(60, 190, 220, 255);
            }),
        )
        .unwrap();

    let host = tree
        .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let layer = Layer::new(local_modal, LayerKind::Modal).with(|layer| {
        layer.scrim_color = Color::from_srgb8(0, 0, 0, 140);
        layer.backdrop_blur = 8.0;
    });
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 400.0])));

    // Scroll down 100dp so `panel` shifts up to surface y = -20..300, overlapping `header_btn` (y = 0..80).
    assert!(tree.set_scroll_offset(scroller, [0.0, 100.0]));

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.is_balanced());

    // `modal_btn` sits at surface y = -4..44 (entirely above scroller.top = 80), so it must be culled!
    assert!(
        !list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(220, 60, 80, 255))),
        "portal button scrolled completely above scroll_view.top must be culled"
    );

    // Find the modal scrim quad, portal root quad, visible child button, and backdrop blurs;
    // verify EVERY clip covering them restricts y >= 80.0 (the enclosing scroll_view top).
    let modal_quad_idx = list
        .commands()
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(10, 12, 18, 220)))
        .expect("portal root quad");
    let visible_btn_idx = list
        .commands()
        .iter()
        .position(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(60, 190, 220, 255)))
        .expect("visible portal child button quad");
    assert!(modal_quad_idx < visible_btn_idx);

    // Every BackdropBlur (both scrim and portal node) must sit under an active clip with y >= 80.
    let mut active_clips: Vec<Rect> = Vec::new();
    let mut saw_scrim = false;
    let mut saw_blur = false;
    for (idx, cmd) in list.commands().iter().enumerate() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => active_clips.push(clip.bounds),
            DrawCmd::PopClip => {
                active_clips.pop();
            }
            DrawCmd::BackdropBlur { bounds, .. } => {
                saw_blur = true;
                assert!(
                    active_clips.iter().any(|c| c.y >= 79.5),
                    "BackdropBlur at cmd {idx} ({bounds:?}) must be clipped to scroll_view.top >= 80: active_clips={active_clips:?}"
                );
            }
            DrawCmd::SdfQuad { fill, bounds, .. } if *fill == Color::from_srgb8(0, 0, 0, 140) => {
                saw_scrim = true;
                assert!(
                    bounds.y >= 79.5,
                    "local modal scrim quad must start at y >= 80, got {bounds:?}"
                );
                assert!(
                    active_clips.iter().any(|c| c.y >= 79.5),
                    "local modal scrim must carry clip >= 80: {active_clips:?}"
                );
            }
            _ if idx == modal_quad_idx || idx == visible_btn_idx => {
                assert!(
                    active_clips.iter().any(|c| c.y >= 79.5),
                    "portal node at cmd {idx} must be clipped to scroll_view.top >= 80: {active_clips:?}"
                );
            }
            _ => {}
        }
    }
    assert!(saw_scrim, "expected local modal scrim draw command");
    assert!(saw_blur, "expected local modal backdrop blur draw command");

    // Pointer hit-testing: point inside header_btn (y = 20, overlapping scrolled modal_btn at surface y = -4..44)
    // must hit header_btn, NOT the clipped-out modal_btn or local_modal!
    assert_eq!(
        tree.hit_test(root, [50.0, 20.0]),
        Some(header_btn),
        "scrolled-out local portal must not intercept hits over the enclosing header"
    );
    assert!(!tree.point_passes_clips(modal_btn, [50.0, 20.0]));
    // Point inside the visible scrolled child button (y = 130 -> surface y = 110..158) hits visible_btn!
    assert_eq!(tree.hit_test(root, [50.0, 130.0]), Some(visible_btn));

    // Exiting local portal snapshot must keep the ancestor scroll_view clip!
    use fret_core::behaviors::{Animation, KeyframeTrack};
    let exit_anim = std::sync::Arc::new(Animation {
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (0.2, 0.0.into())],
            )
            .unwrap(),
        ],
        ..Animation::default()
    });
    tree.set_exit_animation(local_modal, Some(exit_anim));
    assert!(tree.retire_presentation(opening));
    assert!(
        tree.exit_snapshot_portal_space(local_modal).is_some(),
        "retiring a local portal with an exit animation must freeze PortalPaintSpace"
    );
    let _ = tree.tick_animations(0.05);
    let mut exit_list = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut exit_list);
    assert!(exit_list.is_balanced());
    let mut exit_clips: Vec<Rect> = Vec::new();
    let mut saw_exiting_modal = false;
    for cmd in exit_list.commands() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => exit_clips.push(clip.bounds),
            DrawCmd::PopClip => {
                exit_clips.pop();
            }
            DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(10, 12, 18, 220) => {
                saw_exiting_modal = true;
                assert!(
                    exit_clips.iter().any(|c| c.y >= 79.5),
                    "exiting local portal must retain ancestor scroll_view clip >= 80: {exit_clips:?}"
                );
            }
            _ => {}
        }
    }
    assert!(saw_exiting_modal, "expected exiting local portal quad");
    let _ = tree.tick_animations(0.5);
    assert!(
        tree.exit_snapshot_portal_space(local_modal).is_none(),
        "completed exit animation must clear frozen PortalPaintSpace"
    );

    // Reopen and scroll completely off-screen: zero portal quads, zero scrims, zero hits.
    let opening2 = tree
        .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
        .unwrap();
    assert!(tree.set_scroll_offset(scroller, [0.0, 420.0]));
    let mut offscreen = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut offscreen);
    assert!(offscreen.is_balanced());
    assert!(
        !offscreen
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::BackdropBlur { .. })
                || matches!(
                    cmd,
                    DrawCmd::SdfQuad { fill, .. }
                        if *fill == Color::from_srgb8(10, 12, 18, 220)
                            || *fill == Color::from_srgb8(0, 0, 0, 140)
                )),
        "completely scrolled-out local portal must emit zero portal/scrim/blur commands"
    );
    assert_eq!(tree.hit_test(root, [50.0, 20.0]), Some(header_btn));
    assert!(tree.close_presentation(opening2));

    // Verify surface-clipped portal (`PortalClip::Surface` / `clip: .surface`)
    // preserves top-layer escape semantics above the enclosing scroll_view.
    assert!(tree.set_scroll_offset(scroller, [0.0, 100.0]));
    let window_host = tree
        .capture_portal_host(root, panel, PortalClip::Surface, PortalModal::Surface)
        .unwrap();
    let popover = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.background = Color::from_srgb8(90, 210, 140, 255);
            }),
        )
        .unwrap();
    place(&mut tree, popover, Rect::new(10.0, 20.0, 120.0, 50.0));
    let escape_opening = tree
        .open_presentation(OpenPresentation::portal_panel(
            window_host,
            Layer::new(popover, LayerKind::Popover),
            seat,
        ))
        .unwrap();
    let mut escape_list = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut escape_list);
    assert!(escape_list.is_balanced());
    let mut esc_clips: Vec<Rect> = Vec::new();
    let mut saw_escape_quad = false;
    for cmd in escape_list.commands() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => esc_clips.push(clip.bounds),
            DrawCmd::PopClip => {
                esc_clips.pop();
            }
            DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(90, 210, 140, 255) => {
                saw_escape_quad = true;
                assert!(
                    esc_clips.iter().all(|c| c.y <= 0.5),
                    "PortalClip::Surface portal must escape scroll_view clip: {esc_clips:?}"
                );
            }
            _ => {}
        }
    }
    assert!(saw_escape_quad);
    // Surface y of popover is (80 - 100) + 20 = 0..50, so [50, 20] hits the escaped popover!
    assert_eq!(tree.hit_test(root, [50.0, 20.0]), Some(popover));
    assert!(tree.close_presentation(escape_opening));
}

#[test]
fn local_portal_replays_rounded_rotated_and_nested_ancestor_clips_in_paint_and_hit_test() {
    use fret_core::{
        Transform2d,
        behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
        layout::{Length, Position},
    };
    use fret_render::Corners;

    // 1. Rounded-corner ancestor (`radius: 40dp` on `200x200`): corner `[2, 2]` must be clipped
    //    in BOTH hit-testing and emitted paint/scrim clips, while `[100, 100]` passes both.
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(240.0);
            s.height = Length::Px(240.0);
        }),
    );
    let rounded = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
                s.clip_children = true;
                s.corners = Corners::all(40.0);
            }),
        )
        .unwrap();
    let panel = tree
        .spawn_child(
            rounded,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
            }),
        )
        .unwrap();
    let modal = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.position = Position::Absolute;
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
                s.background = Color::from_srgb8(20, 40, 90, 255);
            }),
        )
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let host = tree
        .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let layer = Layer::new(modal, LayerKind::Modal).with(|l| {
        l.scrim_color = Color::from_srgb8(0, 0, 0, 128);
        l.backdrop_blur = 6.0;
    });
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])));

    // Corner [2, 2] lies outside the radius-40 corner arc; [100, 100] lies inside.
    assert_ne!(tree.hit_test(root, [2.0, 2.0]), Some(modal));
    assert!(!tree.point_passes_clips(modal, [2.0, 2.0]));
    assert_eq!(tree.hit_test(root, [100.0, 100.0]), Some(modal));

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.is_balanced());
    let mut active_radii: Vec<Corners> = Vec::new();
    let mut modal_saw_rounded = false;
    let mut scrim_saw_rounded = false;
    let mut blur_saw_rounded = false;
    for cmd in list.commands() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => active_radii.push(clip.corners),
            DrawCmd::PopClip => {
                active_radii.pop();
            }
            DrawCmd::BackdropBlur { .. } => {
                blur_saw_rounded = active_radii.iter().any(|c| c.top_left >= 39.5);
            }
            DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(0, 0, 0, 128) => {
                scrim_saw_rounded = active_radii.iter().any(|c| c.top_left >= 39.5);
            }
            DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(20, 40, 90, 255) => {
                modal_saw_rounded = active_radii.iter().any(|c| c.top_left >= 39.5);
            }
            _ => {}
        }
    }
    assert!(
        modal_saw_rounded,
        "portal content must replay rounded ancestor clip"
    );
    assert!(
        scrim_saw_rounded,
        "portal scrim must replay rounded ancestor clip"
    );
    assert!(
        blur_saw_rounded,
        "portal backdrop blur must replay rounded ancestor clip"
    );
    assert!(tree.close_presentation(opening));

    // 2. 45-degree rotated clip ancestor + nested local portal: a corner inside the AABB
    //    but outside the rotated diamond must be clipped in BOTH hit-test and paint.
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(300.0);
            s.height = Length::Px(300.0);
        }),
    );
    let rotated = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(120.0);
                s.margin.left = Some(Length::Px(90.0));
                s.margin.top = Length::Px(90.0);
                s.clip_children = true;
            }),
        )
        .unwrap();
    let outer_panel = tree
        .spawn_child(
            rotated,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(120.0);
            }),
        )
        .unwrap();
    let outer_portal = tree
        .spawn_child(
            outer_panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.position = Position::Absolute;
                s.width = Length::Px(120.0);
                s.height = Length::Px(120.0);
            }),
        )
        .unwrap();
    let inner_panel = tree
        .spawn_child(
            outer_portal,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(120.0);
            }),
        )
        .unwrap();
    let inner_portal = tree
        .spawn_child(
            inner_panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.position = Position::Absolute;
                s.width = Length::Px(120.0);
                s.height = Length::Px(120.0);
                s.background = Color::from_srgb8(180, 90, 210, 255);
            }),
        )
        .unwrap();
    tree.set_transform(
        rotated,
        Transform2d {
            rotation: std::f32::consts::FRAC_PI_4,
            ..Default::default()
        },
    )
    .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let h1 = tree
        .capture_portal_host(root, outer_panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let o1 = tree
        .open_presentation(OpenPresentation::portal_panel(
            h1,
            Layer::new(outer_portal, LayerKind::Popover),
            seat,
        ))
        .unwrap();
    let h2 = tree
        .capture_portal_host(root, inner_panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let o2 = tree
        .open_presentation(OpenPresentation::portal_panel(
            h2,
            Layer::new(inner_portal, LayerKind::Popover),
            seat,
        ))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 300.0])));

    // Center [150, 150] is inside the 45-degree rotated diamond; [95, 95] is inside its AABB
    // [65..235] but outside the diamond.
    assert_eq!(tree.hit_test(root, [150.0, 150.0]), Some(inner_portal));
    assert_ne!(tree.hit_test(root, [95.0, 95.0]), Some(inner_portal));
    assert!(!tree.point_passes_clips(inner_portal, [95.0, 95.0]));

    let mut rot_list = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut rot_list);
    assert!(rot_list.is_balanced());
    let mut transforms: Vec<[[f32; 4]; 4]> = Vec::new();
    let mut pushed_rotated_clip = false;
    for cmd in rot_list.commands() {
        match cmd {
            DrawCmd::PushTransform(id) => {
                if let Some(&m) = rot_list.transform(*id) {
                    transforms.push(m);
                }
            }
            DrawCmd::PopTransform => {
                transforms.pop();
            }
            DrawCmd::PushClip(ClipShape::Box(_))
                if transforms
                    .last()
                    .is_some_and(|m| m[0][1].abs() > 0.1 || m[1][0].abs() > 0.1) =>
            {
                pushed_rotated_clip = true;
            }
            _ => {}
        }
    }
    assert!(
        pushed_rotated_clip,
        "nested local portal under 45-degree rotated clip ancestor must push rotated clip transform"
    );
    assert!(tree.close_presentation(o2));
    assert!(tree.close_presentation(o1));
}

#[test]
fn offscreen_local_portal_culls_rotated_blurred_children_and_keeps_exiting_scrim_in_sync() {
    use fret_core::{
        Transform2d,
        behaviors::{
            Animation, KeyframeTrack, Layer, LayerKind, MotionProperty, OpenPresentation,
            PortalClip, PortalModal,
        },
        layout::{FlexDirection, Length, Overflow, Position},
    };

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(400.0);
            s.height = Length::Px(400.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let _header = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(80.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(320.0);
                s.flex_shrink = 0.0;
                s.flex_direction = FlexDirection::Column;
                s.clip_children = true;
                s.overflow_y = Overflow::Scroll;
            }),
        )
        .unwrap();
    let panel = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(260.0);
                s.height = Length::Px(200.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let _spacer = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(260.0);
                s.height = Length::Px(700.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let modal = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.position = Position::Absolute;
                s.width = Length::Px(260.0);
                s.height = Length::Px(200.0);
                s.background = Color::from_srgb8(15, 25, 40, 220);
            }),
        )
        .unwrap();
    let rotated_blur_child = tree
        .spawn_child(
            modal,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.height = Length::Px(100.0);
                s.background = Color::from_srgb8(210, 80, 120, 255);
                s.backdrop_blur = 10.0;
            }),
        )
        .unwrap();
    tree.set_transform(
        rotated_blur_child,
        Transform2d {
            rotation: std::f32::consts::FRAC_PI_4,
            ..Default::default()
        },
    )
    .unwrap();

    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let host = tree
        .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let layer = Layer::new(modal, LayerKind::Modal).with(|l| {
        l.scrim_color = Color::from_srgb8(0, 0, 0, 140);
        l.backdrop_blur = 8.0;
    });
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 400.0])));

    let (mut text, mut cache, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());

    // 1. Live scroll completely offscreen -> 0 portal/child/scrim/blur commands!
    assert!(tree.set_scroll_offset(scroller, [0.0, 260.0]));
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut list);
    assert!(list.is_balanced());
    assert!(
        !list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::BackdropBlur { .. })
                || matches!(
                    cmd,
                    DrawCmd::SdfQuad { fill, .. }
                        if *fill == Color::from_srgb8(15, 25, 40, 220)
                            || *fill == Color::from_srgb8(210, 80, 120, 255)
                            || *fill == Color::from_srgb8(0, 0, 0, 140)
                )),
        "offscreen local portal with rotated+blurred child must emit 0 portal/scrim/blur cmds"
    );

    // 2. Scroll back in, begin exit animation, then scroll mid-exit and verify content + scrim +
    //    blur stay synchronized, and full scroll-out mid-exit culls all three to 0 commands!
    assert!(tree.set_scroll_offset(scroller, [0.0, 40.0]));
    let exit_anim = std::sync::Arc::new(Animation {
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (0.3, 0.0.into())],
            )
            .unwrap(),
        ],
        ..Animation::default()
    });
    tree.set_exit_animation(modal, Some(exit_anim));
    assert!(tree.retire_presentation(opening));
    let _ = tree.tick_animations(0.05);

    // Mid-exit scroll to 120dp -> visible band is y = 80..160 (panel 80-120 = -40..160).
    assert!(tree.set_scroll_offset(scroller, [0.0, 120.0]));
    let mut mid_list = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut mid_list);
    assert!(mid_list.is_balanced());
    let mut active_clips: Vec<Rect> = Vec::new();
    let mut scrim_bounds = None;
    let mut modal_clip = None;
    let mut blur_bounds = None;
    for cmd in mid_list.commands() {
        match cmd {
            DrawCmd::PushClip(ClipShape::Box(clip)) => active_clips.push(clip.bounds),
            DrawCmd::PopClip => {
                active_clips.pop();
            }
            DrawCmd::BackdropBlur { bounds, .. } if blur_bounds.is_none() => {
                blur_bounds = Some(*bounds);
            }
            DrawCmd::SdfQuad { fill, bounds, .. }
                if fill.r == 0.0 && fill.g == 0.0 && fill.b == 0.0 && fill.a > 0.0 =>
            {
                scrim_bounds = Some(*bounds);
            }
            DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(15, 25, 40, 220) => {
                modal_clip = active_clips.first().copied();
            }
            _ => {}
        }
    }
    let expected = Rect::new(0.0, 80.0, 260.0, 80.0);
    assert_eq!(scrim_bounds, Some(expected));
    assert_eq!(blur_bounds, Some(expected));
    assert_eq!(modal_clip, Some(expected));

    // Mid-exit full scroll-out (offset 260dp): content + scrim + blur ALL cull to 0 commands!
    assert!(tree.set_scroll_offset(scroller, [0.0, 260.0]));
    let mut gone_list = DrawList::new();
    extract_draw_list_with_damage(&tree, root, &mut text, &mut cache, 1.0, &mut gone_list);
    assert!(gone_list.is_balanced());
    assert!(
        !gone_list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::BackdropBlur { .. })
                || matches!(
                    cmd,
                    DrawCmd::SdfQuad { fill, .. }
                        if *fill == Color::from_srgb8(15, 25, 40, 220)
                            || *fill == Color::from_srgb8(210, 80, 120, 255)
                            || *fill == Color::from_srgb8(0, 0, 0, 140)
                )),
        "mid-exit full scroll-out must cull exiting content, scrim, and backdrop blur together"
    );
    let _ = tree.tick_animations(0.5);
}

#[test]
fn deep_ancestor_clip_chains_at_depth_33_and_64_incur_zero_steady_state_allocations() {
    use fret_core::{
        behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
        layout::{Length, Position},
    };

    for depth in [33usize, 64usize] {
        let mut tree = UiTree::new();
        let clip_style = NodeStyle::default().with(|s| {
            s.width = Length::Px(300.0);
            s.height = Length::Px(300.0);
            s.clip_children = true;
        });
        let root = tree.spawn(NodeKind::Box, clip_style.clone());
        let mut cur = root;
        for _ in 1..depth {
            cur = tree
                .spawn_child(cur, NodeKind::Box, clip_style.clone())
                .unwrap();
        }
        let panel = tree
            .spawn_child(
                cur,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(200.0);
                }),
            )
            .unwrap();
        let outer_portal = tree
            .spawn_child(
                panel,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = Position::Absolute;
                    s.width = Length::Px(180.0);
                    s.height = Length::Px(180.0);
                }),
            )
            .unwrap();
        let inner_panel = tree
            .spawn_child(
                outer_portal,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(160.0);
                    s.height = Length::Px(160.0);
                }),
            )
            .unwrap();
        let inner_portal = tree
            .spawn_child(
                inner_panel,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = Position::Absolute;
                    s.width = Length::Px(140.0);
                    s.height = Length::Px(140.0);
                    s.background = Color::from_srgb8(40, 120, 200, 255);
                }),
            )
            .unwrap();

        let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
        let h1 = tree
            .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let o1 = tree
            .open_presentation(OpenPresentation::portal_panel(
                h1,
                Layer::new(outer_portal, LayerKind::Popover),
                seat,
            ))
            .unwrap();
        let h2 = tree
            .capture_portal_host(root, inner_panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let o2 = tree
            .open_presentation(OpenPresentation::portal_panel(
                h2,
                Layer::new(inner_portal, LayerKind::Popover),
                seat,
            ))
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 300.0])));

        let (mut text, mut cache, mut list) =
            (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
        // Warm PaintCache and DrawList buffers.
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
        assert_eq!(tree.hit_test(root, [50.0, 50.0]), Some(inner_portal));

        let info = allocation_counter::measure(|| {
            for _ in 0..4 {
                extract_draw_list_unobserved(&tree, root, &mut text, &mut cache, 1.0, &mut list);
                assert_eq!(tree.hit_test(root, [50.0, 50.0]), Some(inner_portal));
                assert!(tree.point_passes_clips(inner_portal, [50.0, 50.0]));
                assert!(tree.portal_panel_surface_clip(inner_portal).is_some());
            }
        });
        assert_eq!(
            info.count_total, 0,
            "depth={depth} deep clip chain + nested local portal must incur 0 steady-state allocs: {info:?}"
        );
        assert!(tree.close_presentation(o2));
        assert!(tree.close_presentation(o1));
    }
}
