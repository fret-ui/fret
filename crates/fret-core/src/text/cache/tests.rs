use super::*;
use crate::{
    NodeKind, NodeStyle,
    paint::{PaintCache, extract_draw_list},
};

#[test]
fn character_modifier_samples_joined_slots_as_single_units() {
    let slot = crate::text::RichToken::JOINED_SLOT;
    let text = format!("A{slot}{slot}後");
    let units = ModifierUnits::new(Some(TextModifierUnit::Char), &text, 1);
    assert_eq!(units.ranges.as_slice(), &[0..1, 1..10, 10..19, 19..22]);
    for (index, range) in units.ranges.iter().enumerate() {
        for byte in range.clone() {
            assert_eq!(units.position(byte, 0), (index as f32 + 0.5) / 4.);
        }
    }
}

#[test]
fn instance_hash_canonicalizes_signed_zero_and_nan_payloads() {
    assert_eq!(canonical_float_bits(-0.), canonical_float_bits(0.));
    assert_eq!(
        canonical_float_bits(f32::from_bits(0xffc0_0123)),
        f32::NAN.to_bits()
    );
    assert_eq!(canonical_float_bits(-12.5), (-12.5f32).to_bits());
}

// The Inter numeric glyph subset retains its variable axes and OpenType features.
fn inter_variable_font() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/InterVariable-subset.ttf"
    ))
    .unwrap()
}

#[test]
fn password_reveal_keeps_private_routes_and_releases_unmasked_geometry() {
    use crate::{
        ChangeSource, DirtyFlags, ImePurpose,
        observe::SnapshotMode,
        semantics::{LiveRegion, SemanticsFlags, SemanticsNode},
        text::TextEditConfig,
    };

    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text(Default::default()),
        NodeStyle::default().with(|style| style.focus_mode = crate::FocusMode::All),
    );
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|node| {
            node.flags = SemanticsFlags::SECRET;
        })))
        .unwrap();
    let mut config = TextEditConfig::default();
    tree.set_text_input(id, Some(config));
    tree.set_bounds(id, Rect::new(0.0, 0.0, 220.0, 40.0));
    assert!(tree.set_focus_in(id, id));
    tree.set_text_glyph_modifier(
        id,
        Some(
            crate::text::TextGlyphModifier::new(|_| panic!("secret callback")).with_animated(true),
        ),
    )
    .unwrap();
    let password = "Secret7!";
    assert!(tree.insert_text(id, id, password, ChangeSource::Keyboard));
    assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut announcements = tree.subscribe_a11y_announcements(id);
    let key = (tree.id(), id);
    let mut revealed_layout = std::sync::Weak::new();
    assert!(tree.display_presentation(id).is_masked());
    for reveal in [true, false] {
        tree.clear_dirty();
        config.reveal_masked = reveal;
        tree.set_text_input(id, Some(config));
        assert!(
            tree.dirty_flags(id)
                .contains(DirtyFlags::LAYOUT | DirtyFlags::PAINT)
        );
        assert_eq!(tree.display_presentation(id).is_masked(), !reveal);
        assert!(!tree.has_text_effect_work());
        assert!(tree.text_presentation(id).is_masked());
        assert!(tree.semantic_flags(id).contains(SemanticsFlags::SECRET));
        if !reveal {
            cache.prune_removed(&tree);
        }
        assert!(revealed_layout.upgrade().is_none());
        cache.refresh_editor(&mut tree, id, id).unwrap();
        let edit = tree.text_edit(id).unwrap();
        assert_eq!(edit.draft(), password);
        assert!(!format!("{edit:?}").contains(password));
        assert!(!format!("{edit:#?}").contains(password));
        assert_eq!(edit.selection(), 0..password.len());
        if reveal {
            revealed_layout = edit
                .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                .unwrap();
            let shapes_before = cache.shaper.shapes;
            // Unchanged repaints reuse the revealed layout without reshaping.
            cache.refresh_editor(&mut tree, id, id).unwrap();
            assert_eq!(cache.shaper.shapes, shapes_before);
            let second = tree
                .text_edit(id)
                .unwrap()
                .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                .unwrap();
            assert!(revealed_layout.ptr_eq(&second));
            // Same-length edits to a revealed password still invalidate and reshape.
            let edited = "Secret8!";
            assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
            assert!(tree.insert_text(id, id, edited, ChangeSource::Keyboard));
            cache.refresh_editor(&mut tree, id, id).unwrap();
            assert_eq!(cache.shaper.shapes, shapes_before + 1);
            assert!(tree.set_text_selection_utf16(id, [0, edited.len()]));
            assert!(tree.insert_text(id, id, password, ChangeSource::Keyboard));
            assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
            cache.refresh_editor(&mut tree, id, id).unwrap();
            assert_eq!(cache.shaper.shapes, shapes_before + 2);
            revealed_layout = tree
                .text_edit(id)
                .unwrap()
                .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                .unwrap();
            let entry = cache.entries.get(key).unwrap();
            assert!(entry.text.is_empty());
            assert!(entry.presentation.revealed);
        } else {
            let entry = cache.entries.get(key).unwrap();
            assert!(entry.text.is_empty());
            assert!(entry.presentation.is_masked());
        }
        assert_eq!(
            tree.ime_query(id, &mut cache).unwrap().purpose,
            ImePurpose::Password
        );
        assert_eq!(tree.copy_selection(id), None);
        assert_eq!(tree.cut_selection(id, ChangeSource::Keyboard), None);
        tree.announce(id, password, LiveRegion::Polite);
        assert!(announcements.pull(&tree).is_empty());
        assert!(!format!("{:?}", tree.snapshot(SnapshotMode::Inspector)).contains(password));
        assert!(cache.semantic_runs(&tree, id).is_none());
        assert!(cache.semantic_lines(&tree, id).next().is_none());
        assert!(cache.full_text_metrics(&tree, id).is_none());
        assert!(
            cache
                .visit_grapheme_carets(&tree, id, |_, _, _, _| panic!())
                .is_none()
        );
    }
}

#[test]
fn standalone_geometry_matches_retained_spaces_bidi_and_hard_breaks() {
    use crate::text::{
        Affinity, ParagraphShapeRequest, ShapedParagraph, TextDirection, WhiteSpace,
    };
    let mut tree = UiTree::new();
    let key = (tree.id(), tree.spawn(NodeKind::Box, NodeStyle::default()));
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS);
    for text in ["a  b", "אב\nג", "אב\n", "אב 123 abc"] {
        let style = TextStyle::default().with(|s| {
            if text.starts_with('a') {
                s.white_space = WhiteSpace::Normal;
            } else {
                s.direction = TextDirection::Rtl;
                s.white_space = WhiteSpace::PreWrap;
            }
        });
        let mut p = ShapedParagraph::default();
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(text, style.clone()).with_max_width(Some(96.)),
            &mut p,
        );
        let entry = cache.shape(
            key,
            text.into(),
            style.resolved(16.),
            (Some(96.), 1.),
            TextPresentation::default(),
            (ShapePurpose::Edit, false),
        );
        let geometry = entry.edit_geometry(Rect::new(0., 0., 96., 96.));
        assert_eq!(
            p.width(),
            logical_measure_width(geometry.layout.width(), 1.)
        );
        assert_eq!(p.visual_lines().len(), geometry.layout.len());
        for byte in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
            for affinity in [Affinity::Upstream, Affinity::Downstream] {
                let cursor = geometry.selection([byte; 2], [affinity; 2]).focus();
                let rect = geometry.caret_rect(cursor);
                assert_eq!(p.caret_rect(byte, affinity), Some(rect), "{text:?} {byte}");
                let hit = parley::Cursor::from_point(&geometry.layout, rect.x, rect.y + 1.);
                assert_eq!(
                    p.hit_test_point(rect.x, rect.y + 1., false)
                        .unwrap()
                        .byte_offset,
                    geometry.logical(hit).byte
                );
            }
        }
        assert_eq!(
            allocation_counter::measure(|| p.selection_rects(0..text.len(), |_| {})).bytes_total,
            0
        );
    }
}

#[test]
fn masked_layout_entries_keep_only_display_and_byte_boundaries() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let key = (tree.id(), tree.spawn(NodeKind::Box, NodeStyle::default()));
    let style = TextStyle::default();
    let mask = TextPresentation {
        mask: Some('*'),
        ..TextPresentation::default()
    };
    let shape = |cache: &mut TextLayoutCache, text: &str, presentation| {
        let entry = cache.shape(
            key,
            text.into(),
            style.resolved(16.0),
            (Some(96.0), 1.0),
            presentation,
            (ShapePurpose::Edit, false),
        );
        if presentation == mask {
            assert!(entry.text.is_empty());
            assert!(entry.rich.is_none());
            let map = entry.map.as_deref().unwrap();
            assert!(map.text().chars().all(|ch| matches!(ch, '*' | '\n')));
            (map.text().to_owned(), map.source_byte(map.text().len()))
        } else {
            assert_eq!(entry.text, text);
            (entry.text.clone(), text.len())
        }
    };
    assert_eq!(shape(&mut cache, "badger", mask), ("******".into(), 6));
    assert_eq!(shape(&mut cache, "ferret", mask), ("******".into(), 6));
    assert_eq!(shape(&mut cache, "é\n中", mask), ("*\n*".into(), 6));
    let before = cache.entries.get(key).unwrap().map.clone().unwrap();
    assert_eq!(shape(&mut cache, "ø\n文", mask), ("*\n*".into(), 6));
    assert!(Arc::ptr_eq(
        &before,
        cache.entries.get(key).unwrap().map.as_ref().unwrap()
    ));
    let _ = shape(&mut cache, "formerly public", TextPresentation::default());
    assert_eq!(
        shape(&mut cache, "formerly public", mask),
        ("***************".into(), 15)
    );
    let evicted = cache.entries.remove(key).unwrap();
    assert!(evicted.text.is_empty());
    drop(evicted);
    assert_eq!(shape(&mut cache, "end", mask), ("***".into(), 3));
    drop(cache);
}

#[test]
fn metrics_miss_settles_the_oldest_resident_before_evicting() {
    let mut cache = TextLayoutCache::with_budget(256 * 1024);
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let mut tree = UiTree::new();
    let [oldest, newer] = [(); 2].map(|_| {
        let node = tree.spawn(NodeKind::Text("label".into()), NodeStyle::default());
        (tree.id(), node)
    });
    let style = TextStyle::default();
    let style = style.resolved(16.0);
    for key in [oldest, newer] {
        cache.shape_glyph_runs(key, "label", style, None, 1.0);
    }
    cache.shared_budget = cache.entries.used_bytes();
    cache.sync_entry_budget();
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.measured.get(oldest).is_none());

    let size = cache.measure_intrinsic(oldest, "label", style, AvailableSpace::MaxContent, 1.0);

    assert!(size.0 > 0.0);
    assert!(cache.measured.get(oldest).is_some());
    assert!(cache.entries.get(oldest).is_some());
    assert!(cache.entries.get(newer).is_none());
    assert!(cache.entries.used_bytes() <= cache.entries.budget());
    assert!(cache.entries.remove(oldest).is_some());
    assert_eq!(cache.entries.used_bytes(), 0);
}

#[test]
fn before_shaping_rebuilds_explicit_isolates_when_the_hidden_suffix_changes() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    let original = Arc::new(RichText {
        text: "א-12 ב one".into(),
        ..Default::default()
    });
    let changed = Arc::new(RichText {
        text: "א-12 ב two".into(),
        ..Default::default()
    });
    let id = tree.spawn(NodeKind::RichText(original.clone()), NodeStyle::default());
    assert!(cache.set_bidi_isolates(&mut tree, id, std::slice::from_ref(&(0..'א'.len_utf8()))));
    let style = TextStyle::default().with(|style| {
        style.visible_chars_mode = VisibleCharsMode::BeforeShaping;
        style.reveal = crate::text::RevealLimit::Chars(6);
    });
    let shape = |cache: &mut TextLayoutCache, rich| {
        let entry = cache.shape(
            (tree.id(), id),
            TextContent::Rich(rich),
            style.resolved(16.0),
            (None, 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        let display = entry
            .map
            .as_deref()
            .map_or(entry.text.as_str(), DisplayMap::text);
        (entry.explicit_isolates, display.to_owned())
    };
    let explicit = shape(&mut cache, &original);
    assert!(explicit.0);
    let automatic = shape(&mut cache, &changed);
    assert!(!automatic.0);
    assert_ne!(automatic.1, explicit.1);
    assert_eq!(automatic, shape(&mut TextLayoutCache::new(), &changed));
    assert_eq!(shape(&mut cache, &original), explicit);
}

#[test]
fn warmed_rich_reflows_reuse_the_paint_span_index_without_allocations() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    let mut tree = UiTree::new();
    let rich = Arc::new(RichText {
        text: "ab cd ef gh ij kl mn op qr st uv wx".into(),
        spans: (0..12)
            .map(|i| super::super::TextSpan {
                range: i * 3..i * 3 + 2,
                color: Some(if i % 2 == 0 {
                    fret_render::Color::WHITE
                } else {
                    fret_render::Color::BLACK
                }),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    let id = tree.spawn(NodeKind::RichText(rich.clone()), NodeStyle::default());
    let style = TextStyle::default();
    let shape = |cache: &mut TextLayoutCache, width| {
        let entry = cache.shape(
            (tree.id(), id),
            TextContent::Rich(&rich),
            style.resolved(14.0),
            (Some(width), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        assert!(entry.runs.len() >= 12);
        entry.layout.lines().count()
    };
    for _ in 0..4 {
        assert_ne!(shape(&mut cache, 62.0), shape(&mut cache, 114.0));
    }
    let allocation = allocation_counter::measure(|| {
        for _ in 0..8 {
            assert_ne!(shape(&mut cache, 62.0), shape(&mut cache, 114.0));
        }
    });
    assert_eq!((allocation.count_total, allocation.bytes_total), (0, 0));
}

#[test]
fn rich_span_language_changes_invalidate_the_shape_once() {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let [first, second] = ["en", "tr"].map(|lang| {
        Arc::new(RichText {
            text: "aI".into(),
            spans: vec![super::super::TextSpan {
                range: 1..2,
                lang: Some(lang.into()),
                ..Default::default()
            }],
            ..Default::default()
        })
    });
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::RichText(first.clone()), NodeStyle::default());
    let style = TextStyle::default();
    let shape = |cache: &mut TextLayoutCache, rich| {
        cache.shape(
            (tree.id(), node),
            TextContent::Rich(rich),
            style.resolved(16.0),
            (None, 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        cache.shaper.shapes
    };
    let before = shape(&mut cache, &first);
    assert_eq!(shape(&mut cache, &second), before + 1);
    assert_eq!(shape(&mut cache, &second), before + 1);
}

#[test]
fn warmed_changing_emoji_labels_reuse_spilled_routes_without_allocations() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    cache.register_font_bytes(font_test_data::CBDT);
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
    let style = TextStyle::default().with(|style| style.wrap = false);
    let labels = ['a', 'b', 'c', 'd'].map(|ch| format!("{ch}😀").repeat(14));
    let frame = |cache: &mut TextLayoutCache, label: &str| {
        let glyphs =
            cache.shape_glyph_runs((tree.id(), id), label, style.resolved(14.0), None, 1.0);
        assert_eq!(glyphs.len(), 28);
        assert_ne!(glyphs[0].key.font_id, glyphs[1].key.font_id);
    };
    for label in labels.iter().cycle().take(16) {
        frame(&mut cache, label);
    }
    let mut sample = TextLayout::new();
    let style_at_size = style.resolved(14.0);
    for label in labels.iter().cycle().take(16) {
        cache
            .shaper
            .build(&mut sample, label, None, None, style_at_size, 1.0);
        sample.break_all_lines(None);
    }
    let shaping = allocation_counter::measure(|| {
        for label in labels.iter().cycle().take(16) {
            cache
                .shaper
                .build(&mut sample, label, None, None, style_at_size, 1.0);
        }
    });
    assert_eq!((shaping.count_total, shaping.bytes_total), (0, 0));
    // Parley's line breaker owns temporary vectors even when all shaping storage is warm.
    let with_breaking = allocation_counter::measure(|| {
        for label in labels.iter().cycle().take(16) {
            cache
                .shaper
                .build(&mut sample, label, None, None, style_at_size, 1.0);
            sample.break_all_lines(None);
        }
    });
    let shapes = cache.shaper.shapes;
    let allocations = allocation_counter::measure(|| {
        for label in labels.iter().cycle().take(16) {
            frame(&mut cache, label);
        }
    });
    assert_eq!(cache.shaper.shapes - shapes, 16);
    assert_eq!(
        (allocations.count_total, allocations.bytes_total),
        (with_breaking.count_total, with_breaking.bytes_total)
    );
}

#[test]
fn proportional_hud_formats_match_parley_and_reuse_proven_subsets() {
    let mut cache = TextLayoutCache::new();
    let mut parley = TextLayoutCache::new();
    for cache in [&mut cache, &mut parley] {
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    }
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), id);
    let style = TextStyle::default().with(|style| style.wrap = false);
    let shape = |cache: &mut TextLayoutCache, value, full| {
        let entry = cache.shape(
            key,
            TextContent::Plain(value),
            style.resolved(12.0),
            (None, 1.5),
            TextPresentation::default(),
            (ShapePurpose::Display, full),
        );
        (entry.numeric.is_some(), entry.glyphs.clone())
    };
    for value in ["-9,876!", "+50%", "x12", "42 fps"] {
        let (numeric, actual) = shape(&mut cache, value, false);
        assert!(numeric, "{value}");
        assert_eq!(actual, shape(&mut parley, value, true).1, "{value}");
    }
    let probes = cache.shaper.shapes;
    for value in [
        "1234!", "1,234", "-999", "123", "50%", "42", "11", "00", "1,111!",
    ] {
        let (numeric, actual) = shape(&mut cache, value, false);
        assert!(numeric, "{value}");
        assert_eq!(actual, shape(&mut parley, value, true).1, "{value}");
    }
    assert_eq!(cache.shaper.shapes, probes);

    // Noto Sans kerns To, so the label must keep its Parley position data.
    let (numeric, actual) = shape(&mut cache, "1To", false);
    assert!(!numeric);
    assert_eq!(actual, shape(&mut parley, "1To", true).1);
}

#[test]
fn tnum_and_proportional_counters_match_parley_bypass_on_inter() {
    let mut cache = TextLayoutCache::new();
    let mut parley = TextLayoutCache::new();
    let inter_variable = inter_variable_font();
    for cache in [&mut cache, &mut parley] {
        assert_eq!(cache.register_font_bytes(&inter_variable), 1);
    }
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), id);
    for tabular_nums in [false, true] {
        let style = TextStyle::default().with(|style| {
            style.wrap = false;
            style.tabular_nums = tabular_nums;
            style.line_height = LineHeight::FontSizeRelative(1.4);
            style.text_box_trim = TextBoxTrim::CapBaseline;
        });
        for value in ["11.11", "88.88", "-1,234!", "+90%"] {
            let actual = cache.shape(
                key,
                TextContent::Plain(value),
                style.resolved(14.0),
                (None, 1.5),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            let expected = parley.shape(
                key,
                TextContent::Plain(value),
                style.resolved(14.0),
                (None, 1.5),
                TextPresentation::default(),
                (ShapePurpose::Display, true),
            );
            assert_eq!(
                actual.glyphs, expected.glyphs,
                "tnum={tabular_nums} {value}"
            );
            assert_eq!(
                actual.cap_trim, expected.cap_trim,
                "tnum={tabular_nums} {value}"
            );
            assert_eq!(
                cache.measure_intrinsic(
                    key,
                    value,
                    style.resolved(14.0),
                    AvailableSpace::MaxContent,
                    1.5
                ),
                parley.measure_intrinsic(
                    key,
                    value,
                    style.resolved(14.0),
                    AvailableSpace::MaxContent,
                    1.5
                ),
                "tnum={tabular_nums} {value}"
            );
        }
        let widths = ["11.11", "88.88"].map(|value| {
            cache
                .measure_intrinsic(
                    key,
                    value,
                    style.resolved(14.0),
                    AvailableSpace::MaxContent,
                    1.5,
                )
                .0
        });
        if tabular_nums {
            assert_eq!(widths[0], widths[1]);
        } else {
            assert!(widths[0] < widths[1]);
        }
    }
}

#[test]
fn toggling_short_labels_keep_shared_shaping_across_nodes() {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let mut tree = UiTree::new();
    let keys: Vec<_> = (0..8)
        .map(|_| {
            let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
            (tree.id(), id)
        })
        .collect();
    let style = TextStyle::default().with(|style| style.wrap = false);
    let shape_all = |cache: &mut TextLayoutCache, value| {
        for &key in &keys {
            let entry = cache.shape(
                key,
                TextContent::Plain(value),
                style.resolved(12.0),
                (None, 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            assert!(entry.numeric.is_none());
        }
    };
    shape_all(&mut cache, "On");
    shape_all(&mut cache, "Off");
    let shapes_after_warm = cache.shaper.shapes;
    for _ in 0..4 {
        shape_all(&mut cache, "On");
        shape_all(&mut cache, "Off");
    }
    assert_eq!(cache.shaper.shapes, shapes_after_warm);
}

#[test]
fn changing_kerned_labels_reuse_their_parley_layout_storage() {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), id);
    let style = TextStyle::default().with(|style| style.wrap = false);
    let mut shape = |value| {
        let entry = cache.shape(
            key,
            TextContent::Plain(value),
            style.resolved(12.0),
            (None, 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        assert!(entry.numeric.is_none());
        assert_eq!(entry.glyphs.len(), 3);
        Arc::as_ptr(&entry.layout)
    };
    shape("1To");
    shape("2To");
    let retained = shape("3To");
    for value in ["4To", "1To", "2To", "1To", "5To"] {
        assert_eq!(shape(value), retained);
    }
}

#[test]
fn lagged_removals_prune_text_placeholders_and_isolates() {
    let mut tree = UiTree::new();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(font_test_data::AHEM);
    let [retired, kept] = [(); 2].map(|_| {
        let node = tree.spawn(NodeKind::Text("label".into()), NodeStyle::default());
        assert!(text.set_bidi_isolates(&mut tree, node, std::slice::from_ref(&(0..5))));
        let key = (tree.id(), node);
        let style = TextStyle::default();
        text.shape_glyph_runs(key, "label", style.resolved(16.0), None, 1.0);
        text.shape(
            key,
            "hint".into(),
            style.resolved(16.0),
            (None, 1.0),
            TextPresentation::default(),
            (ShapePurpose::Placeholder, false),
        );
        assert!(text.entries.get(key).is_some());
        assert!(text.placeholders.get(key).is_some());
        node
    });
    let mut probe = tree.removal_cursor();
    assert!(tree.remove_subtree(retired));
    for _ in 0..4_100 {
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        assert!(tree.remove_subtree(node));
    }
    assert!(tree.drain_removals(&mut probe).is_err());
    text.prune_removed(&tree);
    let isolates = &text.trees[&tree.id()].isolates;
    assert!(text.entries.get((tree.id(), retired)).is_none());
    assert!(text.placeholders.get((tree.id(), retired)).is_none());
    assert!(!isolates.contains_key(&retired));
    assert!(text.entries.get((tree.id(), kept)).is_some());
    assert!(text.placeholders.get((tree.id(), kept)).is_some());
    assert!(isolates.contains_key(&kept));
}

#[test]
fn a_shared_cache_reads_two_trees_with_colliding_node_ids() {
    let mut first = UiTree::new();
    let mut second = UiTree::new();
    let left = first.spawn(NodeKind::Text("first".into()), NodeStyle::default());
    let right = second.spawn(NodeKind::Text("second".into()), NodeStyle::default());
    assert_eq!(left, right);
    for (tree, id) in [(&mut first, left), (&mut second, right)] {
        tree.set_bounds(id, Rect::new(0.0, 0.0, 200.0, 40.0));
    }
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    cache.bind_tree(&first, 1.0);
    cache.bind_tree(&second, 2.0);

    let sources = |cache: &mut TextLayoutCache, tree: &UiTree, id, value: &str| {
        cache
            .semantic_runs(tree, id)
            .unwrap()
            .into_iter()
            .map(|run| &value[run.bytes])
            .collect::<String>()
    };
    assert_eq!(sources(&mut cache, &first, left, "first"), "first");
    assert_eq!(sources(&mut cache, &second, right, "second"), "second");
    assert_eq!(sources(&mut cache, &first, left, "first"), "first");
    let left_entry = cache.entries.get((first.id(), left)).unwrap();
    let right_entry = cache.entries.get((second.id(), right)).unwrap();
    assert_eq!(
        (left_entry.layout.scale(), right_entry.layout.scale()),
        (1.0, 2.0)
    );
    assert_eq!(left_entry.layout.width(), 5.0 * 16.0);
    assert_eq!(right_entry.layout.width(), 6.0 * 32.0);
    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    extract_draw_list(&first, left, &mut cache, &mut paint, 1.0, &mut draw);
    assert_eq!(draw.glyphs().len(), 5);
    let left_glyph = draw.glyphs()[0].key;
    extract_draw_list(&second, right, &mut cache, &mut paint, 2.0, &mut draw);
    assert_eq!(draw.glyphs().len(), 6);
    assert_ne!(draw.glyphs()[0].key.glyph_id, left_glyph.glyph_id);
    assert_eq!(draw.glyphs()[0].key.size_px_q4, 2 * left_glyph.size_px_q4);
    assert!(first.remove_subtree(left));
    cache.prune_removed(&first);
    assert!(cache.entries.get((first.id(), left)).is_none());
    assert!(cache.entries.get((second.id(), right)).is_some());
}

#[test]
fn binding_a_new_tree_releases_retired_private_text_and_placeholders() {
    use crate::semantics::{SemanticsFlags, SemanticsNode};
    use fret_render::GlyphRunSource;

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let mut tree = UiTree::new();
    let field = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), field);
    tree.set_text_input(field, Some(Default::default()));
    tree.node_mut(field)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|node| {
            node.flags = SemanticsFlags::SECRET;
        })))
        .unwrap();
    assert!(tree.set_text_placeholder(field, Some("Private hint".into())));
    tree.set_bounds(field, Rect::new(0.0, 0.0, 220.0, 40.0));
    extract_draw_list(&tree, field, &mut cache, &mut paint, 1.0, &mut draw);
    assert!(draw.commands().iter().any(|command| matches!(
        command,
        DrawCmd::GlyphRun {
            source: GlyphRunSource::PrivateText { .. },
            ..
        }
    )));
    let hint = Arc::downgrade(&cache.placeholders.get(key).unwrap().layout);

    tree.set_text_authoritative(field, "Retired draft").unwrap();
    extract_draw_list(&tree, field, &mut cache, &mut paint, 1.0, &mut draw);
    let draft = Arc::downgrade(&cache.entries.get(key).unwrap().layout);
    drop(tree);
    let mut new_tree = UiTree::new();
    let public = new_tree.spawn(NodeKind::Text("Public label".into()), NodeStyle::default());
    assert_eq!(public, field);
    new_tree.set_bounds(public, Rect::new(0.0, 0.0, 220.0, 40.0));
    extract_draw_list(&new_tree, public, &mut cache, &mut paint, 1.0, &mut draw);
    assert!(hint.upgrade().is_none());
    assert!(draft.upgrade().is_none());
    assert!(cache.placeholders.get(key).is_none());
    assert!(cache.entries.get(key).is_none());
    assert!(!cache.trees.contains_key(&key.0));
}

#[test]
fn byte_budget_evicts_the_oldest_layout_and_preserves_draw_list_fonts() {
    let mut first = UiTree::new();
    let mut second = UiTree::new();
    let value = "A".repeat(80);
    let left = first.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
    let right = second.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
    let third = second.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
    assert_eq!(left, right);
    for (tree, id) in [(&mut first, left), (&mut second, right)] {
        tree.set_bounds(id, Rect::new(0.0, 0.0, 1_400.0, 40.0));
    }
    let mut cache = TextLayoutCache::with_budget(52 * 1024);
    assert!(!cache.has_fonts());
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    assert!(cache.has_fonts());
    let mut paint = PaintCache::new();
    let mut left_list = DrawList::new();
    let mut right_list = DrawList::new();
    extract_draw_list(&first, left, &mut cache, &mut paint, 1.0, &mut left_list);
    extract_draw_list(&second, right, &mut cache, &mut paint, 2.0, &mut right_list);
    assert_eq!(cache.entries.len(), 2);
    let font_id = left_list.glyphs()[0].key.font_id;
    assert_eq!(right_list.glyphs()[0].key.font_id, font_id);
    assert_eq!(left_list.font_scope(), right_list.font_scope());
    assert_ne!(
        left_list.font_scope().namespace(),
        TextLayoutCache::new().font_namespace()
    );

    let style = TextStyle::default();
    let style = style.resolve(crate::layout::Direction::Ltr, None, 16.0);
    let _ = cache.semantic_runs(&first, left).unwrap();
    let right = (second.id(), right);
    let third = (second.id(), third);
    assert_eq!(
        cache
            .shape_glyph_runs(third, &value, style, None, 1.0)
            .len(),
        80
    );
    assert!(cache.entries.get((first.id(), left)).is_some());
    assert!(cache.entries.get(right).is_none());
    assert!(cache.entries.get(third).is_some());

    let huge = "A".repeat(512);
    assert_eq!(
        cache.shape_glyph_runs(right, &huge, style, None, 1.0).len(),
        512
    );
    assert!(cache.glyphs(right, &huge, style, None, 1.0).is_none());
    assert_eq!(cache.entries.len(), 2);
    assert!(first.remove_subtree(left));
    cache.prune_removed(&first);
    assert!(cache.entries.get((first.id(), left)).is_none());
    assert!(cache.entries.get(third).is_some());

    assert_eq!(cache.shaper.instances.len(), 1);
    cache.font_collection_mut().clear();
    assert!(!cache.has_fonts());
    assert_ne!(cache.font_scope(), left_list.font_scope());
    for list in [&left_list, &right_list] {
        let source = cache.resolve_font(list.glyphs()[0].key.font_id).unwrap();
        assert_eq!(source.data(), font_test_data::AHEM);
    }
}

#[test]
fn overflowing_labels_share_one_marker_per_shape_style_and_font_revision() {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let mut left_tree = UiTree::new();
    let mut right_tree = UiTree::new();
    let left = left_tree.spawn(NodeKind::Text("ABCDE".into()), NodeStyle::default());
    let right = right_tree.spawn(NodeKind::Text("123456".into()), NodeStyle::default());
    let style = TextStyle::default().with(|style| {
        style.wrap = false;
        style.text_overflow = TextOverflow::Ellipsis;
    });
    let left = (left_tree.id(), left);
    let right = (right_tree.id(), right);
    let shape = |cache: &mut TextLayoutCache, key, value, size, scale| {
        let style = style.resolved(size);
        let entry = cache.shape(
            key,
            TextContent::Plain(value),
            style,
            (Some(50.0), scale),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        (
            entry.ellipsis.clone().unwrap(),
            entry.glyphs.last().unwrap().key,
        )
    };
    let (first, first_key) = shape(&mut cache, left, "ABCDE", 16.0, 1.0);
    let (shared, shared_key) = shape(&mut cache, right, "123456", 16.0, 1.0);
    assert!(Arc::ptr_eq(&first, &shared));
    assert_eq!(first_key, shared_key);
    assert_eq!(first.width(), 16.0);
    let (scaled, scaled_key) = shape(&mut cache, right, "123456", 16.0, 2.0);
    assert!(!Arc::ptr_eq(&first, &scaled));
    assert_eq!(scaled.width(), 32.0);
    assert_eq!(first_key.font_id, scaled_key.font_id);
    assert_ne!(first_key.size_px_q4, scaled_key.size_px_q4);

    let _ = cache.font_collection_mut();
    let (fresh, _) = shape(&mut cache, left, "ABCDE", 16.0, 1.0);
    assert!(!Arc::ptr_eq(&first, &fresh));
}

#[test]
fn semantic_ime_and_paint_preview_but_do_not_install_editor_scroll() {
    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text("abcdefghij".into()),
        NodeStyle::default().with(|style| style.focus_mode = crate::FocusMode::All),
    );
    tree.set_text_input(id, Some(Default::default()));
    assert!(tree.set_focus_in(id, id));
    assert!(tree.set_text_selection_utf16(id, [0; 2]));
    tree.set_bounds(id, Rect::new(0.0, 0.0, 40.0, 30.0));
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    cache.refresh_editor(&mut tree, id, id).unwrap();
    let before = tree
        .text_edit(id)
        .unwrap()
        .geometry(|geometry, scroll| (Arc::clone(&geometry.layout), scroll))
        .unwrap();
    assert_eq!(before.1, [0.0; 2]);
    assert!(tree.set_text_selection_utf16(id, [10; 2]));

    let runs = cache.semantic_runs(&tree, id).unwrap();
    assert!(runs[0].bounds.x < -100.0);
    let ime = tree.ime_query(id, &mut cache).unwrap();
    assert!(ime.cursor_area.x > 30.0 && ime.cursor_area.x <= 40.0);
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        id,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    assert!(draw.glyphs()[0].x < -100.0);

    let edit = tree.text_edit(id).unwrap();
    edit.geometry(|geometry, scroll| {
        assert!(Arc::ptr_eq(&before.0, &geometry.layout));
        assert_eq!(scroll, before.1);
    })
    .unwrap();
    cache.refresh_editor(&mut tree, id, id).unwrap();
    tree.text_edit(id)
        .unwrap()
        .geometry(|_, scroll| assert!(scroll[0] > 100.0))
        .unwrap();
}

#[test]
fn definite_measurement_probes_leave_the_installed_editor_layout_alone() {
    let mut tree = UiTree::new();
    let value = "AA AA AA";
    let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
    tree.set_bounds(id, Rect::new(0.0, 0.0, 40.0, 80.0));
    tree.set_text_input(
        id,
        Some(super::super::TextEditConfig::default().with(|config| config.multiline = true)),
    );
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    cache.bind_tree(&tree, 1.0);
    cache.refresh_editor(&mut tree, id, id).unwrap();
    let installed = tree
        .text_edit(id)
        .unwrap()
        .geometry(|geometry, _| Arc::clone(&geometry.layout))
        .unwrap();
    assert_eq!(installed.len(), 3);
    let (width, height) = cache.measure_intrinsic(
        (tree.id(), id),
        value,
        TextStyle::default().resolve(crate::layout::Direction::Ltr, None, 16.0),
        AvailableSpace::Definite(160.0),
        1.0,
    );
    assert_eq!((width, height), (128.0, installed.height() / 3.0));
    let entry = cache.entries.get((tree.id(), id)).unwrap();
    assert!(Arc::ptr_eq(&installed, &entry.layout));
    assert_eq!(entry.layout.len(), 3);
}

#[test]
fn logical_start_inherits_rtl_for_latin_and_digits_unless_auto_is_explicit() {
    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    for value in ["ABC", "123"] {
        let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
        let mut style = TextStyle::default();
        assert_eq!(style.direction, TextDirection::Inherit);
        assert_eq!(style.alignment, Alignment::Start);
        for inherit in [true, false] {
            if !inherit {
                style.direction = TextDirection::Auto;
            }
            let entry = cache.shape(
                (tree.id(), id),
                value.into(),
                style.resolve(crate::layout::Direction::Rtl, None, 16.0),
                (Some(200.0), 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            assert_eq!(entry.layout.is_rtl(), inherit);
            // The LTR numeric fast path stores its advance without a Parley line.
            let width = entry.numeric.map_or_else(
                || entry.layout.lines().next().unwrap().metrics().advance,
                |line| line.advance,
            );
            let expected = if inherit { 200.0 - width } else { 0.0 };
            assert!((entry.glyphs[0].x - expected).abs() < 0.01);
        }
    }
}

#[test]
fn overflowing_rtl_lines_include_their_negative_alignment_offset_in_the_scroll_range() {
    let mut tree = UiTree::new();
    let value = "אבגדאבגדאבגד";
    let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
    let mut cache = TextLayoutCache::new();
    assert_eq!(
        cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS),
        1
    );
    let style = super::super::TextStyle::default().with(|style| {
        style.wrap = false;
        style.alignment = Alignment::Right;
    });
    let entry = cache.shape(
        (tree.id(), id),
        value.into(),
        style.resolve(crate::layout::Direction::Rtl, None, 16.0),
        (Some(34.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    let first = entry.glyphs.first().unwrap();
    assert!(first.x < -20.0);
    assert!((entry.edit_geometry(Rect::default()).text_x[0] - first.x).abs() < 0.01);
}

#[test]
fn text_gradients_follow_aligned_logical_lines() {
    use fret_render::Color;

    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    assert!(cache.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    let gradient = Arc::new(fret_render::Gradient::Linear {
        angle: 0.0,
        stops: [
            fret_render::GradientStop {
                color: Color::BLACK,
                offset: 0.0,
            },
            fret_render::GradientStop {
                color: Color::WHITE,
                offset: 1.0,
            },
        ]
        .into_iter()
        .collect(),
        color_space: Default::default(),
    });
    for value in ["AB", "A\nAB"] {
        let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
        let mut width = 0.0;
        for (alignment, bias) in [
            (Alignment::Left, 0.0),
            (Alignment::Center, 0.5),
            (Alignment::Right, 1.0),
        ] {
            let style = super::super::TextStyle::default().with(|style| {
                style.alignment = alignment;
                style.gradient = Some(Arc::clone(&gradient));
            });
            let style = style.resolve(crate::layout::Direction::Ltr, None, 16.0);
            let entry = cache.shape(
                (tree.id(), id),
                value.into(),
                style,
                (Some(200.0), 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            let bounds = entry.gradient_bounds(style, false);
            if bias == 0.0 {
                width = bounds.width;
                assert!(width > 10.0 && width < 100.0);
                if value.contains('\n') {
                    let first = entry.layout.lines().next().unwrap();
                    assert!(width > first.metrics().advance);
                }
            }
            assert!(
                (bounds.x - (200.0 - width) * bias).abs() < 0.01,
                "{value:?} {alignment:?}: {bounds:?}"
            );
            assert!(
                (bounds.width - width).abs() < 0.01,
                "{value:?} {alignment:?}: {bounds:?}"
            );
            assert_eq!(entry.edit_geometry(Rect::default()).text_x[0], 0.0);
        }
    }
}

#[test]
fn dictionary_provider_is_queried_and_invalidates_cached_layouts() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use icu_provider::{
        DataError, DataErrorKind, DataMarker, DataProvider, DataRequest, DataResponse,
    };
    use icu_segmenter::provider::{SegmenterDictionaryAutoV2, SegmenterDictionaryExtendedV2};

    use crate::layout::{LayoutPass, RootSizing, ViewportMetrics};

    #[derive(Default)]
    struct SpyDictionaryProvider {
        auto_loads: AtomicUsize,
        extended_loads: AtomicUsize,
    }

    impl SpyDictionaryProvider {
        fn total(&self) -> usize {
            self.auto_loads.load(Ordering::Relaxed) + self.extended_loads.load(Ordering::Relaxed)
        }
    }

    impl DataProvider<SegmenterDictionaryAutoV2> for SpyDictionaryProvider {
        fn load(
            &self,
            req: DataRequest<'_>,
        ) -> Result<DataResponse<SegmenterDictionaryAutoV2>, DataError> {
            self.auto_loads.fetch_add(1, Ordering::Relaxed);
            Err(DataErrorKind::IdentifierNotFound.with_req(SegmenterDictionaryAutoV2::INFO, req))
        }
    }

    impl DataProvider<SegmenterDictionaryExtendedV2> for SpyDictionaryProvider {
        fn load(
            &self,
            req: DataRequest<'_>,
        ) -> Result<DataResponse<SegmenterDictionaryExtendedV2>, DataError> {
            self.extended_loads.fetch_add(1, Ordering::Relaxed);
            Err(DataErrorKind::IdentifierNotFound
                .with_req(SegmenterDictionaryExtendedV2::INFO, req))
        }
    }

    let mut tree = UiTree::new();
    let sample = "สวัสดีชาวโลก 日本語のテキスト";
    let id = tree.spawn(NodeKind::Text(sample.into()), NodeStyle::default());
    let key = (tree.id(), id);
    // A fixed-size root can skip text measurement when both dimensions are known.
    // Changing `font_scope` always invalidates `needs_layout` and re-measures the leaf via
    // `check_leaf_measurements`; when the spy's `IdentifierNotFound` leaves metrics unchanged,
    // `measures_as_before` is allowed to keep `solve_count == 0`.
    let mut run_layout = |cache: &mut TextLayoutCache| {
        let pass = LayoutPass::new(ViewportMetrics::new([200.0, 100.0]))
            .for_root(id, RootSizing::Intrinsic { max: None })
            .with_text(cache, 1.0);
        let needed = tree.needs_layout(&pass);
        tree.track_layout_solves(true);
        tree.layout(pass);
        (needed, tree.layout_root_solve_count(id))
    };
    let text_style = TextStyle::default();
    let style = text_style.resolved(16.0);

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    assert!(format!("{cache:?}").contains("dictionary_provider: false"));

    // Warm both intrinsic measurement and tree layout caches before installing a provider.
    let _ = cache.measure_intrinsic(key, sample, style, AvailableSpace::MinContent, 1.0);
    let (needed, solves) = run_layout(&mut cache);
    assert!(needed);
    assert!(solves > 0);
    assert!(cache.measured.len() > 0);
    let _ = cache.shape(
        key,
        sample.into(),
        style,
        (Some(200.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    assert!(cache.entries.len() > 0);

    let first = Arc::new(SpyDictionaryProvider::default());
    let first_trait: Arc<dyn crate::text::DictionaryProvider + Send + Sync> =
        Arc::clone(&first) as Arc<dyn crate::text::DictionaryProvider + Send + Sync>;
    let rev0 = cache.font_db_rev();
    let scope0 = cache.font_scope();
    cache.set_dictionary_provider(Some(first_trait));
    assert!(format!("{cache:?}").contains("dictionary_provider: true"));
    assert!(cache.font_db_rev() > rev0);
    assert_ne!(cache.font_scope(), scope0);
    assert_eq!(cache.entries.len(), 0);
    assert_eq!(cache.measured.len(), 0);
    assert_eq!(Arc::strong_count(&first), 2);

    // Check the tree independently before direct shaping can query the provider.
    let before_layout = first.total();
    let (needed, _) = run_layout(&mut cache);
    assert!(needed);
    assert!(first.total() > before_layout);
    assert!(cache.measured.len() > 0);
    let _ = cache.shape(
        key,
        sample.into(),
        style,
        (Some(200.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    let first_after_shape = first.total();

    // Repeating without changing the provider reuses the cached layout.
    let (needed, solves) = run_layout(&mut cache);
    assert!(!needed);
    assert_eq!(solves, 0);
    assert_eq!(first.total(), first_after_shape);
    let _ = cache.shape(
        key,
        sample.into(),
        style,
        (Some(200.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    assert_eq!(first.total(), first_after_shape);

    // Re-installing the same Arc still invalidates so interior-mutated providers take effect.
    let rev1 = cache.font_db_rev();
    cache.set_dictionary_provider(Some(
        Arc::clone(&first) as Arc<dyn DictionaryProvider + Send + Sync>
    ));
    assert!(cache.font_db_rev() > rev1);
    assert_eq!(cache.measured.len(), 0);
    assert_eq!(Arc::strong_count(&first), 2);
    let before_reload = first.total();
    let (needed, _) = run_layout(&mut cache);
    assert!(needed);
    assert!(first.total() > before_reload);
    assert!(cache.measured.len() > 0);
    let _ = cache.shape(
        key,
        sample.into(),
        style,
        (Some(200.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    let first_after_reinstall = first.total();

    // Replacing with a second provider drops the first and queries the second.
    let second = Arc::new(SpyDictionaryProvider::default());
    let rev2 = cache.font_db_rev();
    cache.set_dictionary_provider(Some(
        Arc::clone(&second) as Arc<dyn DictionaryProvider + Send + Sync>
    ));
    assert!(cache.font_db_rev() > rev2);
    assert_eq!(cache.measured.len(), 0);
    assert_eq!(Arc::strong_count(&first), 1);
    assert_eq!(Arc::strong_count(&second), 2);
    let before_replacement = second.total();
    let (needed, _) = run_layout(&mut cache);
    assert!(needed);
    assert!(second.total() > before_replacement);
    assert!(cache.measured.len() > 0);
    let _ = cache.measure_intrinsic(key, sample, style, AvailableSpace::MinContent, 1.0);
    let second_after_measure = second.total();
    assert!(second_after_measure > 0);
    assert_eq!(first.total(), first_after_reinstall);

    // Clearing drops the second provider and stops querying it on subsequent layouts.
    let rev3 = cache.font_db_rev();
    cache.set_dictionary_provider(None);
    assert!(format!("{cache:?}").contains("dictionary_provider: false"));
    assert!(cache.font_db_rev() > rev3);
    assert_eq!(cache.measured.len(), 0);
    assert_eq!(Arc::strong_count(&second), 1);
    let (needed, _) = run_layout(&mut cache);
    assert!(needed);
    assert!(cache.measured.len() > 0);
    let _ = cache.shape(
        key,
        sample.into(),
        style,
        (Some(200.0), 1.0),
        TextPresentation::default(),
        (ShapePurpose::Display, false),
    );
    assert_eq!(first.total(), first_after_reinstall);
    assert_eq!(second.total(), second_after_measure);
}

#[test]
fn measured_width_rounds_outward_by_at_most_one_ulp() {
    for scale in [1.0, 1.25, 4.0 / 3.0, 1.5, 1.75, 2.0] {
        for width in (0..2048).map(|i| i as f32 * 0.713).chain([201.600_02]) {
            let logical = logical_measure_width(width, scale);
            assert!(logical * scale >= width);
            assert!(logical == width / scale || logical == (width / scale).next_up());
            let padded = (logical + 31.4) - 31.4;
            let entry = CachedTextLayout {
                canonical_width: Some(width),
                ..Default::default()
            };
            assert_eq!(entry.width_key(Some(padded), scale), None);
            let metrics = measured::Metrics {
                single_line: Some((
                    SingleLineFit::AtLeast(width),
                    MeasuredText {
                        lines: 1,
                        size: (logical, 14.0),
                        first_line: None,
                    },
                )),
                ..Default::default()
            };
            assert!(
                metrics
                    .get(AvailableSpace::Definite(padded), scale)
                    .is_some()
            );
            if logical > 4.0 {
                assert!(
                    metrics
                        .get(AvailableSpace::Definite(logical - 4.0), scale)
                        .is_none()
                );
            }
        }
    }
}

#[test]
fn single_line_truncate_preserves_multiline_editor_wrap_and_avoids_display_hyphen_wrap() {
    use std::num::NonZeroU16;

    use crate::{
        layout::{LayoutPass, ViewportMetrics},
        runtime::TextLeafPayload,
        text::{OverflowWrap, TextEditConfig},
    };

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);

    let mut tree = UiTree::new();
    let leaf_options = || TextLeafPayload {
        truncate: true,
        max_lines: NonZeroU16::new(1),
        ..TextLeafPayload::default()
    };

    let editor = tree.spawn(
        NodeKind::Text("AA AA AA".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(40.0);
            style.height = Length::Px(80.0);
            style.text_color = fret_render::Color::WHITE;
        }),
    );
    tree.set_text_input(
        editor,
        Some(TextEditConfig::default().with(|config| config.multiline = true)),
    );
    assert!(tree.set_node_text_leaf_options(editor, leaf_options()));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([40.0, 80.0]))
            .for_root(editor, Default::default())
            .with_text(&mut cache, 1.0),
    );
    cache.refresh_editor(&mut tree, editor, editor).unwrap();
    let editor_lines = tree
        .text_edit(editor)
        .unwrap()
        .geometry(|geometry, _| geometry.layout.len())
        .unwrap();
    assert_eq!(editor_lines, 3);
    let mut editor_draw = DrawList::new();
    extract_draw_list(
        &tree,
        editor,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut editor_draw,
    );
    assert!(editor_draw.glyphs().len() >= 6);
    assert!(
        editor_draw
            .glyphs()
            .iter()
            .any(|glyph| glyph.y > editor_draw.glyphs()[0].y)
    );

    let sample = "vault-lighting.scene.ron";
    let display = tree.spawn(
        NodeKind::Text(sample.into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(112.0);
            style.text_color = fret_render::Color::WHITE;
        }),
    );
    tree.set_text_style(
        display,
        Some(TextStyle::default().with(|style| {
            style.font_size = Length::Px(8.0);
            style.overflow_wrap = OverflowWrap::Anywhere;
        })),
    )
    .unwrap();
    assert!(tree.set_node_text_leaf_options(display, leaf_options()));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([112.0, 80.0]))
            .for_root(display, Default::default())
            .with_text(&mut cache, 1.0),
    );
    let mut display_draw = DrawList::new();
    extract_draw_list(
        &tree,
        display,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut display_draw,
    );
    let glyphs = display_draw.glyphs();
    assert!(
        glyphs.len() > "vault-".len() + 1,
        "premature wrap: {}",
        glyphs.len()
    );
    assert!(glyphs.len() < sample.len());
    assert!(glyphs.iter().all(|glyph| glyph.y == glyphs[0].y));
    let plain = TextStyle::default();
    let marker =
        cache.shape_glyph_runs((tree.id(), display), "…", plain.resolved(8.0), None, 1.0)[0];
    assert_eq!(glyphs.last().unwrap().key, marker.key);
}

#[test]
fn selectable_read_only_text_honors_middle_ellipsis_and_copies_full_text() {
    use std::num::NonZeroU16;

    use crate::{
        layout::{LayoutPass, ViewportMetrics},
        runtime::TextLeafPayload,
        text::TextOverflow,
    };

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);

    let sample = "src / renderer / pipelines / file.fret";
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(112.0);
            style.height = Length::Px(80.0);
        }),
    );
    let node = tree.spawn(
        NodeKind::Text(sample.into()),
        NodeStyle::default().with(|style| {
            style.focus_mode = crate::FocusMode::All;
            style.width = Length::Px(112.0);
            style.text_color = fret_render::Color::WHITE;
        }),
    );
    tree.append_child(root, node).unwrap();
    tree.set_text_style(
        node,
        Some(TextStyle::default().with(|style| {
            style.font_size = Length::Px(8.0);
            style.text_overflow = TextOverflow::MiddleEllipsis;
        })),
    )
    .unwrap();
    assert!(tree.set_node_text_leaf_options(
        node,
        TextLeafPayload {
            truncate: true,
            text_overflow: TextOverflow::MiddleEllipsis,
            max_lines: NonZeroU16::new(1),
            ..TextLeafPayload::default()
        },
    ));
    tree.set_text_selectable(node, true);
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([112.0, 80.0]))
            .for_root(root, Default::default())
            .with_text(&mut cache, 1.0),
    );
    let mut draw = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let glyphs = draw.glyphs();
    assert!(!glyphs.is_empty());
    assert!(
        glyphs.iter().all(|glyph| glyph.y == glyphs[0].y),
        "selectable middle-ellipsized path must stay single-line"
    );
    let displayed = cache
        .truncated_display_text(&tree, node)
        .expect("read-only selectable label should report middle-ellipsized display text");
    assert!(
        displayed.contains('…'),
        "expected ellipsis in {displayed:?}"
    );
    assert!(
        displayed.ends_with(".fret"),
        "expected preserved filename suffix in {displayed:?}"
    );
    assert!(tree.set_focus_in(root, node));
    assert!(tree.set_text_selection_utf16(node, [0, sample.len()]));
    assert_eq!(tree.copy_selection(root), Some(sample));
}

#[test]
fn warmed_cjk_relayout_with_system_locale_defaults_allocates_nothing() {
    use parley::fontique::FontInfoOverride;

    let mut cache = TextLayoutCache::new();
    let register = |cache: &mut TextLayoutCache, name: &str, bytes: &'static [u8]| {
        let families = cache.font_collection_mut().register_fonts(
            Blob::new(Arc::new(bytes)),
            Some(FontInfoOverride {
                family_name: Some(name),
                ..Default::default()
            }),
        );
        families[0].0
    };
    let sans = register(&mut cache, "UI Sans", font_test_data::AHEM);
    cache
        .font_collection_mut()
        .set_generic_families(crate::text::GenericFamily::SansSerif, [sans].into_iter());
    for name in [
        "Microsoft YaHei UI",
        "Microsoft YaHei",
        "SimHei",
        "SimSun",
        "Noto Sans CJK SC",
        "PingFang SC",
    ] {
        register(&mut cache, name, font_test_data::LAST_RESORT_HE);
    }
    for name in [
        "Segoe UI Symbol",
        "Segoe UI Emoji",
        "Apple Symbols",
        "Apple Color Emoji",
        "Noto Sans Symbols 2",
        "Noto Color Emoji",
    ] {
        register(&mut cache, name, font_test_data::LAST_RESORT_HE);
    }
    cache.apply_system_locale_defaults("zh-Hans");

    let style = TextStyle::default().with(|style| {
        style.font_family = "Microsoft YaHei, sans-serif".into();
        style.wrap = false;
    });
    let resolved = style.resolved(14.0);
    // Single-ideograph runs exercise `Route::Cjk` + multi-family regional + symbol tail
    // without triggering ICU4X's missing-dictionary diagnostic allocation on multi-char Han.
    let single_han_labels = [
        "▸ 一 · AB ★ ✓",
        "▸ 丁 · CD ★ ✓",
        "▸ 一 · EF ★ ✓",
        "▸ 丁 · GH ★ ✓",
    ];
    let mut sample = TextLayout::new();
    for label in single_han_labels.iter().cycle().take(16) {
        cache
            .shaper
            .build(&mut sample, label, None, None, resolved, 1.0);
    }
    let shaping = allocation_counter::measure(|| {
        for label in single_han_labels.iter().cycle().take(16) {
            cache
                .shaper
                .build(&mut sample, label, None, None, resolved, 1.0);
        }
    });
    assert_eq!((shaping.count_total, shaping.bytes_total), (0, 0));

    // Multi-character CJK runs also allocate zero bytes in `font_builder` + `FallbackStack::compose`.
    let multi_han = "▸ 一丁 · AB ★ ✓";
    let regions = FontRange::for_text(multi_han.len(), &[]);
    let mut budget = StyleBudget(MAX_STYLE_PUSHES);
    let _ = cache
        .shaper
        .font_builder(multi_han, resolved, 1.0, &regions, true, &mut budget);
    let builder_allocs = allocation_counter::measure(|| {
        for _ in 0..16 {
            let mut budget = StyleBudget(MAX_STYLE_PUSHES);
            let _ =
                cache
                    .shaper
                    .font_builder(multi_han, resolved, 1.0, &regions, true, &mut budget);
        }
    });
    assert_eq!(
        (builder_allocs.count_total, builder_allocs.bytes_total),
        (0, 0)
    );
}

#[test]
fn cap_height_ratio_falls_back_to_h_glyph_outline_for_os2_v1_fonts() {
    let mut bytes = font_test_data::AHEM.to_vec();
    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let mut patched = false;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        if &bytes[rec..rec + 4] == b"OS/2" {
            let offset = u32::from_be_bytes(bytes[rec + 8..rec + 12].try_into().unwrap()) as usize;
            // Downgrade OS/2 to version 1 so sCapHeight is absent (as in DejaVu Sans).
            bytes[offset] = 0;
            bytes[offset + 1] = 1;
            patched = true;
            break;
        }
    }
    assert!(patched, "AHEM test font must contain an OS/2 table");
    let font = FontRef::new(&bytes).expect("patched AHEM remains a valid SFNT");
    assert!(
        font.metrics(Size::new(1.0), LocationRef::default())
            .cap_height
            .is_none(),
        "OS/2 v1 must omit sCapHeight"
    );
    let ratio = super::cap_height_ratio(&font, LocationRef::default())
        .expect("cap_height_ratio must measure glyph 'H' when sCapHeight is missing");
    // AHEM's 'H' outline reaches y_max = 800 / 1000 = 0.8 (distinct from the 0.7 fallback).
    assert!(
        (ratio - 0.8).abs() < 1e-4,
        "expected AHEM 'H' cap height ratio 0.8, got {ratio}"
    );
}

#[test]
fn feature_family_cache_hits_with_zero_allocations_and_invalidates_on_font_change() {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);

    let style = TextStyle::default().with(|s| {
        s.font_family = "sans-serif".into();
        s.font_features.push((*b"ss01", 1));
    });
    let resolved = style.resolved(14.0);

    let mut layout = TextLayout::new();
    for text in ["Alpha", "Beta", "Gamma", "Delta"] {
        cache
            .shaper
            .build(&mut layout, text, None, None, resolved, 1.0);
    }

    // Repeated feature_family lookups with the same font style must hit cache with 0 allocs.
    let first = cache.shaper.feature_family(resolved, None).unwrap();
    let counts = allocation_counter::measure(|| {
        for _ in 0..64 {
            let hit = cache.shaper.feature_family(resolved, None).unwrap();
            assert_eq!(hit.0.blob.id(), first.0.blob.id());
            assert_eq!(hit.0.index, first.0.index);
        }
    });
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));

    // Replacing the font collection must invalidate the cached result for the EXACT same key.
    let prev_rev = cache.font_db_rev();
    cache.font_collection_mut().clear();
    cache.register_font_bytes(font_test_data::AHEM);
    assert_ne!(cache.font_db_rev(), prev_rev);
    let after = cache.shaper.feature_family(resolved, None).unwrap();
    assert_ne!(
        after.0.blob.id(),
        first.0.blob.id(),
        "same query key must resolve to the newly registered font after invalidation"
    );

    // Oversized family strings (> 256 bytes) must bypass family_cache.
    let long_family = format!("{}, sans-serif", "x".repeat(300));
    let long_style = TextStyle::default().with(|s| {
        s.font_family = long_family.into();
        s.font_features.push((*b"ss01", 1));
    });
    let cached_before = cache.shaper.fallbacks.family_cache_len();
    assert!(
        cache
            .shaper
            .feature_family(long_style.resolved(14.0), None)
            .is_some()
    );
    assert_eq!(cache.shaper.fallbacks.family_cache_len(), cached_before);

    // Zero-budget caches must not retain entries in family_cache.
    let mut zero = TextLayoutCache::with_budget(0);
    zero.register_font_bytes(ttf_noto_sans::REGULAR);
    assert!(zero.shaper.feature_family(resolved, None).is_some());
    assert_eq!(zero.shaper.fallbacks.family_cache_len(), 0);
}
