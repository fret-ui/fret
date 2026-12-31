use fret_core::text::RevealLimit;
use fret_core::{NodeKind, NodeStyle, UiTree, UiValue};
use fret_core::{
    layout::{Direction, LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{TextLayoutCache, TextStyle},
};
use fret_render::{DrawCmd, DrawList, FontResolver};
use skrifa::FontRef;
const INTER: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");

const JETBRAINS_MONO: &[u8] =
    include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf");

#[test]
fn fractional_fit_labels_only_wrap_or_elide_when_constrained() {
    use fret_core::{
        layout::{AlignItems, AxisSizing, FlexDirection},
        runtime::TextLeafPayload,
        text::{Alignment, RichText, TextDirection, TextSpan},
    };
    use skrifa::MetadataProvider;
    use std::{num::NonZeroU32, sync::Arc};

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(JETBRAINS_MONO), 1);
    let ellipsis = FontRef::new(JETBRAINS_MONO)
        .unwrap()
        .charmap()
        .map('…')
        .unwrap()
        .to_u32();
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        for text in ["JPEG · 960 × 540", "PNG · 1920 × 1080"] {
            for case in [
                "plain", "padded", "rtl", "center", "rich", "limited", "truncate",
            ] {
                let mut tree = UiTree::new();
                let col = tree.spawn(
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.flex_direction = FlexDirection::Column;
                        s.align_items = AlignItems::START;
                        s.width = Length::Px(360.0);
                    }),
                );
                let kind = if case == "rich" {
                    NodeKind::RichText(Arc::new(RichText {
                        text: text.into(),
                        spans: vec![TextSpan {
                            range: 0..3,
                            size: Some(15.0),
                            ..Default::default()
                        }],
                        inline_boxes: Vec::new(),
                    }))
                } else {
                    NodeKind::Text(text.into())
                };
                let leaf = tree
                    .spawn_child(
                        col,
                        kind,
                        NodeStyle::default().with(|s| {
                            s.w = Some(AxisSizing::Fit);
                            s.h = Some(AxisSizing::Fit);
                            if case != "plain" {
                                s.padding.start = Length::Px(14.7);
                                s.padding.end = Length::Px(14.7);
                                s.border_width = 1.0;
                            }
                        }),
                    )
                    .unwrap();
                tree.node_mut(leaf)
                    .unwrap()
                    .set_text_style(Some(TextStyle::default().with(|s| {
                        s.font_family = "JetBrains Mono".into();
                        s.font_size = Length::Px(14.0);
                        match case {
                            "rtl" => s.direction = TextDirection::Rtl,
                            "center" => s.alignment = Alignment::Center,
                            "limited" => s.max_lines = NonZeroU32::new(1),
                            _ => {}
                        }
                    })))
                    .unwrap();
                if case == "truncate" {
                    tree.set_node_text_leaf_options(
                        leaf,
                        TextLeafPayload::default().with(|payload| {
                            payload.truncate = true;
                            payload.max_lines = std::num::NonZeroU16::new(1);
                        }),
                    );
                }
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([360.0, 160.0]))
                        .for_root(col, Default::default())
                        .with_text(&mut cache, scale),
                );
                let mut outer = tree.bounds(leaf).unwrap();
                let mut draw = DrawList::new();
                for constrained in [false, true] {
                    if constrained {
                        outer.width -= 4.0;
                        tree.node_mut(leaf).unwrap().set_bounds(outer).unwrap();
                    }
                    extract_draw_list(
                        &tree,
                        col,
                        &mut cache,
                        &mut PaintCache::new(),
                        scale,
                        &mut draw,
                    );
                    let metrics = cache.full_text_metrics(&tree, leaf).unwrap();
                    let clipped = draw
                        .commands()
                        .iter()
                        .any(|cmd| matches!(cmd, DrawCmd::PushClip(_)));
                    let elided = draw
                        .glyphs()
                        .iter()
                        .any(|glyph| u32::from(glyph.key.glyph_id) == ellipsis);
                    let context = (case, text, scale, outer);
                    assert!(!draw.glyphs().is_empty(), "{context:?}");
                    if !constrained {
                        assert_eq!(metrics.lines, 1, "{context:?}");
                        assert!(!elided && !clipped, "{context:?}");
                    } else if case == "truncate" {
                        assert!(elided && clipped, "{context:?}");
                    } else {
                        assert!(metrics.lines > 1, "{context:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn registered_fonts_shape_ui_and_monospace_stacks_without_system_fonts() {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    for family in [
        "system-ui",
        "ui-sans-serif",
        "sans-serif",
        "ui-monospace",
        "monospace",
        "system-ui, sans-serif",
        "ui-monospace, monospace",
    ] {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text("0.67".into()), NodeStyle::default());
        assert_eq!(
            tree.node_mut(node)
                .unwrap()
                .apply_property("font-family", &family.into()),
            family != "sans-serif",
            "{family}"
        );
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([100.0, 24.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        assert_eq!(list.glyphs().len(), 4, "{family}");
        for glyph in list.glyphs() {
            assert_ne!(glyph.key.glyph_id, 0, "{family}");
            assert_eq!(
                cache.font(glyph.key.font_id).unwrap().face.data.data(),
                font_test_data::AHEM
            );
        }
    }
}

#[test]
fn an_unfocused_editable_text_leaf_pushes_its_padding_clip_even_when_the_draft_fits() {
    use fret_render::{BorderWidths, ClipShape};

    let mut tree = UiTree::new();
    let field = tree.spawn(
        NodeKind::Text("1".into()),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(54.0);
            style.height = Length::Px(24.0);
            style.border_width = 2.0;
        }),
    );
    tree.set_text_input(field, Some(Default::default()));
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(font_test_data::AHEM);
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 24.0])).with_text(&mut cache, 1.0));
    let bounds = tree.bounds(field).unwrap();
    let expected = ClipShape::padding_box(
        bounds,
        Default::default(),
        BorderWidths::all(2.0),
        [true; 2],
    );
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        field,
        &mut cache,
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    assert!(matches!(
        list.commands(),
        [DrawCmd::PushClip(clip), DrawCmd::GlyphRun { .. }, DrawCmd::PopClip] if *clip == expected
    ));
}

#[test]
fn visible_chars_and_max_lines_accept_u64_and_clear_on_null() {
    let mut style = TextStyle::default();
    assert!(style.apply_property("visible-chars", &UiValue::U64(12)));
    assert_eq!(style.reveal, RevealLimit::Chars(12));
    assert!(!style.apply_property("visible-chars", &UiValue::U64(u64::MAX)));
    assert!(style.apply_property("visible-chars", &UiValue::Null));
    assert_eq!(style.reveal, RevealLimit::All);

    assert!(style.apply_property("visible-ratio", &UiValue::F64(0.25)));
    assert!(style.apply_property("visible-chars", &UiValue::Null));
    assert_eq!(style.reveal, RevealLimit::Ratio(0.25));
    for invalid in [f64::NAN, f64::INFINITY, -0.1, 1.1, 1.0 + f64::EPSILON] {
        assert!(!style.apply_property("visible-ratio", &UiValue::F64(invalid)));
    }
    assert_eq!(style.reveal, RevealLimit::Ratio(0.25));
    assert!(style.apply_property("visible-ratio", &UiValue::Null));
    assert_eq!(style.reveal, RevealLimit::All);
    assert!(style.apply_property("visible-chars", &UiValue::I64(2)));
    assert!(style.apply_property("visible-ratio", &UiValue::Null));
    assert_eq!(style.reveal, RevealLimit::Chars(2));

    assert!(style.apply_property("max-lines", &UiValue::U64(3)));
    assert_eq!(style.max_lines.map(std::num::NonZeroU32::get), Some(3));
    assert!(!style.apply_property("max-lines", &UiValue::U64(0)));
    assert!(!style.apply_property("max-lines", &UiValue::U64(u64::MAX)));
    assert!(style.apply_property("max-lines", &UiValue::Null));
    assert_eq!(style.max_lines, None);
}

#[test]
fn inter_vertical_auto_hinting_concentrates_horizontal_ink_without_changing_advances() {
    use fret_render::{
        Affine2d,
        raster::{GlyphRaster, GlyphRasterizer, MAX_MASK_EXTENT, RasterImage},
    };
    use skrifa::Tag;

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(INTER), 1);
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let key = (tree.id(), node);
    let style = TextStyle::default().with(|style| {
        style.font_family = "Inter Variable".into();
        style.font_size = Length::Rem(1.0);
    });
    let face = FontRef::from_index(INTER, 0).unwrap();
    for tag in [*b"fpgm", *b"prep", *b"cvt "] {
        assert!(face.table_data(Tag::new(&tag)).is_none());
    }

    let strongest_row = |image: &RasterImage| {
        let width = image.placement().width as usize;
        image
            .data()
            .chunks_exact(width)
            .take(3)
            .map(|row| {
                row[1..width - 1]
                    .iter()
                    .map(|&alpha| u32::from(alpha))
                    .sum::<u32>()
            })
            .max()
            .unwrap() as f32
            / (width - 2) as f32
    };
    let mut rasterizer = GlyphRasterizer::default();
    for ppem in [12.0, 14.0] {
        let glyphs: Vec<_> = cache
            .shape_glyph_runs(
                key,
                "TTT",
                style.resolve(Direction::Ltr, None, ppem),
                None,
                1.0,
            )
            .to_vec();
        let dpr_two = cache.shape_glyph_runs(
            key,
            "TTT",
            style.resolve(Direction::Ltr, None, ppem * 0.5),
            None,
            2.0,
        );
        for (hinted, unhinted) in glyphs.iter().zip(dpr_two) {
            assert_eq!(hinted.key, unhinted.key);
            assert_eq!(hinted.x, unhinted.x * 2.0, "advance at {ppem}px");
        }
        let font = cache.resolve_font(glyphs[0].key.font_id).unwrap();
        let place = |scale| {
            GlyphRaster::screen(scale, Affine2d::IDENTITY)
                .unwrap()
                .placement(glyphs[0], 0.0)
                .unwrap()
                .variant
        };
        let variant = place(1.0);
        assert!(variant.hint_mode());
        assert!(!place(2.0).hint_mode());
        let mut hinted = RasterImage::new();
        let bitmap = rasterizer
            .scale(cache.font_scope(), font, variant, MAX_MASK_EXTENT)
            .unwrap()
            .render_into(&mut hinted)
            .unwrap();
        assert!(!bitmap.hint_independent());
        let mut unhinted = RasterImage::new();
        rasterizer
            .scale(
                cache.font_scope(),
                font,
                variant.unhinted(),
                MAX_MASK_EXTENT,
            )
            .unwrap()
            .render_into(&mut unhinted)
            .unwrap();
        let aligned = strongest_row(&hinted);
        let original = strongest_row(&unhinted);
        println!("{ppem}px Inter T top-stem coverage: {original:.2} → {aligned:.2} of 255");
        assert!(
            aligned >= 254.0 && aligned > original + 4.0,
            "{ppem}px: {aligned} vs {original}"
        );
    }
}

#[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
#[test]
fn bundled_fallback_preserves_system_generic_priority() {
    use fret_core::text::GenericFamily;

    const FALLBACK_GENERICS: [GenericFamily; 5] = [
        GenericFamily::SystemUi,
        GenericFamily::UiSansSerif,
        GenericFamily::SansSerif,
        GenericFamily::UiMonospace,
        GenericFamily::Monospace,
    ];
    let mut cache = TextLayoutCache::with_system_fonts();
    let fonts = cache.font_collection_mut();
    let before = FALLBACK_GENERICS.map(|genre| fonts.generic_families(genre).next());
    let native_mono = if cfg!(target_os = "macos") {
        fonts
            .family_id(".SF NS Mono")
            .or_else(|| fonts.family_id("SF Mono"))
    } else if cfg!(target_os = "windows") {
        fonts.family_id("Cascadia Mono")
    } else {
        None
    };
    if let Some(native_mono) = native_mono {
        assert_eq!(
            fonts.generic_families(GenericFamily::UiMonospace).next(),
            Some(native_mono)
        );
    }
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let fonts = cache.font_collection_mut();
    let fallback = fonts.family_id("Ahem").unwrap();
    for (genre, first) in FALLBACK_GENERICS.into_iter().zip(before) {
        assert_eq!(
            fonts.generic_families(genre).next(),
            first.or(Some(fallback))
        );
        assert!(fonts.generic_families(genre).any(|id| id == fallback));
    }
}

#[test]
fn intrinsic_ellipsis_labels_do_not_spuriously_elide_at_fractional_dpi() {
    use fret_core::{layout::AvailableSpace, text::TextOverflow};

    let mut tree = UiTree::new();
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
    let style = TextStyle::default().with(|style| {
        style.font_size = Length::Px(12.0);
        style.wrap = false;
        style.text_overflow = TextOverflow::Ellipsis;
    });
    let resolved = style.resolve(Direction::Ltr, None, 16.0);
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        for label in ["File", "Edit", "View", "Help", "Assets"] {
            let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
            let (width, _) = cache.measure_intrinsic(
                (tree.id(), id),
                label,
                resolved,
                AvailableSpace::MaxContent,
                scale,
            );
            // Simulate Taffy border/padding arithmetic rounding down by a few ULPs.
            let rounded_width = (width + 18.0) - 18.0;
            let glyphs = cache.shape_glyph_runs(
                (tree.id(), id),
                label,
                resolved,
                Some(rounded_width),
                scale,
            );
            assert_eq!(
                glyphs.len(),
                label.len(),
                "label `{label}` at scale {scale} spuriously elided at intrinsic width {rounded_width}"
            );
        }
    }
}

#[test]
fn unwrapped_aligned_trailing_space_matches_cold_parley_when_narrowing() {
    use fret_core::{
        layout::AvailableSpace,
        text::{Alignment, WhiteSpace},
    };

    let mut warm = TextLayoutCache::with_budget(8 * 1024 * 1024);
    let mut cold = TextLayoutCache::with_budget(0);
    for cache in [&mut warm, &mut cold] {
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    }
    let mut tree = UiTree::new();
    let with = |edit: fn(&mut TextStyle)| TextStyle::default().with(edit);
    let cases = [
        with(|s| {
            s.white_space = WhiteSpace::Pre;
            s.alignment = Alignment::Center;
        }),
        with(|s| {
            s.white_space = WhiteSpace::Pre;
            s.alignment = Alignment::End;
        }),
        with(|s| {
            s.white_space = WhiteSpace::PreWrap;
            s.wrap = false;
            s.alignment = Alignment::Center;
        }),
        with(|s| {
            s.white_space = WhiteSpace::PreWrap;
            s.wrap = false;
            s.alignment = Alignment::End;
        }),
    ];
    for style in cases {
        let resolved = style.resolve(Direction::Ltr, None, 16.0);
        let id = tree.spawn(NodeKind::Text("A ".into()), NodeStyle::default());
        let key = (tree.id(), id);
        let a_width = cold
            .measure_intrinsic(key, "A", resolved, AvailableSpace::MaxContent, 1.0)
            .0;
        let a_space_width = cold
            .measure_intrinsic(key, "A ", resolved, AvailableSpace::MaxContent, 1.0)
            .0;
        assert!(a_space_width > a_width);
        let narrow = (a_width + a_space_width) * 0.5;
        for width in [
            AvailableSpace::Definite(200.0),
            AvailableSpace::Definite(narrow),
            AvailableSpace::Definite(narrow),
        ] {
            assert_eq!(
                warm.measure_intrinsic(key, "A ", resolved, width, 1.0),
                cold.measure_intrinsic(key, "A ", resolved, width, 1.0),
                "width={width:?}, style={style:?}",
            );
        }
    }
}

#[test]
fn stylistic_features_stop_at_the_resolved_family_boundary() {
    use std::sync::Arc;

    use fret_core::text::{RichText, TextSpan};
    use fret_render::Rect;

    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(INTER), 1);
    assert_eq!(cache.register_font_bytes(JETBRAINS_MONO), 1);
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    for (tag, text) in [(*b"cv02", "t④"), (*b"ss01", "k④")] {
        // JetBrains Mono has no circled four. Both fonts assign meanings to these tags.
        let mut style = TextStyle::default().with(|style| {
            style.font_family = "Missing Family, JetBrains Mono, Inter Variable".into();
        });
        let shape = |cache: &mut TextLayoutCache, style: &TextStyle| {
            cache
                .shape_glyph_runs(
                    (tree.id(), node),
                    text,
                    style.resolve(Direction::Ltr, None, 16.0),
                    None,
                    1.0,
                )
                .iter()
                .map(|glyph| glyph.key)
                .collect::<Vec<_>>()
        };
        let plain = shape(&mut cache, &style);
        assert_eq!(plain.len(), 2);
        assert_eq!(
            cache.font(plain[0].font_id).unwrap().face.data.as_ref(),
            JETBRAINS_MONO
        );
        assert_eq!(
            cache.font(plain[1].font_id).unwrap().face.data.as_ref(),
            INTER
        );
        style.font_features.push((tag, 1));
        let mono_primary = shape(&mut cache, &style);
        assert_ne!(mono_primary[0].glyph_id, plain[0].glyph_id, "{tag:?}");
        assert_eq!(mono_primary[1], plain[1], "{tag:?}");

        style.font_family = "Inter Variable, JetBrains Mono".into();
        style.font_size = Length::Px(16.0);
        let rich = Arc::new(RichText {
            text: text.into(),
            spans: vec![TextSpan {
                range: 0..1,
                font_family: Some("JetBrains Mono".into()),
                ..Default::default()
            }],
            inline_boxes: Vec::new(),
        });
        let rich_node = tree.spawn(NodeKind::RichText(rich), NodeStyle::default());
        let mut node = tree.node_mut(rich_node).unwrap();
        node.set_bounds(Rect::new(0.0, 0.0, 100.0, 40.0)).unwrap();
        node.set_text_style(Some(style)).unwrap();
        extract_draw_list(&tree, rich_node, &mut cache, &mut paint, 1.0, &mut draw);
        assert_eq!(draw.glyphs()[0].key, plain[0], "{tag:?}");
        assert_ne!(draw.glyphs()[1].key.glyph_id, plain[1].glyph_id, "{tag:?}");
    }
}

#[test]
fn cap_trim_keeps_the_latin_baseline_with_cjk_fallback_on_either_side() {
    use fret_core::text::TextBoxTrim;
    use fret_render::Rect;

    let mut cache = TextLayoutCache::new();
    let cjk = include_bytes!("../../../fret-wgpu/tests/fixtures/atlas_cjk.otf");
    assert_eq!(cache.register_font_bytes(INTER), 1);
    assert_eq!(cache.register_font_bytes(cjk), 1);
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let style = TextStyle::default().with(|style| {
        style.font_family = "Inter Variable, Fret Atlas CJK".into();
        style.text_box_trim = TextBoxTrim::CapAlphabetic;
        style.font_size = Length::Px(24.0);
        style.wrap = false;
    });
    let mut label = tree.node_mut(node).unwrap();
    label.set_text_style(Some(style)).unwrap();
    label.set_bounds(Rect::new(0.0, 0.0, 200.0, 40.0)).unwrap();
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let mut baseline = |cache: &mut TextLayoutCache, text: &str| {
        tree.node_mut(node).unwrap().set_text(text).unwrap();
        extract_draw_list(&tree, node, cache, &mut paint, 1.0, &mut draw);
        let latin_index = usize::from(text.starts_with('一'));
        let glyph = &draw.glyphs()[latin_index];
        (glyph.key, glyph.y)
    };
    let (latin, expected) = baseline(&mut cache, "Hgj");
    for text in ["一Hgj", "Hgj一"] {
        let (glyph, actual) = baseline(&mut cache, text);
        assert_eq!(glyph, latin, "{text}");
        assert!(
            (actual - expected).abs() < 0.001,
            "{text}: {actual} vs {expected}"
        );
    }
}

#[test]
fn reusing_a_registered_blob_keeps_issued_ids_and_drops_unissued_fonts() {
    use std::sync::Arc;

    use fret_core::{
        layout::AvailableSpace,
        text::{Blob, GenericFamily},
    };

    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text("A".into()), NodeStyle::default());
    let key = (tree.id(), node);
    let mut cache = TextLayoutCache::with_budget(0);
    let font = Blob::new(Arc::new(font_test_data::AHEM));
    let temporary = Blob::new(Arc::new(font_test_data::AHEM));
    let unused = temporary.downgrade();
    let register = |cache: &mut TextLayoutCache, blob| {
        let fonts = cache.font_collection_mut();
        fonts.clear();
        let families = fonts.register_fonts(blob, None);
        assert_eq!(families.len(), 1);
        fonts.set_generic_families(
            GenericFamily::SansSerif,
            families.into_iter().map(|(id, _)| id),
        );
    };
    let style = TextStyle::default();
    let style = style.resolve(Direction::Ltr, None, 16.0);

    register(&mut cache, font.clone());
    let glyph = cache.shape_glyph_runs(key, "A", style, None, 1.0)[0];
    let scope = cache.font_scope();
    register(&mut cache, temporary);
    assert_eq!(
        cache
            .measure_intrinsic(key, "AA", style, AvailableSpace::MaxContent, 1.0)
            .0,
        32.0
    );
    assert!(unused.upgrade().is_some());
    register(&mut cache, font);
    assert!(unused.upgrade().is_none());
    assert_eq!(cache.shape_glyph_runs(key, "A", style, None, 1.0), [glyph]);
    assert_eq!(cache.font_scope().namespace(), scope.namespace());
    assert!(cache.font_scope().revision() > scope.revision());
    assert!(cache.font(0).is_some() && cache.font(1).is_none());
}
