use super::*;
use crate::{NodeKind, NodeStyle};

#[test]
fn measured_labels_survive_removal_and_share_display_shapes() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut tree = UiTree::new();
    cache.bind_tree(&tree, 1.25);
    let style = TextStyle::default();
    let style = style.resolved(14.);
    let labels: Vec<_> = (0..200).map(|i| format!("label {i}")).collect();
    for generation in 0..2 {
        let before = cache.shape_count();
        let mut nodes = Vec::new();
        for label in &labels {
            let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
            nodes.push(id);
            cache.measure_intrinsic(
                (tree.id(), id),
                label.as_str(),
                style,
                AvailableSpace::Definite(240.),
                1.25,
            );
        }
        let measured = cache.shape_count();
        if generation > 0 {
            assert_eq!(measured, before);
        }
        for (&id, label) in nodes.iter().zip(&labels) {
            assert!(
                !cache
                    .shape_glyph_runs((tree.id(), id), label, style, Some(160.), 1.25)
                    .is_empty()
            );
        }
        assert_eq!(cache.shape_count(), measured);
        for id in nodes {
            assert!(tree.remove_subtree(id));
        }
        cache.prune_removed(&tree);
    }
}

#[test]
fn greedy_width_interval_preserves_wrapped_lines_and_glyphs() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let label = "abc def ghi jkl";
    let style = TextStyle::default();
    let style = style.resolved(10.);
    let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
    let key = (tree.id(), id);
    let size = cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(95.), 1.);
    let glyphs = cache
        .shape_glyph_runs(key, label, style, Some(95.), 1.)
        .to_vec();
    let entry = cache.entries.get(key).unwrap();
    assert!(entry.layout.len() > 1);
    let revision = entry.run_revision;
    let lower = entry.layout.full_width();
    assert!(lower < 95.);
    let report = allocation_counter::measure(|| {
        for width in [94., lower, 93.] {
            assert_eq!(
                cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(width), 1.),
                size
            );
            assert_eq!(
                cache.shape_glyph_runs(key, label, style, Some(width), 1.),
                glyphs
            );
            assert_eq!(cache.entries.get(key).unwrap().run_revision, revision);
        }
    });
    assert_eq!(report.count_total, 0);
    cache.shape_glyph_runs(key, label, style, Some(35.), 1.);
    assert_ne!(cache.entries.get(key).unwrap().run_revision, revision);
}

#[test]
fn cleared_overlay_keeps_geometry_and_paint_shareable() {
    use crate::{
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::InlayDecoration,
    };
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("abc".into()), NodeStyle::default());
    assert!(tree.update_text_decorations(id, |o| o.push_inlay(InlayDecoration::new(1, "!"))));
    assert!(tree.update_text_decorations(id, |o| o.clear()));
    assert!(tree.text_decorations(id).unwrap().is_empty());
    let mut paint = PaintCache::new();
    let mut out = DrawList::new();
    let mut previous = None;
    for width in [120., 140., 160.] {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 40.])).with_text(&mut cache, 1.));
        let (entry, _) = cache.geometry(&tree, id, false).unwrap();
        assert!(entry.shareable);
        extract_draw_list(&tree, id, &mut cache, &mut paint, 1., &mut out);
        assert!(cache.entries.get((tree.id(), id)).unwrap().shareable);
        assert_eq!(
            *previous.get_or_insert(cache.shape_count()),
            cache.shape_count()
        );
    }
}

#[test]
fn unchanged_label_becoming_an_editor_detaches_without_reshaping() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let style = TextStyle::default();
    let style = style.resolved(10.);
    let label = "abc def ghi jkl";
    let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
    let key = (tree.id(), id);
    cache.shape_glyph_runs(key, label, style, Some(95.), 1.);
    let public = Arc::clone(&cache.entries.get(key).unwrap().layout);
    let before = cache.shape_count();
    let editor = cache.shape(
        key,
        label.into(),
        style,
        (Some(95.), 1.),
        TextPresentation {
            editable: true,
            ..Default::default()
        },
        (ShapePurpose::Edit, false),
    );
    assert!(!editor.shareable);
    assert!(editor.same_lines.is_none());
    assert!(!Arc::ptr_eq(&editor.layout, &public));
    assert_eq!(cache.shape_count(), before);
    let sibling = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
    let other = (tree.id(), sibling);
    cache.shape_glyph_runs(other, label, style, Some(95.), 1.);
    assert!(Arc::ptr_eq(
        &cache.entries.get(other).unwrap().layout,
        &public
    ));
}

#[test]
fn private_editor_selection_and_overlay_probes_never_populate_shared_shapes() {
    let mut tree = UiTree::new();
    let style = TextStyle::default();
    let style = style.resolved(15.);
    for (presentation, purpose, overlay) in [
        (
            TextPresentation {
                editable: true,
                ..Default::default()
            },
            ShapePurpose::Edit,
            false,
        ),
        (TextPresentation::default(), ShapePurpose::Edit, false),
        (
            TextPresentation {
                mask: Some('*'),
                ..Default::default()
            },
            ShapePurpose::Display,
            false,
        ),
        (
            TextPresentation {
                revealed: true,
                ..Default::default()
            },
            ShapePurpose::Edit,
            false,
        ),
        (TextPresentation::default(), ShapePurpose::Display, true),
    ] {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let id = tree.spawn(NodeKind::Text("draft".into()), NodeStyle::default());
            let entry = cache.shape_with_overlay(
                (tree.id(), id),
                "draft".into(),
                style,
                (None, 1.),
                presentation,
                (purpose, false, overlay),
            );
            shapes.push(Arc::clone(&entry.layout));
        }
        assert!(!Arc::ptr_eq(&shapes[0], &shapes[1]));
        let mut variations = FontVariationSettings::new();
        let (style, scale) = style.normalized(1., &mut variations);
        let pool = &mut cache.shaper.short_layouts;
        let home = pool.slot("draft", style, scale).unwrap();
        assert!(pool.find(home, "draft", style, scale).is_none());
    }
}

fn bits(measured: MeasuredText) -> [u32; 5] {
    let line = measured.first_line.unwrap();
    [
        measured.size.0,
        measured.size.1,
        line.baseline,
        line.block.height,
        line.block.top_trim,
    ]
    .map(f32::to_bits)
}

#[test]
fn simple_lines_match_parley_including_pairs_and_utf8_clusters() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
    let key = (tree.id(), id);
    let mut actual = TextLayoutCache::new();
    let mut oracle = TextLayoutCache::new();
    for cache in [&mut actual, &mut oracle] {
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
    }
    for cache in [&mut actual, &mut oracle] {
        cache.font_collection_mut().register_fonts(
            Blob::new(Arc::new(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS)),
            None,
        );
    }
    let style = TextStyle::default().with(|s| {
        s.font_family = "sans-serif, 'Noto Serif Hebrew'".into();
        s.text_box_trim = TextBoxTrim::CapBaseline;
    });
    let style = style.resolved(13.25);
    let labels = (' '..='~')
        .chain(['—', '×', '•', '±'])
        .map(|c| format!("a{c}b"))
        .chain(
            [
                "fi",
                "fl",
                "ffi",
                "AV",
                "To",
                "We",
                "re",
                "rd",
                "P00   42",
                "    Mesh  /  Object 42",
                "  P00   42",
                " ",
                "   ",
                "Message 1000000",
                "Web store",
                "Open",
                "Sent",
                "ID 2999",
                "— × • ±",
                "café",
                "שלום",
                "A בד",
                "漢字",
            ]
            .map(String::from),
        );
    for text in labels {
        for scale in [1., 1.25, 1.5] {
            let args = (None, scale);
            let a = actual.shape(
                key,
                text.as_str().into(),
                style,
                args,
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            let b = oracle.shape(
                key,
                text.as_str().into(),
                style,
                args,
                TextPresentation::default(),
                (ShapePurpose::Display, true),
            );
            let glyph_bits = |e: &CachedTextLayout| {
                e.glyphs
                    .iter()
                    .map(|g| (g.key, g.x.to_bits(), g.y.to_bits()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(glyph_bits(a), glyph_bits(b), "{text:?} {scale}");
            if text == "A בד" {
                assert_ne!(
                    a.glyphs[0].key.font_id,
                    a.glyphs.last().unwrap().key.font_id
                );
            }
            if text.trim().is_empty() {
                assert_eq!(
                    a.layout.full_width().to_bits(),
                    b.layout.full_width().to_bits()
                );
                assert_eq!(a.layout.width().to_bits(), b.layout.width().to_bits());
            }
            let reject = text.ends_with(' ') || text.contains(['`', '́', 'ש', 'ב', '漢']);
            assert_eq!(a.numeric.is_none(), reject, "{text:?}");
            if let Some(line) = a.numeric {
                assert_eq!(b.layout.len(), line.measured.lines);
                let expected = MeasuredText::new(&b.layout, b.layout.width(), 1, b.cap_trim, None);
                assert_eq!(bits(line.measured), bits(expected), "{text:?} {scale}");
                assert_eq!(line.height.to_bits(), b.height().to_bits());
                assert_eq!(line.trim, b.cap_trim);
                let ranges = b
                    .layout
                    .lines()
                    .flat_map(|l| l.runs())
                    .flat_map(|r| r.clusters())
                    .map(|c| c.text_range());
                assert!(
                    ranges.eq(text.char_indices().map(|(i, c)| i..i + c.len_utf8())),
                    "{text:?}"
                );
            } else {
                let ranges = |e: &CachedTextLayout| {
                    e.layout
                        .lines()
                        .flat_map(|l| l.runs())
                        .flat_map(|r| r.clusters())
                        .map(|c| c.text_range())
                        .collect::<Vec<_>>()
                };
                assert_eq!(ranges(a), ranges(b));
                let measure = |e: &CachedTextLayout| {
                    MeasuredText::new(
                        &e.layout,
                        e.layout.width(),
                        e.layout.len(),
                        e.cap_trim,
                        None,
                    )
                };
                assert_eq!(bits(measure(a)), bits(measure(b)));
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn desktop_counter_profiles_match_parley_with_and_without_digit_kerning() {
    let Some(windows) = std::env::var_os("WINDIR") else {
        return;
    };
    let fonts = std::path::Path::new(&windows).join("Fonts");
    for file in ["segoeui.ttf", "arial.ttf", "consola.ttf"] {
        let Ok(bytes) = std::fs::read(fonts.join(file)) else {
            continue;
        };
        let mut actual = TextLayoutCache::new();
        let mut oracle = TextLayoutCache::new();
        for cache in [&mut actual, &mut oracle] {
            assert_eq!(cache.register_font_bytes(&bytes), 1);
        }
        let mut tree = UiTree::new();
        let key = (
            tree.id(),
            tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
        );
        let style = TextStyle::default();
        let style = style.resolved(14.);
        for value in ["42", "11", "111", "    Mesh  /  Object 42", "  P00   42"] {
            let a = actual.shape(
                key,
                value.into(),
                style,
                (None, 1.),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            let b = oracle.shape(
                key,
                value.into(),
                style,
                (None, 1.),
                TextPresentation::default(),
                (ShapePurpose::Display, true),
            );
            assert_eq!(a.glyphs, b.glyphs, "{file} {value}");
            if let Some(line) = a.numeric {
                assert_eq!(
                    bits(line.measured),
                    bits(MeasuredText::new(
                        &b.layout,
                        b.layout.width(),
                        1,
                        b.cap_trim,
                        None
                    )),
                    "{file} {value}"
                );
            } else {
                assert!(value.contains("11"), "{file} {value}");
            }
        }
    }
}

#[test]
fn long_static_labels_share_the_same_layout() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let style = TextStyle::default();
    for len in [65, 128, 256] {
        let label = "a".repeat(len);
        let layouts = [(); 2].map(|_| {
            let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            cache.shape_glyph_runs(key, &label, style.resolved(14.), None, 1.);
            Arc::clone(&cache.entries.get(key).unwrap().layout)
        });
        assert!(Arc::ptr_eq(&layouts[0], &layouts[1]), "{len}");
    }
}

#[test]
fn wrapped_order_measurements_share_only_metrics() {
    let mut tree = UiTree::new();
    let mut actual = TextLayoutCache::new();
    let mut oracle = TextLayoutCache::new();
    for cache in [&mut actual, &mut oracle] {
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
    }
    let style = TextStyle::default();
    let style = style.resolved(14.);
    let width = AvailableSpace::Definite(180.);
    let mut visible = Vec::new();
    for i in 0..300 {
        let text = format!(
            "Order {i} — Check delivery address and confirm the requested shipping date before dispatch."
        );
        let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
        let key = (tree.id(), id);
        for mode in [
            width,
            AvailableSpace::MinContent,
            AvailableSpace::MaxContent,
        ] {
            let a = actual
                .measure_plain(key, text.as_str().into(), style, mode, 1.25)
                .unwrap();
            let b = oracle.measure_presented(
                key,
                text.as_str().into(),
                style,
                (mode, 1.25),
                TextPresentation::default(),
                (false, true, false),
            );
            assert_eq!(a.lines, b.lines);
            assert_eq!(bits(a), bits(b), "{i} {mode:?}");
        }
        let pool = &mut actual.shaper.short_layouts;
        let slot = pool.slot(&text, style, 1.25).unwrap();
        assert!(pool.find(slot, &text, style, 1.25).is_none());
        if (120..124).contains(&i) {
            visible.push((key, text));
        }
    }
    assert!(actual.shape_count() <= 4, "{}", actual.shape_count());
    let mut last = None;
    for (key, text) in visible {
        let painted = actual.shape_glyph_runs(key, &text, style, Some(180.), 1.25);
        let reference = oracle.shape(
            key,
            text.as_str().into(),
            style,
            (Some(180.), 1.25),
            TextPresentation::default(),
            (ShapePurpose::Display, true),
        );
        assert_eq!(painted, reference.glyphs);
        assert_ne!(last, Some(painted[8].key));
        last = Some(painted[8].key);
    }
    for (masked, editor, overlay) in [
        (true, true, false),
        (false, true, false),
        (false, false, true),
    ] {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let id = tree.spawn(NodeKind::Text("Order 101".into()), NodeStyle::default());
        let presentation = TextPresentation {
            mask: masked.then_some('*'),
            editable: editor,
            ..Default::default()
        };
        cache.measure_leaf(
            (tree.id(), id),
            "Order 101".into(),
            style,
            (width, 1.),
            (presentation, None, editor, overlay),
        );
        assert_eq!(cache.shaper.templates.bytes(), 0);
        // Warm a public equivalent and use a fresh private occupant. Even
        // a matching template must not bypass editor/overlay preparation.
        let public = tree.spawn(NodeKind::Text("Order 102".into()), NodeStyle::default());
        cache.measure_intrinsic((tree.id(), public), "Order 102", style, width, 1.);
        assert!(cache.shaper.templates.bytes() > 0);
        let private = tree.spawn(NodeKind::Text("Order 103".into()), NodeStyle::default());
        let before = cache.shape_count();
        cache.measure_leaf(
            (tree.id(), private),
            "Order 103".into(),
            style,
            (width, 1.),
            (presentation, None, editor, overlay),
        );
        assert!(cache.shape_count() > before);
    }
}

#[test]
fn repeated_wrapped_paragraphs_materialize_only_visible_rows() {
    use crate::{
        layout::{FlexDirection, LayoutPass, Overflow, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
    };
    use fret_render::{Color, DrawList};
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    let mut reference = TextLayoutCache::with_budget(0);
    for c in [&mut cache, &mut reference] {
        c.register_font_bytes(ttf_noto_sans::REGULAR);
    }
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Column;
            s.overflow_y = Overflow::Scroll;
            s.width = Length::Px(280.);
            s.height = Length::Px(320.);
        }),
    );
    let texts: Vec<_> = (0..12)
        .map(|i| {
            let text = format!(
                "{} {}",
                char::from(b'A' + i),
                "Please check the address and confirm the delivery window. ".repeat(5)
            );
            assert!((260..=400).contains(&text.len()));
            text
        })
        .collect();
    let row = NodeStyle::default().with(|s| {
        s.width = Length::Px(280.);
        s.min_height = Length::Px(0.);
        s.flex_shrink = 0.;
        s.text_color = Color::WHITE;
    });
    let style = TextStyle::default().with(|s| s.font_size = Length::Px(14.));
    let ids: Vec<_> = texts
        .iter()
        .cycle()
        .take(1000)
        .map(|text| {
            let id = tree
                .spawn_child(root, NodeKind::Text(text.as_str().into()), row.clone())
                .unwrap();
            tree.set_text_style(id, Some(style.clone())).unwrap();
            id
        })
        .collect();
    tree.layout(LayoutPass::new(ViewportMetrics::new([280., 320.])).with_text(&mut cache, 1.));
    assert!(cache.shape_count() <= 24, "{} shapes", cache.shape_count());
    assert_eq!(cache.entries.len(), 0);
    let expected: Vec<_> = texts
        .iter()
        .zip(&ids)
        .map(|(text, &id)| {
            let size = reference.measure_intrinsic(
                (tree.id(), id),
                text.as_str(),
                style.resolved(14.),
                AvailableSpace::Definite(280.),
                1.,
            );
            assert!(size.1 > 28.);
            size.1.to_bits()
        })
        .collect();
    for (&id, &height) in ids.iter().zip(expected.iter().cycle()) {
        let bounds = tree.bounds(id).unwrap();
        assert_eq!(
            [bounds.width.to_bits(), bounds.height.to_bits()],
            [280f32.to_bits(), height]
        );
        assert!(cache.measured.get((tree.id(), id)).is_some());
    }
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut cache,
        &mut PaintCache::new(),
        1.,
        &mut draw,
    );
    assert!(!draw.glyphs().is_empty());
    assert!(cache.entries.get((tree.id(), ids[0])).unwrap().layout.len() > 1);
    assert!(cache.entries.get((tree.id(), ids[999])).is_none());
    assert!(cache.entries.len() < 10);
}

#[test]
fn distinct_labels_keep_metrics_across_glyph_eviction_and_new_nodes() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    // Centering excludes the alphabet profile, forcing a real shape per key.
    let style = TextStyle::default().with(|s| s.alignment = Alignment::Center);
    for pass in 0..2 {
        for i in 0..512 {
            let label = format!(
                "Author {}{}",
                char::from(b'A' + (i / 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            );
            let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            cache.measure_intrinsic(
                key,
                label.as_str(),
                style.resolved(14.),
                AvailableSpace::Definite(160.),
                1.,
            );
            assert!(cache.measured.get(key).is_some());
            assert!(cache.entries.get(key).is_none());
        }
        assert_eq!(cache.shape_count(), 512, "pass {pass}");
    }
}

#[test]
fn shared_metrics_respect_exact_width_style_and_font_scope() {
    use crate::text::{Alignment, LineHeight};
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let label = "abc def ghi jkl ".repeat(21);
    let mut key = || {
        (
            tree.id(),
            tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
        )
    };
    let style = TextStyle::default();
    let mut probe = |cache: &mut TextLayoutCache, style: &TextStyle, width, scale| {
        let before = cache.shape_count();
        let size = cache.measure_intrinsic(
            key(),
            label.as_str(),
            style.resolved(10.),
            AvailableSpace::Definite(width),
            scale,
        );
        (cache.shape_count() - before, size)
    };
    let (count, original) = probe(&mut cache, &style, 95., 1.);
    assert_eq!(count, 1);
    assert_eq!(probe(&mut cache, &style, 94., 1.), (0, original));
    let (count, narrow) = probe(&mut cache, &style, 35., 1.);
    assert_eq!(count, 1);
    assert!(narrow.1 > original.1);
    for variant in [
        style
            .clone()
            .with(|s| s.line_height = LineHeight::Absolute(24.)),
        style.clone().with(|s| s.alignment = Alignment::Center),
        style.clone().with(|s| s.locale = Some("fr".into())),
    ] {
        assert_eq!(probe(&mut cache, &variant, 95., 1.).0, 1);
        assert_eq!(probe(&mut cache, &variant, 95., 1.).0, 0);
    }
    assert_eq!(probe(&mut cache, &style, 95., 1.25).0, 1);
    let rev = cache.font_db_rev();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    assert_ne!(cache.font_db_rev(), rev);
    assert_eq!(probe(&mut cache, &style, 95., 1.25).0, 1);
}

#[test]
fn private_presentations_and_exclusive_probes_never_share_drafts_or_hints() {
    let public = TextPresentation::default();
    let mut tree = UiTree::new();
    let long = "abc def ghi jkl ".repeat(21);
    let masked = TextPresentation {
        mask: Some('*'),
        ..public
    };
    let revealed = TextPresentation {
        revealed: true,
        ..public
    };
    let editable = TextPresentation {
        editable: true,
        ..public
    };
    for (presentation, hint, editor, overlay) in [
        (masked, None, false, false),
        (revealed, None, false, false),
        (editable, None, false, false),
        (masked, None, true, false),
        (revealed, None, true, false),
        (editable, None, true, false),
        (public, None, true, false),
        (public, None, false, true),
        (public, Some("hint"), false, false),
    ] {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        for (label, alignment) in [
            ("draft", Alignment::Center),
            (long.as_str(), Alignment::Start),
        ] {
            let style = TextStyle::default().with(|s| s.alignment = alignment);
            let style = style.resolved(10.);
            let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
            cache.measure_leaf(
                (tree.id(), id),
                label.into(),
                style,
                (AvailableSpace::Definite(95.), 1.),
                (presentation, hint, editor, overlay),
            );
            assert_eq!(cache.measured.len(), 0);
            assert_eq!(cache.shaper.templates.bytes(), 0);
            let pool = &mut cache.shaper.short_layouts;
            assert!(pool.is_empty());
            for value in [label, "hint"] {
                let slot = pool.metrics_slot(value, style, 1.).unwrap();
                assert!(pool.shape(slot, value, style, 1.).is_none());
                assert!(pool.find(slot, value, style, 1.).is_none());
            }
        }
    }
}

#[test]
fn changing_alphabetic_measurements_reuse_warmed_storage_without_allocations() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), id);
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let style = TextStyle::default();
    let style = style.resolved(14.);
    let labels: Vec<_> = (0..256)
        .map(|i| {
            format!(
                "Author {}{}",
                char::from(b'A' + (i / 16) as u8),
                char::from(b'A' + (i % 16) as u8)
            )
        })
        .collect();
    let probe = |cache: &mut TextLayoutCache, label: &str| {
        let size = cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(240.), 1.);
        assert!(size.0 > 0. && size.1 > 0.);
    };
    for label in &labels[..32] {
        probe(&mut cache, label);
    }
    let report = allocation_counter::measure(|| {
        for label in &labels[32..] {
            probe(&mut cache, label);
        }
    });
    assert_eq!((report.count_total, report.bytes_total), (0, 0));
    let pool = &mut cache.shaper.short_layouts;
    for label in &labels[32..] {
        let slot = pool.metrics_slot(label, style, 1.).unwrap();
        assert!(pool.find(slot, label, style, 1.).is_none());
    }
}

#[test]
fn changing_parley_measurements_limit_admission_but_keep_shared_hits() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let style = TextStyle::default().with(|s| s.alignment = Alignment::Center);
    let style = style.resolved(14.);
    let [first, second] = [(); 2].map(|_| {
        (
            tree.id(),
            tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
        )
    });
    let probe = |cache: &mut TextLayoutCache, key, label: &str| {
        cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(240.), 1.)
    };
    for label in ["start", "next", "later", "changing"] {
        probe(&mut cache, first, label);
        probe(&mut cache, second, "stable");
    }
    let pool = &mut cache.shaper.short_layouts;
    let home = pool.metrics_slot("changing", style, 1.).unwrap();
    assert!(pool.find(home, "changing", style, 1.).is_none());
    let before = cache.shape_count();
    assert_eq!(
        probe(&mut cache, first, "stable"),
        probe(&mut cache, second, "stable")
    );
    // Both original spellings were admitted before the node started churning.
    // Hits still update its local measurements without allocating another key.
    let report = allocation_counter::measure(|| {
        for label in ["start", "next", "stable"].into_iter().cycle().take(96) {
            assert!(probe(&mut cache, first, label).0 > 0.);
        }
    });
    assert_eq!((report.count_total, report.bytes_total), (0, 0));
    assert_eq!(cache.shape_count(), before);
}

#[test]
fn long_measurements_read_visible_shapes_without_admitting_their_own() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    let mut oracle = TextLayoutCache::with_budget(0);
    for c in [&mut cache, &mut oracle] {
        c.register_font_bytes(ttf_noto_sans::REGULAR);
    }
    let label = "abc def ghi jkl ".repeat(10);
    assert_eq!(label.len(), 160);
    let mut key = || {
        (
            tree.id(),
            tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default()),
        )
    };
    let style = TextStyle::default().with(|s| s.alignment = Alignment::Center);
    let style = style.resolved(14.);
    let scale = 1.25;
    let slot = cache
        .shaper
        .short_layouts
        .slot(&label, style, scale)
        .unwrap();
    cache.measure_intrinsic(
        key(),
        label.as_str(),
        style,
        AvailableSpace::Definite(240.),
        scale,
    );
    assert!(
        cache
            .shaper
            .short_layouts
            .find(slot, &label, style, scale)
            .unwrap()
            .shape
            .is_none()
    );
    assert!(
        !cache
            .shape_glyph_runs(key(), &label, style, Some(185.), scale)
            .is_empty()
    );
    assert!(
        cache
            .shaper
            .short_layouts
            .shape(slot, &label, style, scale)
            .is_some()
    );
    let before = cache.shape_count();
    for width in [95., 112., 320., 128., 95.] {
        let key = key();
        let width = AvailableSpace::Definite(width);
        let measured = cache
            .measure_plain(key, label.as_str().into(), style, width, scale)
            .unwrap();
        let expected = oracle.measure_presented(
            key,
            label.as_str().into(),
            style,
            (width, scale),
            TextPresentation::default(),
            (false, true, false),
        );
        assert_eq!(bits(measured), bits(expected));
        assert_eq!(measured.lines, expected.lines);
        assert_eq!(cache.shape_count(), before);
        assert!(cache.entries.get(key).is_none());
    }
}

#[test]
fn clearing_digit_templates_returns_their_budget_immediately() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("Order 123".into()), NodeStyle::default());
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    for action in 0..3 {
        cache.measure_intrinsic(
            (tree.id(), id),
            "Order 123",
            TextStyle::default().resolved(14.),
            AvailableSpace::Definite(180.),
            1.,
        );
        assert!(cache.shaper.templates.bytes() > 0);
        match action {
            0 => cache.clear(),
            1 => {
                cache.font_collection_mut();
            }
            _ => cache.bump_font_revision(),
        }
        assert_eq!(cache.shaper.templates.bytes(), 0);
        assert_eq!(cache.entries.budget(), cache.entry_budget());
        assert_eq!(cache.entries.budget(), cache.shared_budget);
    }
}
