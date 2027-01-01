#![forbid(unsafe_code)]

use font_test_data::AHEM;
use fret_core::{
    EditorPaintContext, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::*,
};
use fret_render::{
    Color, DrawCmd, DrawList, FontInstanceKey, FontResolver, FontScope, GlyphRunSource, Rect,
};
use std::sync::{Arc, Weak};
use ttf_noto_sans::REGULAR as NOTO;

const INTER: &[u8] = include_bytes!("fixtures/InterVariable-subset.ttf");

fn shape(cache: &mut TextLayoutCache, text: &str, style: TextStyle) -> ShapedParagraph {
    let mut p = ShapedParagraph::default();
    cache.shape_paragraph(&ParagraphShapeRequest::new(text, style), &mut p);
    p
}

fn checked_key(resolver: &dyn FontResolver, id: u32) -> FontInstanceKey {
    let source = resolver.resolve_font(id).unwrap();
    let key = resolver.resolve_font_key(id).unwrap();
    assert_eq!(key, FontInstanceKey::from_font_source(&source));
    assert!(resolver.resolve_font(u32::MAX).is_none());
    assert_eq!(resolver.resolve_font_key(u32::MAX), None);
    key
}

#[test]
fn optical_sizing_tracks_size_clamps_and_respects_explicit_settings() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(include_bytes!(
        "../../../registries/fret-ui-app/fonts/InterVariable.ttf"
    ));
    let mut coords = |size, opsz| {
        let style = TextStyle::default().with(|s| {
            s.font_size = Length::Px(size);
            if let Some(value) = opsz {
                s.font_variations.push((*b"opsz", value));
            }
        });
        let id = shape(&mut cache, "23", style).glyphs()[0].key.font_id;
        cache.font(id).unwrap().normalized_coords.clone()
    };
    let small = coords(14.0, None);
    let large = coords(32.0, None);
    assert_ne!(small, large);
    assert_eq!(coords(8.0, None), small);
    assert_eq!(coords(72.0, None), large);
    assert_eq!(coords(14.0, Some(32.0)), large);
    assert_eq!(coords(32.0, Some(14.0)), small);
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let id = shape(&mut cache, "23", TextStyle::default()).glyphs()[0]
        .key
        .font_id;
    assert!(cache.font(id).unwrap().normalized_coords.is_empty());
}

#[test]
fn rich_size_and_variation_ranges_resolve_optical_size_independently() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::RichText(Arc::new(RichText {
            text: "222".into(),
            spans: vec![
                TextSpan {
                    range: 0..1,
                    size: Some(14.0),
                    ..Default::default()
                },
                TextSpan {
                    range: 1..3,
                    size: Some(32.0),
                    ..Default::default()
                },
                TextSpan {
                    range: 2..3,
                    font_variations: Some([(*b"opsz", 14.0)].into_iter().collect()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        })),
        NodeStyle::default(),
    );
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(include_bytes!(
        "../../../registries/fret-ui-app/fonts/InterVariable.ttf"
    ));
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.0, 96.0])).with_text(&mut cache, 1.0));
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let coords = |index: usize| {
        &cache
            .font(draw.glyphs()[index].key.font_id)
            .unwrap()
            .normalized_coords
    };
    assert_ne!(coords(0), coords(1));
    assert_eq!(coords(0), coords(2));
}

#[test]
fn instance_keys_follow_variations_across_independent_resolvers() {
    let mut cache = TextLayoutCache::new();
    assert!(cache.font_snapshot().is_empty());
    cache.register_font_bytes(INTER);
    let regular = shape(&mut cache, "23", TextStyle::default());
    let snapshot = cache.font_snapshot();
    let id = regular.glyphs()[0].key.font_id;
    let key = checked_key(&cache, id);
    assert_eq!(checked_key(&snapshot, id), key);
    assert_eq!(snapshot.font(id).unwrap().instance_key(), key);
    assert_eq!(snapshot.len(), 1);
    let alloc = allocation_counter::measure(|| {
        for _ in 0..100 {
            let next = cache.font_snapshot();
            assert!(std::ptr::eq(
                snapshot.font(id).unwrap(),
                next.font(id).unwrap()
            ));
            assert_eq!(next.resolve_font_key(id), Some(key));
        }
    });
    assert_eq!(alloc.bytes_total, 0);
    let bold = shape(
        &mut cache,
        "23",
        TextStyle::default().with(|s| s.font_weight = FontWeight::BOLD),
    );
    let other = bold.glyphs()[0].key.font_id;
    assert_ne!(
        cache.font(id).unwrap().normalized_coords,
        cache.font(other).unwrap().normalized_coords
    );
    assert_ne!(key, checked_key(&cache, other));
    assert_eq!(cache.font_snapshot().len(), 2);
    assert_eq!(snapshot.font_scope(), cache.font_scope());
    assert!(snapshot.font(other).is_none());
    let mut independent = TextLayoutCache::new();
    independent.register_font_bytes(INTER);
    let p = shape(&mut independent, "23", TextStyle::default());
    assert_ne!(p.font_scope(), regular.font_scope());
    assert_eq!(checked_key(&independent, p.glyphs()[0].key.font_id), key);
}

// TTC table offsets are absolute, including those in the second SFNT directory.
fn collection() -> Vec<u8> {
    let mut data = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    data.resize(20, 0);
    for (index, bytes) in [AHEM, NOTO].into_iter().enumerate() {
        data.resize(data.len().next_multiple_of(4), 0);
        let base = data.len();
        let slot = 12 + 4 * index;
        data[slot..slot + 4].copy_from_slice(&(base as u32).to_be_bytes());
        data.extend_from_slice(bytes);
        let tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        for i in 0..tables {
            let pos = base + 20 + 16 * i;
            let offset = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
            data[pos..pos + 4].copy_from_slice(&(base as u32 + offset).to_be_bytes());
        }
    }
    data
}

#[test]
fn single_face_registration_is_selective_zero_copy_and_atomic() {
    let mut cache = TextLayoutCache::new();
    let ttc = Arc::new(collection());
    let weak = Arc::downgrade(&ttc);
    let face = cache.register_font_face(Blob::new(ttc), 1).unwrap();
    assert_eq!(weak.strong_count(), 0);
    assert_eq!(face.face_index(), 1);
    assert_eq!(face.family_name(), Some("Noto Sans"));
    assert!(!face.is_color_font());
    let fonts = cache.font_collection_mut();
    assert!(fonts.family_id("Ahem").is_none());
    assert_eq!(fonts.family_names().count(), 1);
    let p = shape(&mut cache, "A", TextStyle::default());
    assert_eq!(p.runs()[0].font_key, Some(face.instance_key()));
    let ttc = collection();
    let other = cache.register_font_face_bytes(&ttc, 0).unwrap();
    assert_eq!(other.family_name(), Some("Ahem"));
    assert_ne!(face.instance_key(), other.instance_key());
    let fonts = cache.font_collection_mut();
    assert_eq!(fonts.family_names().count(), 2);
    for name in ["Noto Sans", "Ahem"] {
        assert_eq!(fonts.family_by_name(name).unwrap().fonts().len(), 1);
    }
    let revision = cache.font_db_rev();
    for (bytes, idx) in [(AHEM, 1), (&ttc[..], 2), (&[1u8, 2][..], 0)] {
        assert!(matches!(
            cache.register_font_face_bytes(bytes, idx),
            Err(FontRegistrationError::Ttc(_))
        ));
        assert_eq!(cache.font_db_rev(), revision);
    }
    let mut cache = TextLayoutCache::new();
    let blob = Blob::new(Arc::new(AHEM.to_vec()));
    let blob_id = blob.id();
    let face = cache.register_font_face(blob, 0).unwrap();
    let p = shape(&mut cache, "A", TextStyle::default());
    let id = p.glyphs()[0].key.font_id;
    assert_eq!(cache.font(id).unwrap().face.data.id(), blob_id);
    assert_eq!(checked_key(&cache, id), face.instance_key());
}

#[test]
fn font_sets_extract_eagerly_and_replay_in_registration_order() {
    let ttc = Arc::new(collection());
    let weak = Arc::downgrade(&ttc);
    let set = FontSet::new().try_with_face(Blob::new(ttc), 1).unwrap();
    assert_eq!(weak.strong_count(), 0);
    assert!(FontSet::new().is_empty());
    assert_eq!(set.len(), 1);
    assert!(set.clone().try_with_face_bytes(AHEM, 1).is_err());
    let mut db = FontDatabase::new();
    let first = db.mount_font_set(set);
    let stale = db.mount_font_set(FontSet::new());
    assert!(db.replace_font_set(stale, FontSet::new().with_bytes(AHEM)));
    assert!(db.unmount_font_set(stale));
    assert!(!db.unmount_font_set(stale));
    assert!(!db.replace_font_set(stale, FontSet::new()));
    let mut cache = TextLayoutCache::with_font_database_and_budget(db, 1024);
    assert!(cache.font_database().contains_font_set(first));
    assert!(cache.font_collection_mut().family_id("Ahem").is_none());
    cache.register_font_bytes(AHEM);
    let color = cache
        .register_font_face_bytes(font_test_data::CBDT, 0)
        .unwrap();
    assert!(color.is_color_font());
    let extra = cache.mount_font_set(FontSet::new().try_with_face_bytes(INTER, 0).unwrap());
    assert_ne!(extra, stale);
    assert!(cache.unmount_font_set(extra));
    assert_eq!(cache.font_database().font_set_count(), 1);
    let fonts = cache.font_collection_mut();
    let emoji = fonts.family_id(color.family_name().unwrap()).unwrap();
    assert_eq!(
        fonts
            .generic_families(GenericFamily::Emoji)
            .collect::<Vec<_>>(),
        [emoji]
    );
    let order = ["Noto Sans", "Ahem"].map(|name| fonts.family_id(name).unwrap());
    assert_eq!(
        fonts
            .generic_families(GenericFamily::SansSerif)
            .take(2)
            .collect::<Vec<_>>(),
        order
    );
}

fn tracked(bytes: &[u8]) -> (FontSet, Weak<Vec<u8>>) {
    let data = Arc::new(bytes.to_vec());
    let weak = Arc::downgrade(&data);
    (FontSet::new().with_blob(Blob::new(data)), weak)
}

fn swap(replace: bool) {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FontSnapshot>();
    let (base, base_weak) = tracked(NOTO);
    let (language, weak) = tracked(AHEM);
    let mut db = FontDatabase::new();
    let base_id = db.mount_font_set(base);
    let mut cache = TextLayoutCache::from_font_database(db);
    let before = cache.font_scope();
    let handle = cache.mount_font_set(language);
    assert_ne!(cache.font_scope(), before);
    let style = TextStyle::default().with(|s| s.font_family = "Ahem".into());
    let mut old = shape(&mut cache, "ABC", style.clone());
    let id = old.glyphs()[0].key.font_id;
    let old_key = checked_key(&cache, id);
    assert_eq!(cache.resolve_font(id).unwrap().data(), AHEM);
    let latin = shape(&mut cache, "ABC", TextStyle::default());
    let latin_id = latin.glyphs()[0].key.font_id;
    let latin_key = checked_key(&cache, latin_id);
    assert_ne!(id, latin_id);
    drop(latin);
    let snapshot = cache.font_snapshot();
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("ABC".into()), NodeStyle::default());
    tree.node_mut(node)
        .unwrap()
        .set_text_style(Some(style))
        .unwrap();
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let layout = |tree: &mut UiTree, cache: &mut TextLayoutCache| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([200., 80.])).with_text(cache, 1.))
    };
    layout(&mut tree, &mut cache);
    extract_draw_list(&tree, node, &mut cache, &mut paint, 1., &mut draw);
    assert_eq!(draw.glyphs()[0].key.font_id, id);
    if replace {
        assert!(cache.replace_font_set(handle, FontSet::new().with_bytes(INTER)));
    } else {
        assert!(cache.unmount_font_set(handle));
    }
    assert!(cache.font_snapshot().is_empty());
    assert!(!old.is_compatible_with(&cache));
    assert!(weak.strong_count() > 0);
    old.reflow_width(Some(30.), Alignment::Start, 0.);
    assert_eq!(snapshot.font_scope(), old.font_scope());
    for glyph in old.glyphs().iter().chain(draw.glyphs()) {
        for resolver in [&snapshot, old.font_snapshot().unwrap()] {
            assert_eq!(checked_key(resolver, glyph.key.font_id), old_key);
        }
    }
    let mut in_flight = DrawList::new();
    old.emit_draw_list([0.; 2], Color::BLACK, &mut in_flight)
        .unwrap();
    assert_eq!(in_flight.font_scope(), snapshot.font_scope());
    drop(old);
    assert!(weak.strong_count() > 0);
    drop(snapshot);
    assert_eq!(weak.strong_count(), 0);
    assert!(base_weak.strong_count() > 0);
    let reshaped = shape(&mut cache, "ABC", TextStyle::default());
    let new_id = reshaped.glyphs()[0].key.font_id;
    assert_ne!(new_id, latin_id);
    assert_eq!(checked_key(&cache, new_id), latin_key);
    drop(reshaped);
    layout(&mut tree, &mut cache);
    extract_draw_list(&tree, node, &mut cache, &mut paint, 1., &mut draw);
    assert_eq!(draw.font_scope(), cache.font_scope());
    assert_eq!(checked_key(&cache, draw.glyphs()[0].key.font_id), latin_key);
    if replace {
        assert!(cache.unmount_font_set(handle));
    }
    let scope = cache.font_scope();
    assert!(!cache.unmount_font_set(handle));
    assert!(!cache.replace_font_set(handle, FontSet::new()));
    assert_eq!(cache.font_scope(), scope);
    assert!(cache.unmount_font_set(base_id));
    assert_eq!(base_weak.strong_count(), 0);
}

#[test]
fn replace_preserves_in_flight_resolvers_and_reclaims_bytes() {
    swap(true);
}
#[test]
fn unmount_preserves_in_flight_resolvers_and_reclaims_bytes() {
    swap(false);
}

fn assert_geometry(p: &ShapedParagraph, text: &str) {
    assert_eq!(p.logical_bounds(), Rect::new(0., 0., p.width(), p.height()));
    let snapshot = p.font_snapshot().unwrap();
    assert_eq!(snapshot.font_scope(), p.font_scope());
    let mut cursor = 0;
    for (i, run) in p.runs().iter().enumerate() {
        assert_eq!(run.glyph_range.start, cursor);
        assert!(text.get(run.byte_range.clone()).is_some());
        assert_eq!(run.baseline, p.visual_lines()[run.line_index].baseline);
        assert_eq!(run.font_key, snapshot.resolve_font_key(run.font_id));
        let mut advance = 0.;
        for c in p.clusters().iter().filter(|c| c.run_index == i) {
            assert_eq!(c.line_index, run.line_index);
            assert_eq!(c.is_rtl, run.is_rtl);
            assert_eq!(c.glyph_range.start, cursor);
            assert!(
                run.byte_range.start <= c.byte_range.start
                    && c.byte_range.end <= run.byte_range.end
            );
            assert!(text.get(c.byte_range.clone()).is_some());
            for glyph in &p.glyphs()[c.glyph_range.clone()] {
                assert_eq!(glyph.key.font_id, run.font_id);
            }
            cursor = c.glyph_range.end;
            advance += c.advance;
        }
        assert!((advance - run.advance).abs() < 0.001);
        assert_eq!(run.glyph_range.end, cursor);
    }
    assert_eq!(cursor, p.glyphs().len());
    assert_eq!(
        p.missing_glyphs().len(),
        p.clusters()
            .iter()
            .filter(|c| !c.byte_range.is_empty())
            .flat_map(|c| &p.glyphs()[c.glyph_range.clone()])
            .filter(|g| g.key.glyph_id == 0)
            .count()
    );
}

#[test]
fn reflow_rebuilds_source_geometry_and_missing_glyph_diagnostics() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(INTER);
    let text = "12 34 56 \u{10ffff}";
    let request = |width| {
        ParagraphShapeRequest::new(text, TextStyle::default())
            .with_scale_factor(1.5)
            .with_max_width(width)
    };
    let mut p = ShapedParagraph::default();
    cache.shape_paragraph(&request(None), &mut p);
    assert_geometry(&p, text);
    assert_eq!(p.visual_lines().len(), 1);
    assert_eq!(p.missing_glyphs().len(), 1);
    let missing = &p.missing_glyphs()[0];
    assert_eq!(missing.byte_range, 9..13);
    assert!(!format!("{missing:?}").contains('\u{10ffff}'));
    assert_eq!(missing.font_key, cache.resolve_font_key(missing.font_id));
    let wide = p.ink_bounds();
    assert!(wide.width > 0. && wide.height > 0.);
    assert!(p.clusters().iter().any(|c| c.is_whitespace));
    for width in [Some(25.), Some(50.), None] {
        p.reflow_width(width, Alignment::Start, 0.);
        assert_geometry(&p, text);
        let mut fresh = ShapedParagraph::default();
        cache.shape_paragraph(&request(width), &mut fresh);
        assert_eq!(p.visual_lines(), fresh.visual_lines());
        assert_eq!(p.glyphs(), fresh.glyphs());
        assert_eq!(p.runs(), fresh.runs());
        assert_eq!(p.clusters(), fresh.clusters());
        assert_eq!(p.ink_bounds(), fresh.ink_bounds());
        assert_eq!(p.missing_glyphs(), fresh.missing_glyphs());
        if width.is_some() {
            assert!(p.missing_glyphs()[0].line_index > 0);
            assert!(p.ink_bounds().height > wide.height);
        }
    }
    for text in ["", "   ", "\n"] {
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(text, TextStyle::default()),
            &mut p,
        );
        assert_eq!(p.ink_bounds(), Rect::default());
        assert!(p.missing_glyphs().is_empty());
    }
}

#[test]
fn ink_excludes_whitespace_and_is_measured_in_logical_pixels() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let mut p = ShapedParagraph::default();
    for scale in [1., 2.] {
        let style = TextStyle::default().with(|s| s.font_size = Length::Px(24.));
        cache.shape_paragraph(
            &ParagraphShapeRequest::new("  H  ", style)
                .with_scale_factor(scale)
                .with_quantize(false),
            &mut p,
        );
        let ink = p.ink_bounds();
        assert!(ink.x > 8. && ink.width > 10. && ink.width < 19., "{ink:?}");
        assert!(ink.height > 15. && ink.height < 19. && ink.height < p.height());
        assert!((ink.y + ink.height - p.runs()[0].baseline).abs() < 0.01);
        assert_eq!(p.runs()[0].font_size, 24.);
    }
}

#[test]
fn metric_ranges_survive_collapse_isolates_and_inline_boxes() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS);
    for (text, direction, word) in [
        ("   a     bold   z   ", TextDirection::Ltr, "bold"),
        ("אב 123 גד", TextDirection::Rtl, "123"),
        ("  אב    123    גד  ", TextDirection::Rtl, "גד"),
        ("   a    \u{fffc}  bold  z", TextDirection::Ltr, "bold"),
    ] {
        let mut span = ParagraphMetricSpan::default();
        let start = text.find(word).unwrap();
        span.range = start..start + word.len();
        span.size = Some(29.);
        span.weight = Some(FontWeight::BOLD);
        let style = TextStyle::default().with(|s| {
            s.white_space = WhiteSpace::Normal;
            s.font_size = Length::Px(13.);
        });
        let mut slot = ParagraphInlineBox::default();
        slot.byte_index = text.find('\u{fffc}').unwrap_or(text.len());
        slot.width = 18.;
        slot.height = 12.;
        slot.id = 42;
        let mut p = ShapedParagraph::default();
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(text, style)
                .with_direction(direction)
                .with_metric_spans(std::slice::from_ref(&span))
                .with_inline_boxes(&[slot]),
            &mut p,
        );
        assert_geometry(&p, text);
        let mut covered = 0;
        for cluster in p.clusters().iter().filter(|c| !c.byte_range.is_empty()) {
            let selected = span.range.contains(&cluster.byte_range.start);
            let run = &p.runs()[cluster.run_index];
            assert_eq!(
                run.font_size,
                if selected { 29. } else { 13. },
                "{text} {cluster:?}"
            );
            if selected {
                covered += cluster.byte_range.len();
                assert!(
                    p.font_snapshot()
                        .unwrap()
                        .font(run.font_id)
                        .unwrap()
                        .synthesis
                        .embolden()
                );
            }
        }
        assert_eq!(covered, word.len());
        if direction == TextDirection::Rtl {
            assert!(p.runs().iter().any(|r| r.is_rtl));
        }
        let mut boxes = vec![];
        p.inline_boxes(|id, rect| boxes.push((id, rect.width)));
        assert_eq!(boxes.len(), usize::from(text.contains('\u{fffc}')));
        if !boxes.is_empty() {
            assert_eq!(boxes, [(42, 18.)]);
        }
    }
}

#[test]
fn direct_and_editor_paint_share_glyph_coalescing_and_decorations() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let origin = [8., 9.];
    let mut p = ShapedParagraph::default();
    for private in [true, false] {
        cache.shape_paragraph(
            &ParagraphShapeRequest::new("abcd", TextStyle::default()).with_private(private),
            &mut p,
        );
        p.set_render_mode(TextRenderMode::Mtsdf);
        for pattern in [
            TextDecorationStyle::Wavy,
            TextDecorationStyle::Solid,
            TextDecorationStyle::Dotted,
            TextDecorationStyle::Dashed,
        ] {
            let mut style = ParagraphPaintStyle::default();
            assert!(!style.strikethrough);
            style.foreground = Some(Color::WHITE);
            style.background = Some(Color::BLACK);
            style.decoration_color = Some(Color::BLACK);
            style.underline = Some(pattern);
            style.strikethrough = true;
            let mut other = ParagraphPaintStyle::default();
            other.foreground = Some(Color::WHITE);
            let spans = [
                ParagraphPaintSpan::new(0..2, style),
                ParagraphPaintSpan::new(2..4, other),
            ];
            let mut direct = DrawList::new();
            p.emit_draw_list_styled(origin, Color::BLACK, &spans, &mut direct)
                .unwrap();
            let mut modified = DrawList::new();
            p.emit_draw_list_with_modifier(
                origin,
                Color::BLACK,
                &spans,
                1.,
                |_| {
                    assert!(!private);
                    GlyphModifierOutput::IDENTITY
                },
                &mut modified,
            )
            .unwrap();
            assert_eq!(modified.commands(), direct.commands());
            assert_eq!(modified.glyphs(), direct.glyphs());
            assert_eq!(direct.font_scope(), p.font_scope());
            assert_eq!(direct.glyphs().len(), p.glyphs().len());
            assert_eq!(direct.glyphs()[0].x, p.glyphs()[0].x + origin[0]);
            let [
                DrawCmd::SdfQuad { .. },
                DrawCmd::GlyphRun {
                    source,
                    color,
                    flags,
                    ..
                },
                DrawCmd::SdfQuad {
                    bounds: underline, ..
                },
                DrawCmd::SdfQuad {
                    bounds: strike,
                    fill,
                    ..
                },
            ] = direct.commands()
            else {
                panic!("{:?}", direct.commands())
            };
            assert_eq!(flags.render_mode(), TextRenderMode::Mtsdf);
            assert_eq!(*color, Color::WHITE);
            assert_eq!(*fill, Color::BLACK);
            assert!(
                strike.y < p.runs()[0].baseline + origin[1]
                    && strike.y < underline.y
                    && strike.height > 0.
            );
            assert_eq!(strike.width, underline.width);
            assert_eq!(
                matches!(source, GlyphRunSource::PrivateText { .. }),
                private
            );
            assert_eq!(matches!(source, GlyphRunSource::Text { .. }), !private);
            let mut editor = DrawList::new();
            p.paint_glyphs(
                origin,
                Color::BLACK,
                &spans,
                &mut EditorPaintContext::new(
                    &mut editor,
                    p.font_scope(),
                    Rect::new(0., 0., 200., 200.),
                    1.,
                ),
            )
            .unwrap();
            assert_eq!(
                direct.commands(),
                &editor.commands()[1..editor.commands().len() - 1]
            );
            assert_eq!(direct.glyphs(), editor.glyphs());
            p.emit_draw_list(origin, Color::WHITE, &mut direct).unwrap();
            assert_eq!(direct.glyphs().len(), 2 * p.glyphs().len());
        }
    }
}

#[test]
fn direct_paint_rejects_invalid_input_without_mutating_the_list() {
    let mut p = ShapedParagraph::default();
    let mut out = DrawList::new();
    assert!(p.font_snapshot().is_none());
    assert_eq!(
        p.emit_draw_list([0.; 2], Color::BLACK, &mut out),
        Err(ParagraphPaintError::FontScopeMismatch)
    );
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    cache.shape_paragraph(
        &ParagraphShapeRequest::new("éabc", TextStyle::default()),
        &mut p,
    );
    out.set_font_scope(FontScope::new(77, 33));
    for ranges in [
        vec![0..1, 2..3],
        vec![0..3, 2..4],
        vec![4..5, 2..3],
        vec![0..2, 3..6],
    ] {
        let spans: Vec<_> = ranges
            .into_iter()
            .map(|r| ParagraphPaintSpan::new(r, Default::default()))
            .collect();
        let before = out.cache_key();
        assert_eq!(
            p.emit_draw_list_styled([0.; 2], Color::BLACK, &spans, &mut out),
            Err(ParagraphPaintError::InvalidSpans)
        );
        assert_eq!(out.cache_key(), before);
        assert!(out.glyphs().is_empty() && out.commands().is_empty());
    }
    for glyphs_only in [true, false] {
        let mut out = DrawList::new();
        if glyphs_only {
            out.append_glyphs_at(p.glyphs(), [0.; 2]);
        } else {
            out.push_quad(
                Rect::new(0., 0., 1., 1.),
                Color::BLACK,
                Default::default(),
                1.,
                Default::default(),
            );
        }
        let before = out.cache_key();
        assert_eq!(
            p.emit_draw_list([0.; 2], Color::BLACK, &mut out),
            Err(ParagraphPaintError::FontScopeMismatch)
        );
        assert_eq!(out.cache_key(), before);
        assert_eq!(out.commands().len(), usize::from(!glyphs_only));
        assert_eq!(
            out.glyphs().len(),
            if glyphs_only { p.glyphs().len() } else { 0 }
        );
    }
}

#[test]
fn sfnt_without_family_metadata_is_rejected_before_revision_changes() {
    let mut bytes = AHEM.to_vec();
    let table_count = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let name = bytes[12..12 + 16 * table_count]
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .find(|entry| &entry[..4] == b"name")
        .unwrap();
    name[..4].copy_from_slice(b"xxxx");
    let mut cache = TextLayoutCache::new();
    let scope = cache.font_scope();
    assert_eq!(
        cache.register_font_face_bytes(&bytes, 0),
        Err(FontRegistrationError::NoValidFace)
    );
    assert!(matches!(
        FontSet::new().try_with_face_bytes(&bytes, 0),
        Err(FontRegistrationError::NoValidFace)
    ));
    assert!(!cache.has_fonts());
    assert_eq!(cache.font_scope(), scope);
}

#[test]
fn mounting_is_incremental_and_foreign_generations_are_rejected() {
    let mut cache = TextLayoutCache::new();
    let id = cache.mount_font_set(FontSet::new().with_bytes(NOTO));
    let mut other = FontDatabase::new();
    let foreign = other.mount_font_set(FontSet::new());
    assert!(!other.unmount_font_set(id));
    assert!(!cache.replace_font_set(foreign, FontSet::new()));
    let first = shape(&mut cache, "old", TextStyle::default());
    let old = first.font_snapshot().unwrap();
    let font_id = first.glyphs()[0].key.font_id;
    let mut fonts = cache.font_collection().clone();
    let original_family = fonts.family_id("Noto Sans").unwrap();
    cache.mount_font_set(FontSet::new().with_bytes(AHEM));
    let snapshot = cache.font_snapshot();
    assert_ne!(snapshot.font_scope(), old.font_scope());
    assert!(std::ptr::eq(
        snapshot.font(font_id).unwrap(),
        old.font(font_id).unwrap()
    ));
    assert_eq!(
        cache.font_collection().clone().family_id("Noto Sans"),
        Some(original_family)
    );
    assert!(!first.is_compatible_with(&cache));
    let next = shape(&mut cache, "new", TextStyle::default());
    assert_eq!(next.glyphs()[0].key.font_id, font_id);
}

#[test]
fn ligature_clusters_and_bitmap_ink_survive_detached_reflow() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING);
    cache.register_font_bytes(font_test_data::CBDT);
    let mut p = shape(
        &mut cache,
        "ffi",
        TextStyle::default().with(|s| s.word_break = WordBreak::BreakAll),
    );
    let emoji = shape(&mut cache, "\u{1f600}", TextStyle::default());
    assert!(emoji.ink_bounds().width > 0. && emoji.ink_bounds().height > 0.);
    assert!(emoji.missing_glyphs().is_empty());
    drop(cache);
    for width in [None, Some(1.), None] {
        p.reflow_width(width, Alignment::Start, 0.);
        assert_geometry(&p, "ffi");
        if width.is_some() {
            assert!(p.clusters().len() > 1);
        } else {
            assert_eq!(p.clusters().len(), 1);
            assert_eq!(p.clusters()[0].byte_range, 0..3);
            assert_eq!(p.clusters()[0].glyph_range, 0..1);
        }
    }
}

#[test]
fn empty_space_outline_under_combining_mark_adds_no_ink() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let p = shape(
        &mut cache,
        " \u{0301}",
        TextStyle::default().with(|s| s.white_space = WhiteSpace::Pre),
    );
    assert_eq!(p.glyphs().len(), 2);
    assert!(p.missing_glyphs().is_empty());
    assert_eq!(p.clusters()[0].byte_range, 0..3);
    let ink = p.ink_bounds();
    assert!(ink.width > 0. && ink.height > 0.);
    assert!(ink.y + ink.height < p.visual_lines()[0].baseline, "{ink:?}");
}

#[test]
fn synthetic_ink_expands_before_skew_in_logical_space() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let regular = shape(&mut cache, "H", TextStyle::default());
    let original = regular.ink_bounds();
    for (weight, style) in [
        (FontWeight::BOLD, FontStyle::Normal),
        (FontWeight::NORMAL, FontStyle::Italic),
        (FontWeight::BOLD, FontStyle::Italic),
    ] {
        let p = shape(
            &mut cache,
            "H",
            TextStyle::default().with(|s| {
                s.font_weight = weight;
                s.font_style = style;
            }),
        );
        let run = &p.runs()[0];
        let source = p
            .font_snapshot()
            .unwrap()
            .resolve_font(run.font_id)
            .unwrap();
        assert_eq!(source.embolden(), weight == FontWeight::BOLD);
        assert_eq!(source.skew_degrees().is_some(), style == FontStyle::Italic);
        let ink = p.ink_bounds();
        let outset = run.font_size * source.embolden_outset_em();
        let expected_height = original.height + 2. * outset;
        let slope = source.skew_degrees().unwrap_or_default().to_radians().tan();
        let expected_width = original.width + 2. * outset + expected_height * slope.abs();
        assert!(ink.width > original.width);
        assert!((ink.width - expected_width).abs() < 0.001);
        assert!((ink.height - expected_height).abs() < 0.001);
        if source.embolden() {
            assert!(ink.height > original.height && ink.y < original.y);
        }
    }
}

#[test]
fn line_ranges_exclude_trimmed_source_spaces_on_either_side_of_a_break() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    for (text, mode, expected) in [
        ("a   \n   b", WhiteSpace::PreLine, &[0..5, 8..9][..]),
        ("   a   ", WhiteSpace::Normal, std::slice::from_ref(&(3..4))),
    ] {
        let p = shape(
            &mut cache,
            text,
            TextStyle::default().with(|s| s.white_space = mode),
        );
        assert_eq!(p.visual_lines().len(), expected.len());
        for (index, bytes) in expected.iter().enumerate() {
            assert_eq!(&p.visual_lines()[index].bytes, bytes);
            let mut runs = p.runs().iter().filter(|r| r.line_index == index);
            let first = runs.next().unwrap();
            let last = runs.next_back().unwrap_or(first);
            assert_eq!(first.byte_range.start..last.byte_range.end, *bytes);
        }
    }
}

#[test]
fn diagnostics_require_source_and_visible_missing_whitespace_has_ink() {
    let mut cache = TextLayoutCache::new();
    let empty = shape(&mut cache, "no fonts", TextStyle::default());
    assert!(empty.glyphs().is_empty() && empty.missing_glyphs().is_empty());
    assert_eq!(empty.ink_bounds(), Rect::default());
    cache.register_font_bytes(NOTO);
    let space = shape(&mut cache, "\u{1680}", TextStyle::default());
    assert!(space.clusters()[0].is_whitespace);
    assert_eq!(space.glyphs()[0].key.glyph_id, 0);
    assert_eq!(space.missing_glyphs()[0].byte_range, 0..3);
    assert!(space.ink_bounds().width > 0. && space.ink_bounds().height > 0.);
    let rtl = shape(
        &mut cache,
        "123",
        TextStyle::default().with(|s| s.direction = TextDirection::Rtl),
    );
    assert!(rtl.clusters().iter().any(|c| c.byte_range.is_empty()));
    assert!(rtl.missing_glyphs().is_empty());
}

#[test]
fn pushed_faces_return_the_same_metadata_as_direct_registration() {
    let mut cache = TextLayoutCache::new();
    let mut set = FontSet::new();
    let data = Arc::new(collection());
    let original = Arc::downgrade(&data);
    let expected = cache.register_font_face_bytes(&data, 1).unwrap();
    let selected = set.try_push_face(Blob::new(data), 1).unwrap();
    assert_eq!(selected, expected);
    assert_eq!(original.strong_count(), 0);
    let cloned = set.clone();
    let emoji = set.try_push_face_bytes(font_test_data::CBDT, 0).unwrap();
    assert_eq!(
        emoji,
        cache
            .register_font_face_bytes(font_test_data::CBDT, 0)
            .unwrap()
    );
    assert!(emoji.is_color_font());
    assert!(set.try_push_face_bytes(AHEM, 1).is_err());
    assert_eq!(set.len(), 2);
    assert_eq!(cloned.len(), 1);
    let mut mounted = TextLayoutCache::new();
    mounted.mount_font_set(set);
    let p = shape(&mut mounted, "A", TextStyle::default());
    assert_eq!(p.runs()[0].font_key, Some(selected.instance_key()));
}

#[test]
fn empty_and_rejected_mounts_preserve_cached_layouts_and_live_handles() {
    for set in [FontSet::new(), FontSet::new().with_bytes(b"invalid")] {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(NOTO);
        let p = shape(&mut cache, "abc", TextStyle::default());
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text("abc".into()), NodeStyle::default());
        let style = TextStyle::default();
        let style = style.resolve(fret_core::Direction::Ltr, None, 16.);
        let key = (tree.id(), node);
        let before = cache.shape_glyph_runs(key, "abc", style, None, 1.).to_vec();
        let shapes = cache.shape_count();
        let handle = cache.mount_font_set(set);
        assert!(cache.font_database().contains_font_set(handle));
        assert!(p.is_compatible_with(&cache));
        assert_eq!(
            cache.glyphs(key, "abc", style, None, 1.),
            Some(before.as_slice())
        );
        assert_eq!(cache.shape_count(), shapes);
        assert!(cache.replace_font_set(handle, FontSet::new().with_bytes(AHEM)));
        assert!(!p.is_compatible_with(&cache));
        assert!(cache.unmount_font_set(handle));
    }
}

#[test]
fn paragraph_modulation_uses_visual_clusters_and_reuses_draw_storage() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(NOTO);
    let mut paragraph = shape(
        &mut cache,
        "office\nAé",
        TextStyle::default().with(|s| s.render_mode = TextRenderMode::Sdf),
    );
    assert_eq!(paragraph.render_mode(), TextRenderMode::Sdf);
    let glyphs = paragraph.glyphs().to_vec();
    let mode = TextRenderMode::PixelCrisp {
        base_ppem: 17,
        world_aa: true,
    };
    paragraph.set_render_mode(mode);
    let mut style = ParagraphPaintStyle::default();
    style.foreground = Some(Color::WHITE);
    style.background = Some(Color::BLACK);
    style.underline = Some(TextDecorationStyle::Solid);
    style.strikethrough = true;
    let spans = [ParagraphPaintSpan::new(1..5, style)];
    let mut out = DrawList::new();
    let emit = |out: &mut DrawList| {
        out.clear();
        let mut seen = 0;
        paragraph
            .emit_draw_list_with_modifier(
                [2., 3.],
                Color::BLACK,
                &spans,
                1.25,
                |ctx| {
                    let cluster = &paragraph.clusters()[ctx.cluster_index];
                    assert!(cluster.glyph_range.contains(&seen));
                    assert_eq!(ctx.glyph_ordinal, seen);
                    assert_eq!(ctx.glyph_count, glyphs.len());
                    assert_eq!(ctx.cluster_count, paragraph.clusters().len());
                    assert_eq!(ctx.line_index, cluster.line_index);
                    assert_eq!(ctx.byte_range, cluster.byte_range);
                    assert_eq!(ctx.time_seconds, 1.25);
                    seen += 1;
                    let mut output = GlyphModifierOutput::default();
                    output.offset = [1., f32::NAN];
                    output.color_scale = [-1., f32::INFINITY, 2., 0.5];
                    output
                },
                out,
            )
            .unwrap();
        assert_eq!(seen, glyphs.len());
    };
    emit(&mut out);
    assert_eq!(
        allocation_counter::measure(|| emit(&mut out)).count_total,
        0
    );
    assert_eq!(paragraph.glyphs(), glyphs);
    assert!(
        paragraph
            .clusters()
            .iter()
            .any(|cluster| cluster.line_index == 1)
    );
    let mut plain = DrawList::new();
    paragraph
        .emit_draw_list_styled([2., 3.], Color::BLACK, &spans, &mut plain)
        .unwrap();
    assert_eq!(out.commands(), plain.commands());
    for (actual, original) in out.glyphs().iter().zip(glyphs) {
        assert_eq!(actual.x, original.x + 3.);
        assert_eq!(actual.y, original.y + 3.);
    }
    for cmd in out.commands() {
        if let DrawCmd::GlyphRun { flags, source, .. } = cmd {
            assert_eq!(flags.render_mode(), mode);
            assert!(
                out.glyph_modulations(*source)
                    .unwrap()
                    .iter()
                    .all(|m| m.color_scale == [0., 1., 2., 0.5])
            );
        }
    }
    let mut foreign = DrawList::new();
    foreign.push_quad(
        Rect::default(),
        Color::BLACK,
        Default::default(),
        1.,
        Default::default(),
    );
    assert_eq!(
        paragraph.emit_draw_list_with_modifier(
            [0.; 2],
            Color::WHITE,
            &[],
            0.,
            |_| panic!(),
            &mut foreign
        ),
        Err(ParagraphPaintError::FontScopeMismatch)
    );
}

#[test]
fn variable_font_paint_bounds_enclose_baked_glyphs_and_stay_incremental() {
    use fret_core::paint::{PaintBoundsCache, PaintDamagePath, extract_draw_list_with_damage};
    use fret_render::raster::{BakedGlyphRepresentation, GlyphBakeRecipe, GlyphRasterizer};

    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(include_bytes!(
        "../../../registries/fret-ui-app/fonts/InterVariable.ttf"
    ));
    let mut bounds_cache = PaintBoundsCache::default();
    let mut rasterizer = GlyphRasterizer::default();

    let cases = [
        (15.0, FontWeight::NORMAL, FontStyle::Normal),
        (32.0, FontWeight::BOLD, FontStyle::Normal),
        (24.0, FontWeight::BLACK, FontStyle::Oblique(Some(14.0))),
        (18.0, FontWeight::LIGHT, FontStyle::Italic),
    ];
    for (size_px, weight, slant) in cases {
        let style = TextStyle::default().with(|s| {
            s.font_size = Length::Px(size_px);
            s.font_weight = weight;
            s.font_style = slant;
        });
        let paragraph = shape(&mut cache, "AgjpqW 0123", style);
        let mut list = DrawList::new();
        paragraph
            .emit_draw_list([12.0, 20.0], Color::BLACK, &mut list)
            .unwrap();
        let glyph_cmd = list
            .commands()
            .iter()
            .find(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
            .expect("variable text emits a GlyphRun");
        assert!(
            list.glyphs().iter().any(|g| {
                cache
                    .font(g.key.font_id)
                    .is_some_and(|f| f.normalized_coords.iter().any(|&c| c != 0))
            }),
            "case ({size_px}, {weight:?}, {slant:?}) must exercise non-default variable coordinates"
        );

        let local = bounds_cache
            .local_bounds(&list, glyph_cmd, &cache, 1.0)
            .expect("variable monochrome outline font must produce conservative bounds");
        assert!(local.width > 0.0 && local.height > 0.0);

        // Warm lookups must incur zero heap allocations.
        assert_eq!(
            allocation_counter::measure(|| {
                assert_eq!(
                    bounds_cache.local_bounds(&list, glyph_cmd, &cache, 1.0),
                    Some(local)
                );
            })
            .count_total,
            0
        );

        for glyph in list.glyphs() {
            let source = cache.resolve_font(glyph.key.font_id).unwrap();
            let recipe =
                GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, glyph.key.size_px_q4);
            if let Some(baked) = rasterizer
                .bake_glyph(&source, glyph.key.glyph_id, recipe)
                .unwrap()
            {
                let b = baked.bounds;
                let gx0 = glyph.x + b.x;
                let gy0 = glyph.y + b.y;
                let gx1 = gx0 + b.width;
                let gy1 = gy0 + b.height;
                assert!(
                    gx0 >= local.x
                        && gy0 >= local.y
                        && gx1 <= local.x + local.width
                        && gy1 <= local.y + local.height,
                    "glyph {:?} baked box [{gx0}, {gy0}, {gx1}, {gy1}] escaped conservative bounds {local:?}",
                    glyph.key
                );
            }
        }
    }

    // Space-only variable runs have empty ink and must not fall back to full damage.
    let spaces = shape(
        &mut cache,
        "   ",
        TextStyle::default().with(|s| s.font_size = Length::Px(24.0)),
    );
    let mut space_list = DrawList::new();
    spaces
        .emit_draw_list([0.0, 0.0], Color::BLACK, &mut space_list)
        .unwrap();
    for cmd in space_list.commands() {
        if matches!(cmd, DrawCmd::GlyphRun { .. }) {
            assert_eq!(
                bounds_cache.local_bounds(&space_list, cmd, &cache, 1.0),
                Some(Rect::default())
            );
        }
    }

    // End-to-end PaintDamage must remain incremental when editing variable-font text.
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(640.0);
            s.height = Length::Px(480.0);
        }),
    );
    let text_style = TextStyle::default().with(|s| {
        s.font_size = Length::Px(16.0);
        s.font_weight = FontWeight::MEDIUM;
    });
    let line_a = tree
        .spawn_child(
            root,
            NodeKind::Text("Heading line".into()),
            NodeStyle::default(),
        )
        .unwrap();
    tree.node_mut(line_a)
        .unwrap()
        .set_text_style(Some(text_style.clone()))
        .unwrap();
    let line_b = tree
        .spawn_child(
            root,
            NodeKind::Text("Body paragraph".into()),
            NodeStyle::default(),
        )
        .unwrap();
    tree.node_mut(line_b)
        .unwrap()
        .set_text_style(Some(text_style))
        .unwrap();

    let mut paint_cache = PaintCache::new();
    let mut draw_list = DrawList::new();
    let vp = ViewportMetrics::new([640.0, 480.0]);

    tree.layout(LayoutPass::new(vp).with_text(&mut cache, 1.0));
    tree.clear_dirty();
    extract_draw_list_with_damage(
        &tree,
        root,
        &mut cache,
        &mut paint_cache,
        1.0,
        &mut draw_list,
    );

    tree.set_text_authoritative(line_b, "Body paragraph edited")
        .unwrap();
    tree.layout(LayoutPass::new(vp).with_text(&mut cache, 1.0));
    tree.clear_dirty();
    let damage = extract_draw_list_with_damage(
        &tree,
        root,
        &mut cache,
        &mut paint_cache,
        1.0,
        &mut draw_list,
    );
    assert_eq!(
        paint_cache.last_stats().damage,
        PaintDamagePath::Incremental
    );
    let damage_area = damage.area();
    assert!(
        damage_area > 0.0 && damage_area < 640.0 * 480.0 * 0.5,
        "expected tight incremental damage for variable-font edit, got area={damage_area}"
    );
}
