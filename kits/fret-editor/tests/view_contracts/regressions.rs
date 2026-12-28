use super::*;
use fret_render::DrawCmd;

fn long_line(text: &str, wrap: bool) -> EditorView {
    EditorView::new(
        text,
        EditorViewConfig::default().with(|c| {
            c.word_wrap = wrap;
            c.show_gutter = false;
            c.show_minimap = false;
            c.horizontal_slice_margin_px = 0.;
        }),
        EditorTheme::dark(),
    )
}

#[test]
fn extended_clusters_straddle_both_chunk_limits() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let giant = format!("e{}", "\u{301}".repeat(2500));
    for (wrap, limit) in [(false, 512), (true, 4096)] {
        for cluster in ["e\u{301}", "👨‍👩‍👧‍👦", "🇺🇸", giant.as_str()] {
            let at = limit - if cluster.starts_with('e') { 1 } else { 4 };
            let text = format!(
                "{}{cluster}{}",
                "x".repeat(at),
                "z".repeat(if wrap { 33000 } else { 2500 })
            );
            let mut v = long_line(&text, wrap);
            v.prepare_frame(Rect::new(0., 0., 50000., 60.), &mut cache);
            let f = v.snapshot();
            let mut parts = f.display_map().paragraphs();
            let first = parts.next().unwrap().1;
            let second = parts.next().unwrap().1;
            assert_eq!(first.text().unwrap().len(), at);
            assert!(second.text().unwrap().starts_with(cluster));
            if cluster.len() > limit {
                assert_eq!(second.text(), Some(cluster));
            }
            for p in [at, at + cluster.len()] {
                let display = second.doc_to_transform(DocByte(p), Bias::Right);
                assert_eq!(second.transform_to_doc(display, Bias::Left), DocByte(p));
                assert_eq!(v.rope().snap_grapheme_floor(p), p);
            }
        }
    }
}

#[test]
fn tab_stops_continue_across_chunks_and_count_graphemes() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (wrap, limit) in [(false, 512), (true, 4096)] {
        for (suffix, spaces) in [("é", 1), ("👨‍👩‍👧‍👦", 3), ("e\u{301}", 2)] {
            let text = format!(
                "{}{suffix}\t{}",
                "a".repeat(limit - suffix.len()),
                "z".repeat(33000)
            );
            let mut v = long_line(&text, wrap);
            let f = v.prepare_frame(Rect::new(0., 0., 50000., 50.), &mut cache);
            let map = f.display_map().paragraphs().nth(1).unwrap().1;
            let tab = &map.runs()[0];
            assert_eq!(tab.kind(), TransformKind::Tab);
            assert_eq!(tab.document(), limit..limit + 1);
            assert_eq!(tab.display().len(), spaces);
        }
    }
}

#[test]
fn seam_affinity_agrees_across_paint_native_and_accesskit() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"x".repeat(36000), true);
    let bounds = Rect::new(0., 0., 760., 240.);
    v.set_focused(true, 0);
    let height = v
        .prepare_frame(bounds, &mut cache)
        .display_map()
        .paragraphs()
        .next()
        .unwrap()
        .2
        .height();
    v.set_scroll(0., f64::from(height - 90.));
    for affinity in [VisualAffinity::Upstream, VisualAffinity::Downstream] {
        v.set_selection(SelectionSet::single(
            SelectionRange::caret(4096).with_affinity(affinity),
        ));
        let mut list = DrawList::new();
        v.paint(bounds, 1., &mut cache, &mut list);
        let f = v.snapshot();
        assert!(f.display_map().paragraphs().count() >= 2);
        let rect = f.primary_caret().unwrap();
        assert_eq!(f.byte_rect(4096, affinity), Some(rect));
        assert_eq!(
            v.bounds_for_range(Utf16Range::new(4096, 4096))
                .unwrap()
                .rect(),
            rect
        );
        let carets: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|c| match c {
                DrawCmd::SdfQuad { fill, bounds, .. } if *fill == v.theme().caret_primary => {
                    Some(bounds)
                }
                _ => None,
            })
            .collect();
        assert_eq!(carets.len(), 1);
        assert_eq!((carets[0].x, carets[0].y), (rect.x, rect.y));
        let focus = v.a11y_selection().unwrap().focus;
        let mut selected = None;
        v.visit_a11y_runs(&mut |r| {
            if r.run_key() == focus.0 {
                selected = Some(r.run().bounds.y)
            }
        });
        assert!((selected.unwrap() - rect.y).abs() < rect.height / 2.);
        assert_eq!(focus.1 == 0, affinity == VisualAffinity::Downstream);
    }
}

#[test]
fn bidi_slices_use_occupied_width_and_reach_the_tail() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for text in [
        "אבגד".repeat(480),
        "مرحبا".repeat(420),
        "אבגד hello مرحبا ".repeat(160),
    ] {
        let mut v = long_line(&text, false);
        let f = v.prepare_frame(Rect::new(0., 0., 60000., 100.), &mut cache);
        let mut x = 0.;
        let mut count = 0;
        for (_, _, p, origin) in f.display_map().paragraphs() {
            assert!(origin[0] >= x - 0.01);
            x = origin[0] + p.width();
            count += 1;
        }
        assert!(count > 3);
        v.prepare_frame(bounds(), &mut cache);
        v.set_scroll(f64::MAX, 0.);
        let tail = v.prepare_frame(bounds(), &mut cache);
        assert!(
            (tail.scroll_offset().0 as f32 + bounds().width - x - v.config().code_padding_right)
                .abs()
                < 0.1
        );
        let (_, map, _, origin) = v.snapshot().display_map().paragraphs().last().unwrap();
        assert_eq!(map.runs().last().unwrap().document().end, text.len());
        assert!(
            matches!(v.snapshot().hit_test([bounds().width-20.,origin[1]+6.]),EditorViewHit::Text{byte,..} if byte>=text.len()-512)
        );
    }
}

#[test]
fn distant_spacer_moves_once_through_edits_folds_and_history() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"row\n".repeat(200));
    assert!(v.set_block_spacers(vec![BlockSpacer::new(100, 45.).unwrap()]));
    let mut check = |v: &mut EditorView, anchor: usize, hidden: bool| {
        v.prepare_frame(bounds(), &mut cache);
        let index = v.viewport().extents();
        let h = f64::from(index.default_line_height());
        let n = v
            .viewport()
            .folds()
            .visible_line_count(v.rope().line_count());
        let gap = if hidden { 0. } else { 45. };
        assert_eq!(index.total_height(n), h * n as f64 + gap);
        assert_eq!(index.line_offset(anchor), h * anchor as f64);
        assert_eq!(index.line_offset(anchor + 1), h * (anchor + 1) as f64 + gap);
        if !hidden {
            v.set_scroll(0., h * anchor as f64);
            let frame = v.prepare_frame(bounds(), &mut cache);
            assert_eq!(frame.display_map().spacers()[0].0.line(), anchor);
            assert_eq!(
                frame
                    .display_map()
                    .paragraphs()
                    .find(|p| p.0 == anchor)
                    .unwrap()
                    .3[1],
                45.
            );
            v.set_scroll(0., 0.);
            v.prepare_frame(bounds(), &mut cache);
        }
    };
    check(&mut v, 100, false);
    v.insert_text("\n", BeforeInputKind::InsertText, 1).unwrap();
    check(&mut v, 101, false);
    let fold = FoldRange::new(90, 110);
    v.toggle_fold_range(fold);
    check(&mut v, 101, true);
    v.toggle_fold_range(fold);
    check(&mut v, 101, false);
    v.backspace(2).unwrap();
    check(&mut v, 100, false);
    assert!(v.undo().unwrap());
    check(&mut v, 101, false);
}

#[test]
fn indexed_inlay_styles_and_width_reservations_are_independent() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text("ab");
    let colors = [
        Color::from_srgb8(255, 0, 0, 255),
        Color::from_srgb8(0, 255, 0, 255),
    ];
    let mut measure = |width| {
        let mut marks = RangeSetBuilder::new();
        for (i, label) in ["one", "two"].into_iter().enumerate() {
            let mut d = Decoration::inlay(label, palette_color(colors[i]), Default::default());
            let mut metric = MetricStyle::default();
            metric.inline_width = (i == 0).then_some(width);
            metric.size = Some(if i == 0 { 12. } else { 22. });
            d.metrics = Some(metric);
            marks.add_point(1, d);
        }
        v.set_diagnostics(marks.build(), vec![]);
        let mut list = DrawList::new();
        v.paint(bounds(), 1., &mut cache, &mut list);
        let (_, map, p, _) = v.snapshot().display_map().paragraphs().next().unwrap();
        let runs: Vec<_> = map
            .runs()
            .iter()
            .filter(|r| r.kind() == TransformKind::Inlay)
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].display().end, runs[1].display().start);
        let mut widths = Vec::new();
        p.inline_boxes(|_, r| widths.push(r.width));
        assert_eq!(widths, [width]);
        for c in colors {
            assert!(
                list.commands()
                    .iter()
                    .any(|cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==c))
            );
        }
        (
            v.snapshot()
                .byte_rect(1, VisualAffinity::Downstream)
                .unwrap()
                .x,
            v.snapshot().stats().misses,
        )
    };
    let (x, misses) = measure(20.);
    let (next, reshaped) = measure(80.);
    assert!((next - x - 60.).abs() < 0.1 && reshaped > misses);
}

#[test]
fn alt_drag_retains_rows_beyond_overscan_and_reverses() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::new(
        &"abcdefghijk\n".repeat(200),
        EditorViewConfig::default().with(|c| c.overscan_lines = 1),
        EditorTheme::dark(),
    );
    let b = Rect::new(0., 0., 540., 105.);
    let x = v.prepare_frame(b, &mut cache).primary_caret().unwrap().x;
    v.pointer_down(
        [x + 9., 6.],
        1,
        EditorModifiers::new(false, false, true),
        0,
        &mut cache,
    );
    v.pointer_move([x + 32., 220.], &mut cache);
    for _ in 0..10 {
        v.tick_drag_edge_scroll(32., &mut cache);
    }
    assert!(v.viewport().window_lines().start > 20);
    let last = v.rope().byte_to_line(v.selection().primary().head);
    assert_eq!(v.selection().len(), last + 1);
    for (line, r) in v.selection().iter().enumerate() {
        assert_eq!(v.rope().byte_to_line(r.anchor), line);
        assert!(!r.is_collapsed());
    }
    v.pointer_move([x + 44., -120.], &mut cache);
    for _ in 0..5 {
        v.tick_drag_edge_scroll(32., &mut cache);
    }
    assert!(v.selection().len() < last);
    assert_eq!(v.rope().byte_to_line(v.selection().ranges()[0].anchor), 0);
    v.pointer_up();
}

#[test]
fn alt_drag_crosses_wrapped_chunk_with_continuous_visual_rows() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"x".repeat(36000), true);
    let b = Rect::new(0., 0., 760., 240.);
    let (_, _, p, _) = v
        .prepare_frame(b, &mut cache)
        .display_map()
        .paragraphs()
        .next()
        .unwrap();
    let rows = p.visual_lines().len();
    let scroll = f64::from(p.height() - 90.);
    v.set_scroll(0., scroll);
    let frame = v.prepare_frame(b, &mut cache);
    let (_, _, p, origin) = frame.display_map().paragraphs().nth(1).unwrap();
    let h = p.visual_lines()[0].y_range.end;
    let start = [origin[0] + 8., origin[1] - 1.5 * h];
    let end = [origin[0] + 30., origin[1] + 1.5 * h];
    for (at, expected) in [(start, rows - 2), (end, rows + 1)] {
        assert!(
            matches!(frame.hit_test(at), EditorViewHit::Text { visual_line, .. } if visual_line == expected)
        );
    }
    v.pointer_down(
        start,
        1,
        EditorModifiers::new(false, false, true),
        0,
        &mut cache,
    );
    v.pointer_move(end, &mut cache);
    assert_eq!(v.selection().len(), 4);
    for (i, r) in v.selection().iter().enumerate() {
        assert_eq!(r.anchor < 4096, i < 2);
    }
}

#[test]
fn hidden_heads_step_from_fold_headers_across_gaps() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"abcdefgh\n".repeat(30));
    v.toggle_fold_range(FoldRange::new(2, 5));
    v.toggle_fold_range(FoldRange::new(8, 11));
    assert!(v.set_block_spacers(vec![BlockSpacer::new(6, 96.).unwrap()]));
    let mut marks = RangeSetBuilder::new();
    let mut mark = Decoration::default();
    let mut style = MetricStyle::default();
    style.size = Some(36.);
    mark.metrics = Some(style);
    marks.add(54, 62, mark);
    v.set_diagnostics(marks.build(), vec![]);
    for (lines, want) in [([4, 7], [6, 8]), ([3, 10], [6, 12]), ([6, 12], [7, 13])] {
        v.set_selection(SelectionSet::from_ranges(
            lines.map(|line| SelectionRange::caret(9 * line + 1)),
            1,
            v.rope(),
        ));
        v.move_vertical(1, false, &mut cache);
        assert_eq!(v.selection().primary_index(), 1);
        assert_eq!(
            v.selection()
                .iter()
                .map(|r| v.rope().byte_to_line(r.head))
                .collect::<Vec<_>>(),
            want
        );
    }
}

#[test]
fn cooperative_grammar_resumes_at_changed_state_and_preserves_folds() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = format!("/*\n{}*/\nfn end() {{\n}}\n", "inside\n".repeat(5000));
    let mut v = EditorView::with_grammar(
        &text,
        Box::new(RustGrammar),
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    let budget = StepBudget::new(31, 4096, 4096);
    assert!(v.background_pending());
    assert!(v.advance_background_work(budget));
    assert!(v.syntax_lines_scanned() <= 31);
    while v.advance_background_work(budget) {}
    let folds = v.structural_folds().to_vec();
    assert!(folds.len() >= 2);
    let pos = v.rope().line_start_byte(4500).unwrap();
    v.set_selection(SelectionSet::caret(pos));
    v.insert_text("x", BeforeInputKind::InsertText, 1).unwrap();
    assert!(v.background_pending());
    assert_eq!(v.structural_folds(), folds);
    let mut list = DrawList::new();
    for pending in [true, false] {
        if !pending {
            while v.advance_background_work(budget) {}
        }
        list.clear();
        v.paint(bounds(), 1., &mut cache, &mut list);
        assert!(list.commands().iter().any(
            |cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==v.theme().syntax_comment)
        ));
    }
    assert_eq!(v.syntax_lines_scanned(), 1);
    assert_eq!(v.structural_folds(), folds);
    v.insert_text("*/", BeforeInputKind::InsertText, 2).unwrap();
    while v.advance_background_work(budget) {}
    assert!(v.syntax_lines_scanned() > 1 && v.syntax_lines_scanned() < 510);
    assert_eq!(
        v.structural_folds(),
        RustGrammar.extract_structural_folds_with_state(v.rope(), 0..v.rope().line_count(), 0)
    );
}

#[test]
fn custom_grammar_receives_continuous_fragment_context() {
    #[derive(Debug)]
    struct Fragments;
    impl SyntaxProvider for Fragments {
        fn id(&self) -> &'static str {
            "fragments"
        }
        fn name(&self) -> &'static str {
            "Fragments"
        }
        fn tokenize_line(&self, _: &str, _: u64, _: &mut dyn FnMut(HighlightSpan)) -> u64 {
            panic!("expected bounded fragments")
        }
        fn tokenize_fragment(
            &self,
            text: &str,
            offset: usize,
            last: bool,
            state: u64,
            _: &mut dyn FnMut(HighlightSpan),
        ) -> u64 {
            assert_eq!(state as usize, offset);
            assert_eq!(last, offset + text.len() == 130);
            if last {
                0
            } else {
                (offset + text.len()) as u64
            }
        }
    }
    let mut v = EditorView::with_grammar(
        &vec!["a".repeat(130); 4100].join("\n"),
        Box::new(Fragments),
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.background_pending());
    while v.advance_background_work(StepBudget::new(32, 4096, 4096)) {}
    assert_eq!(v.syntax_lines_scanned(), 4100);
}

#[test]
fn real_font_shared_five_cursor_motion_scroll_and_blink_reuse_storage() {
    let mut store = EditorStore::new();
    let doc = store.open_document(&"(value)\n".repeat(100), SettlementMode::Standalone);
    let key = store.open_view(doc).unwrap();
    let shared = Rc::new(RefCell::new(store));
    let mut v = EditorView::from_store(shared.clone(), key).unwrap();
    v.set_config(
        v.config()
            .clone()
            .with(|c| c.font_family = "JetBrains Mono, monospace".into()),
    );
    v.set_selection(SelectionSet::from_ranges(
        (2..7).map(|i| SelectionRange::caret(i * 8)),
        2,
        v.rope(),
    ));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    v.set_focused(true, 0);
    let mut step = |i: u64| {
        v.set_scroll(0., (i % 2) as f64 * 21.);
        for mode in 0..3 {
            match mode {
                0 => assert!(v.tick_blink(i * 530_000_000)),
                1 => v.move_horizontal(i % 2 == 1, false),
                _ => v.move_vertical(if i % 2 == 1 { 1 } else { -1 }, false, &mut cache),
            }
            list.clear();
            v.paint(bounds(), 1., &mut cache, &mut list);
            assert_eq!(
                v.selection(),
                shared.borrow().view(key).unwrap().selection()
            );
            assert_eq!(v.selection().len(), 5);
        }
    };
    for i in 1..=6 {
        step(i);
    }
    let info = allocation_counter::measure(|| {
        for i in 7..=18 {
            step(i);
        }
    });
    eprintln!("real-font/bracket/5-cursor={} B", info.bytes_total);
    assert_eq!(info.bytes_total, 0);
}

#[test]
fn shrinks_unpinned_slots_after_capacity_and_viewport_drop() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"let text\n".repeat(200));
    v.set_config(v.config().clone().with(|c| {
        c.max_cached_lines = 64;
        c.overscan_lines = 0;
    }));
    assert!(
        v.prepare_frame(Rect::new(0., 0., 640., 1600.), &mut cache)
            .stats()
            .cached_lines
            > 64
    );
    v.set_config(v.config().clone().with(|c| c.max_cached_lines = 2));
    let f = v.prepare_frame(Rect::new(0., 0., 640., 18.), &mut cache);
    assert_eq!(f.stats().cached_lines, 2);
    assert!(f.primary_caret().is_some());
    assert_eq!(
        f.display_map().paragraphs().next().unwrap().1.text(),
        Some("let text")
    );
}

#[test]
fn minimap_uses_frozen_fold_rows_and_hover_before_press() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"text\n".repeat(200));
    v.toggle_fold_range(FoldRange::new(1, 50));
    let f = v.prepare_frame(bounds(), &mut cache);
    let m = f.minimap();
    let pos = [m.code_rect.x + 4., m.code_top_y + 2.5 * m.slot_pitch];
    assert!(matches!(
        f.hit_test(pos),
        EditorViewHit::Minimap { doc_line: 51, .. }
    ));
    assert!(v.pointer_move(pos, &mut cache).needs_repaint);
    let mut list = DrawList::new();
    v.paint(bounds(), 1., &mut cache, &mut list);
    assert!(list.commands().iter().any(
        |c| matches!(c,DrawCmd::SdfQuad{fill,..} if *fill==v.theme().minimap.slider_hover_fill)
    ));
    assert!(v.pointer_move([0., 0.], &mut cache).needs_repaint);
}
