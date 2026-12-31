use font_test_data::{NOTOSERIF_AUTOHINT_SHAPING, NOTOSERIFHEBREW_AUTOHINT_METRICS};
use fret_core::{EditorPaintContext, text::*};
use fret_render::{Affine2d, Color, DrawCmd, DrawList, FontScope, GlyphRunSource, Rect};

fn cache() -> TextLayoutCache {
    let mut c = TextLayoutCache::new();
    for font in [
        NOTOSERIF_AUTOHINT_SHAPING,
        NOTOSERIFHEBREW_AUTOHINT_METRICS,
        ttf_noto_sans::REGULAR,
    ] {
        assert_eq!(c.register_font_bytes(font), 1);
    }
    c
}

fn paint(p: &ShapedParagraph, spans: &[ParagraphPaintSpan]) -> DrawList {
    let mut list = DrawList::new();
    p.paint_glyphs(
        [1.0, 2.0],
        Color::BLACK,
        spans,
        &mut EditorPaintContext::new(
            &mut list,
            p.font_scope(),
            Rect::new(0.0, 0.0, 200.0, 300.0),
            1.0,
        ),
    )
    .unwrap();
    list
}

#[test]
fn bidi_selection_streams_disjoint_fragments_without_allocating() {
    let mut p = ShapedParagraph::default();
    cache().shape_paragraph(
        &ParagraphShapeRequest::new("abc אבג xyz", TextStyle::default()),
        &mut p,
    );
    let mut rects = [Rect::default(); 2];
    let mut n = 0;
    let alloc = allocation_counter::measure(|| {
        p.selection_rects(1..6, |r| {
            rects[n] = r;
            n += 1;
        })
    });
    assert_eq!(alloc.bytes_total, 0);
    assert_eq!(n, 2);
    assert!(rects[0].x + rects[0].width < rects[1].x);
    assert_eq!(p.selection_bounds(1..6), rects[0].bounding_union(rects[1]));
    assert_ne!(
        p.caret_rect(4, Affinity::Downstream),
        p.caret_rect(4, Affinity::Upstream)
    );
    assert_eq!(
        p.visual_move_horizontal(6, Affinity::Downstream, true)
            .unwrap()
            .byte,
        4
    );
    assert!(p.hit_test_point(-5.0, 1.0, true).is_none());
    assert!(!p.hit_test_point(-5.0, 1.0, false).unwrap().is_inside);
    assert!(p.hit_test_point(2.0, 1.0, true).unwrap().is_inside);
    assert!(p.caret_rect(5, Affinity::Upstream).is_none());
}

#[test]
fn ligature_cursor_and_private_repaint_share_shaping() {
    let mut p = ShapedParagraph::default();
    let mut c = cache();
    c.shape_paragraph(
        &ParagraphShapeRequest::new("ffi", TextStyle::default()).with_private(true),
        &mut p,
    );
    let before = c.shape_count();
    let x = [0, 1, 2, 3].map(|i| p.caret_rect(i, Affinity::Downstream).unwrap().x);
    assert!(x.windows(2).all(|pair| pair[0] < pair[1]), "{x:?}");
    let mut semantic = Vec::new();
    p.collect_semantic_runs([0.0; 2], &mut semantic);
    assert!(semantic.is_empty());
    let black = paint(&p, &[]);
    assert_eq!(black.glyphs().len(), 1);
    let mut style = ParagraphPaintStyle::default();
    style.foreground = Some(Color::WHITE);
    style.underline = Some(TextDecorationStyle::Wavy);
    let white = paint(&p, &[ParagraphPaintSpan::new(0..3, style)]);
    assert_eq!(white.glyphs(), black.glyphs());
    assert!(white.commands().iter().any(|cmd| matches!(
        cmd,
        DrawCmd::GlyphRun {
            source: GlyphRunSource::PrivateText { .. },
            color, ..
        } if *color == Color::WHITE
    )));
    assert_eq!(c.shape_count(), before);
    assert!(p.is_compatible_with(&c));
    assert!(!p.is_compatible_with(&cache()));
    c.set_dictionary_provider(None);
    assert!(!p.is_compatible_with(&c));
    let mut list = DrawList::new();
    let mut ctx = EditorPaintContext::new(
        &mut list,
        c.font_scope(),
        Rect::new(0.0, 0.0, 100.0, 100.0),
        1.0,
    );
    assert_eq!(
        p.paint_glyphs([0.0; 2], Color::WHITE, &[], &mut ctx),
        Err(ParagraphPaintError::FontScopeMismatch)
    );
    assert_eq!(ctx.footprint(), None);
}

#[test]
fn reflow_restores_ligatures_split_at_narrow_line_edges() {
    let mut cache = cache();
    let request = |width| {
        ParagraphShapeRequest::new(
            "ffiffi",
            TextStyle::default().with(|s| s.word_break = WordBreak::BreakAll),
        )
        .with_max_width(width)
    };
    let mut paragraph = ShapedParagraph::default();
    cache.shape_paragraph(&request(Some(1.0)), &mut paragraph);
    let narrow = paint(&paragraph, &[]).glyphs().len();
    for width in [None, Some(1.0), Some(100.0)] {
        let count = cache.shape_count();
        paragraph.reflow_width(width, Alignment::Start, 0.0);
        assert_eq!(cache.shape_count(), count);
        let mut fresh = ShapedParagraph::default();
        cache.shape_paragraph(&request(width), &mut fresh);
        let glyphs = paint(&paragraph, &[]);
        assert_eq!(paragraph.visual_lines(), fresh.visual_lines());
        assert_eq!(glyphs.glyphs(), paint(&fresh, &[]).glyphs());
        if width.is_none() {
            assert_eq!(glyphs.glyphs().len(), 2);
            assert!(narrow > glyphs.glyphs().len());
        }
    }
}

#[test]
fn reflow_matches_fresh_shape_with_metrics_boxes_and_hard_breaks() {
    let mut p = ShapedParagraph::default();
    let mut c = cache();
    let mut span = ParagraphMetricSpan::default();
    span.range = 0..3;
    span.size = Some(27.0);
    let mut slot = ParagraphInlineBox::default();
    slot.byte_index = 4;
    slot.width = 13.0;
    slot.height = 15.0;
    slot.id = 321;
    let request = || {
        ParagraphShapeRequest::new(
            "ffi \u{fffc} abc אבג ffi abc\nabc xyz",
            TextStyle::default(),
        )
        .with_scale_factor(1.25)
        .with_quantize(false)
        .with_metric_spans(std::slice::from_ref(&span))
        .with_inline_boxes(std::slice::from_ref(&slot))
    };
    c.shape_paragraph(&request(), &mut p);
    for width in [Some(62.0), Some(125.5), None] {
        let count = c.shape_count();
        p.reflow_width(width, Alignment::Center, 6.0);
        assert_eq!(count, c.shape_count());
        let mut fresh = ShapedParagraph::default();
        c.shape_paragraph(
            &request()
                .with_max_width(width)
                .with_alignment(Alignment::Center)
                .with_hanging_indent(6.0),
            &mut fresh,
        );
        assert_eq!(p.visual_lines(), fresh.visual_lines());
        assert!(
            p.visual_lines()
                .iter()
                .any(|l| l.break_reason == BreakReason::Explicit)
        );
        if width.is_some() {
            assert!(p.visual_lines().iter().any(|l| l.indent == 6.0));
        }
        let mut found = false;
        p.inline_boxes(|id, r| {
            assert_eq!(id, 321);
            assert_eq!(r.width, 13.0);
            found = true;
        });
        assert!(found);
        assert_eq!(paint(&p, &[]).glyphs(), paint(&fresh, &[]).glyphs());
    }
}

#[test]
fn oversized_graphemes_retain_every_source_byte() {
    let mut c = cache();
    let mut p = ShapedParagraph::default();
    for len in [257, 601] {
        let value = format!("a{}", "\u{301}".repeat(len / 2));
        c.shape_paragraph(
            &ParagraphShapeRequest::new(&value, TextStyle::default()),
            &mut p,
        );
        let mut runs = Vec::new();
        p.collect_semantic_runs([8.0, 2.0], &mut runs);
        assert_eq!(runs.len(), if len == 257 { 1 } else { 2 });
        assert_eq!(
            runs.iter()
                .map(|r| &value[r.bytes.clone()])
                .collect::<String>(),
            value
        );
        assert!(
            runs.iter()
                .flat_map(|r| &r.lengths)
                .copied()
                .map(usize::from)
                .eq(value.chars().map(char::len_utf8))
        );
        assert!(
            runs.iter()
                .flat_map(|r| &r.widths)
                .skip(1)
                .all(|&w| w == 0.0)
        );
    }
}

#[test]
fn scoped_editor_damage_and_stack_survive_early_exit() {
    let mut list = DrawList::new();
    let scope = list.font_scope();
    let clip = Rect::new(0.0, 0.0, 40.0, 30.0);
    {
        let mut ctx = EditorPaintContext::new(&mut list, scope, clip, 0.5);
        let result = ctx.with_clip(Rect::new(0.0, 0.0, 20.0, 30.0), 0.0, |ctx| {
            ctx.with_transform(Affine2d::translation([10.0, 5.0]), |ctx| {
                ctx.with_opacity(0.5, |ctx| {
                    ctx.fill_rect(clip, Color::WHITE);
                    ctx.push_glyph_run_checked(
                        FontScope::new(scope.namespace(), 99),
                        &[],
                        [0.0; 2],
                        Color::WHITE,
                        false,
                    )?;
                    Ok(())
                })
            })
        });
        assert_eq!(result, Err(ParagraphPaintError::FontScopeMismatch));
        assert_eq!(ctx.footprint(), Some(Rect::new(10.0, 5.0, 10.0, 25.0)));
        ctx.fill_rect(Rect::new(35.0, 1.0, 30.0, 1.0), Color::WHITE);
        assert_eq!(ctx.footprint(), Some(Rect::new(10.0, 1.0, 30.0, 29.0)));
    }
    use DrawCmd::*;
    assert!(matches!(
        list.commands(),
        [
            PushClip(_),
            PushClip(_),
            PushTransform(_),
            SdfQuad { opacity: 0.25, .. },
            PopTransform,
            PopClip,
            SdfQuad { opacity: 0.5, .. },
            PopClip
        ]
    ));
}

#[test]
fn fractional_width_and_direction_reuse_the_retained_break_tolerance() {
    let mut c = cache();
    let mut p = ShapedParagraph::default();
    c.shape_paragraph(
        &ParagraphShapeRequest::new("a b", TextStyle::default())
            .with_direction(TextDirection::Rtl)
            .with_scale_factor(1.5),
        &mut p,
    );
    let fit = p.width();
    p.reflow_width(Some(fit - 0.0002), Alignment::Start, 0.0);
    assert_eq!(p.visual_lines().len(), 1);
    assert_eq!(p.visual_lines()[0].direction, TextDirection::Rtl);
    p.reflow_width(Some(fit - 0.1), Alignment::Start, 0.0);
    assert_eq!(p.visual_lines().len(), 2);
}

#[test]
fn invalid_paint_is_atomic_and_warmed_bidi_repaint_does_not_allocate() {
    let mut c = cache();
    let mut p = ShapedParagraph::default();
    c.shape_paragraph(
        &ParagraphShapeRequest::new("abc אבג xyz", TextStyle::default()),
        &mut p,
    );
    let scope = p.font_scope();
    let mut out = DrawList::new();
    let mut style = ParagraphPaintStyle::default();
    style.foreground = Some(Color::WHITE);
    style.background = Some(Color::BLACK);
    style.underline = Some(TextDecorationStyle::Dotted);
    let bounds = Rect::new(0.0, 0.0, 300.0, 200.0);
    let draw = |out: &mut DrawList, end| {
        out.clear();
        let mut ctx = EditorPaintContext::new(out, scope, bounds, 1.0);
        p.paint_glyphs(
            [0.0; 2],
            Color::BLACK,
            &[ParagraphPaintSpan::new(1..end, style)],
            &mut ctx,
        )
    };
    assert_eq!(draw(&mut out, 5), Err(ParagraphPaintError::InvalidSpans));
    assert!(out.glyphs().is_empty());
    draw(&mut out, 6).unwrap();
    let bytes = allocation_counter::measure(|| draw(&mut out, 6).unwrap()).bytes_total;
    assert_eq!(bytes, 0);
    assert_eq!(
        out.commands()
            .iter()
            .filter(|cmd| matches!(cmd, DrawCmd::GlyphRun { color, .. } if *color == Color::WHITE))
            .count(),
        2
    );
    assert_eq!(c.shape_count(), 1);
    c.register_font_bytes(font_test_data::AHEM);
    assert!(!p.is_compatible_with(&c));
    let mut ctx = EditorPaintContext::new(&mut out, c.font_scope(), bounds, 1.0);
    assert_eq!(
        ctx.push_glyph_run_checked(c.font_scope(), &[], [0.0; 2], Color::WHITE, false),
        Err(ParagraphPaintError::FontScopeMismatch)
    );
}

#[test]
fn nested_paint_scope_restores_stacks_on_unwind() {
    use DrawCmd::*;
    let mut list = DrawList::new();
    let scope = list.font_scope();
    let clip = Rect::new(0.0, 0.0, 48.0, 20.0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut ctx = EditorPaintContext::new(&mut list, scope, clip, 1.0);
        ctx.with_transform(Affine2d::IDENTITY, |ctx| {
            ctx.with_clip(clip, 1.0, |ctx| {
                ctx.with_opacity(0.0, |_| panic!("layer exited"))
            })
        });
    }));
    assert!(result.is_err());
    assert!(matches!(
        list.commands(),
        [
            PushClip(_),
            PushTransform(_),
            PushClip(_),
            PopClip,
            PopTransform,
            PopClip
        ]
    ));
}

#[test]
fn independent_paint_scopes_balance_on_return_and_unwind() {
    use DrawCmd::*;
    let mut a = DrawList::new();
    let mut b = DrawList::new();
    let scope = a.font_scope();
    let clip = Rect::new(0., 0., 20., 20.);
    {
        let mut left = EditorPaintContext::new(&mut a, scope, clip, 1.);
        let mut right = EditorPaintContext::new(&mut b, scope, clip, 1.);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            left.with_clip(clip, 0., |inner| {
                inner.fill_rect(clip, Color::WHITE);
                let result: Result<(), ()> = right.with_transform(Affine2d::IDENTITY, |_| Err(()));
                assert!(result.is_err());
                right.with_clip(clip, 0., |_| panic!("unwind both lists"));
            });
        }));
        assert!(caught.is_err());
        assert_eq!(left.footprint(), Some(clip));
        assert_eq!(right.footprint(), None);
    }
    assert!(matches!(
        a.commands(),
        [PushClip(_), PushClip(_), SdfQuad { .. }, PopClip, PopClip]
    ));
    assert!(matches!(
        b.commands(),
        [
            PushClip(_),
            PushTransform(_),
            PopTransform,
            PushClip(_),
            PopClip,
            PopClip
        ]
    ));
}

#[test]
fn stroked_icon_outside_clip_still_paints_its_overhang() {
    use fret_render::{Icon, IconPath, IconStyle};
    let icon = Icon::new([IconPath::new("M0 0V24", IconStyle::Stroke { width: 4. })]);
    let mut list = DrawList::new();
    let scope = list.font_scope();
    let clip = Rect::new(0., 0., 10., 20.);
    let bounds = Rect::new(11., 0., 24., 24.);
    {
        let mut ctx = EditorPaintContext::new(&mut list, scope, clip, 1.);
        ctx.push_icon(&icon, bounds, Color::WHITE);
        assert_eq!(ctx.footprint(), Some(Rect::new(9., 0., 1., 20.)));
    }
    assert_eq!(list.commands().len(), 3);
}

#[test]
fn collapsed_spaces_preserve_source_coordinates_without_allocating() {
    let mut cache = cache();
    let mut p = ShapedParagraph::default();
    let mut reference = ShapedParagraph::default();
    let style = TextStyle::default().with(|s| s.white_space = WhiteSpace::Normal);
    cache.shape_paragraph(&ParagraphShapeRequest::new("a  b", style.clone()), &mut p);
    cache.shape_paragraph(&ParagraphShapeRequest::new("a b", style), &mut reference);
    assert_eq!(p.width(), reference.width());
    assert_eq!(p.visual_lines()[0].bytes, 0..4);
    assert_eq!(p.selection_bounds(3..4), reference.selection_bounds(2..3));
    let caret = p.caret_rect(3, Affinity::Downstream).unwrap();
    assert_eq!(
        p.hit_test_point(caret.x + 0.1, caret.y + 2., false)
            .unwrap()
            .byte_offset,
        3
    );
    assert_eq!(
        allocation_counter::measure(|| p.selection_rects(0..4, |r| {
            std::hint::black_box(r);
        }))
        .bytes_total,
        0
    );
    let mut runs = vec![];
    p.collect_semantic_runs([0.; 2], &mut runs);
    assert_eq!(runs.last().unwrap().bytes.end, 4);
    let width = Some(p.width() * 0.7);
    p.reflow_width(width, Alignment::Start, 0.);
    reference.reflow_width(width, Alignment::Start, 0.);
    assert_eq!(p.visual_lines().len(), reference.visual_lines().len());
    assert_eq!(
        p.visual_lines()[0].break_reason,
        reference.visual_lines()[0].break_reason
    );
}
