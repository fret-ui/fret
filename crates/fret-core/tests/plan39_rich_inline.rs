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
        hold: Some(HoldAction {
            texture: TextureId(3),
            uv: UvRect::FULL,
            tint: Color::WHITE,
            progress,
        }),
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
    assert_eq!(rich.text.matches(RichToken::PLACEHOLDER).count(), 4);
    assert_eq!(
        rich.inline_boxes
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
    assert_eq!(edited.inline_boxes[1].id, 1);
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
        assert_eq!(rich.inline_boxes[0].baseline, Some(baseline));
        assert_eq!(rich.inline_boxes[0].vertical_align, align);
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
    assert!(draw.commands().iter().any(|cmd| matches!(cmd, DrawCmd::Sprite { texture: TextureId(3), paint: Some(id), .. } if draw.texture_paint(*id).and_then(|paint| paint.radial_fill).is_some_and(|fill| fill.amount == 0.75))));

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
        let (index, bounds, tint) = draw
            .commands()
            .iter()
            .enumerate()
            .find_map(|(index, cmd)| match *cmd {
                DrawCmd::GlyphRun {
                    source: GlyphRunSource::Icon { bounds, .. },
                    color,
                    ..
                } => Some((index, bounds, color)),
                _ => None,
            })
            .unwrap();
        assert_eq!(tint.a, 0.625);
        if rtl {
            let DrawCmd::PushTransform(transform) = draw.commands()[index - 1] else {
                panic!("icon reflection")
            };
            let transform = draw.transform(transform).unwrap();
            assert_eq!(transform[0][0], -1.0);
            assert_eq!(transform[3][0], 2.0 * bounds.x + bounds.width);
            assert!(matches!(draw.commands()[index + 1], DrawCmd::PopTransform));
        }
    }
}
