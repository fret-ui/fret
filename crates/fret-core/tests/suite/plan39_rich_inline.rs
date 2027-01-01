use std::sync::Arc;

use fret_core::{
    DirtyFlags, NodeId, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{
        HoldAction, MirrorPolicy, RichInlineBinding, RichInlineCatalog, RichInlinePart, RichToken,
        RichTokenVisual, TextDirection, TextLayoutCache, TextStyle, VerticalAlign,
    },
};
use fret_render::{
    Color, DrawCmd, DrawList, GlyphRunSource, Icon, IconPath, IconStyle, TextureId, UvRect,
};

use RichInlinePart::{Inline, Text};

fn sprite(texture: u32, progress: f32) -> RichTokenVisual {
    RichTokenVisual::Sprite {
        texture: TextureId(texture),
        uv: UvRect {
            u0: 0.25,
            ..UvRect::FULL
        },
        tint: Color::WHITE,
        mirror: MirrorPolicy::Directional,
        hold: Some(HoldAction::new(
            TextureId(3),
            UvRect::FULL,
            Color::WHITE,
            progress,
        )),
    }
}

fn icon() -> RichTokenVisual {
    RichTokenVisual::Icon {
        icon: Icon::new([IconPath::new("M3 3L20 12L3 21Z", IconStyle::Fill)]),
        tint: Color::from_linear(1.0, 0.8, 0.0, 0.625),
        mirror: MirrorPolicy::Directional,
    }
}

fn catalog() -> RichInlineCatalog {
    let mut catalog = RichInlineCatalog::default();
    catalog.register(
        "map",
        RichInlineBinding::new([18.0, 12.0], "Map", sprite(1, 0.25))
            .unwrap()
            .with_baseline(6.0)
            .unwrap(),
    );
    catalog.register(
        "next",
        RichInlineBinding::new([16.0, 12.0], "Next", icon()).unwrap(),
    );
    catalog.register(
        "enter",
        RichInlineBinding::new(
            [24.0, 12.0],
            "Enter",
            RichTokenVisual::Keycap {
                caption: "E".into(),
                fill: Color::BLACK,
                ink: Color::WHITE,
            },
        )
        .unwrap(),
    );
    catalog
}

fn label(direction: TextDirection) -> (UiTree, NodeId, TextLayoutCache) {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|style| {
            style.direction = direction;
            style.font_size = Length::Px(24.0);
        })))
        .unwrap();
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(font_test_data::AHEM) > 0);
    (tree, id, text)
}

fn layout(tree: &mut UiTree, text: &mut TextLayoutCache) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([560.0, 88.0])).with_text(text, 1.0));
}

#[test]
fn catalog_assembles_sprites_icons_and_keycaps_with_semantic_reading_order() {
    let catalog = catalog();
    let parts = [
        Text("Open \u{fffc}"),
        Inline("map"),
        Text(", \u{2060}"),
        Inline("next"),
        Text(", then press "),
        Inline("enter"),
        Text(" to open "),
        Inline("map"),
        Text("."),
    ];
    let (rich, alt, paints) = catalog.assemble(parts).unwrap();
    assert_eq!(alt, "Open Map, Next, then press Enter to open Map.");
    assert!(!alt.contains([RichToken::PLACEHOLDER, RichToken::JOINER]));
    assert_eq!(rich.text().matches(RichToken::PLACEHOLDER).count(), 4);
    assert_eq!(
        rich.inline_boxes()
            .iter()
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(
        catalog.assemble(parts),
        Some((rich.clone(), alt.clone(), paints.clone()))
    );
    let (edited, ..) = catalog
        .assemble([Text("Review the "), Inline("map"), Inline("map")])
        .unwrap();
    assert_eq!(edited.inline_boxes()[1].id, 1);
    assert!(catalog.assemble([Inline("missing")]).is_none());

    let (mut tree, id, mut text) = label(TextDirection::Auto);
    tree.set_rich_inline_text(id, rich, alt.clone(), paints)
        .unwrap();
    layout(&mut tree, &mut text);
    assert_eq!(text.inline_boxes(&tree, id).count(), 4);
    assert_eq!(
        tree.semantic_node(id).unwrap().label.as_deref(),
        Some(alt.as_str())
    );
    let mut draw = DrawList::new();
    extract_draw_list(&tree, id, &mut text, &mut PaintCache::new(), 1.0, &mut draw);
    assert!(draw.commands().iter().any(|cmd| matches!(
        cmd,
        DrawCmd::Sprite {
            texture: TextureId(1),
            ..
        }
    )));
    assert!(draw.commands().iter().any(|cmd| matches!(
        cmd,
        DrawCmd::GlyphRun {
            source: GlyphRunSource::Icon { .. },
            ..
        }
    )));
    assert!(
        draw.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::BLACK))
    );
}

#[test]
fn inline_baseline_alignment_and_size_invalidate_cached_layout() {
    let mut catalog = catalog();
    let (mut tree, id, mut text) = label(TextDirection::Ltr);
    let parts = [Text("H "), Inline("map"), Text(" H")];
    let (before, alt, paints) = catalog.assemble(parts).unwrap();
    tree.set_rich_inline_text(id, before.clone(), alt, paints)
        .unwrap();
    layout(&mut tree, &mut text);
    let initial = text.inline_boxes(&tree, id).next().unwrap().1;
    let token = catalog.get("map").unwrap().token(42);
    assert_eq!(token.id(), 42);
    assert_eq!(token.size(), [18.0, 12.0]);
    assert_eq!(token.baseline(), Some(6.0));
    assert_eq!(token.vertical_align(), VerticalAlign::BASELINE);
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(token.clone().with_baseline(invalid).is_none());
        assert_eq!(
            token
                .clone()
                .with_vertical_align(VerticalAlign::length(invalid)),
            token
        );
    }

    let mut previous = before;
    let mut previous_y = initial.y;
    for (size, baseline, align, moved) in [
        ([18.0, 12.0], 11.0, VerticalAlign::BASELINE, true),
        ([18.0, 12.0], 11.0, VerticalAlign::length(4.0), true),
        ([21.0, 12.0], 11.0, VerticalAlign::length(4.0), false),
    ] {
        catalog.register(
            "map",
            RichInlineBinding::new(size, "Map", sprite(1, 0.25))
                .unwrap()
                .with_baseline(baseline)
                .unwrap()
                .with_vertical_align(align),
        );
        let (rich, alt, paints) = catalog.assemble(parts).unwrap();
        assert!(!previous.same_shape(&rich));
        assert_eq!(rich.inline_boxes()[0].baseline, Some(baseline));
        assert_eq!(rich.inline_boxes()[0].vertical_align, align);
        tree.clear_dirty();
        tree.set_rich_inline_text(id, rich.clone(), alt, paints)
            .unwrap();
        assert!(tree.dirty_flags(id).contains(DirtyFlags::LAYOUT));
        layout(&mut tree, &mut text);
        let rect = text.inline_boxes(&tree, id).next().unwrap().1;
        assert_eq!([rect.width, rect.height], size);
        if moved {
            assert!(
                (rect.y - previous_y).abs() > 2.0,
                "{previous_y} -> {}",
                rect.y
            );
        }
        previous_y = rect.y;
        previous = rich;
    }
}

#[test]
fn visual_hot_swap_preserves_inline_geometry_and_layout_cache() {
    let mut catalog = catalog();
    let parts = [Text("Open "), Inline("map")];
    let (mut tree, id, mut text) = label(TextDirection::Ltr);
    tree.track_layout_solves(true);
    let (rich, alt, paints) = catalog.assemble(parts).unwrap();
    tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
    layout(&mut tree, &mut text);
    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    extract_draw_list(&tree, id, &mut text, &mut paint, 1.0, &mut draw);
    let initial = text.inline_boxes(&tree, id).next().unwrap();
    let Some(NodeKind::RichText(initial_rich)) = tree.kind(id) else {
        panic!("rich text")
    };
    let initial_rich = Arc::clone(initial_rich);
    let solves = tree.layout_solve_count();
    assert!(solves > 0);
    text.track_reshapes(8);
    tree.clear_dirty();

    let mut updated_sprite = sprite(2, 0.75);
    if let RichTokenVisual::Sprite { uv, tint, .. } = &mut updated_sprite {
        uv.u0 = 0.5;
        *tint = Color::from_linear(0.25, 0.5, 1.0, 1.0);
    }
    assert!(tree.set_rich_token_visual(id, initial.0, updated_sprite.clone()));
    assert!(!tree.set_rich_token_visual(id, initial.0, updated_sprite));
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
    extract_draw_list(&tree, id, &mut text, &mut paint, 1.0, &mut draw);
    assert!(draw.commands().iter().any(|cmd| matches!(cmd, DrawCmd::Sprite { texture: TextureId(2), uv, tint, .. } if uv.u0 == 0.5 && tint.r == 0.25)));
    assert!(draw.commands().iter().any(|cmd| matches!(cmd, DrawCmd::Sprite { texture: TextureId(3), paint: Some(id), .. } if draw.texture_paint(*id).and_then(|paint| paint.radial_fill).is_some_and(|fill| fill.amount() == 0.75))));

    tree.clear_dirty();
    assert!(catalog.set_visual("map", icon()));
    let (rich, alt, paints) = catalog.assemble(parts).unwrap();
    assert!(initial_rich.same_shape(&rich));
    tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
    layout(&mut tree, &mut text);
    extract_draw_list(&tree, id, &mut text, &mut paint, 1.0, &mut draw);
    assert!(
        matches!(tree.kind(id), Some(NodeKind::RichText(current)) if Arc::ptr_eq(current, &initial_rich))
    );
    assert_eq!(text.inline_boxes(&tree, id).next(), Some(initial));
    assert_eq!(tree.layout_solve_count(), solves);
    assert_eq!(text.drain_reshapes().0.count(), 0);
}

#[test]
fn rtl_reorders_inline_slots_and_mirrors_the_directional_visuals() {
    let catalog = catalog();
    let parts = [Inline("map"), Text(" + "), Inline("next")];
    let mut icon_ids = Vec::new();
    for (direction, rtl) in [(TextDirection::Ltr, false), (TextDirection::Rtl, true)] {
        let (rich, alt, paints) = catalog.assemble(parts).unwrap();
        let (mut tree, id, mut text) = label(direction);
        tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
        layout(&mut tree, &mut text);
        let positions = text
            .inline_boxes(&tree, id)
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(positions[&0].x > positions[&1].x, rtl);
        assert_eq!(
            tree.semantic_node(id).unwrap().label.as_deref(),
            Some("Map + Next")
        );
        let mut draw = DrawList::new();
        extract_draw_list(&tree, id, &mut text, &mut PaintCache::new(), 1.0, &mut draw);
        let uv = draw
            .commands()
            .iter()
            .find_map(|cmd| match cmd {
                DrawCmd::Sprite {
                    texture: TextureId(1),
                    uv,
                    ..
                } => Some(*uv),
                _ => None,
            })
            .unwrap();
        assert_eq!([uv.u0, uv.u1], if rtl { [1.0, 0.25] } else { [0.25, 1.0] });
        let (icon_index, tint) = draw
            .commands()
            .iter()
            .find_map(|cmd| match *cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Icon { index, .. },
                    color,
                    ..
                } => Some((index, color)),
                _ => None,
            })
            .unwrap();
        assert_eq!(tint.a, 0.625);
        let drawn_icon = &draw.icons()[icon_index as usize];
        assert_eq!(drawn_icon.is_mirrored_horizontal(), rtl);
        icon_ids.push(drawn_icon.id());
        assert!(
            !draw
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::PushTransform(_))),
            "directional icon mirroring must not flip transform winding"
        );
    }
    assert_ne!(icon_ids[0], icon_ids[1]);
}

#[test]
fn swapping_input_devices_refreshes_the_slot_and_derived_label_in_place() {
    use fret_core::semantics::{A11yChange, SemanticsNode};
    let mut catalog = catalog();
    let xbox = RichInlineBinding::new([16., 12.], "A", sprite(1, 0.)).unwrap();
    let ps = RichInlineBinding::new([16., 12.], "Cross", icon()).unwrap();
    let keyboard = RichInlineBinding::new(
        [48., 12.],
        "Space",
        RichTokenVisual::Keycap {
            caption: "Space".into(),
            fill: Color::BLACK,
            ink: Color::WHITE,
        },
    )
    .unwrap();
    catalog.register("accept", xbox);
    let (rich, alt, paints) = catalog
        .assemble([
            Text("Press "),
            Inline("accept"),
            Text(" for "),
            Inline("map"),
        ])
        .unwrap();
    assert_eq!(rich.text().matches(RichToken::JOINED_SLOT).count(), 2);
    let (mut tree, id, mut cache) = label(TextDirection::Ltr);
    tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
    layout(&mut tree, &mut cache);
    let name = |tree: &UiTree| tree.semantic_node(id).unwrap().label.unwrap();
    assert_eq!(name(&tree), "Press A for Map");
    for (binding, expected, resized) in [
        (&ps, "Press Cross for Map", false),
        (&keyboard, "Press Space for Map", true),
    ] {
        tree.clear_dirty();
        let mut changes = tree.subscribe_a11y();
        assert!(tree.bind_rich_inline_slot(id, 0, binding).unwrap());
        assert_eq!(name(&tree), expected);
        assert!(
            changes
                .changes(&tree)
                .unwrap()
                .any(|change| change == (id, A11yChange::Full))
        );
        assert_eq!(tree.dirty_flags(id).contains(DirtyFlags::LAYOUT), resized);
        assert!(tree.dirty_flags(id).contains(DirtyFlags::PAINT));
        let paints = tree
            .text_style(id)
            .unwrap()
            .inline_token_paints
            .as_deref()
            .unwrap();
        assert_eq!(paints[0].visual(), binding.visual());
        layout(&mut tree, &mut cache);
        let rect = cache
            .inline_boxes(&tree, id)
            .find(|(slot, _)| *slot == 0)
            .unwrap()
            .1;
        assert_eq!([rect.width, rect.height], binding.token(0).size());
        tree.clear_dirty();
        let changes = tree.subscribe_a11y();
        let allocations = allocation_counter::measure(|| {
            assert!(!tree.bind_rich_inline_slot(id, 0, binding).unwrap());
        });
        assert_eq!(allocations.count_total, 0);
        assert!(!changes.has_pending(&tree));
        assert!(tree.dirty_flags(id).is_empty());
    }
    let mut custom = SemanticsNode::default();
    custom.label = Some("Continue".into());
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(custom))
        .unwrap();
    let localized = RichInlineBinding::new([48., 12.], "空格", keyboard.visual().clone()).unwrap();
    tree.clear_dirty();
    let changes = tree.subscribe_a11y();
    assert!(tree.bind_rich_inline_slot(id, 0, &localized).unwrap());
    assert!(changes.has_pending(&tree));
    assert!(
        !tree
            .dirty_flags(id)
            .intersects(DirtyFlags::PAINT | DirtyFlags::LAYOUT)
    );
    assert_eq!(name(&tree), "Continue");
    tree.node_mut(id).unwrap().set_semantics(None).unwrap();
    assert_eq!(name(&tree), "Press 空格 for Map");
}

#[test]
fn inline_alternatives_survive_style_replacement_until_overridden() {
    let mut catalog = catalog();
    let a = RichInlineBinding::new([16., 12.], "A", sprite(1, 0.)).unwrap();
    let cross = RichInlineBinding::new([16., 12.], "Cross", icon()).unwrap();
    catalog.register("accept", a.clone());
    let (rich, alt, paints) = catalog
        .assemble([Text("Press "), Inline("accept")])
        .unwrap();
    let (mut tree, id, _) = label(TextDirection::Ltr);
    tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
    let mut style = fret_core::text::TextStyle::default();
    style.font_family = "monospace".into();
    for replacement in [Some(style), None] {
        tree.node_mut(id)
            .unwrap()
            .set_text_style(replacement)
            .unwrap();
        tree.bind_rich_inline_slot(id, 0, &cross).unwrap();
        assert_eq!(
            tree.semantic_node(id).unwrap().label.as_deref(),
            Some("Press Cross")
        );
        tree.bind_rich_inline_slot(id, 0, &a).unwrap();
    }
    tree.node_mut(id)
        .unwrap()
        .set_inline_text_alt(Some("Press A".into()))
        .unwrap();
    tree.bind_rich_inline_slot(id, 0, &cross).unwrap();
    assert_eq!(
        tree.semantic_node(id).unwrap().label.as_deref(),
        Some("Press A")
    );
}

#[test]
fn keyed_alt_rewrites_repeated_slots_after_marker_removal_and_locale_reordering() {
    use fret_core::text::RichInlineAlt;
    let high = u64::MAX - 19;
    let other = 72;
    for slots in [
        vec![(1, 1..3)],
        vec![(1, 0..5)],
        vec![(1, 0..3), (2, 0..4)],
        vec![(2, 3..4), (1, 0..3)],
        vec![(2, 3..3)],
    ] {
        assert!(RichInlineAlt::with_slots("前X", slots).is_none());
    }
    for marker in [RichToken::PLACEHOLDER, RichToken::JOINER] {
        let text = format!("A{marker}B");
        assert!(RichInlineAlt::with_slots(&*text, [(high, 1..4)]).is_none());
        assert!(RichInlineAlt::with_slots(&*text, [(high, 0..5)]).is_none());
    }
    let (mut rich, _, _) = catalog().assemble([Inline("next"), Inline("map")]).unwrap();
    rich.inline_boxes_mut()[0].id = other;
    rich.inline_boxes_mut()[1].id = high;
    let text = format!("{}A/BC/A", RichToken::JOINED_SLOT);
    let slots = [(high, 9..10), (other, 11..13), (high, 14..15)];
    let alt = RichInlineAlt::with_slots(text, slots.clone()).unwrap();
    assert_eq!(alt.slots(), slots);
    let (mut tree, id, _) = label(TextDirection::Ltr);
    tree.set_rich_inline_text(id, rich, alt, vec![]).unwrap();
    for (key, name, expected) in [
        (high, "确认", "确认/BC/确认"),
        (other, "X", "确认/X/确认"),
        (high, "Y", "Y/X/Y"),
    ] {
        let binding = RichInlineBinding::new([16., 12.], name, icon()).unwrap();
        assert!(tree.bind_rich_inline_slot(id, key, &binding).unwrap());
        assert_eq!(
            tree.semantic_node(id).unwrap().label.as_deref(),
            Some(expected)
        );
        assert!(!tree.bind_rich_inline_slot(id, key, &binding).unwrap());
    }
}

#[test]
fn joined_boxes_appear_at_the_same_prefix_before_and_after_shaping() {
    use fret_core::text::{RevealLimit, VisibleCharsMode};
    for mode in [
        VisibleCharsMode::BeforeShaping,
        VisibleCharsMode::AfterShaping,
    ] {
        let (mut tree, id, mut cache) = label(TextDirection::Ltr);
        let (mut rich, alt, paints) = catalog()
            .assemble([Inline("map"), Text("é"), Inline("next"), Inline("enter")])
            .unwrap();
        assert_eq!(alt.slots(), &[(0, 0..3), (1, 6..10), (2, 10..15)]);
        let ids = [u64::MAX, 1, u64::MAX];
        for (slot, id) in rich.inline_boxes_mut().iter_mut().zip(ids) {
            slot.id = id;
        }
        tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
        let style = tree
            .text_style(id)
            .unwrap()
            .clone()
            .with(|s| s.visible_chars_mode = mode);
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(style))
            .unwrap();
        for (step, count) in [0, 1, 1, 2, 3].into_iter().enumerate() {
            for limit in [
                RevealLimit::Chars(step as u32),
                RevealLimit::Ratio(step as f32 / 4.),
            ] {
                tree.set_reveal_limit(id, limit).unwrap();
                layout(&mut tree, &mut cache);
                let visible: Vec<_> = cache.inline_boxes(&tree, id).map(|(id, _)| id).collect();
                assert_eq!(visible, &ids[..count], "{mode:?} {limit:?}");
            }
        }
    }
}

#[test]
fn keycaps_and_inline_and_overlay_inlays_inherit_the_live_render_mode() {
    use fret_core::text::{InlayDecoration, TextRenderMode};
    let mut catalog = catalog();
    let green = Color::from_linear(0., 1., 0., 1.);
    let blue = Color::from_linear(0., 0., 1., 1.);
    catalog.register(
        "hint",
        RichInlineBinding::new(
            [32., 18.],
            "Hint",
            RichTokenVisual::Inlay {
                label: "H".into(),
                fill: Color::BLACK,
                border: Color::BLACK,
                ink: green,
                radius: 2.,
            },
        )
        .unwrap(),
    );
    let (mut tree, id, mut cache) = label(TextDirection::Ltr);
    let (rich, alt, paints) = catalog
        .assemble([Text("Go"), Inline("enter"), Inline("hint")])
        .unwrap();
    tree.set_rich_inline_text(id, rich, alt, paints).unwrap();
    tree.update_text_decorations(id, |overlay| {
        overlay.push_inlay(InlayDecoration::new(1, "!").with(|chip| chip.ink = blue));
    });
    layout(&mut tree, &mut cache);
    let mode = TextRenderMode::PixelCrisp {
        base_ppem: 16,
        world_aa: false,
    };
    let style = tree
        .text_style(id)
        .unwrap()
        .clone()
        .with(|s| s.render_mode = mode);
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(style))
        .unwrap();
    let mut list = DrawList::new();
    extract_draw_list(&tree, id, &mut cache, &mut PaintCache::new(), 1., &mut list);
    let mut chips = Vec::new();
    for cmd in list.commands() {
        if let DrawCmd::GlyphRun { flags, color, .. } = cmd {
            assert_eq!(flags.render_mode(), mode);
            assert!(!flags.tint_color_glyphs());
            chips.push(*color);
        }
    }
    for color in [Color::WHITE, green, blue] {
        assert!(chips.contains(&color), "missing {color:?} in {chips:?}");
    }
}
