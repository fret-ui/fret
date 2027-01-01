use fret_core::text::RevealLimit;
use std::sync::Arc;

use font_test_data::{AHEM, AMSTELVAR_AVAR2_A};
use fret_core::{
    DirtyFlags, NodeId, NodeKind, NodeStyle, UiTree, UiValue,
    layout::{AvailableSpace, Direction, LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    semantics::{SemanticsFlags, SemanticsNode},
    text::{
        Alignment, FontStyle, OverflowWrap, RichText, TextEffect, TextLayoutCache, TextOverflow,
        TextSpan, TextStyle, TextVerticalAlign, VisibleCharsMode, WhiteSpace, WordBreak,
    },
};
use fret_render::{Color, DrawCmd, DrawList, Rect};

fn cache(font: &[u8]) -> TextLayoutCache {
    let mut cache = TextLayoutCache::new();
    assert_eq!(cache.register_font_bytes(font), 1);
    cache
}

fn style(tree: &mut UiTree, id: NodeId, style: TextStyle) {
    tree.node_mut(id)
        .unwrap()
        .set_text_style(Some(style))
        .unwrap();
}

fn property(tree: &mut UiTree, id: NodeId, field: &str, value: UiValue) {
    assert!(tree.node_mut(id).unwrap().apply_property(field, &value));
}

fn solve(tree: &mut UiTree, cache: &mut TextLayoutCache) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 120.0])).with_text(cache, 1.0));
}

fn draw(tree: &UiTree, id: NodeId, cache: &mut TextLayoutCache) -> DrawList {
    let mut out = DrawList::new();
    extract_draw_list(tree, id, cache, &mut PaintCache::new(), 1.0, &mut out);
    out
}

#[test]
fn parley_wrap_and_word_break_resolve_lines_and_min_content() {
    let mut tree = UiTree::new();
    let text = "ABCDEF";
    let id = tree.spawn(NodeKind::Text(text.into()), NodeStyle::default());
    let key = (tree.id(), id);
    let mut cache = cache(AHEM);
    for (wrap, min_width, height) in [
        (OverflowWrap::Normal, 96.0, 16.0),
        (OverflowWrap::Anywhere, 16.0, 48.0),
        (OverflowWrap::BreakWord, 96.0, 48.0),
    ] {
        let text_style = TextStyle::default().with(|style| style.overflow_wrap = wrap);
        let resolved = text_style.resolve(Direction::Ltr, None, 16.0);
        assert_eq!(
            cache
                .measure_intrinsic(key, text, resolved, AvailableSpace::MinContent, 1.0)
                .0,
            min_width,
            "{wrap:?}"
        );
        assert_eq!(
            cache
                .measure_intrinsic(key, text, resolved, AvailableSpace::Definite(32.0), 1.0)
                .1,
            height,
            "{wrap:?}"
        );
    }
    let break_all = TextStyle::default().with(|style| style.word_break = WordBreak::BreakAll);
    assert_eq!(
        cache
            .measure_intrinsic(
                key,
                text,
                break_all.resolve(Direction::Ltr, None, 16.0),
                AvailableSpace::MinContent,
                1.0,
            )
            .0,
        16.0
    );
    assert_eq!(
        cache.register_font_bytes(font_test_data::NOTOSERIFTC_AUTOHINT_METRICS),
        1
    );
    let cjk = "文字文字文字";
    let normal = TextStyle::default();
    let keep = TextStyle::default().with(|style| style.word_break = WordBreak::KeepAll);
    let min_width = |cache: &mut TextLayoutCache, style: &TextStyle| {
        cache
            .measure_intrinsic(
                key,
                cjk,
                style.resolve(Direction::Ltr, None, 16.0),
                AvailableSpace::MinContent,
                1.0,
            )
            .0
    };
    assert!(min_width(&mut cache, &normal) < min_width(&mut cache, &keep));
}

#[test]
fn white_space_controls_collapsing_soft_wraps_and_hard_breaks() {
    let mut tree = UiTree::new();
    let text = "A  A\nB  B";
    let id = tree.spawn(NodeKind::Text(text.into()), NodeStyle::default());
    let mut cache = cache(AHEM);
    for (mode, glyph_count, line_count) in [
        (WhiteSpace::Normal, 7, 4),
        (WhiteSpace::NoWrap, 7, 1),
        (WhiteSpace::Pre, 8, 2),
        (WhiteSpace::PreWrap, 8, 4),
        (WhiteSpace::PreLine, 6, 4),
    ] {
        let style = TextStyle::default().with(|style| style.white_space = mode);
        let glyphs = cache.shape_glyph_runs(
            (tree.id(), id),
            text,
            style.resolve(Direction::Ltr, None, 16.0),
            Some(32.0),
            1.0,
        );
        assert_eq!(glyphs.len(), glyph_count, "{mode:?}");
        let lines = 1 + glyphs
            .windows(2)
            .filter(|pair| pair[0].y != pair[1].y)
            .count();
        assert_eq!(lines, line_count, "{mode:?}");
    }
}

#[test]
fn word_spacing_stays_logical_and_font_width_selects_a_variable_instance() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("A A".into()), NodeStyle::default());
    let key = (tree.id(), id);
    let mut cache = cache(AHEM);
    let mut style = TextStyle::default();
    assert!(style.apply_property("word-spacing", &UiValue::F64(7.5)));
    for scale in [1.0, 2.0] {
        let glyphs = cache.shape_glyph_runs(
            key,
            "A A",
            style.resolve(Direction::Ltr, None, 16.0),
            None,
            scale,
        );
        assert_eq!(glyphs[2].x - glyphs[0].x, 39.5);
    }
    let mut variable = self::cache(AMSTELVAR_AVAR2_A);
    let mut style = TextStyle::default();
    let regular = variable
        .shape_glyph_runs(
            key,
            "AA",
            style.resolve(Direction::Ltr, None, 16.0),
            None,
            1.0,
        )
        .to_vec();
    assert!(style.apply_property("font-width", &"75%".into()));
    assert_eq!(style.font_width, 0.75);
    let narrow = variable.shape_glyph_runs(
        key,
        "AA",
        style.resolve(Direction::Ltr, None, 16.0),
        None,
        1.0,
    );
    assert!(narrow[1].x - narrow[0].x < regular[1].x - regular[0].x);
    assert_ne!(narrow[0].key.font_id, regular[0].key.font_id);
}

#[test]
fn reveal_rounds_graphemes_and_keeps_after_shaping_lines_and_cache() {
    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text("AA BB".into()),
        NodeStyle::default().with(|style| style.width = Length::Px(66.0)),
    );
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let full = draw(&tree, id, &mut cache);
    let full_bounds = tree.bounds(id).unwrap();
    let semantic_lines: Vec<_> = cache.semantic_lines(&tree, id).collect();
    assert!(full.glyphs()[3].y > full.glyphs()[0].y);

    tree.clear_dirty();
    cache.track_reshapes(8);
    property(&mut tree, id, "visible-ratio", UiValue::F64(0.7));
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
    solve(&mut tree, &mut cache);
    assert_eq!(tree.bounds(id), Some(full_bounds));
    assert_eq!(
        cache.semantic_lines(&tree, id).collect::<Vec<_>>(),
        semantic_lines
    );
    assert_eq!(draw(&tree, id, &mut cache).glyphs(), &full.glyphs()[..4]);
    assert_eq!(cache.drain_reshapes().0.count(), 0);

    property(&mut tree, id, "visible-chars-mode", "before-shaping".into());
    assert_eq!(
        tree.text_style(id).unwrap().visible_chars_mode,
        VisibleCharsMode::BeforeShaping
    );
    assert!(tree.dirty_flags(id).contains(DirtyFlags::LAYOUT));
    solve(&mut tree, &mut cache);
    let before = draw(&tree, id, &mut cache);
    assert_eq!(before.glyphs().len(), 4);
    assert_eq!(before.glyphs()[3].y, before.glyphs()[0].y);
    assert!(tree.bounds(id).unwrap().height < full_bounds.height);

    let mut cache = self::cache(ttf_noto_sans::REGULAR);
    tree.node_mut(id)
        .unwrap()
        .set_kind(NodeKind::Text("e\u{301}👩\u{200d}🚀Z".into()))
        .unwrap();
    tree.node_mut(id).unwrap().set_text_style(None).unwrap();
    solve(&mut tree, &mut cache);
    let full = draw(&tree, id, &mut cache);
    property(&mut tree, id, "visible-chars", UiValue::I64(2));
    assert_eq!(
        draw(&tree, id, &mut cache).glyphs(),
        &full.glyphs()[..full.glyphs().len() - 1]
    );
}

#[test]
fn middle_ellipsis_keeps_complete_graphemes_at_both_ends() {
    let mut cache = cache(ttf_noto_sans::REGULAR);
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
    let mut style = TextStyle::default().with(|style| style.white_space = WhiteSpace::NoWrap);
    let text = "e\u{301}MMMMMMo\u{308}";
    let retained = "e\u{301}…o\u{308}";
    let key = (tree.id(), id);
    let resolved = style.resolve(Direction::Ltr, None, 16.0);
    let width = cache
        .measure_intrinsic(key, retained, resolved, AvailableSpace::MaxContent, 1.0)
        .0
        + 0.5;
    let expected = cache
        .shape_glyph_runs(key, retained, resolved, None, 1.0)
        .to_vec();
    style.text_overflow = TextOverflow::MiddleEllipsis;
    let glyphs = cache.shape_glyph_runs(
        key,
        text,
        style.resolve(Direction::Ltr, None, 16.0),
        Some(width),
        1.0,
    );
    assert!(
        glyphs
            .iter()
            .map(|glyph| glyph.key)
            .eq(expected.iter().map(|glyph| glyph.key))
    );
    for (actual, expected) in glyphs.iter().zip(expected) {
        assert!(
            (actual.x - expected.x).abs() < 0.01,
            "{actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn middle_ellipsis_does_not_keep_half_of_a_styled_grapheme() {
    let mut cache = cache(ttf_noto_sans::REGULAR);
    let mut tree = UiTree::new();
    let prefix = "ᄀ";
    let grapheme = "가";
    let id = tree.spawn(
        NodeKind::RichText(Arc::new(RichText {
            text: "가MMMMMMZ".into(),
            spans: vec![TextSpan {
                range: prefix.len()..grapheme.len(),
                size: Some(100.0),
                ..Default::default()
            }],
            ..Default::default()
        })),
        NodeStyle::default(),
    );
    let key = (tree.id(), id);
    let mut text_style = TextStyle::default().with(|style| style.white_space = WhiteSpace::NoWrap);
    let resolved = text_style.resolve(Direction::Ltr, None, 16.0);
    let width = cache
        .measure_intrinsic(key, "ᄀ…Z", resolved, AvailableSpace::MaxContent, 1.0)
        .0
        + 0.5;
    let first_glyph = cache.shape_glyph_runs(key, prefix, resolved, None, 1.0)[0].key;
    style(&mut tree, id, text_style.clone());
    solve(&mut tree, &mut cache);
    assert_eq!(draw(&tree, id, &mut cache).glyphs()[0].key, first_glyph);

    text_style.text_overflow = TextOverflow::MiddleEllipsis;
    style(&mut tree, id, text_style);
    tree.node_mut(id)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(width))
        .unwrap();
    solve(&mut tree, &mut cache);
    assert!(
        draw(&tree, id, &mut cache)
            .glyphs()
            .iter()
            .all(|glyph| glyph.key != first_glyph)
    );
}

#[test]
fn reveal_uses_the_source_end_before_removed_whitespace() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("A  \nB  ".into()), NodeStyle::default());
    style(
        &mut tree,
        id,
        TextStyle::default().with(|style| {
            style.white_space = WhiteSpace::PreLine;
            style.reveal = RevealLimit::Chars(1);
        }),
    );
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let first = draw(&tree, id, &mut cache);
    assert_eq!(first.glyphs().len(), 1);
    property(&mut tree, id, "visible-chars", UiValue::I64(5));
    let both = draw(&tree, id, &mut cache);
    assert_eq!(both.glyphs().len(), 2);
    assert_eq!(both.glyphs()[0], first.glyphs()[0]);
}

#[test]
fn a_centered_rich_span_shares_its_background_glyph_and_link_origin() {
    let mut cache = cache(AHEM);
    assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let mut tree = UiTree::new();
    let background = Color::from_srgb8(20, 75, 145, 255);
    let id = tree.spawn(
        NodeKind::RichText(Arc::new(RichText {
            text: "A  B C".into(),
            spans: vec![TextSpan {
                range: 3..4,
                font_family: Some("Noto Sans".into()),
                font_style: Some(FontStyle::Italic),
                background_color: Some(background),
                link_id: Some("letter-b".into()),
                ..Default::default()
            }],
            ..Default::default()
        })),
        NodeStyle::default().with(|style| {
            style.width = Length::Px(160.0);
            style.height = Length::Px(60.0);
            style.padding.left = Some(Length::Px(11.0));
        }),
    );
    style(
        &mut tree,
        id,
        TextStyle::default().with(|style| {
            style.font_family = "Ahem".into();
            style.alignment = Alignment::Center;
            style.white_space = WhiteSpace::Normal;
        }),
    );
    assert!(tree.set_text_vertical_align(id, Some(TextVerticalAlign::Center)));
    solve(&mut tree, &mut cache);
    let out = draw(&tree, id, &mut cache);
    let [DrawCmd::SdfQuad { bounds, fill, .. }, ..] = out.commands() else {
        panic!("missing background behind span glyphs");
    };
    assert_eq!(*fill, background);
    let glyph = out.glyphs()[2];
    assert_ne!(glyph.key.font_id, out.glyphs()[0].key.font_id);
    assert!(
        cache
            .font(glyph.key.font_id)
            .unwrap()
            .synthesis
            .skew()
            .is_some()
    );
    assert!(bounds.contains(glyph.x + 1.0, glyph.y - 2.0));
    let outer = tree.bounds(id).unwrap();
    let point = [
        bounds.x + bounds.width * 0.5 - outer.x,
        glyph.y - 2.0 - outer.y,
    ];
    assert_eq!(
        tree.text_link_at(id, point, &mut cache).as_deref(),
        Some("letter-b")
    );
    assert_eq!(tree.text_link_at(id, [point[0], 0.0], &mut cache), None);
    property(&mut tree, id, "visible-chars", UiValue::I64(3));
    assert_eq!(tree.text_link_at(id, point, &mut cache), None);
    let revealed = draw(&tree, id, &mut cache);
    assert!(
        !revealed
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == background))
    );
}

#[test]
fn each_effect_is_clock_driven_and_has_neutral_reduced_motion_ink() {
    for effect in [
        TextEffect::Wave {
            amplitude: 3.0,
            frequency: 0.2,
            speed: 1.0,
        },
        TextEffect::Shake {
            amplitude: 3.0,
            frequency: 0.2,
            speed: 2.0,
        },
        TextEffect::Pulse {
            min_alpha: 0.3,
            speed: 1.0,
        },
        TextEffect::Fade {
            speed: 12.0,
            span_chars: 2.0,
        },
        TextEffect::Rainbow {
            speed: 1.0,
            frequency: 0.2,
        },
        TextEffect::Jitter {
            amplitude: 3.0,
            rate_hz: 8.0,
        },
    ] {
        let mut cache = cache(AHEM);
        let mut first = UiTree::new();
        let id = first.spawn(NodeKind::Text("ABC".into()), NodeStyle::default());
        solve(&mut first, &mut cache);
        let neutral = draw(&first, id, &mut cache);
        let mut second = UiTree::new();
        let other = second.spawn(NodeKind::Text("ABC".into()), NodeStyle::default());
        let style_with_effect = TextStyle::default().with(|style| style.text_effect = Some(effect));
        style(&mut first, id, style_with_effect.clone());
        style(&mut second, other, style_with_effect);
        solve(&mut second, &mut cache);
        let initial = draw(&first, id, &mut cache);
        draw(&second, other, &mut cache);
        cache.track_reshapes(4);
        first.clear_dirty();
        assert!(first.has_active_animations());
        assert_eq!(first.text_effect_time(), 0.0);
        assert!(first.tick_animations(0.125));
        assert_eq!(first.text_effect_time(), 0.125);
        assert_eq!(first.dirty_flags(id), DirtyFlags::PAINT);
        let sample = draw(&first, id, &mut cache);
        assert!(
            sample.glyphs() != initial.glyphs() || sample.commands() != initial.commands(),
            "{effect:?}"
        );
        if matches!(effect, TextEffect::Jitter { .. }) {
            assert!(second.tick_animations(0.0625));
            assert_eq!(draw(&second, other, &mut cache).glyphs(), initial.glyphs());
            assert!(second.tick_animations(0.0625));
        } else {
            assert!(second.tick_animations(0.125));
        }
        let same_time = draw(&second, other, &mut cache);
        assert_eq!(sample.glyphs(), same_time.glyphs());
        assert_eq!(sample.commands(), same_time.commands());

        first.set_reduced_motion(true);
        assert!(!first.has_active_animations());
        assert!(!first.tick_animations(2.0));
        assert_eq!(first.text_effect_time(), 0.125);
        let reduced = draw(&first, id, &mut cache);
        assert_eq!(reduced.glyphs(), neutral.glyphs());
        assert_eq!(reduced.commands(), neutral.commands());
        assert_eq!(cache.drain_reshapes().0.count(), 0);
    }
}

#[test]
fn effects_only_invalidate_painted_text_inside_the_view_and_clips() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.clip_children = true),
    );
    let text = tree
        .spawn_child(root, NodeKind::Text("ABC".into()), NodeStyle::default())
        .unwrap();
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 60.0, 40.0))
        .unwrap();
    let bounds = |tree: &mut UiTree, top| {
        tree.node_mut(text)
            .unwrap()
            .set_bounds(Rect::new(0.0, top, 60.0, 16.0))
            .unwrap()
    };
    style(
        &mut tree,
        text,
        TextStyle::default().with(|style| {
            style.text_effect = Some(TextEffect::Wave {
                amplitude: 2.0,
                frequency: 0.2,
                speed: 1.0,
            });
        }),
    );
    bounds(&mut tree, 50.0);
    assert!(!tree.has_active_animations());
    assert!(!tree.tick_animations(0.25));
    bounds(&mut tree, 12.0);
    assert!(tree.has_active_animations());
    for invisible in [
        ("opacity", UiValue::F64(0.0), UiValue::F64(1.0)),
        ("display", "none".into(), "flex".into()),
    ] {
        property(&mut tree, root, invisible.0, invisible.1);
        tree.clear_dirty();
        assert!(!tree.has_active_animations());
        assert!(!tree.tick_animations(0.25));
        assert!(tree.dirty_nodes().is_empty());
        property(&mut tree, root, invisible.0, invisible.2);
    }
    tree.node_mut(root)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|node| node.flags = SemanticsFlags::HIDDEN),
        ))
        .unwrap();
    assert!(!tree.has_active_animations());
    tree.node_mut(root).unwrap().set_semantics(None).unwrap();
    property(&mut tree, text, "visible-chars", UiValue::I64(0));
    assert!(!tree.has_active_animations());
    property(&mut tree, text, "visible-chars", UiValue::Null);
    assert!(tree.tick_animations(0.25));
    tree.node_mut(text)
        .unwrap()
        .set_kind(NodeKind::Box)
        .unwrap();
    assert!(!tree.has_active_animations());
    assert!(tree.remove_subtree(text));
    assert!(!tree.tick_animations(0.25));
}

#[test]
fn decorative_fixed_text_updates_glyphs_and_semantics_without_taffy() {
    use std::sync::Mutex;

    use fret_core::{
        layout::{AlignItems, Overflow},
        observe::{CoreFrameStats, UiObserver},
    };

    #[derive(Default)]
    struct LayoutCounts(Mutex<Vec<usize>>);
    impl UiObserver for LayoutCounts {
        fn on_frame(&self, stats: CoreFrameStats) {
            self.0.lock().unwrap().push(stats.layout_passes);
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let fixed = NodeStyle::default().with(|style| {
        style.width = Length::Px(64.0);
        style.height = Length::Px(24.0);
        style.overflow_x = Overflow::Hidden;
        style.overflow_y = Overflow::Hidden;
    });
    let make = |tree: &mut UiTree, parent| {
        let node = tree
            .spawn_child(parent, NodeKind::Text("9".into()), fixed.clone())
            .unwrap();
        style(
            tree,
            node,
            TextStyle::default().with(|style| style.white_space = WhiteSpace::NoWrap),
        );
        node
    };
    let slot = tree
        .spawn_child(root, NodeKind::Text("".into()), fixed.clone())
        .unwrap();
    tree.set_node_text_leaf_options(
        slot,
        fret_core::runtime::TextLeafPayload::default().with(|payload| {
            payload.max_lines = std::num::NonZeroU16::new(1);
        }),
    );
    let initial_text = tree.push_scratch_str("9").unwrap();
    assert!(tree.set_node_text_from_scratch(slot, initial_text));
    let baseline_parent = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.align_items = AlignItems::BASELINE),
        )
        .unwrap();
    let baseline = make(&mut tree, baseline_parent);
    let selectable = make(&mut tree, root);
    tree.set_text_selectable(selectable, true);
    let editable = make(&mut tree, root);
    tree.set_text_input(editable, Some(Default::default()));
    let multiline = make(&mut tree, root);
    let observer = Arc::new(LayoutCounts::default());
    tree.set_observer(Some(observer.clone()));
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let mut paint_cache = PaintCache::new();
    let paint = |tree: &UiTree, cache: &mut TextLayoutCache, paint_cache: &mut PaintCache| {
        let mut list = DrawList::new();
        extract_draw_list(tree, slot, cache, paint_cache, 1.0, &mut list);
        list
    };
    let initial = paint(&tree, &mut cache, &mut paint_cache);
    assert_eq!(initial.glyphs().len(), 1);
    let bounds = tree.bounds(slot);
    for (text, glyphs) in [("100", 3), ("9", 1)] {
        tree.clear_dirty();
        tree.set_text_decorative_fixed(slot, text).unwrap();
        assert_eq!(tree.dirty_flags(slot), DirtyFlags::PAINT | DirtyFlags::A11Y);
        solve(&mut tree, &mut cache);
        let current = paint(&tree, &mut cache, &mut paint_cache);
        assert_eq!(observer.0.lock().unwrap().last().copied(), Some(0));
        assert_eq!(tree.bounds(slot), bounds);
        assert_eq!(
            tree.semantic_node(slot).unwrap().label.as_deref(),
            Some(text)
        );
        assert_eq!(current.glyphs().len(), glyphs);
        if text == "9" {
            assert_eq!(current.glyphs(), initial.glyphs());
        } else {
            assert_ne!(current.glyphs()[0].key, initial.glyphs()[0].key);
        }
    }
    for (text, id) in [
        ("100", baseline),
        ("100", selectable),
        ("100", editable),
        ("1\n00", multiline),
    ] {
        tree.clear_dirty();
        tree.set_text_decorative_fixed(id, text).unwrap();
        assert!(tree.dirty_flags(id).contains(DirtyFlags::LAYOUT));
        solve(&mut tree, &mut cache);
        let _ = paint(&tree, &mut cache, &mut paint_cache);
        let passes = observer.0.lock().unwrap().last().copied().unwrap();
        assert!(passes > 0, "layout fallback for {id:?} with {text:?}");
    }
}

#[test]
fn decorative_fixed_text_accepts_v1_axis_sizing_and_overflow_clip() {
    use std::sync::Mutex;

    use fret_core::{
        layout::{AxisSizing, Overflow},
        observe::{CoreFrameStats, UiObserver},
    };

    #[derive(Default)]
    struct LayoutCounts(Mutex<Vec<usize>>);
    impl UiObserver for LayoutCounts {
        fn on_frame(&self, stats: CoreFrameStats) {
            self.0.lock().unwrap().push(stats.layout_passes);
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(160.0);
            style.height = Length::Px(64.0);
        }),
    );
    let slot = tree
        .spawn_child(
            root,
            NodeKind::Text("42".into()),
            NodeStyle::default().with(|style| {
                style.w = Some(AxisSizing::Length(Length::Px(72.0)));
                style.h = Some(AxisSizing::Clamp {
                    min: Length::Px(20.0),
                    value: Length::Px(24.0),
                    max: Some(Length::Px(32.0)),
                });
                style.overflow_x = Overflow::Clip;
                style.overflow_y = Overflow::Clip;
            }),
        )
        .unwrap();
    style(
        &mut tree,
        slot,
        TextStyle::default().with(|style| style.white_space = WhiteSpace::NoWrap),
    );
    let observer = Arc::new(LayoutCounts::default());
    tree.set_observer(Some(observer.clone()));
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let _ = draw(&tree, slot, &mut cache);
    let bounds = tree.bounds(slot);

    tree.clear_dirty();
    tree.set_text_decorative_fixed(slot, "999").unwrap();
    assert!(
        !tree.dirty_flags(slot).contains(DirtyFlags::LAYOUT),
        "v1 AxisSizing + Overflow::Clip must use paint-only fast path"
    );
    assert!(tree.dirty_flags(slot).contains(DirtyFlags::PAINT));
    solve(&mut tree, &mut cache);
    let drawn = draw(&tree, slot, &mut cache);
    assert_eq!(drawn.glyphs().len(), 3);
    assert_eq!(observer.0.lock().unwrap().last().copied(), Some(0));
    assert_eq!(tree.bounds(slot), bounds);
}

#[test]
fn exclusive_reveal_replaces_the_other_limit_without_changing_shaping_mode() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("ABCD".into()), NodeStyle::default());
    let mut cache = cache(AHEM);
    let mut initial = TextStyle::default();
    assert!(initial.set_reveal_limit(RevealLimit::Ratio(0.25)));
    assert!(!initial.set_reveal_limit(RevealLimit::Ratio(f32::NAN)));
    assert_eq!(initial.reveal, RevealLimit::Ratio(0.25));
    style(&mut tree, id, initial);
    solve(&mut tree, &mut cache);
    assert_eq!(draw(&tree, id, &mut cache).glyphs().len(), 1);
    tree.clear_dirty();
    assert!(
        tree.node_mut(id)
            .unwrap()
            .set_reveal_limit(RevealLimit::Chars(3))
    );
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
    assert_eq!(draw(&tree, id, &mut cache).glyphs().len(), 3);
    assert!(tree.set_reveal_limit(id, RevealLimit::Ratio(1.)).unwrap());
    assert_eq!(tree.text_style(id).unwrap().reveal, RevealLimit::Ratio(1.));
    assert_eq!(draw(&tree, id, &mut cache).glyphs().len(), 4);
    property(&mut tree, id, "visible-chars-mode", "before-shaping".into());
    tree.clear_dirty();
    assert!(tree.set_reveal_limit(id, RevealLimit::All).unwrap());
    assert!(tree.dirty_flags(id).contains(DirtyFlags::LAYOUT));
    assert_eq!(
        tree.text_style(id).unwrap().visible_chars_mode,
        VisibleCharsMode::BeforeShaping
    );
    assert!(!tree.set_reveal_limit(id, RevealLimit::All).unwrap());
}

#[test]
fn render_mode_properties_are_paint_only_and_propagate_to_every_pass() {
    use fret_core::text::{TextRenderMode::*, TextShadow, TextStroke};
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("AB".into()), NodeStyle::default());
    let mut cache = cache(AHEM);
    style(
        &mut tree,
        id,
        TextStyle::default().with(|s| {
            s.shadow = Some(TextShadow {
                color: Color::BLACK,
                offset: [1., 1.],
            });
            s.stroke = Some(TextStroke {
                color: Color::BLACK,
                width: 1.,
            });
        }),
    );
    solve(&mut tree, &mut cache);
    draw(&tree, id, &mut cache);
    cache.track_reshapes(8);
    for (value, mode) in [
        ("coverage".into(), Coverage),
        ("sdf".into(), Sdf),
        ("mtsdf".into(), Mtsdf),
        ("auto".into(), Auto),
        (
            "pixel-crisp".into(),
            PixelCrisp {
                base_ppem: 0,
                world_aa: false,
            },
        ),
        (UiValue::Null, Auto),
    ] {
        tree.clear_dirty();
        property(&mut tree, id, "text-render-mode", value);
        assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
        assert_eq!(tree.text_style(id).unwrap().render_mode, mode);
        let list = draw(&tree, id, &mut cache);
        let flags: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::GlyphRun { flags, .. } => Some(*flags),
                _ => None,
            })
            .collect();
        assert_eq!(flags.len(), 3);
        for (i, flag) in flags.iter().enumerate() {
            assert_eq!(flag.render_mode(), mode);
            assert_eq!(flag.tint_color_glyphs(), i == 0);
        }
    }
    assert_eq!(cache.drain_reshapes().0.count(), 0);
}

#[test]
fn sparse_modifier_composes_and_respects_motion_and_node_lifetime() {
    use fret_core::text::{
        GlyphModifierOutput, TextGlyphModifier, TextModifierRange, TextModifierUnit,
    };
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("AB".into()), NodeStyle::default());
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let plain = draw(&tree, id, &mut cache);
    let callback = TextGlyphModifier::new(|ctx| {
        assert_eq!(ctx.cluster_count, 2);
        assert_eq!(ctx.glyph_count, 2);
        assert_eq!(ctx.cluster_index, ctx.glyph_ordinal);
        assert_eq!(ctx.byte_range, ctx.glyph_ordinal..ctx.glyph_ordinal + 1);
        let mut out = GlyphModifierOutput::default();
        out.offset = [ctx.time_seconds as f32 + 1., 3.];
        out.color_scale = [0.5, 1., 1., 0.5];
        out
    })
    .with_max_displacement(4.);
    for bound in [-1., f32::NAN, f32::INFINITY] {
        assert_eq!(
            callback
                .clone()
                .with_max_displacement(bound)
                .max_displacement(),
            0.
        );
    }
    let animated = callback
        .clone()
        .with_animated(true)
        .with_max_displacement(f32::MAX);
    assert_eq!(animated.max_displacement(), 16_384.);
    tree.clear_dirty();
    assert!(
        tree.set_text_glyph_modifier(id, Some(animated.clone()))
            .unwrap()
    );
    assert!(
        !tree
            .set_text_glyph_modifier(id, Some(animated.clone()))
            .unwrap()
    );
    assert_eq!(tree.text_glyph_modifier(id), Some(&animated));
    assert_eq!(tree.dirty_flags(id), DirtyFlags::PAINT);
    assert!(tree.has_active_animations());
    assert!(tree.tick_animations(0.25));
    style(
        &mut tree,
        id,
        TextStyle::default().with(|s| {
            s.text_effect = Some(TextEffect::Wave {
                amplitude: 2.,
                frequency: 0.25,
                speed: 0.,
            });
            s.text_modifier_range = Some(TextModifierRange {
                start: 0.,
                end: 1.,
                progress: 0.5,
                falloff: 0.,
                unit: TextModifierUnit::Char,
            });
        }),
    );
    let list = draw(&tree, id, &mut cache);
    assert_eq!(list.glyphs()[1].x, plain.glyphs()[1].x + 1.25);
    assert_eq!(list.glyphs()[1].y, plain.glyphs()[1].y + 5.);
    let DrawCmd::GlyphRun { source, .. } = list.commands()[0] else {
        panic!()
    };
    let samples = list.glyph_modulations(source).unwrap();
    assert_eq!(samples[0].color_scale, [0.5, 1., 1., 0.5]);
    assert_eq!(samples[1].color_scale[3], 0.);
    tree.set_reduced_motion(true);
    assert!(!tree.has_active_animations());
    assert_eq!(draw(&tree, id, &mut cache).glyphs(), plain.glyphs());
    assert!(tree.set_text_glyph_modifier(id, Some(callback)).unwrap());
    assert_eq!(
        draw(&tree, id, &mut cache).glyphs()[1].y,
        plain.glyphs()[1].y + 3.
    );
    tree.set_reduced_motion(false);
    assert!(!tree.has_active_animations());
    assert!(tree.remove_subtree(id));
    assert!(tree.text_glyph_modifier(id).is_none());
    assert!(tree.set_text_glyph_modifier(id, None).is_err());
}

#[test]
fn overflowing_effect_and_modifier_components_fall_back_independently() {
    use fret_core::text::{GlyphModifierOutput, TextGlyphModifier};
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("AB".into()), NodeStyle::default());
    let mut cache = cache(AHEM);
    solve(&mut tree, &mut cache);
    let plain = draw(&tree, id, &mut cache);
    tree.set_text_glyph_modifier(
        id,
        Some(TextGlyphModifier::new(|ctx| {
            let mut output = GlyphModifierOutput::default();
            if ctx.glyph_ordinal == 1 {
                output.offset = [2., f32::MAX];
                output.color_scale = [0.5, f32::MAX, 0.25, 2.];
            }
            output
        })),
    )
    .unwrap();
    style(
        &mut tree,
        id,
        TextStyle::default().with(|s| {
            s.text_effect = Some(TextEffect::Wave {
                amplitude: f32::MAX,
                frequency: 0.25,
                speed: 0.,
            })
        }),
    );
    let wave = draw(&tree, id, &mut cache);
    assert_eq!(wave.glyphs()[1].y, plain.glyphs()[1].y);
    assert_eq!(wave.glyphs()[1].x, plain.glyphs()[1].x + 2.);
    style(
        &mut tree,
        id,
        TextStyle::default().with(|s| {
            s.text_effect = Some(TextEffect::Rainbow {
                frequency: 0.25,
                speed: 0.,
            })
        }),
    );
    let rainbow = draw(&tree, id, &mut cache);
    let DrawCmd::GlyphRun { source, .. } = rainbow.commands()[0] else {
        panic!()
    };
    let scale = rainbow.glyph_modulations(source).unwrap()[1].color_scale;
    assert!(scale.iter().all(|channel| channel.is_finite()));
    assert_eq!(scale[1], 1.);
    assert_eq!(scale[3], 2.);
}

#[test]
fn clipped_flex_text_recomputes_the_automatic_minimum_on_edit_and_resize() {
    use fret_core::layout::Overflow;
    for (overflow, clip_children) in [(Overflow::Clip, false), (Overflow::Visible, true)] {
        for initial in [50., 200.] {
            for scratch in [false, true] {
                let mut tree = UiTree::new();
                let root = tree.spawn(
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Percent(100.);
                        s.height = Length::Px(40.);
                    }),
                );
                let id = tree
                    .spawn_child(
                        root,
                        NodeKind::Text("A".into()),
                        NodeStyle::default().with(|s| {
                            s.width = Length::Px(80.);
                            s.height = Length::Px(24.);
                            s.overflow_x = overflow;
                            s.overflow_y = overflow;
                            s.clip_children = clip_children;
                        }),
                    )
                    .unwrap();
                style(&mut tree, id, TextStyle::default().with(|s| s.wrap = false));
                let mut cache = cache(AHEM);
                let mut resize = |tree: &mut UiTree, width| {
                    tree.layout(
                        LayoutPass::new(ViewportMetrics::new([width, 40.]))
                            .with_text(&mut cache, 1.),
                    );
                    tree.bounds(id).unwrap().width
                };
                assert_eq!(resize(&mut tree, initial), initial.min(80.));
                tree.clear_dirty();
                if scratch {
                    let value = tree.push_scratch_str("AAAAAAAA").unwrap();
                    assert!(tree.set_node_text_from_scratch(id, value));
                } else {
                    tree.set_text_authoritative(id, "AAAAAAAA").unwrap();
                }
                assert_eq!(
                    tree.dirty_flags(id).contains(DirtyFlags::LAYOUT),
                    initial == 50.
                );
                assert_eq!(resize(&mut tree, 50.), 80.);
            }
        }
    }
}

#[test]
fn scratch_and_authoritative_updates_share_the_fixed_box_proof() {
    use fret_core::layout::{AlignItems, Overflow};
    for (fixed, clipped, wrap, baseline) in [
        (true, true, false, false),
        (false, true, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                if baseline {
                    s.align_items = AlignItems::BASELINE;
                }
            }),
        );
        let id = tree
            .spawn_child(
                root,
                NodeKind::Text("A".into()),
                NodeStyle::default().with(|s| {
                    if fixed {
                        s.width = Length::Px(80.);
                        s.height = Length::Px(24.);
                    }
                    if clipped {
                        s.overflow_x = Overflow::Clip;
                        s.overflow_y = Overflow::Clip;
                    }
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        style(&mut tree, id, TextStyle::default().with(|s| s.wrap = wrap));
        let mut text = cache(AHEM);
        solve(&mut tree, &mut text);
        assert_eq!(draw(&tree, id, &mut text).glyphs().len(), 1);
        for value in ["AB", "ABC"] {
            tree.clear_dirty();
            if value.len() == 2 {
                let handle = tree.push_scratch_str(value).unwrap();
                assert!(tree.set_node_text_from_str_ref(id, &[], handle));
            } else {
                tree.set_text_authoritative(id, value).unwrap();
            }
            let dirty = tree.dirty_flags(id);
            assert!(dirty.contains(DirtyFlags::PAINT | DirtyFlags::A11Y));
            assert_eq!(
                dirty.contains(DirtyFlags::LAYOUT),
                !fixed || !clipped || wrap || baseline
            );
            solve(&mut tree, &mut text);
            assert_eq!(draw(&tree, id, &mut text).glyphs().len(), value.len());
        }
    }
}
