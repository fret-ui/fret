use std::num::NonZeroU32;
use std::sync::Arc;

use font_test_data::{AHEM, NOTOSERIF_AUTOHINT_SHAPING, NOTOSERIFHEBREW_AUTOHINT_METRICS};
use fret_core::layout::{
    AvailableSpace, Direction, Display, FlexDirection, LayoutPass, Length, Position,
    ViewportMetrics,
};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::semantics::{ControlSemantics, SemanticsNode, SemanticsRole as Role};
use fret_core::text::{
    Alignment, InlineBox, LineHeight, RichText, TextEditConfig, TextLayoutCache, TextModifierRange,
    TextModifierUnit, TextOrientation, TextSpan, TextStyle, VerticalAlign, WritingMode,
};
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree, UiValue};
use fret_render::{DrawCmd, DrawList, GlyphRunSource};

fn font_cache(bytes: &[u8]) -> TextLayoutCache {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(bytes), 1);
    cache
}

fn text_node(tree: &mut UiTree, value: &str, width: f32) -> NodeId {
    tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| style.width = Length::Px(width)),
    )
}

fn solve(tree: &mut UiTree, cache: &mut TextLayoutCache) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(cache, 1.0));
}

#[test]
fn line_height_and_letter_spacing_update_measurement_and_glyph_positions() {
    let mut tree = UiTree::new();
    let node = text_node(&mut tree, "AA\nAA", 100.0);
    let mut cache = font_cache(AHEM);
    let mut draw = DrawList::new();
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs()[1].x - draw.glyphs()[0].x, 16.0);
    assert_eq!(tree.bounds(node).unwrap().height, 32.0);

    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("line-height", &UiValue::I64(24)))
    );
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("letter-spacing", &UiValue::F64(4.0)))
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut cache, 2.0));
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        2.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs()[1].x - draw.glyphs()[0].x, 20.0);
    assert_eq!(draw.glyphs()[2].y - draw.glyphs()[0].y, 24.0);
    assert_eq!(tree.bounds(node).unwrap().height, 48.0);
}

#[test]
fn italic_uses_parleys_font_synthesis_when_the_font_has_only_a_regular_face() {
    let mut cache = font_cache(ttf_noto_sans::REGULAR);
    let mut tree = UiTree::new();
    let node = text_node(&mut tree, "Aa", 100.0);
    let mut draw = DrawList::new();
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let regular = draw.glyphs()[0].key.font_id;

    assert!(tree.node_mut(node).is_ok_and(|mut node| node.apply_property("font-style", &UiValue::Str("italic".into()))));
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let italic = draw.glyphs()[0].key.font_id;
    assert_ne!(regular, italic);
    assert!(cache.font(italic).unwrap().synthesis.skew().is_some());
}

#[test]
fn tabular_nums_reaches_opentype_shaping() {
    // Give the fixture's existing ffi substitution an opt-in tnum tag.
    let mut font = NOTOSERIF_AUTOHINT_SHAPING.to_vec();
    let tag = font.windows(4).position(|bytes| bytes == b"liga").unwrap();
    font[tag..tag + 4].copy_from_slice(b"tnum");
    let mut cache = font_cache(&font);
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "ffi", 100.0));
    let mut style = TextStyle::default();
    let glyph_count = |cache: &mut TextLayoutCache, style: &TextStyle| {
        cache
            .shape_glyph_runs(
                key,
                "ffi",
                style.resolve(Direction::Ltr, None, 16.0),
                None,
                1.0,
            )
            .len()
    };
    assert_eq!(glyph_count(&mut cache, &style), 3);
    assert!(style.apply_property("font-variant-numeric", &UiValue::Str("tabular".into())));
    assert_eq!(glyph_count(&mut cache, &style), 1);
    assert!(style.apply_property("font-features", &UiValue::Str("tnum=0, ss01".into())));
    assert_eq!(glyph_count(&mut cache, &style), 3);
    assert!(style.apply_property("font-features", &UiValue::Str("tnum".into())));
    assert!(style.apply_property("font-variant-numeric", &UiValue::Str("normal".into())));
    assert_eq!(glyph_count(&mut cache, &style), 1);
    assert!(style.apply_property("font-features", &UiValue::Null));
    assert_eq!(glyph_count(&mut cache, &style), 3);
}

#[test]
fn authored_features_variation_axes_and_oblique_reach_shaping() {
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "ffi", 100.0));
    let mut style = TextStyle::default();
    let mut cache = font_cache(NOTOSERIF_AUTOHINT_SHAPING);
    let count = |cache: &mut TextLayoutCache, style: &TextStyle| {
        cache
            .shape_glyph_runs(
                key,
                "ffi",
                style.resolve(Direction::Ltr, None, 16.0),
                None,
                1.0,
            )
            .len()
    };
    assert_eq!(count(&mut cache, &style), 1);
    assert!(style.apply_property("font-features", &UiValue::Str("ss01, liga=0".into())));
    assert_eq!(count(&mut cache, &style), 3);

    let mut cache = font_cache(font_test_data::AMSTELVAR_AVAR2_A);
    let get_font = |cache: &mut TextLayoutCache, style: &TextStyle| {
        cache.shape_glyph_runs(
            key,
            "A",
            style.resolve(Direction::Ltr, None, 16.0),
            None,
            1.0,
        )[0]
        .key
        .font_id
    };
    let regular = get_font(&mut cache, &style);
    assert!(style.apply_property("font-variations", &UiValue::Str("wght 850, wdth 90".into())));
    let heavier = get_font(&mut cache, &style);
    assert_ne!(regular, heavier);
    assert_ne!(
        cache.font(regular).unwrap().normalized_coords,
        cache.font(heavier).unwrap().normalized_coords,
    );
    assert!(style.apply_property("font-style", &UiValue::Str("oblique".into())));
    assert_eq!(style.font_style, fret_core::text::FontStyle::Oblique(None));
    assert!(style.apply_property("font-style", &UiValue::Str("oblique 12deg".into())));
    assert_eq!(
        style.font_style,
        fret_core::text::FontStyle::Oblique(Some(12.0))
    );
    let slanted = get_font(&mut cache, &style);
    assert_eq!(cache.font(slanted).unwrap().synthesis.skew(), Some(12.0));
}

#[test]
fn explicit_cap_trim_sizes_flex_labels_and_does_not_create_a_viewport_that_clips_the_ink() {
    use fret_core::{
        layout::{AlignItems, FlexDirection},
        semantics::{SemanticsNode, SemanticsRole},
    };
    use fret_render::Color;

    let mut tree = UiTree::new();
    let parent = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.height = Length::Px(32.0);
            style.flex_direction = FlexDirection::Row;
            style.align_items = AlignItems::CENTER;
        }),
    );
    tree.node_mut(parent)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(SemanticsRole::Button)))
        .unwrap();
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|style| style.width = Length::Px(8.0)),
    )
    .unwrap();
    let label = tree
        .spawn_child(
            parent,
            NodeKind::Text("Hgj".into()),
            NodeStyle::default().with(|style| style.text_color = Color::WHITE),
        )
        .unwrap();
    let mut node = tree.node_mut(label).unwrap();
    assert!(node.apply_property("line-height", &UiValue::I64(30)));
    assert!(node.apply_property("wrap", &UiValue::Bool(false)));
    let mut cache = font_cache(AHEM);
    solve(&mut tree, &mut cache);
    assert!(
        tree.node_mut(label)
            .unwrap()
            .apply_property("text-box-trim", &UiValue::Str("none".into()))
    );
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(label).unwrap().height, 30.0);
    assert!(
        tree.node_mut(label)
            .unwrap()
            .apply_property("text-box-trim", &UiValue::Str("cap-alphabetic".into()))
    );
    solve(&mut tree, &mut cache);
    let bounds = tree.content_bounds(label).unwrap();
    assert!((bounds.height - 12.8).abs() <= 0.5, "{bounds:?}");
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        parent,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert!(matches!(draw.commands(), [DrawCmd::GlyphRun { .. }]));
    let cap_center = draw.glyphs()[0].y - 6.4;
    assert!((cap_center - 16.0).abs() <= 0.5, "{cap_center}");

    assert!(
        tree.node_mut(label)
            .unwrap()
            .apply_property("text-box-trim", &UiValue::Str("cap-baseline".into()))
    );
    solve(&mut tree, &mut cache);
    let baseline_height = tree.content_bounds(label).unwrap().height;
    assert!(baseline_height > bounds.height && baseline_height < 30.0);
}

#[test]
fn decorations_share_the_trimmed_origin_and_effect_passes_reuse_glyphs() {
    use fret_render::{Color, GlyphRunSource, Rect};

    let mut tree = UiTree::new();
    let mut cache = font_cache(AHEM);
    let label = text_node(&mut tree, "HH", 96.0);
    let red = Color::from_srgb8(255, 0, 0, 255);
    let blue = Color::from_srgb8(0, 0, 255, 255);
    let green = Color::from_srgb8(0, 255, 0, 255);
    let mut node = tree.node_mut(label).unwrap();
    for (name, value) in [
        ("color", UiValue::Color(Color::WHITE)),
        ("text-box-trim", UiValue::Str("cap-alphabetic".into())),
        ("font-size", UiValue::I64(20)),
        ("line-height", UiValue::I64(32)),
        ("text-shadow-offset-x", UiValue::I64(3)),
        ("text-shadow-offset-y", UiValue::I64(-2)),
        ("text-shadow-color", UiValue::Color(red)),
        ("text-stroke-width", UiValue::I64(2)),
        ("text-stroke-color", UiValue::Color(blue)),
        (
            "text-decoration",
            UiValue::Str("underline line-through overline".into()),
        ),
        ("text-decoration-color", UiValue::Color(green)),
        ("text-decoration-thickness", UiValue::I64(2)),
        ("text-underline-offset", UiValue::I64(4)),
    ] {
        assert!(node.apply_property(name, &value), "{name}");
    }
    solve(&mut tree, &mut cache);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        label,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let count = draw.glyphs().len();
    assert_eq!(count, 2);
    assert_eq!(draw.commands().len(), 6);
    for (command, (color, offset, stroke_width, tint_color_glyphs)) in draw.commands().iter().zip([
        (red, [3.0, -2.0], 0.0, true),
        (blue, [0.0; 2], 2.0, false),
        (Color::WHITE, [0.0; 2], 0.0, false),
    ]) {
        assert_eq!(
            *command,
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start: 0, count: 2 },
                color,
                offset,
                stroke_width,
                flags: fret_render::GlyphRunFlags::new(Default::default(), tint_color_glyphs),
                gradient: None,
            }
        );
    }
    let glyph = draw.glyphs()[0];
    for (command, y) in
        draw.commands()[3..]
            .iter()
            .zip([glyph.y + 4.0, glyph.y - 4.0, glyph.y - 16.0])
    {
        assert!(
            matches!(command, DrawCmd::SdfQuad { bounds, fill, .. }
            if *bounds == Rect::new(glyph.x, y, 40.0, 2.0) && *fill == green),
            "{command:?}"
        );
    }
}

#[test]
fn overlapping_rich_spans_keep_fill_and_decoration_properties_independent() {
    use fret_core::text::TextSpan;
    use fret_render::{Color, GlyphRunSource};

    let red = Color::from_srgb8(255, 0, 0, 255);
    let blue = Color::from_srgb8(0, 0, 255, 255);
    let mut tree = UiTree::new();
    let label = tree.spawn(
        NodeKind::RichText(Arc::new(RichText::new("ABCD".into()).with_spans(vec![
                TextSpan::new(0..3).with_color(Some(blue)),
                TextSpan::new(1..4).with_strikethrough(true),
                TextSpan::new(2..3).with_overline(true).with_decoration_color(Some(red)),
            ]))),
        NodeStyle::default().with(|style| style.text_color = Color::WHITE),
    );
    let mut cache = font_cache(AHEM);
    solve(&mut tree, &mut cache);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        label,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let mut fills = [Color::TRANSPARENT; 4];
    let mut strikes = Vec::new();
    let mut overline = Vec::new();
    for command in draw.commands() {
        match command {
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                color,
                ..
            } => {
                fills[*start as usize..(*start + *count) as usize].fill(*color);
            }
            DrawCmd::SdfQuad { bounds, fill, .. } if bounds.y <= 1.0 => {
                overline.push((bounds.x, *fill))
            }
            DrawCmd::SdfQuad { bounds, fill, .. } => strikes.push((bounds.x, *fill)),
            _ => {}
        }
    }
    assert_eq!(fills, [blue, blue, blue, Color::WHITE]);
    assert_eq!(strikes, [(16.0, blue), (32.0, red), (48.0, Color::WHITE)]);
    assert_eq!(overline, [(32.0, red)]);
}

#[test]
fn painting_a_rich_span_reuses_the_shape_but_changing_its_size_reshapes() {
    use fret_core::text::TextSpan;
    use fret_render::{Color, GlyphRunSource};

    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let mut rich = RichText::new("AB".into()).with_spans(vec![
        TextSpan::new(0..1)
            .with_underline(true)
            .with_link_id(Some("article".into())),
    ]);
    let node = tree.spawn(
        NodeKind::RichText(Arc::new(rich.clone())),
        NodeStyle::default(),
    );
    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    let render = |tree: &mut UiTree,
                  cache: &mut TextLayoutCache,
                  paint: &mut PaintCache,
                  draw: &mut DrawList| {
        solve(tree, cache);
        extract_draw_list(tree, node, cache, paint, 1.0, draw);
    };
    render(&mut tree, &mut cache, &mut paint, &mut draw);
    let original = draw.glyphs().to_vec();
    assert_eq!(original.len(), 2);
    let bounds = tree.bounds(node);
    cache.track_reshapes(8);

    let link = Color::from_srgb8(0, 120, 255, 255);
    let highlight = Color::from_srgb8(255, 210, 0, 255);
    let underline = Color::from_srgb8(200, 0, 100, 255);
    let span = &mut rich.spans_mut()[0];
    *span = std::mem::take(span)
        .with_color(Some(link))
        .with_background_color(Some(highlight))
        .with_decoration_color(Some(underline));
    tree.node_mut(node)
        .unwrap()
        .set_kind(NodeKind::RichText(Arc::new(rich.clone())))
        .unwrap();
    render(&mut tree, &mut cache, &mut paint, &mut draw);
    assert_eq!(cache.drain_reshapes().0.count(), 0);
    assert_eq!(draw.glyphs(), original);
    assert_eq!(tree.bounds(node), bounds);
    let commands = draw.commands();
    let bg = commands.iter().position(|cmd| matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. } if *fill == highlight && bounds.width == 16.0)).unwrap();
    let fg = commands.iter().position(|cmd| matches!(cmd, DrawCmd::GlyphRun { source: GlyphRunSource::Text { start: 0, count: 1 }, color, .. } if *color == link)).unwrap();
    let mark = commands.iter().position(|cmd| matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. } if *fill == underline && bounds.width == 16.0)).unwrap();
    assert!(bg < fg && fg < mark);

    let span = &mut rich.spans_mut()[0];
    *span = std::mem::take(span).with_size(Some(28.0));
    tree.node_mut(node)
        .unwrap()
        .set_kind(NodeKind::RichText(Arc::new(rich)))
        .unwrap();
    render(&mut tree, &mut cache, &mut paint, &mut draw);
    assert_eq!(
        cache.drain_reshapes().0.collect::<Vec<_>>(),
        [(tree.id(), node)]
    );
    assert_eq!(draw.glyphs().len(), 2);
    assert_eq!(draw.glyphs()[0].key.size_px_q4, 28 * 16);
    assert_eq!(draw.glyphs()[1].key, original[1].key);
    assert_eq!(draw.glyphs()[1].x - draw.glyphs()[0].x, 28.0);
}

#[test]
fn variant_numeric_and_line_height_multipliers_use_native_property_dispatch() {
    use fret_core::text::LineHeight;
    let mut tree = UiTree::new();
    let id = text_node(&mut tree, "00", 96.0);
    for (value, expected) in [
        (UiValue::I64(20), LineHeight::Absolute(20.0)),
        (
            UiValue::Str("1.4x".into()),
            LineHeight::FontSizeRelative(1.4),
        ),
    ] {
        assert!(
            tree.node_mut(id)
                .unwrap()
                .apply_property("line-height", &value)
        );
        assert_eq!(tree.text_style(id).unwrap().line_height, expected);
    }
    for invalid in ["NaNx", "-2x", "infx", "1.4"] {
        assert!(
            !tree
                .node_mut(id)
                .unwrap()
                .apply_property("line-height", &UiValue::Str(invalid.into()))
        );
        assert_eq!(
            tree.text_style(id).unwrap().line_height,
            LineHeight::FontSizeRelative(1.4)
        );
    }
    for (value, tabular) in [("tabular", true), ("normal", false)] {
        assert!(
            tree.node_mut(id)
                .unwrap()
                .apply_property("font-variant-numeric", &UiValue::Str(value.into()))
        );
        assert_eq!(tree.text_style(id).unwrap().tabular_nums, tabular);
    }
    assert!(
        tree.node_mut(id)
            .unwrap()
            .apply_property("line-height", &UiValue::Null)
    );
    assert_eq!(tree.text_style(id).unwrap().line_height, LineHeight::NORMAL);
}

#[test]
fn fractional_glyph_advances_survive_vertical_metric_quantization() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let id = text_node(&mut tree, "AAA", 120.0);
    let size = 16.25;
    let scale = 1.5;
    let style = TextStyle::default().with(|s| s.font_size = Length::Px(size));
    let glyphs = cache.shape_glyph_runs(
        (tree.id(), id),
        "AAA",
        style.resolve(Direction::Ltr, None, 16.0),
        None,
        scale,
    );
    let advance = (glyphs[1].x - glyphs[0].x) * scale;
    assert_eq!(advance, size * scale);
    assert_ne!(advance.fract(), 0.0);
    assert_eq!((glyphs[0].y * scale).fract(), 0.0);
}

#[test]
fn nowrap_ellipsis_uses_the_width_and_preserves_cached_glyphs_across_probes() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "ABCDE", 52.0));
    let mut style = TextStyle::default().with(|style| style.wrap = false);
    assert!(style.apply_property("text-overflow", &UiValue::Str("ellipsis".into())));
    let style = style.resolve(Direction::Ltr, None, 16.0);
    let expected = cache
        .shape_glyph_runs(key, "AB…", style, None, 1.0)
        .to_vec();
    assert_eq!(expected.len(), 3);
    assert_eq!(
        cache.shape_glyph_runs(key, "ABCDE", style, Some(52.0), 1.0),
        expected
    );
    assert!(cache.glyphs(key, "ABCDE", style, Some(80.0), 1.0).is_none());
    assert_eq!(
        cache
            .measure_intrinsic(key, "ABCDE", style, AvailableSpace::MaxContent, 1.0)
            .0,
        80.0
    );
    assert_eq!(
        cache.glyphs(key, "ABCDE", style, Some(52.0), 1.0),
        Some(expected.as_slice())
    );
    assert_eq!(
        cache
            .shape_glyph_runs(key, "ABCDE", style, Some(80.0), 1.0)
            .len(),
        5
    );
    assert!(
        cache
            .shape_glyph_runs(key, "ABCDE", style, Some(4.0), 1.0)
            .is_empty()
    );
}

#[test]
fn max_lines_limits_height_and_paint_while_semantics_keep_all_lines() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let node = text_node(&mut tree, "AA AA AA AA", 52.0);
    let mut draw = DrawList::new();
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("line-height", &UiValue::I64(20)))
    );
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("max-lines", &UiValue::I64(2)))
    );
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(tree.bounds(node).unwrap().height, 40.0);
    let glyphs = draw.glyphs().to_vec();

    assert!(tree.node_mut(node).is_ok_and(|mut node| {
        node.apply_property("text-overflow", &UiValue::Str("ellipsis".into()))
    }));
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(tree.bounds(node).unwrap().height, 40.0);
    let plain = TextStyle::default();
    let marker = cache.shape_glyph_runs(
        (tree.id(), node),
        "…",
        plain.resolve(Direction::Ltr, None, 16.0),
        None,
        1.0,
    )[0];
    assert_ne!(glyphs.last().unwrap().key, marker.key);
    assert_eq!(draw.glyphs().last().unwrap().key, marker.key);
    assert_eq!(draw.glyphs().last().unwrap().y - draw.glyphs()[0].y, 20.0);
    let lines: Vec<_> = cache.semantic_lines(&tree, node).collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines.last().unwrap().0.end, "AA AA AA AA".len());

    tree.set_text_selectable(node, true);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs().len(), "AA AA AA AA".len());
    assert!(
        draw.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::PushClip(_)))
    );
    tree.set_text_selectable(node, false);

    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("max-lines", &UiValue::Null))
    );
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(tree.bounds(node).unwrap().height, 80.0);
    assert!(draw.glyphs().iter().all(|glyph| glyph.key != marker.key));

    tree.node_mut(node)
        .and_then(|mut node| node.set_kind(NodeKind::Text("AA\n".into())))
        .unwrap();
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("max-lines", &UiValue::I64(1)))
    );
    solve(&mut tree, &mut cache);
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(tree.bounds(node).unwrap().height, 20.0);
    assert!(draw.glyphs().iter().all(|glyph| glyph.key != marker.key));
}

#[test]
fn bidi_ellipsis_cuts_the_visual_end_of_a_mixed_line() {
    let mut cache = font_cache(AHEM);
    assert_eq!(
        cache.register_font_bytes(NOTOSERIFHEBREW_AUTOHINT_METRICS),
        1
    );
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "א 123456", 64.0));
    let mut style = TextStyle::default().with(|style| {
        style.wrap = false;
        style.direction = fret_core::text::TextDirection::Auto;
    });
    assert!(style.apply_property("text-overflow", &UiValue::Str("ellipsis".into())));
    let style = style.resolve(Direction::Ltr, None, 16.0);
    let marker = cache.shape_glyph_runs(key, "…", style, None, 1.0)[0].key;
    let full = cache
        .shape_glyph_runs(key, "א 123456", style, None, 1.0)
        .to_vec();
    let short = cache.shape_glyph_runs(key, "א 123456", style, Some(64.0), 1.0);
    assert_eq!(short[0].key, marker);
    assert!(short.len() > 3 && short.len() < full.len());
    assert!(
        short[1..]
            .iter()
            .map(|glyph| glyph.key)
            .eq(full[full.len() - short.len() + 1..]
                .iter()
                .map(|glyph| glyph.key))
    );
    assert!(short[0].x >= 0.0 && short[0].x < short[1].x);
}

#[test]
fn ellipsis_keeps_or_drops_a_whole_shaped_ligature() {
    let mut cache = font_cache(NOTOSERIF_AUTOHINT_SHAPING);
    assert_eq!(cache.register_font_bytes(AHEM), 1);
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "ffiHH", 30.0));
    let mut style = TextStyle::default().with(|style| style.wrap = false);
    assert!(style.apply_property("text-overflow", &UiValue::Str("ellipsis".into())));
    let style = style.resolve(Direction::Ltr, None, 16.0);
    let ligature = cache.shape_glyph_runs(key, "ffi", style, None, 1.0);
    assert_eq!(ligature.len(), 1);
    let ligature = ligature[0].key;
    let marker = cache.shape_glyph_runs(key, "…", style, None, 1.0)[0].key;
    let short = cache.shape_glyph_runs(key, "ffiHH", style, Some(28.0), 1.0);
    assert!(short.iter().map(|glyph| glyph.key).eq([marker]));
    let wide = cache.shape_glyph_runs(key, "ffiHH", style, Some(34.0), 1.0);
    assert!(wide.iter().map(|glyph| glyph.key).eq([ligature, marker]));
}

#[test]
fn ellipsis_preserves_the_position_of_visible_inline_boxes() {
    let mut tree = UiTree::new();
    let value = "A\u{fffc}BCD";
    let node = tree.spawn(
        NodeKind::RichText(Arc::new(RichText::new(value.into()).with_inline_boxes(
            vec![InlineBox {
                id: 42,
                index: 1,
                width: 10.0,
                height: 10.0,
                baseline: None,
                vertical_align: VerticalAlign::default(),
            }],
        ))),
        NodeStyle::default().with(|style| style.width = Length::Px(42.0)),
    );
    let mut cache = font_cache(AHEM);
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("wrap", &UiValue::Bool(false)))
    );
    assert!(tree.node_mut(node).is_ok_and(|mut node| {
        node.apply_property("text-overflow", &UiValue::Str("ellipsis".into()))
    }));
    solve(&mut tree, &mut cache);
    let boxes: Vec<_> = cache.inline_boxes(&tree, node).collect();
    let [(id, bounds)] = boxes.as_slice() else {
        panic!("expected one inline box")
    };
    assert_eq!((*id, bounds.x, bounds.width), (42, 16.0, 10.0));
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs().len(), 2);
    assert_eq!(draw.glyphs()[1].x, bounds.x + bounds.width);

    tree.node_mut(node)
        .and_then(|mut node| node.edit_style(|style| style.width = Length::Px(41.0)))
        .unwrap();
    solve(&mut tree, &mut cache);
    assert!(cache.inline_boxes(&tree, node).next().is_none());
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs().len(), 2);
    assert_eq!(draw.glyphs()[1].x, 16.0);
    assert_eq!(
        cache.semantic_lines(&tree, node).next().unwrap().0,
        0..value.len()
    );
}

#[test]
fn multiline_editor_still_paints_and_positions_the_caret_in_full_text() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let value = "AA AA AA";
    let node = text_node(&mut tree, value, 52.0);
    tree.node_mut(node)
        .and_then(|mut node| node.edit_style(|style| style.focus_mode = fret_core::FocusMode::All))
        .unwrap();
    tree.set_text_input(
        node,
        Some(TextEditConfig::default().with(|config| config.multiline = true)),
    );
    assert!(tree.node_mut(node).is_ok_and(|mut node| {
        node.apply_property("text-overflow", &UiValue::Str("ellipsis".into()))
    }));
    assert!(
        tree.node_mut(node)
            .is_ok_and(|mut node| node.apply_property("max-lines", &UiValue::I64(1)))
    );
    assert!(tree.set_focus_in(node, node));
    solve(&mut tree, &mut cache);
    let bounds = tree.bounds(node).unwrap();
    let caret = tree.ime_query(node, &mut cache).unwrap().cursor_area();
    assert!(caret.y >= bounds.y && caret.y + caret.height <= bounds.y + bounds.height);
    assert_eq!(tree.text_edit(node).unwrap().draft(), value);
    assert_eq!(cache.semantic_lines(&tree, node).count(), 3);

    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs().len(), value.len());
}

#[test]
fn clip_reveal_keeps_wrapped_glyph_positions_and_clips_the_revealed_axis() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let node = text_node(&mut tree, "AAAA AAAA AAAA", 160.0);
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    solve(&mut tree, &mut cache);
    extract_draw_list(&tree, node, &mut cache, &mut paint, 1.0, &mut draw);
    let positions = |draw: &DrawList| {
        draw.glyphs()
            .iter()
            .map(|glyph| [glyph.x, glyph.y])
            .collect::<Vec<_>>()
    };
    let expanded = positions(&draw);
    assert!(expanded.iter().any(|[x, _]| *x >= 80.0));
    assert!(expanded.iter().any(|[_, y]| *y > expanded[0][1]));

    assert!(
        tree.node_mut(node)
            .unwrap()
            .apply_property("reveal-width", &UiValue::F64(0.5))
    );
    solve(&mut tree, &mut cache);
    extract_draw_list(&tree, node, &mut cache, &mut paint, 1.0, &mut draw);
    assert_eq!(tree.bounds(node).unwrap().width, 80.0);
    assert_eq!(positions(&draw), expanded);
    assert!(
        matches!(draw.commands().first(), Some(DrawCmd::PushClip(fret_render::ClipShape::Box(clip)))
        if clip.resolve(None).contains([79.0, 100.0]) && !clip.resolve(None).contains([81.0, 10.0]))
    );
}

#[test]
fn single_line_display_text_self_clips_with_or_without_ellipsis() {
    use fret_core::text::TextOverflow;
    use fret_render::{BorderWidths, ClipShape};

    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Text("ABCDEF".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(54.0);
            style.height = Length::Px(26.0);
            style.border_width = 2.0;
        }),
    );
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    for (overflow, glyph_count) in [(TextOverflow::Clip, 6), (TextOverflow::Ellipsis, 3)] {
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|style| {
                style.wrap = false;
                style.text_overflow = overflow;
            })))
            .unwrap();
        solve(&mut tree, &mut cache);
        extract_draw_list(&tree, node, &mut cache, &mut paint, 1.0, &mut draw);
        let expected = ClipShape::padding_box(
            tree.bounds(node).unwrap(),
            Default::default(),
            BorderWidths::all(2.0),
            [true; 2],
        );
        assert_eq!(draw.glyphs().len(), glyph_count);
        assert!(matches!(
            draw.commands(),
            [DrawCmd::PushClip(clip), DrawCmd::GlyphRun { .. }, DrawCmd::PopClip] if *clip == expected
        ));
    }

    // Non-overflowing single-line display labels stay on the zero-clip fast path.
    let short = tree.spawn(
        NodeKind::Text("A".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(54.0);
            style.height = Length::Px(26.0);
        }),
    );
    tree.node_mut(short)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|style| {
            style.wrap = false;
        })))
        .unwrap();
    solve(&mut tree, &mut cache);
    extract_draw_list(&tree, short, &mut cache, &mut paint, 1.0, &mut draw);
    assert!(matches!(draw.commands(), [DrawCmd::GlyphRun { .. }]));
}

#[test]
fn selectable_multiline_prose_keeps_visible_overflow_even_with_a_selection() {
    use fret_core::layout::EdgeInsets;

    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Text("AA\nAA\nAA".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(54.0);
            style.height = Length::Px(26.0);
            style.padding = EdgeInsets::all(Length::Px(4.0));
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    tree.set_text_selectable(node, true);
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    for focused in [false, true] {
        if focused {
            assert!(tree.set_focus_in(node, node));
            assert!(tree.set_text_selection_utf16(node, [0, 2]));
        }
        solve(&mut tree, &mut cache);
        extract_draw_list(&tree, node, &mut cache, &mut paint, 1.0, &mut draw);
        assert_eq!(draw.glyphs().len(), 6);
        assert!(draw.glyphs().last().unwrap().y > tree.bounds(node).unwrap().height);
        assert!(
            !draw
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::PushClip(_)))
        );
        assert_eq!(
            draw.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. })),
            focused
        );
    }
}

#[test]
fn plain_and_rich_leaf_glyphs_respect_axis_overflow() {
    use fret_core::layout::Overflow;
    let mut cache = font_cache(AHEM);
    for kind in [
        NodeKind::Text("ABCDEF".into()),
        NodeKind::RichText(Arc::new(RichText::new("ABCDEF".into()))),
    ] {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            kind,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(24.0);
                s.height = Length::Px(16.0);
                s.overflow_x = Overflow::Clip;
            }),
        );
        assert!(
            tree.node_mut(node)
                .is_ok_and(|mut node| node.apply_property("wrap", &UiValue::Bool(false)))
        );
        solve(&mut tree, &mut cache);
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert_eq!(draw.glyphs().len(), 6);
        assert!(
            matches!(draw.commands(), [DrawCmd::PushClip(fret_render::ClipShape::Box(clip)), DrawCmd::GlyphRun { .. }, DrawCmd::PopClip] if !clip.resolve(None).contains([24.1, 8.0]) && clip.resolve(None).contains([23.9, 25.0]) && !clip.bounds.contains(23.9, 25.0))
        );
    }
}

#[test]
fn long_text_in_a_54px_leaf_clips_to_its_own_padding_box() {
    use fret_core::layout::Overflow;
    use fret_render::{BorderWidths, ClipShape};

    let mut cache = font_cache(AHEM);
    for (horizontal, vertical, clip_children) in [
        (Overflow::Clip, Overflow::Visible, false),
        (Overflow::Hidden, Overflow::Visible, false),
        (Overflow::Scroll, Overflow::Visible, false),
        (Overflow::Visible, Overflow::Hidden, false),
        (Overflow::Visible, Overflow::Visible, true),
    ] {
        let mut tree = UiTree::new();
        let field = tree.spawn(
            NodeKind::Text("ABCDEFGHIJKLMNOPQRSTUVWXYZ".into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(54.0);
                style.height = Length::Px(26.0);
                style.border_width = 2.0;
                style.overflow_x = horizontal;
                style.overflow_y = vertical;
                style.clip_children = clip_children;
            }),
        );
        assert!(
            tree.node_mut(field)
                .unwrap()
                .apply_property("wrap", &false.into())
        );
        solve(&mut tree, &mut cache);
        let bounds = tree.bounds(field).unwrap();
        assert_eq!(bounds.width, 54.0);
        let axes =
            [horizontal, vertical].map(|overflow| clip_children || overflow != Overflow::Visible);
        let expected =
            ClipShape::padding_box(bounds, Default::default(), BorderWidths::all(2.0), axes);
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            field,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert_eq!(draw.glyphs().len(), 26);
        assert!(matches!(
            draw.commands(),
            [DrawCmd::PushClip(clip), DrawCmd::GlyphRun { .. }, DrawCmd::PopClip] if *clip == expected
        ));
    }
}

fn composite_label() -> (UiTree, NodeId, NodeId, NodeId) {
    use fret_core::layout::AlignItems;
    let mut tree = UiTree::new();
    let horizontal = NodeStyle::default().with(|style| {
        style.flex_direction = FlexDirection::Row;
        style.align_items = AlignItems::CENTER;
    });
    let parent = tree.spawn(
        NodeKind::Box,
        horizontal.clone().with(|style| {
            style.width = Length::Px(160.0);
            style.height = Length::Px(40.0);
        }),
    );
    let row = tree.spawn_child(parent, NodeKind::Box, horizontal).unwrap();
    let label = tree
        .spawn_child(row, NodeKind::Text("Hgj".into()), NodeStyle::default())
        .unwrap();
    size_label(&mut tree, label);
    (tree, parent, row, label)
}

fn size_label(tree: &mut UiTree, label: NodeId) {
    // A 15px Ahem run has a 12px cap, so both edges land on physical pixels.
    assert!(
        tree.node_mut(label)
            .unwrap()
            .apply_property("font-size", &UiValue::I64(15))
    );
    assert!(
        tree.node_mut(label)
            .unwrap()
            .apply_property("line-height", &UiValue::I64(30))
    );
}

fn set_role(tree: &mut UiTree, id: NodeId, role: Role) {
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(role)))
        .unwrap();
}

fn assert_optical_label(
    tree: &mut UiTree,
    cache: &mut TextLayoutCache,
    parent: NodeId,
    label: NodeId,
) {
    solve(tree, cache);
    let bounds = tree.bounds(parent).unwrap();
    let mut draw = DrawList::new();
    extract_draw_list(tree, parent, cache, &mut PaintCache::new(), 1.0, &mut draw);
    let baseline = draw.glyphs()[0].y;
    let top = baseline - 12.0 - bounds.y;
    let bottom = bounds.y + bounds.height - baseline;
    assert!((top - bottom).abs() <= 0.5, "{top} vs {bottom}");
    assert!((tree.bounds(label).unwrap().height - 12.0).abs() <= 0.5);
}

#[test]
fn authored_button_centers_nested_text_after_attachment_and_reparenting() {
    let (mut tree, parent, row, label) = composite_label();
    let mut cache = font_cache(AHEM);
    let plain = tree.spawn(NodeKind::Box, NodeStyle::default());
    set_role(&mut tree, row, Role::Box);
    set_role(&mut tree, label, Role::Text);
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(label).unwrap().height, 30.0);
    set_role(&mut tree, parent, Role::Button);
    assert_optical_label(&mut tree, &mut cache, parent, label);
    tree.append_child(plain, row).unwrap();
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(label).unwrap().height, 30.0);
    tree.append_child(parent, row).unwrap();
    assert_optical_label(&mut tree, &mut cache, parent, label);
    set_role(&mut tree, parent, Role::Auto);
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(label).unwrap().height, 30.0);
}

#[test]
fn controller_roles_remeasure_existing_labels_on_attach_and_detach() {
    let (mut tree, parent, _, label) = composite_label();
    let mut cache = font_cache(AHEM);
    set_role(&mut tree, parent, Role::Group);
    for role in [
        Role::Button,
        Role::Tab,
        Role::MenuItem,
        Role::MenuItemRadio,
        Role::MenuItemCheckBox,
        Role::Option,
        Role::CheckBox,
        Role::Switch,
        Role::RadioButton,
        Role::Link,
    ] {
        tree.set_control_semantics(
            parent,
            Some(ControlSemantics::default().with(|semantics| semantics.role = role)),
        );
        assert_optical_label(&mut tree, &mut cache, parent, label);
        tree.set_control_semantics(parent, None);
        solve(&mut tree, &mut cache);
        assert_eq!(tree.bounds(label).unwrap().height, 30.0, "{role:?}");
    }
}

#[test]
fn semantic_containers_block_outer_controls_but_allow_inner_buttons() {
    let (mut tree, parent, row, label) = composite_label();
    let mut cache = font_cache(AHEM);
    set_role(&mut tree, parent, Role::Button);
    for role in [
        Role::Dialog,
        Role::AlertDialog,
        Role::Region,
        Role::TabPanel,
        Role::ScrollView,
        Role::ListBox,
        Role::Menu,
        Role::Form,
        Role::Toolbar,
        Role::Status,
        Role::Tree,
        Role::Table,
    ] {
        set_role(&mut tree, row, role);
        solve(&mut tree, &mut cache);
        assert_eq!(tree.bounds(label).unwrap().height, 30.0, "{role:?}");
        set_role(&mut tree, row, Role::Auto);
        assert_optical_label(&mut tree, &mut cache, parent, label);
    }
    set_role(&mut tree, parent, Role::Dialog);
    set_role(&mut tree, row, Role::Button);
    assert_optical_label(&mut tree, &mut cache, parent, label);
}

#[test]
fn wrapped_choice_labels_keep_full_lines_and_indicators_keep_their_extent() {
    let (mut tree, parent, row, label) = composite_label();
    let indicator = tree
        .spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(16.0);
                style.height = Length::Px(16.0);
            }),
        )
        .unwrap();
    let mut cache = font_cache(AHEM);
    for role in [
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::Switch,
    ] {
        set_role(&mut tree, parent, role);
        tree.set_text_authoritative(label, "Hgj").unwrap();
        assert_optical_label(&mut tree, &mut cache, parent, label);
        tree.set_text_authoritative(label, "Hgj\nHgj").unwrap();
        solve(&mut tree, &mut cache);
        assert_eq!(tree.bounds(label).unwrap().height, 60.0);
        assert_eq!(tree.bounds(indicator).unwrap().height, 16.0);
    }
}

#[test]
fn option_title_and_multiline_description_measure_independently() {
    let (mut tree, parent, row, label) = composite_label();
    let column = tree
        .spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.flex_direction = FlexDirection::Column;
            }),
        )
        .unwrap();
    tree.append_child(column, label).unwrap();
    let detail = tree
        .spawn_child(column, NodeKind::Text("A\nB".into()), NodeStyle::default())
        .unwrap();
    let mut cache = font_cache(AHEM);
    solve(&mut tree, &mut cache);
    let full = tree.bounds(detail).unwrap().height;
    for role in [Role::MenuItem, Role::Option] {
        set_role(&mut tree, parent, role);
        solve(&mut tree, &mut cache);
        let title = tree.bounds(label).unwrap();
        let description = tree.bounds(detail).unwrap();
        assert_eq!(title.height, 30.0);
        assert_eq!(description.height, full);
        assert!(description.y >= title.y + title.height - 0.01);
        for (trim, height) in [("cap-alphabetic", 12.0), ("cap-baseline", 22.5)] {
            assert!(
                tree.node_mut(label)
                    .unwrap()
                    .apply_property("text-box-trim", &UiValue::Str(trim.into()))
            );
            solve(&mut tree, &mut cache);
            assert!((tree.bounds(label).unwrap().height - height).abs() <= 0.5);
            assert_eq!(tree.bounds(detail).unwrap().height, full);
        }
        assert!(
            tree.node_mut(label)
                .unwrap()
                .apply_property("text-box-trim", &UiValue::Null)
        );
    }
}

fn assert_label_height(tree: &mut UiTree, cache: &mut TextLayoutCache, label: NodeId, height: f32) {
    solve(tree, cache);
    assert_eq!(tree.bounds(label).unwrap().height, height);
    tree.clear_dirty();
}

#[test]
fn stacked_control_labels_keep_natural_lines_when_the_detail_wraps() {
    for role in [Role::Button, Role::Option, Role::MenuItem] {
        let (mut tree, parent, column, label) = composite_label();
        tree.node_mut(parent)
            .unwrap()
            .edit_style(|s| s.height = Length::Px(100.0))
            .unwrap();
        tree.node_mut(column)
            .unwrap()
            .edit_style(|s| s.flex_direction = FlexDirection::Column)
            .unwrap();
        set_role(&mut tree, parent, role);
        let detail = tree
            .spawn_child(
                column,
                NodeKind::Text("gyp gyp".into()),
                NodeStyle::default(),
            )
            .unwrap();
        size_label(&mut tree, detail);
        let mut cache = font_cache(AHEM);
        for (width, height) in [(120., 30.), (60., 60.), (120., 30.)] {
            tree.node_mut(detail)
                .unwrap()
                .edit_style(|s| s.width = Length::Px(width))
                .unwrap();
            assert_label_height(&mut tree, &mut cache, label, 30.);
            let description = tree.bounds(detail).unwrap();
            assert_eq!(description.height, height);
            assert_eq!(description.y - tree.bounds(label).unwrap().y, 30.);
        }
    }
}

#[test]
fn vertical_control_remeasures_surviving_label_on_flow_changes() {
    let (mut tree, _, column, label) = composite_label();
    set_role(&mut tree, column, Role::Button);
    tree.node_mut(column)
        .unwrap()
        .edit_style(|s| s.flex_direction = FlexDirection::Column)
        .unwrap();
    let mut cache = font_cache(AHEM);
    let mut check =
        |tree: &mut UiTree, height| assert_label_height(tree, &mut cache, label, height);
    check(&mut tree, 12.);
    let other = tree
        .spawn_child(column, NodeKind::Box, NodeStyle::default())
        .unwrap();
    check(&mut tree, 30.);
    tree.reorder_children(column, &[other, label]).unwrap();
    check(&mut tree, 30.);
    for (display, height) in [(Display::None, 12.), (Display::Flex, 30.)] {
        tree.node_mut(other)
            .unwrap()
            .edit_style(|s| s.display = display)
            .unwrap();
        check(&mut tree, height);
    }
    for (position, height) in [(Position::Absolute, 12.), (Position::Relative, 30.)] {
        tree.node_mut(other)
            .unwrap()
            .edit_style(|s| s.position = position)
            .unwrap();
        check(&mut tree, height);
    }
    for (direction, height) in [
        (FlexDirection::Row, 12.),
        (FlexDirection::ColumnReverse, 30.),
    ] {
        tree.node_mut(column)
            .unwrap()
            .edit_style(|s| s.flex_direction = direction)
            .unwrap();
        check(&mut tree, height);
    }
    assert!(tree.reserve_exit_snapshots(1));
    let ticket = tree.begin_exit_snapshot(other, 1).unwrap();
    check(&mut tree, 12.);
    assert!(tree.cancel_exit_snapshot(ticket));
    check(&mut tree, 30.);
    assert!(tree.remove_subtree(other));
    check(&mut tree, 12.);
}

#[test]
fn contents_changes_and_reparenting_remeasure_both_columns() {
    let (mut tree, parent, left, label) = composite_label();
    set_role(&mut tree, parent, Role::Button);
    tree.node_mut(left)
        .unwrap()
        .edit_style(|s| s.flex_direction = FlexDirection::Column)
        .unwrap();
    let right = tree
        .spawn_child(parent, NodeKind::Box, tree.style(left).unwrap())
        .unwrap();
    let peer = tree
        .spawn_child(right, NodeKind::Text("gyp".into()), NodeStyle::default())
        .unwrap();
    size_label(&mut tree, peer);
    let contents = NodeStyle::default().with(|s| s.display = Display::Contents);
    let wrapper = tree
        .spawn_child(left, NodeKind::Box, contents.clone())
        .unwrap();
    let inner = tree.spawn_child(wrapper, NodeKind::Box, contents).unwrap();
    let mut cache = font_cache(AHEM);
    let mut check = |tree: &mut UiTree, a, b| {
        assert_label_height(tree, &mut cache, label, a);
        assert_eq!(tree.bounds(peer).unwrap().height, b);
    };
    check(&mut tree, 12., 12.);
    let other = tree
        .spawn_child(inner, NodeKind::Box, NodeStyle::default())
        .unwrap();
    check(&mut tree, 30., 12.);
    tree.set_control_hidden(other, true);
    check(&mut tree, 12., 12.);
    tree.set_control_hidden(other, false);
    check(&mut tree, 30., 12.);
    tree.append_child(right, wrapper).unwrap();
    check(&mut tree, 12., 30.);
    tree.remove_child_subtrees(inner, &[other]).unwrap();
    check(&mut tree, 12., 12.);
}

#[test]
fn queried_visibility_and_flow_axis_update_trim_in_the_same_pass() {
    use fret_core::layout::{
        ContainerBreakpoint, ContainerComparison, ContainerPredicate, ContainerQueryLayout,
        ContainerQueryRule, ContainerQueryScope, LayoutAxis,
    };
    use fret_core::runtime::DisplayMode;
    let (mut tree, parent, column, label) = composite_label();
    set_role(&mut tree, parent, Role::Button);
    tree.node_mut(column)
        .unwrap()
        .edit_style(|s| s.flex_direction = FlexDirection::Column)
        .unwrap();
    let other = tree
        .spawn_child(column, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mut layout = ContainerQueryLayout::default();
    layout.display = Some(DisplayMode::None);
    let scope = |target, layout| {
        Some(ContainerQueryScope::new(
            vec![ContainerBreakpoint::new(
                ContainerPredicate::new(LayoutAxis::X, ContainerComparison::AtLeast, 150.),
                None,
            )],
            vec![ContainerQueryRule::new(0, target, 0, layout)],
        ))
    };
    tree.set_container_query_scope(parent, scope(other, layout))
        .unwrap();
    let mut cache = font_cache(AHEM);
    for (width, height) in [(140., 30.), (160., 12.), (140., 30.)] {
        tree.node_mut(parent)
            .unwrap()
            .edit_style(|s| s.width = Length::Px(width))
            .unwrap();
        assert_label_height(&mut tree, &mut cache, label, height);
    }
    tree.node_mut(column)
        .unwrap()
        .edit_style(|s| s.topology = Some(fret_core::layout::ContainerTopology::Flow))
        .unwrap();
    let mut layout = ContainerQueryLayout::default();
    layout.flow_axis = Some(LayoutAxis::Y);
    tree.set_container_query_scope(parent, scope(column, layout))
        .unwrap();
    for (width, height) in [(160., 30.), (140., 12.), (160., 30.)] {
        tree.node_mut(parent)
            .unwrap()
            .edit_style(|s| s.width = Length::Px(width))
            .unwrap();
        assert_label_height(&mut tree, &mut cache, label, height);
    }
}

#[test]
fn icon_row_and_single_child_column_preserve_optical_label() {
    let (mut tree, parent, row, label) = composite_label();
    tree.spawn_child(
        row,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(16.);
            s.height = Length::Px(16.);
        }),
    )
    .unwrap();
    let column = tree
        .spawn_child(
            row,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.flex_direction = FlexDirection::Column),
        )
        .unwrap();
    tree.append_child(column, label).unwrap();
    let mut cache = font_cache(AHEM);
    for role in [Role::Button, Role::CheckBox, Role::Tab] {
        set_role(&mut tree, parent, role);
        assert_optical_label(&mut tree, &mut cache, parent, label);
    }
}

#[test]
fn clipped_tab_labels_preserve_single_line_ink_and_the_horizontal_scissor() {
    use fret_core::{layout::Overflow, runtime::TextLeafPayload};
    use fret_render::ClipShape;

    for (role, overflow) in [
        (Role::Tab, Overflow::Clip),
        (Role::Button, Overflow::Hidden),
    ] {
        let (mut tree, parent, _, label) = composite_label();
        set_role(&mut tree, parent, role);
        tree.set_text_authoritative(label, "Material graph")
            .unwrap();
        let mut cache = font_cache(AHEM);
        let mut draw = DrawList::new();
        let mut paint = PaintCache::new();
        assert!(tree.set_node_text_leaf_options(
            label,
            TextLeafPayload::default().with(|payload| {
                payload.truncate = true;
                payload.max_lines = std::num::NonZeroU16::new(1);
            })
        ));
        assert!(
            tree.node_mut(label)
                .unwrap()
                .apply_property("wrap", &false.into())
        );
        for width in [224.0, 90.0] {
            let mut node = tree.node_mut(label).unwrap();
            node.set_style(NodeStyle::default().with(|s| {
                s.width = Length::Px(width);
                s.overflow_x = overflow;
                s.overflow_y = overflow;
            }))
            .unwrap();
            solve(&mut tree, &mut cache);
            extract_draw_list(&tree, parent, &mut cache, &mut paint, 1.0, &mut draw);
            let label_box = tree.content_bounds(label).unwrap();
            let control = tree.bounds(parent).unwrap();
            let baseline = draw.glyphs()[0].y;
            assert!((baseline - 6.0 - control.y - control.height / 2.0).abs() <= 0.5);
            let Some(DrawCmd::PushClip(ClipShape::Box(clip))) = draw.commands().first() else {
                panic!("missing leaf scissor: {:?}", draw.commands());
            };
            let contour = clip.resolve(None);
            let x = label_box.x + 1.0;
            assert!(contour.contains([x, baseline + 2.5]), "{clip:?}");
            assert!(contour.contains([x, baseline - 13.0]), "{clip:?}");
            assert!(!contour.contains([label_box.x - 0.1, baseline]));
            assert!(!contour.contains([label_box.x + label_box.width + 0.1, baseline]));
            assert!((clip.bounds.height - 30.0).abs() <= 0.5, "{clip:?}");
        }
    }
}

#[test]
fn cap_baseline_restores_the_top_but_never_enlarges_a_multiline_or_short_viewport() {
    use fret_core::layout::Overflow;
    use fret_render::ClipShape;

    let mut cache = font_cache(AHEM);
    for (caption, height, expand) in [
        ("Ágj", Length::Auto, true),
        ("Ágj", Length::Px(8.0), false),
        ("Ágj\nÁgj", Length::Px(32.0), false),
    ] {
        let mut tree = UiTree::new();
        let label = tree.spawn(
            NodeKind::Text(caption.into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = height;
                style.overflow_y = Overflow::Clip;
            }),
        );
        let mut node = tree.node_mut(label).unwrap();
        assert!(node.apply_property("line-height", &UiValue::I64(30)));
        assert!(node.apply_property("text-box-trim", &UiValue::Str("cap-baseline".into())));
        solve(&mut tree, &mut cache);
        let bounds = tree.bounds(label).unwrap();
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            label,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        let Some(DrawCmd::PushClip(ClipShape::Box(clip))) = draw.commands().first() else {
            panic!("missing vertical scissor");
        };
        if expand {
            assert!(clip.bounds.y < bounds.y);
            assert!((clip.bounds.height - 30.0).abs() <= 0.5, "{clip:?}");
        } else {
            assert_eq!(clip.bounds, bounds);
        }
    }
}

#[test]
fn leaf_roles_remeasure_and_reposition_under_an_optical_owner() {
    let (mut tree, parent, _, label) = composite_label();
    set_role(&mut tree, parent, Role::Button);
    let mut cache = font_cache(AHEM);
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let mut check = |tree: &mut UiTree, optical: bool| {
        solve(tree, &mut cache);
        extract_draw_list(tree, parent, &mut cache, &mut paint, 1.0, &mut draw);
        let bounds = tree.bounds(label).unwrap();
        let baseline = draw.glyphs()[0].y - bounds.y;
        assert_eq!(bounds.height, if optical { 12.0 } else { 30.0 });
        assert!(
            (baseline - if optical { 12.0 } else { 19.5 }).abs() <= 0.5,
            "{baseline}"
        );
        tree.clear_dirty();
    };
    for boundary in [Role::Group, Role::Status] {
        set_role(&mut tree, label, Role::Text);
        check(&mut tree, true);
        for role in [Some(boundary), Some(Role::Text), Some(boundary), None] {
            tree.set_control_semantics(
                label,
                role.map(|role| {
                    ControlSemantics::default().with(|semantics| semantics.role = role)
                }),
            );
            check(&mut tree, role != Some(boundary));
        }
        set_role(&mut tree, label, boundary);
        check(&mut tree, false);
        tree.set_control_semantics(
            label,
            Some(ControlSemantics::default().with(|semantics| semantics.role = Role::Text)),
        );
        check(&mut tree, true);
        tree.set_control_semantics(label, None);
        check(&mut tree, false);
        set_role(&mut tree, label, Role::Text);
        check(&mut tree, true);
    }
}

#[test]
fn inherited_trim_and_own_center_alignment_change_independently() {
    let (mut tree, parent, _, label) = composite_label();
    set_role(&mut tree, parent, Role::Button);
    set_role(&mut tree, label, Role::Text);
    tree.node_mut(label)
        .unwrap()
        .edit_style(|s| s.height = Length::Px(32.0))
        .unwrap();
    let mut cache = font_cache(AHEM);
    let mut draw = DrawList::new();
    for (role, baseline) in [(None, 12.0), (Some(Role::Button), 22.0), (None, 12.0)] {
        tree.set_control_semantics(
            label,
            role.map(|role| ControlSemantics::default().with(|semantics| semantics.role = role)),
        );
        solve(&mut tree, &mut cache);
        extract_draw_list(
            &tree,
            parent,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert_eq!(draw.glyphs()[0].y - tree.bounds(label).unwrap().y, baseline);
    }
}

#[test]
fn optical_scope_switch_skips_independent_subtrees_without_warmed_allocations() {
    let (mut tree, parent, row, label) = composite_label();
    let island = tree
        .spawn_child(parent, NodeKind::Box, NodeStyle::default())
        .unwrap();
    set_role(&mut tree, island, Role::Group);
    let nested = tree
        .spawn_child(island, NodeKind::Text("local".into()), NodeStyle::default())
        .unwrap();
    for _ in 0..128 {
        tree.spawn_child(row, NodeKind::Text("label".into()), NodeStyle::default())
            .unwrap();
    }
    let toggle = |tree: &mut UiTree| {
        for role in [Role::Button, Role::Group] {
            tree.clear_dirty();
            tree.set_control_semantics(
                parent,
                Some(ControlSemantics::default().with(|semantics| semantics.role = role)),
            );
            assert!(
                tree.dirty_flags(label)
                    .contains(fret_core::DirtyFlags::LAYOUT)
            );
            assert!(tree.dirty_flags(nested).is_empty());
        }
    };
    toggle(&mut tree);
    let allocations = allocation_counter::measure(|| toggle(&mut tree));
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

fn trimmed_label(tree: &mut UiTree, text: &str, style: NodeStyle) -> NodeId {
    let id = tree.spawn(NodeKind::Text(text.into()), style);
    let mut node = tree.node_mut(id).unwrap();
    assert!(node.apply_property("font-size", &UiValue::I64(15)));
    assert!(node.apply_property("line-height", &UiValue::I64(30)));
    assert!(node.apply_property("text-box-trim", &UiValue::Str("cap-alphabetic".into())));
    id
}

fn box_clips(draw: &DrawList) -> impl Iterator<Item = fret_render::ClipBox> + '_ {
    draw.commands().iter().filter_map(|cmd| match cmd {
        DrawCmd::PushClip(fret_render::ClipShape::Box(clip)) => Some(*clip),
        _ => None,
    })
}

#[test]
fn explicit_cap_trim_restores_only_visible_lines_and_respects_short_viewports() {
    let mut cache = font_cache(AHEM);
    for (limit, visible, short) in [
        (None, 3, false),
        (Some(2), 2, false),
        (Some(1), 1, false),
        (Some(2), 2, true),
    ] {
        let mut tree = UiTree::new();
        let label = trimmed_label(
            &mut tree,
            "Ag\nAg\nAg",
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.overflow_y = fret_core::layout::Overflow::Clip;
                if short {
                    s.height = Length::Px(32.0);
                }
            }),
        );
        if let Some(limit) = limit {
            assert!(
                tree.node_mut(label)
                    .unwrap()
                    .apply_property("max-lines", &UiValue::I64(limit))
            );
        }
        solve(&mut tree, &mut cache);
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            label,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert_eq!(draw.glyphs().len(), visible * 2);
        tree.set_text_selectable(label, true);
        extract_draw_list(
            &tree,
            label,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert_eq!(draw.glyphs().len(), visible * 2);
        let clip = box_clips(&draw).next().unwrap().resolve(None);
        let baseline = draw.glyphs().last().unwrap().y;
        if short {
            assert_eq!(clip.bounds, tree.bounds(label).unwrap());
            assert!(!clip.contains([1.0, baseline]));
        } else {
            assert!(clip.contains([1.0, draw.glyphs()[0].y - 13.0]));
            assert!(clip.contains([1.0, baseline + 2.5]));
            assert!(!clip.contains([1.0, baseline + 15.0]));
            assert_eq!(clip.bounds.height, 30.0 * visible as f32);
        }
    }
}

#[test]
fn trimmed_ink_only_expands_missing_padding_inside_snapped_borders() {
    use fret_core::layout::EdgeInsets;
    use fret_render::{Affine2d, BorderWidths, ClipBox, Corners, PixelSnap};
    let mut cache = font_cache(AHEM);
    for padding in [3.0, 14.0] {
        let mut tree = UiTree::new();
        let label = trimmed_label(
            &mut tree,
            "Ag",
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.padding = EdgeInsets::all(Length::Px(padding));
                s.border_width = 2.0;
                s.corners = Corners::all(4.0);
                s.clip_children = true;
            }),
        );
        solve(&mut tree, &mut cache);
        let outer = tree.bounds(label).unwrap();
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            label,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        let snap = PixelSnap::new(1.0, Affine2d::IDENTITY);
        let original =
            ClipBox::padding_box(outer, Corners::all(4.0), BorderWidths::all(2.0), [true; 2]);
        let clip = box_clips(&draw).next().unwrap();
        let actual = clip.resolve(snap);
        let expected = original.resolve(snap);
        assert_eq!(actual.radii, expected.radii);
        assert_eq!(actual.axes, expected.axes);
        assert_eq!(actual.bounds.x, expected.bounds.x);
        assert_eq!(actual.bounds.width, expected.bounds.width);
        if padding > 10.0 {
            assert_eq!(clip, original);
        } else {
            assert_eq!(actual.bounds.height, 30.0);
            assert!(actual.contains([50.0, draw.glyphs()[0].y + 2.5]));
        }
    }
}

#[test]
fn live_multiline_editor_keeps_selection_and_scrolled_draft_inside_explicit_clip() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let id = trimmed_label(
        &mut tree,
        "Ag",
        NodeStyle::default().with(|s| {
            s.width = Length::Px(80.0);
            s.height = Length::Px(12.0);
            s.clip_children = true;
            s.focus_mode = fret_core::FocusMode::All;
        }),
    );
    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    solve(&mut tree, &mut cache);
    extract_draw_list(&tree, id, &mut cache, &mut paint, 1.0, &mut draw);
    assert_eq!(box_clips(&draw).next().unwrap().bounds.height, 30.0);
    cache.track_reshapes(4);
    tree.set_text_input(
        id,
        Some(TextEditConfig::default().with(|c| c.multiline = true)),
    );
    assert!(tree.set_focus_in(id, id));
    for (draft, selection) in [("Ag", [0, 2]), ("Ag\nAg\nAg", [6, 8])] {
        tree.set_text_authoritative(id, draft).unwrap();
        assert!(tree.set_text_selection_utf16(id, selection));
        solve(&mut tree, &mut cache);
        extract_draw_list(&tree, id, &mut cache, &mut paint, 1.0, &mut draw);
        let bounds = tree.bounds(id).unwrap();
        let mut clips = box_clips(&draw).peekable();
        assert!(clips.peek().is_some());
        assert!(clips.all(|clip| clip.resolve(None).bounds == bounds));
        assert!(
            draw.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if fill.a < 1.0))
        );
        if draft.contains('\n') {
            assert!(draw.glyphs()[0].y < bounds.y, "expected vertical scrolling");
        } else {
            assert_eq!(
                cache.drain_reshapes().0.count(),
                0,
                "unchanged draft must reuse shaping"
            );
        }
    }
}

#[test]
fn exiting_tab_label_freezes_optical_trim_and_vertical_alignment_across_semantics_clear() {
    use fret_core::behaviors::{Animation, KeyframeTrack, MotionProperty};
    use std::sync::Arc;

    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(40.0);
        }),
    );
    let tab = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(28.0);
                s.align_items = fret_core::layout::AlignItems::CENTER;
            }),
        )
        .unwrap();
    tree.set_control_semantics(
        tab,
        Some(ControlSemantics::default().with(|semantics| semantics.role = Role::Tab)),
    );
    let label = tree
        .spawn_child(
            tab,
            NodeKind::Text("Shader.wgsl".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.0);
                s.overflow_y = fret_core::layout::Overflow::Clip;
            }),
        )
        .unwrap();
    {
        let mut node = tree.node_mut(label).unwrap();
        assert!(node.apply_property("font-size", &UiValue::I64(15)));
        assert!(node.apply_property("line-height", &UiValue::I64(30)));
        assert!(node.apply_property("max-lines", &UiValue::I64(1)));
    }
    let fade = Arc::new(Animation::default().with(|animation| {
        animation.duration = 0.2;
        animation.tracks = vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (1.0, 0.0.into())],
            )
            .unwrap(),
        ];
    }));
    tree.set_exit_animation(tab, Some(fade));

    solve(&mut tree, &mut cache);
    let mut before_draw = DrawList::new();
    let mut paint = PaintCache::new();
    extract_draw_list(&tree, root, &mut cache, &mut paint, 1.0, &mut before_draw);
    assert!(!before_draw.glyphs().is_empty());
    let before_baseline = before_draw.glyphs()[0].y;
    let before_clip = box_clips(&before_draw).next().unwrap().resolve(None);
    // Optical cap-trim expands the vertical clip so full glyph ink stays inside the clip box.
    assert!(before_clip.contains([before_draw.glyphs()[0].x + 1.0, before_baseline - 11.0]));
    assert!(before_clip.contains([before_draw.glyphs()[0].x + 1.0, before_baseline + 2.5]));

    // Start exit snapshot, then clear controller semantics on the tab (mirroring clear_part(exiting=true)).
    assert!(tree.start_exit(tab));
    assert!(tree.is_exiting_snapshot(tab));
    tree.set_control_semantics(tab, None);
    solve(&mut tree, &mut cache);

    let mut exit_draw = DrawList::new();
    extract_draw_list(&tree, root, &mut cache, &mut paint, 1.0, &mut exit_draw);
    assert_eq!(exit_draw.glyphs().len(), before_draw.glyphs().len());
    let exit_baseline = exit_draw.glyphs()[0].y;
    let exit_clip = box_clips(&exit_draw).next().unwrap().resolve(None);
    assert!(
        (exit_baseline - before_baseline).abs() < 1e-4,
        "exiting tab label baseline shifted after control semantics cleared: before={before_baseline}, during_exit={exit_baseline}"
    );
    assert_eq!(
        exit_clip.bounds, before_clip.bounds,
        "exiting tab label clip shrunk after control semantics cleared"
    );

    // Thawing the exit snapshot clears the frozen optical override so live semantics govern again.
    tree.cancel_exit(tab);
    solve(&mut tree, &mut cache);
    let mut thawed_draw = DrawList::new();
    extract_draw_list(&tree, root, &mut cache, &mut paint, 1.0, &mut thawed_draw);
    let thawed_baseline = thawed_draw.glyphs()[0].y;
    assert!(
        (thawed_baseline - before_baseline).abs() > 1.0,
        "thawed label with cleared Tab role should return to untrimmed baseline (before={before_baseline}, thawed={thawed_baseline})"
    );
}

fn vertical_style() -> TextStyle {
    TextStyle::default().with(|s| {
        s.writing_mode = WritingMode::VerticalRl;
        s.text_orientation = TextOrientation::Upright;
        s.line_height = LineHeight::Absolute(20.0);
    })
}

#[test]
fn vertical_columns_wrap_at_height_and_mandatory_breaks_without_reshaping() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let key = (tree.id(), text_node(&mut tree, "", 100.0));
    let style = vertical_style();
    let style = style.resolve(Direction::Ltr, None, 16.0);
    let text = "日本語\n天地";
    let size = cache.measure_intrinsic(key, text, style, AvailableSpace::Definite(32.), 1.5);
    assert_eq!(size, (60., 32.));
    let glyphs = cache.shape_glyph_runs(key, text, style, Some(32.), 1.5);
    assert_eq!(glyphs.len(), 5);
    assert_eq!(glyphs[0].x, glyphs[1].x);
    assert_eq!(glyphs[0].y + 16., glyphs[1].y);
    assert_eq!(glyphs[0].x - 20., glyphs[2].x);
    assert_eq!(glyphs[2].x - 20., glyphs[3].x);
    assert_eq!(glyphs[3].y, glyphs[0].y);
    assert!(
        glyphs
            .iter()
            .all(|g| (0.0..=size.0).contains(&g.x) && (0.0..=size.1).contains(&g.y))
    );
    let shapes = cache.shape_count();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..8 {
            assert_eq!(
                cache.measure_intrinsic(key, text, style, AvailableSpace::Definite(32.), 1.5),
                size
            );
            assert_eq!(
                cache
                    .shape_glyph_runs(key, text, style, Some(32.), 1.5)
                    .len(),
                5
            );
        }
    });
    assert_eq!(allocations.count_total, 0);
    assert_eq!(
        cache.measure_intrinsic(key, text, style, AvailableSpace::MaxContent, 1.5),
        (40., 48.)
    );
    assert_eq!(cache.shape_count(), shapes);
}

#[test]
fn vertical_rich_boxes_and_glyphs_share_alignment_and_column_centers() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let rich = RichText::new("A\u{fffc}A".into()).with_inline_boxes(vec![InlineBox {
        id: 42,
        index: 1,
        width: 10.,
        height: 12.,
        baseline: None,
        vertical_align: VerticalAlign::default(),
    }]);
    let id = tree.spawn(
        NodeKind::RichText(Arc::new(rich)),
        NodeStyle::default().with(|s| {
            s.width = Length::Px(40.);
            s.height = Length::Px(40.);
        }),
    );
    for (alignment, offset) in [
        (Alignment::Start, 0.),
        (Alignment::Center, 6.),
        (Alignment::End, 12.),
    ] {
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(vertical_style().with(|s| s.alignment = alignment)))
            .unwrap();
        solve(&mut tree, &mut cache);
        assert_eq!(
            cache.full_text_metrics(&tree, id).unwrap().size(),
            [40., 28.]
        );
        let mut draw = DrawList::new();
        extract_draw_list(&tree, id, &mut cache, &mut PaintCache::new(), 1., &mut draw);
        let glyphs = draw.glyphs();
        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].x - glyphs[1].x, 20.);
        assert!((glyphs[0].y - 12.8 - offset).abs() < 0.01);
        let boxes: Vec<_> = cache.inline_boxes(&tree, id).collect();
        assert_eq!(
            boxes,
            [(42, fret_render::Rect::new(25., 16. + offset, 10., 12.))]
        );
    }
}

#[test]
fn vertical_mixed_turns_latin_and_digits_and_editors_use_horizontal_lines() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let id = text_node(&mut tree, "A1日", 100.);
    for (orientation, rotations) in [(TextOrientation::Upright, 0), (TextOrientation::Mixed, 2)] {
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(
                vertical_style().with(|s| s.text_orientation = orientation),
            ))
            .unwrap();
        solve(&mut tree, &mut cache);
        let mut draw = DrawList::new();
        extract_draw_list(&tree, id, &mut cache, &mut PaintCache::new(), 1., &mut draw);
        assert_eq!(
            draw.commands()
                .iter()
                .filter(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
                .count(),
            rotations
        );
        assert_eq!(draw.glyphs().len(), 3);
        assert!(draw.glyphs().windows(2).all(|g| g[0].y < g[1].y));
    }
    tree.set_text_input(id, Some(TextEditConfig::default()));
    solve(&mut tree, &mut cache);
    let mut draw = DrawList::new();
    extract_draw_list(&tree, id, &mut cache, &mut PaintCache::new(), 1., &mut draw);
    assert_eq!(draw.glyphs().len(), 3);
    assert!(
        draw.glyphs()
            .windows(2)
            .all(|g| g[0].x < g[1].x && g[0].y == g[1].y)
    );
}

#[test]
fn vertical_alternates_are_requested_per_orientation() {
    for (feature, upright_count) in [(b"vert", 1), (b"vrt2", 3)] {
        let mut font = NOTOSERIF_AUTOHINT_SHAPING.to_vec();
        let tag = font.windows(4).position(|bytes| bytes == b"liga").unwrap();
        font[tag..tag + 4].copy_from_slice(feature);
        let mut cache = font_cache(&font);
        let mut tree = UiTree::new();
        let key = (tree.id(), text_node(&mut tree, "ffi", 80.));
        for (orientation, count) in [
            (TextOrientation::Upright, upright_count),
            (TextOrientation::Mixed, 1),
        ] {
            let style = vertical_style().with(|s| s.text_orientation = orientation);
            assert_eq!(
                cache
                    .shape_glyph_runs(
                        key,
                        "ffi",
                        style.resolve(Direction::Ltr, None, 16.),
                        None,
                        1.
                    )
                    .len(),
                count
            );
        }
    }
}

#[test]
fn vertical_leaf_uses_available_height_for_intrinsic_width_and_paint() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Text("春夏秋冬".into()),
        NodeStyle::default().with(|s| s.height = Length::Px(32.)),
    );
    tree.node_mut(node)
        .unwrap()
        .set_text_style(Some(vertical_style()))
        .unwrap();
    solve(&mut tree, &mut cache);
    let bounds = tree.bounds(node).unwrap();
    assert_eq!([bounds.width, bounds.height], [40., 32.]);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        node,
        &mut cache,
        &mut PaintCache::new(),
        1.,
        &mut draw,
    );
    let glyphs = draw.glyphs();
    assert_eq!(glyphs.len(), 4);
    assert!(glyphs.iter().all(|g| bounds.contains(g.x, g.y)));
    assert!(glyphs[0].x > glyphs[2].x && glyphs[0].y < glyphs[1].y);
}

#[test]
fn vertical_rich_text_link_at_hits_multi_column_upright_and_mixed_and_respects_reveal() {
    for orientation in [TextOrientation::Upright, TextOrientation::Mixed] {
        let mut cache = font_cache(AHEM);
        let mut tree = UiTree::new();
        let rich = RichText::new("AB\nCD".into()).with_spans(vec![
            TextSpan::new(0..2)
                .with_underline(true)
                .with_link_id(Some("col-right".into())),
            TextSpan::new(3..5).with_link_id(Some("col-left".into())),
        ]);
        let id = tree.spawn(
            NodeKind::RichText(Arc::new(rich)),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.);
                s.height = Length::Px(60.);
                s.padding.left = Some(Length::Px(6.));
                s.padding.right = Some(Length::Px(4.));
                s.padding.top = Length::Px(5.);
            }),
        );
        tree.node_mut(id)
            .unwrap()
            .set_text_style(Some(
                vertical_style().with(|s| s.text_orientation = orientation),
            ))
            .unwrap();
        solve(&mut tree, &mut cache);

        // Content box spans x = 6..76 (width 70), y = 5..60.
        // Two 20px columns sit right-aligned inside content: col 0 at x = 56..76, col 1 at x = 36..56.
        let right_hit = tree
            .hit_test_rich_span(id, [66.0, 13.0], &mut cache)
            .expect("expected right column link hit");
        assert_eq!(right_hit.span().link_id().as_str(), "col-right");
        assert_eq!(
            right_hit.bounds(),
            fret_render::Rect::new(56.0, 5.0, 20.0, 16.0)
        );
        assert_eq!(
            tree.text_link_at(id, [66.0, 25.0], &mut cache).as_deref(),
            Some("col-right")
        );

        let left_hit = tree
            .hit_test_rich_span(id, [46.0, 13.0], &mut cache)
            .expect("expected left column link hit");
        assert_eq!(left_hit.span().link_id().as_str(), "col-left");
        assert_eq!(
            left_hit.bounds(),
            fret_render::Rect::new(36.0, 5.0, 20.0, 16.0)
        );

        // Outside displayed columns must miss.
        assert_eq!(tree.text_link_at(id, [10.0, 13.0], &mut cache), None);
        assert_eq!(tree.text_link_at(id, [66.0, 50.0], &mut cache), None);

        // Span underline emits vertical sideline marks along the right edge of column 0.
        let mut draw = DrawList::new();
        extract_draw_list(&tree, id, &mut cache, &mut PaintCache::new(), 1., &mut draw);
        let sidelines: Vec<_> = draw
            .commands()
            .iter()
            .filter_map(|cmd| match *cmd {
                DrawCmd::SdfQuad { bounds, .. } => Some(bounds),
                _ => None,
            })
            .collect();
        assert_eq!(sidelines.len(), 2);
        assert!(sidelines.iter().all(|r| r.height == 16.0 && r.width <= 2.0));
        assert!(
            sidelines
                .iter()
                .all(|r| (r.x + r.width - 76.0).abs() < 0.01)
        );

        // Hiding column 1 via reveal suppresses hits on unrevealed links.
        assert!(
            tree.node_mut(id)
                .unwrap()
                .apply_property("visible-chars", &UiValue::I64(2))
        );
        assert_eq!(
            tree.text_link_at(id, [66.0, 13.0], &mut cache).as_deref(),
            Some("col-right")
        );
        assert_eq!(tree.text_link_at(id, [46.0, 13.0], &mut cache), None);
    }
}

#[test]
fn vertical_min_content_stays_single_column_per_explicit_line() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let base = vertical_style();
    let style = base.resolve(Direction::Ltr, None, 16.0);

    let single = (tree.id(), text_node(&mut tree, "", 100.0));
    assert_eq!(
        cache.measure_intrinsic(
            single,
            "春夏秋冬春夏",
            style,
            AvailableSpace::MinContent,
            1.0
        ),
        (20.0, 96.0)
    );
    assert_eq!(
        cache.measure_intrinsic(
            single,
            "春夏秋冬春夏",
            style,
            AvailableSpace::MaxContent,
            1.0
        ),
        (20.0, 96.0)
    );

    let multi = (tree.id(), text_node(&mut tree, "", 100.0));
    assert_eq!(
        cache.measure_intrinsic(
            multi,
            "日本語\n天地",
            style,
            AvailableSpace::MinContent,
            1.0
        ),
        (40.0, 48.0)
    );
}

#[test]
fn vertical_mixed_sideways_uses_proportional_advance_and_shared_rotated_baseline() {
    let mut cache = font_cache(ttf_noto_sans::REGULAR);
    let mut tree = UiTree::new();
    let mixed = vertical_style().with(|s| s.text_orientation = TextOrientation::Mixed);
    let resolved = mixed.resolve(Direction::Ltr, None, 16.0);

    let narrow_key = (tree.id(), text_node(&mut tree, "", 100.0));
    let wide_key = (tree.id(), text_node(&mut tree, "", 100.0));
    let (_, narrow_h) =
        cache.measure_intrinsic(narrow_key, "ii", resolved, AvailableSpace::MaxContent, 1.0);
    let (_, wide_h) =
        cache.measure_intrinsic(wide_key, "MM", resolved, AvailableSpace::MaxContent, 1.0);
    assert!(
        narrow_h < wide_h * 0.6,
        "sideways 'ii' should be much shorter along Y than 'MM' (narrow={narrow_h}, wide={wide_h})"
    );

    let id = tree.spawn(
        NodeKind::Text("pgi".into()),
        NodeStyle::default().with(|s| {
            s.width = Length::Px(40.0);
            s.height = Length::Px(80.0);
        }),
    );
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(mixed))
        .unwrap();
    solve(&mut tree, &mut cache);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        id,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );

    let mut active_transform: Option<[[f32; 4]; 4]> = None;
    let mut rotated_origins = Vec::new();
    for cmd in draw.commands() {
        match *cmd {
            DrawCmd::PushTransform(tid) => {
                active_transform = draw.transform(tid).copied();
            }
            DrawCmd::PopTransform => {
                active_transform = None;
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                ..
            } => {
                let m = active_transform.expect("mixed Latin glyphs should be rotated sideways");
                for g in &draw.glyphs()[start as usize..(start + count) as usize] {
                    let rx = m[0][0] * g.x + m[1][0] * g.y + m[3][0];
                    let ry = m[0][1] * g.x + m[1][1] * g.y + m[3][1];
                    rotated_origins.push([rx, ry]);
                }
            }
            _ => {}
        }
    }
    assert_eq!(rotated_origins.len(), 3);
    let baseline_x = rotated_origins[0][0];
    assert!(
        rotated_origins
            .iter()
            .all(|[x, _]| (*x - baseline_x).abs() < 1e-3),
        "all sideways glyphs must share one rotated baseline X: {rotated_origins:?}"
    );
    assert!(
        rotated_origins
            .windows(2)
            .all(|pair| pair[0][1] < pair[1][1]),
        "sideways glyphs must advance monotonically down the column: {rotated_origins:?}"
    );
}

#[test]
fn vertical_wide_inline_box_expands_column_width_without_negative_x_or_overlap() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let rich = RichText::new("A\u{fffc}\nB".into()).with_inline_boxes(vec![InlineBox {
        id: 7,
        index: 1,
        width: 48.0,
        height: 12.0,
        baseline: None,
        vertical_align: VerticalAlign::default(),
    }]);
    let id = tree.spawn(
        NodeKind::RichText(Arc::new(rich)),
        NodeStyle::default().with(|s| s.height = Length::Px(40.0)),
    );
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(vertical_style()))
        .unwrap();
    solve(&mut tree, &mut cache);

    let bounds = tree.bounds(id).unwrap();
    assert_eq!([bounds.width, bounds.height], [68.0, 40.0]);
    let boxes: Vec<_> = cache.inline_boxes(&tree, id).collect();
    assert_eq!(boxes, [(7, fret_render::Rect::new(20.0, 16.0, 48.0, 12.0))]);

    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        id,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let glyphs = draw.glyphs();
    assert_eq!(glyphs.len(), 2);
    // Column 0 center is x = 44.0 (20..68); column 1 center is x = 10.0 (0..20).
    // Ahem glyph origin is centered -8px from column center -> 36.0 and 2.0.
    assert!((glyphs[0].x - 36.0).abs() < 0.01);
    assert!((glyphs[1].x - 2.0).abs() < 0.01);

    // Single-column wide inline box must never produce negative X.
    let single_rich = RichText::new("A\u{fffc}".into()).with_inline_boxes(vec![InlineBox {
        id: 8,
        index: 1,
        width: 48.0,
        height: 12.0,
        baseline: None,
        vertical_align: VerticalAlign::default(),
    }]);
    let single_id = tree.spawn(
        NodeKind::RichText(Arc::new(single_rich)),
        NodeStyle::default().with(|s| s.height = Length::Px(40.0)),
    );
    tree.node_mut(single_id)
        .unwrap()
        .set_text_style(Some(vertical_style()))
        .unwrap();
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(single_id).unwrap().width, 48.0);
    let single_boxes: Vec<_> = cache.inline_boxes(&tree, single_id).collect();
    assert_eq!(
        single_boxes,
        [(8, fret_render::Rect::new(0.0, 16.0, 48.0, 12.0))]
    );
}

#[test]
fn vertical_max_lines_caps_displayed_columns_while_preserving_full_metrics() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let text = "A\u{fffc}\nB\u{fffc}";
    let first_box = text.find('\u{fffc}').unwrap();
    let b_pos = text.find('B').unwrap();
    let second_box = text.rfind('\u{fffc}').unwrap();
    let rich = RichText::new(text.into())
        .with_spans(vec![
            TextSpan::new(0..1).with_link_id(Some("col-0".into())),
            TextSpan::new(b_pos..b_pos + 1).with_link_id(Some("col-1".into())),
        ])
        .with_inline_boxes(vec![
            InlineBox {
                id: 1,
                index: first_box,
                width: 10.0,
                height: 10.0,
                baseline: None,
                vertical_align: VerticalAlign::default(),
            },
            InlineBox {
                id: 2,
                index: second_box,
                width: 10.0,
                height: 10.0,
                baseline: None,
                vertical_align: VerticalAlign::default(),
            },
        ]);
    let id = tree.spawn(
        NodeKind::RichText(Arc::new(rich)),
        NodeStyle::default().with(|s| s.height = Length::Px(40.0)),
    );
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(vertical_style().with(|s| {
            s.max_lines = NonZeroU32::new(1);
        })))
        .unwrap();
    solve(&mut tree, &mut cache);

    let bounds = tree.bounds(id).unwrap();
    assert_eq!([bounds.width, bounds.height], [20.0, 40.0]);
    let metrics = cache.full_text_metrics(&tree, id).unwrap();
    assert_eq!(metrics.lines(), 2);
    assert_eq!(metrics.size(), [40.0, 26.0]);

    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        id,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert_eq!(draw.glyphs().len(), 1);

    let boxes: Vec<_> = cache.inline_boxes(&tree, id).collect();
    assert_eq!(boxes, [(1, fret_render::Rect::new(5.0, 16.0, 10.0, 10.0))]);

    assert_eq!(
        tree.text_link_at(id, [10.0, 8.0], &mut cache).as_deref(),
        Some("col-0")
    );
    assert_eq!(tree.text_link_at(id, [-10.0, 8.0], &mut cache), None);
}

#[test]
fn vertical_modifier_range_distributes_positions_across_cells() {
    let mut cache = font_cache(AHEM);
    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text("ABCD".into()),
        NodeStyle::default().with(|s| {
            s.width = Length::Px(20.0);
            s.height = Length::Px(80.0);
        }),
    );
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(vertical_style().with(|s| {
            s.text_modifier_range = Some(TextModifierRange::new(
                0.0,
                1.0,
                0.0,
                0.5,
                TextModifierUnit::Char,
            ));
        })))
        .unwrap();
    solve(&mut tree, &mut cache);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        id,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );

    let alphas: Vec<f32> = draw
        .commands()
        .iter()
        .filter_map(|cmd| match *cmd {
            DrawCmd::GlyphRun { source, .. } => draw.glyph_modulations(source),
            _ => None,
        })
        .flatten()
        .map(|m| m.color_scale[3])
        .collect();
    assert_eq!(alphas, vec![1.0, 1.0, 0.0, 0.0]);
}
