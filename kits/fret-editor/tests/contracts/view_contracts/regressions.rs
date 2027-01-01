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
                selected = Some(r.run().bounds().y)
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
            assert_eq!(
                frame.bands()[0].band().placement(),
                BlockPlacement::BeforeLine(anchor)
            );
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

#[test]
fn held_pointer_tracks_the_new_projection_before_caret_publication() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = "alpha beta gamma\n".repeat(100);
    let bounds = Rect::new(0., 0., 540., 270.);
    for (clicks, column) in [(1, false), (2, false), (3, false), (1, true)] {
        for via_point in [false, true] {
            let mut v = long_line(&text, false);
            let f = v.prepare_frame(bounds, &mut cache);
            let x = f.primary_caret().unwrap().x;
            let h = f.display_map().paragraphs().next().unwrap().2.height();
            v.set_scroll(0., f64::from(12. * h));
            v.pointer_down(
                [x + 8., 1.5 * h],
                clicks,
                EditorModifiers::new(false, false, column),
                0,
                &mut cache,
            );
            let held = [x + 60., 8.5 * h];
            v.pointer_move(held, &mut cache);
            let before = v.selection().primary();
            let line = |n| v.rope().line_start_byte(n).unwrap();
            let expected = if clicks == 3 {
                line(32)
            } else {
                before.head + line(31) - line(20)
            };
            assert_eq!(
                v.rope().byte_to_line(before.head),
                if clicks == 3 { 21 } else { 20 }
            );
            if via_point {
                assert_eq!(v.scroll_at(held, [0., 11. * h]), [0., 0.]);
            } else {
                v.scroll_by(0., f64::from(11. * h));
            }
            let f = v.prepare_frame(bounds, &mut cache);
            assert_eq!(f.active_line(), if clicks == 3 { 32 } else { 31 });
            let caret = f.primary_caret().unwrap();
            assert!((caret.y - if clicks == 3 { 9. * h } else { 8. * h }).abs() < 1.);
            assert_eq!(v.selection().primary().head, expected);
            if column {
                assert_eq!(v.selection().len(), 19);
                assert_eq!(v.rope().byte_to_line(v.selection().ranges()[0].anchor), 13);
            } else {
                assert_eq!(v.selection().primary().anchor, before.anchor);
                assert_eq!(v.rope().byte_to_line(before.anchor), 13);
            }
            assert!(!v.sync_drag_selection(&mut cache));
        }
    }
}

#[test]
fn release_between_frames_keeps_the_last_wheel_and_idle_scroll_allocates_nothing() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"alpha beta\n".repeat(100), false);
    let x = v
        .prepare_frame(bounds(), &mut cache)
        .primary_caret()
        .unwrap()
        .x;
    v.pointer_down([x, 6.], 1, EditorModifiers::default(), 0, &mut cache);
    v.pointer_move([x + 30., 48.], &mut cache);
    let before = v.selection().primary();
    v.scroll_by(0., 90.);
    assert!(v.sync_drag_selection(&mut cache));
    v.pointer_up();
    let end = v.selection().primary();
    assert!(end.head > before.head);
    let mut scroll = || {
        for delta in [-90., 90.] {
            v.scroll_by(0., delta);
            v.prepare_frame(bounds(), &mut cache);
            assert_eq!(v.selection().primary(), end);
        }
    };
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
}

fn begin_drag(v: &mut EditorView, cache: &mut TextLayoutCache) -> [f32; 2] {
    v.set_scroll(0., 0.);
    let code = v.prepare_frame(bounds(), cache).regions().code_rect;
    let pos = [code.x + 12., code.y + 7.];
    assert!(
        v.pointer_down(pos, 1, EditorModifiers::default(), 0, cache)
            .handled
    );
    pos
}

#[test]
fn commands_edits_and_programmatic_reveal_cannot_rehit_a_stale_pointer() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = "first line\n".repeat(100);
    let mut v = long_line(&text, false);
    begin_drag(&mut v, &mut cache);
    v.scroll_line_to_viewport_y(40, 0.);
    let original = v.selection().clone();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.selection(), &original);
    v.scroll_by(0., 80.);
    v.scroll_line_to_viewport_y(20, 0.);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.selection(), &original);
    v.scroll_by(0., 80.);
    v.ensure_primary_caret_visible(&mut cache);
    assert_eq!(v.selection(), &original);
    v.scroll_by(0., 60.);
    v.execute_command(CommandId::SelectAll, 1).unwrap();
    v.ensure_primary_caret_visible(&mut cache);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.selection().primary().range(), 0..text.len());
    let held = begin_drag(&mut v, &mut cache);
    let start = v.selection().primary().head;
    let paste = "pasted\n".repeat(80);
    assert!(v.paste(&paste, 2).unwrap());
    v.ensure_primary_caret_visible(&mut cache);
    assert!(v.scroll_offset().1 > 0.);
    v.scroll_by(0., -60.);
    v.prepare_frame(bounds(), &mut cache);
    v.pointer_move(held, &mut cache);
    assert_eq!(v.selection().primary().head, start + paste.len());
    assert!(matches!(
        v.last_commit_result(),
        Some(Ok(TransactionOutcome::Committed(_)))
    ));
    begin_drag(&mut v, &mut cache);
    v.scroll_by(0., 90.);
    assert!(v.undo().unwrap());
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.rope().to_string(), text);
    assert_eq!(v.selection().primary().head, start);
    assert!(v.last_commit_result().is_some());
    begin_drag(&mut v, &mut cache);
    v.move_vertical(1, false, &mut cache);
    v.scroll_by(0., 70.);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.snapshot().active_line(), 1);
}

fn shared_drag_view() -> (SharedEditorStore, EditorView) {
    let store = SharedEditorStore::default();
    let doc = store
        .borrow_mut()
        .open_document(&"alpha beta\n".repeat(120), SettlementMode::Standalone);
    let key = store.borrow_mut().open_view(doc).unwrap();
    let view = EditorView::from_store(store.clone(), key).unwrap();
    (store, view)
}

#[test]
fn shared_selection_revision_and_imported_composition_retire_held_drag() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let (store, mut v) = shared_drag_view();
    let key = v.view_key();
    begin_drag(&mut v, &mut cache);
    v.scroll_by(0., 80.);
    store
        .borrow_mut()
        .set_selection(key, SelectionSet::caret(23))
        .unwrap();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.selection().primary().head, 23);
    begin_drag(&mut v, &mut cache);
    v.scroll_by(0., 80.);
    let other = store.borrow_mut().open_view(v.document_key()).unwrap();
    let mut other = EditorView::from_store(store.clone(), other).unwrap();
    other.set_selection(SelectionSet::caret(other.rope().len_bytes()));
    let expected = v.selection().clone();
    other.paste("more", 1).unwrap();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.revision(), other.revision());
    assert_eq!(v.selection(), &expected);
    let held = begin_drag(&mut v, &mut cache);
    v.prepare_frame(bounds(), &mut cache);
    other.paste("again", 2).unwrap();
    assert!(!v.pointer_move([held[0], held[1] + 60.], &mut cache).handled);
    assert_eq!(v.revision(), other.revision());
    assert_eq!(v.selection(), &expected);
    begin_drag(&mut v, &mut cache);
    v.scroll_by(0., 80.);
    store
        .borrow_mut()
        .start_composition(key, None, vec![])
        .unwrap();
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.active_preedit().is_some());
    assert!(store.borrow().view(key).unwrap().composition().is_some());
}

#[test]
fn drag_rehit_defers_store_write_until_read_borrow_ends() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for via_sync in [false, true] {
        let (store, mut v) = shared_drag_view();
        let pos = begin_drag(&mut v, &mut cache);
        let read = store.borrow();
        let stored = read.view(v.view_key()).unwrap().selection();
        v.pointer_move([pos[0] + 24., 46.], &mut cache);
        let before = v.selection().primary().head;
        v.scroll_by(0., 110.);
        if via_sync {
            assert!(v.sync_drag_selection(&mut cache));
        } else {
            v.prepare_frame(bounds(), &mut cache);
        }
        let expected = v.selection().clone();
        assert!(expected.primary().head > before);
        assert_ne!(stored, &expected);
        drop(read);
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(
            store.borrow().view(v.view_key()).unwrap().selection(),
            &expected
        );
    }
}

#[test]
fn new_store_revision_or_composition_supersedes_deferred_drag() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for composing in [false, true] {
        let (store, mut v) = shared_drag_view();
        begin_drag(&mut v, &mut cache);
        let read = store.borrow();
        v.scroll_by(0., 110.);
        assert!(v.sync_drag_selection(&mut cache));
        drop(read);
        if composing {
            store
                .borrow_mut()
                .start_composition(v.view_key(), None, vec![])
                .unwrap();
        } else {
            let peer = store.borrow_mut().open_view(v.document_key()).unwrap();
            EditorView::from_store(store.clone(), peer)
                .unwrap()
                .paste("changed", 2)
                .unwrap();
        }
        let expected = store
            .borrow()
            .view(v.view_key())
            .unwrap()
            .selection()
            .clone();
        assert_ne!(v.selection(), &expected);
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(v.selection(), &expected);
        assert_eq!(v.active_preedit().is_some(), composing);
        let read = store.borrow();
        let stored = read.view(v.view_key()).unwrap();
        assert_eq!(stored.selection(), &expected);
        assert_eq!(stored.composition().is_some(), composing);
    }
}

#[test]
fn scrolling_during_a_drag_started_composition_keeps_the_mark_and_commit() {
    let mut v = long_line(&"abcd\n".repeat(100), false);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    begin_drag(&mut v, &mut cache);
    let start = v.selection().primary().head;
    v.scroll_by(0., 30.);
    v.ime_begin_or_update(ActivePreedit::new(start, "", 0..0))
        .unwrap();
    let g = v
        .ime_begin_or_update(ActivePreedit::new(start, "ni", 2..2))
        .unwrap();
    v.scroll_by(0., 24.);
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.active_preedit().unwrap().text, "ni");
    assert!(public(&v).text().contains("ni"));
    assert!(v.ime_commit_for_generation(g, "你", 2).unwrap());
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.active_preedit().is_none());
    assert_eq!(&v.rope().to_string()[start..start + 3], "你");
    assert_eq!(public(&v).text(), v.rope().to_string());
    assert_eq!(v.snapshot().active_line(), 0);
}

#[test]
fn stationary_drag_hits_the_final_layer_band_geometry() {
    struct GrowingBand(f32, bool);
    impl EditorLayer for GrowingBand {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare(&mut self, ctx: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            if ctx.snapshot().scroll_offset().1 > 0.
                && (!self.1 || ctx.snapshot().active_line() == 10)
            {
                ctx.resize(
                    BlockBand::new(
                        BlockId::new(1),
                        BlockOwnerId::new(1),
                        BlockPlacement::BeforeLine(4),
                        self.0,
                    )
                    .unwrap(),
                );
            }
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for depends_on_selection in [false, true] {
        let mut v = long_line(&"alpha beta\n".repeat(100), false);
        let [x, _] = begin_drag(&mut v, &mut cache);
        let h = v.snapshot().primary_caret().unwrap().height;
        let held = [x + 10., 8.5 * h];
        v.pointer_move(held, &mut cache);
        v.add_layer(GrowingBand(4. * h, depends_on_selection));
        v.scroll_by(0., f64::from(2. * h));
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.bands().len(), 1);
        let EditorViewHit::Text { byte, doc_line, .. } = f.hit_test(held) else {
            panic!("expected text")
        };
        assert_eq!(doc_line, 6);
        assert_eq!(f.active_line(), doc_line);
        assert_eq!(v.selection().primary().head, byte);
    }
}

#[test]
fn line_drag_selects_fold_units_and_projects_hidden_eof_to_the_header() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for eof in [false, true] {
        let text = if eof {
            "before\nheader\ninside\ntail"
        } else {
            "before\nheader\ninside\ntail\nafter"
        };
        let mut v = long_line(text, false);
        v.set_focused(true, 0);
        v.toggle_fold_range(FoldRange::new(2, 3));
        v.toggle_fold_range(FoldRange::new(1, 3));
        let f = v.prepare_frame(bounds(), &mut cache);
        let point = |line| [12., f.line_screen_y_range(line).unwrap().start + 5.];
        let (above, header) = (point(0), point(1));
        let end = text.find("after").unwrap_or(text.len());
        v.pointer_down(above, 3, EditorModifiers::default(), 0, &mut cache);
        v.pointer_move(header, &mut cache);
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(v.selection().primary().range(), 0..end);
        let line = if eof { 1 } else { 4 };
        assert_eq!(v.snapshot().active_line(), line);
        let caret = v.snapshot().primary_caret().unwrap();
        assert!(
            v.snapshot()
                .line_screen_y_range(line)
                .unwrap()
                .contains(&caret.y)
        );
        let p = fret_a11y::TextA11yAdapter::default().publish(&v).unwrap();
        let focus = p.nodes()[0].1.text_selection().unwrap().focus;
        let node = p.nodes().iter().find(|n| n.0 == focus.node).unwrap();
        assert_eq!(node.1.value(), Some(if eof { "header" } else { "after" }));
        assert_eq!(focus.character_index, if eof { 6 } else { 0 });
        let window = v.project_windowed_a11y(&mut cache);
        assert_eq!(
            window.runs()[window.focus_run_index().unwrap()].doc_line,
            line
        );
        assert_eq!(public(&v).selection_utf16(), [0, end]);
        assert_eq!(
            v.bounds_for_range(Utf16Range::new(end, end))
                .unwrap()
                .rect(),
            caret
        );
        v.pointer_up();
        v.pointer_down(header, 3, EditorModifiers::default(), 0, &mut cache);
        assert_eq!(v.selection().primary().range(), 7..end);
        v.pointer_move(above, &mut cache);
        assert_eq!(v.selection().primary(), SelectionRange::new(end, 0));
        v.prepare_frame(bounds(), &mut cache);
        assert!(v.a11y_selection().is_some());
        if !eof {
            v.pointer_up();
            let after = [12., v.snapshot().line_screen_y_range(4).unwrap().start + 5.];
            v.pointer_down(after, 3, EditorModifiers::default(), 0, &mut cache);
            v.pointer_move(header, &mut cache);
            assert_eq!(v.selection().primary(), SelectionRange::new(text.len(), 7));
        }
    }
}

#[test]
fn drag_reprojects_wrapped_ghost_on_both_selection_transitions() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"line\n".repeat(80), true);
    let rect = Rect::new(0., 0., 165., 220.);
    let x = v.prepare_frame(rect, &mut cache).primary_caret().unwrap().x;
    v.pointer_down([x, 5.], 1, EditorModifiers::default(), 0, &mut cache);
    v.set_ghost_text("sample ".repeat(5));
    let inspect = |f: &PreparedViewportSnapshot, expected| {
        let (_, map, para, _) = f.display_map().paragraphs().next().unwrap();
        assert_eq!(
            map.runs().iter().any(|r| r.kind() == TransformKind::Ghost),
            expected
        );
        assert_eq!(
            para.height(),
            f.line_screen_y_range(0).unwrap().end - f.line_screen_y_range(0).unwrap().start
        );
        para.height()
    };
    let tall = inspect(v.prepare_frame(rect, &mut cache), true);
    v.scroll_by(0., f64::from(tall));
    let short = inspect(v.prepare_frame(rect, &mut cache), false);
    assert!(short < tall);
    assert!(!v.selection().primary().is_collapsed());
    v.set_scroll(0., 0.);
    let f = v.prepare_frame(rect, &mut cache);
    assert_eq!(inspect(f, true), tall);
    assert!(matches!(
        f.hit_test([x, short + 2.]),
        EditorViewHit::Text { doc_line: 0, .. }
    ));
    assert!(v.selection().primary().is_collapsed());
}

#[test]
fn warmed_column_scroll_reuses_ranges_across_the_inline_threshold() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"alpha beta\n".repeat(120), false);
    let x = v
        .prepare_frame(bounds(), &mut cache)
        .primary_caret()
        .unwrap()
        .x;
    v.pointer_down(
        [x, 4.],
        1,
        EditorModifiers::new(false, false, true),
        0,
        &mut cache,
    );
    v.pointer_move([x + 30., 45.], &mut cache);
    let h = f64::from(v.snapshot().primary_caret().unwrap().height);
    let mut scroll = || {
        for dy in [3. * h, -3. * h, 160., -160.] {
            v.scroll_by(0., dy);
            v.prepare_frame(bounds(), &mut cache);
            assert_eq!(v.selection().len() > 4, dy > 0.);
            assert!(v.selection().len() > 1);
            if dy == 3. * h {
                assert_eq!(v.selection().len(), 6);
            }
        }
    };
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
}

fn deferred_drag(cache: &mut TextLayoutCache) -> (SharedEditorStore, EditorView) {
    let (store, mut v) = shared_drag_view();
    begin_drag(&mut v, cache);
    let read = store.borrow();
    for _ in 0..2 {
        v.scroll_by(0., 110.);
        assert!(v.sync_drag_selection(cache));
    }
    assert_ne!(read.view(v.view_key()).unwrap().selection(), v.selection());
    drop(read);
    (store, v)
}

#[test]
fn deferred_drag_fences_same_revision_selection_writes_including_aba() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for aba in [false, true] {
        for via_flush in [false, true] {
            let (store, mut v) = deferred_drag(&mut cache);
            let k = v.view_key();
            let original = store.borrow().view(k).unwrap().selection().clone();
            let expected = if aba {
                original
            } else {
                SelectionSet::caret(23)
            };
            store
                .borrow_mut()
                .set_selection(k, SelectionSet::caret(7))
                .unwrap();
            store
                .borrow_mut()
                .set_selection(k, expected.clone())
                .unwrap();
            let gen_before = store.borrow().view(k).unwrap().selection_generation();
            if via_flush {
                v.sync_drag_selection(&mut cache);
            }
            v.prepare_frame(bounds(), &mut cache);
            assert!(!v.pointer_move([120., 70.], &mut cache).handled);
            assert_eq!(v.selection(), &expected);
            let read = store.borrow();
            assert_eq!(read.view(k).unwrap().selection(), &expected);
            assert_eq!(read.view(k).unwrap().selection_generation(), gen_before);
        }
    }
}

#[test]
fn release_and_explicit_sync_publish_deferred_selection_without_preparing() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for sync in [false, true] {
        let (store, mut v) = deferred_drag(&mut cache);
        if sync {
            v.sync_drag_selection(&mut cache);
        } else {
            v.pointer_up();
        }
        let mounted = EditorView::from_store(store, v.view_key()).unwrap();
        assert_eq!(mounted.selection(), v.selection());
        v.pointer_up();
    }
}

#[test]
fn direct_edits_import_store_state_before_planning() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for op in 0..4 {
        let (store, mut v) = deferred_drag(&mut cache);
        let k = v.view_key();
        store
            .borrow_mut()
            .set_selection(k, SelectionSet::caret(7))
            .unwrap();
        let g = store
            .borrow_mut()
            .start_composition(k, None, vec![])
            .unwrap();
        store
            .borrow_mut()
            .update_composition(k, g, "ni", None)
            .unwrap();
        let changes =
            ChangeSet::from_edits(v.rope().len_bytes(), [TextEdit::insert(1, "!")]).unwrap();
        match op {
            0 => assert!(!v.paste("!", 1).unwrap()),
            1 => assert!(!v.insert_text("!", BeforeInputKind::InsertText, 1).unwrap()),
            2 => assert!(
                !v.apply_change_set(&changes, SelectionSet::caret(2), 1, Default::default())
                    .unwrap()
            ),
            _ => assert!(matches!(
                v.apply_change_set_with_outcome(
                    &changes,
                    SelectionSet::caret(2),
                    1,
                    EditOrigin::UserInput,
                    HistoryPolicy::RecordSeparate
                ),
                Ok(TransactionOutcome::Rejected)
            )),
        }
        assert_eq!(v.active_preedit().unwrap().text, "ni");
        let read = store.borrow();
        let view = read.view(k).unwrap();
        assert_eq!(view.composition().unwrap().generation(), g);
        assert_eq!(view.selection(), &SelectionSet::caret(7));
        assert_eq!(v.rope().to_string(), "alpha beta\n".repeat(120));
    }
    let (store, mut v) = deferred_drag(&mut cache);
    let changes = ChangeSet::from_edits(v.rope().len_bytes(), [TextEdit::insert(1, "!")]).unwrap();
    store
        .borrow_mut()
        .set_selection(v.view_key(), SelectionSet::caret(7))
        .unwrap();
    assert!(
        !v.apply_change_set(&changes, SelectionSet::caret(2), 1, Default::default())
            .unwrap()
    );
    assert_eq!(v.selection(), &SelectionSet::caret(7));
    assert_eq!(v.rope().to_string(), "alpha beta\n".repeat(120));
    for paste in [false, true] {
        let (store, mut v) = deferred_drag(&mut cache);
        store
            .borrow_mut()
            .set_selection(v.view_key(), SelectionSet::caret(7))
            .unwrap();
        if paste {
            assert!(v.paste("!", 1).unwrap());
        } else {
            assert!(v.insert_text("!", BeforeInputKind::InsertText, 1).unwrap());
        }
        assert!(v.rope().to_string().starts_with("alpha b!eta"));
    }
}

#[test]
fn accessible_drag_pins_both_ends_outside_overscan_and_keeps_focus_when_clipped() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (from, to) in [(0., 1200.), (1200., 0.), (1800., 600.), (0., 50000.)] {
        let mut v = long_line(&"alpha beta\n".repeat(4000), false);
        v.set_config(v.config().clone().with(|c| c.projection.max_runs = 2));
        v.set_focused(true, 0);
        v.set_scroll(0., from);
        let code = v.prepare_frame(bounds(), &mut cache).regions().code_rect;
        let pos = [code.x + 16., code.y + 7.];
        assert!(
            v.pointer_down(pos, 1, EditorModifiers::default(), 0, &mut cache)
                .handled
        );
        v.set_scroll(0., to);
        v.prepare_frame(bounds(), &mut cache);
        let r = v.selection().primary();
        assert_eq!(r.is_reversed(), from > to);
        let published = fret_a11y::TextA11yAdapter::default().publish(&v).unwrap();
        let sel = published.nodes()[0].1.text_selection().unwrap();
        let window = v.project_windowed_a11y(&mut cache);
        assert_eq!(
            window.runs()[window.focus_run_index().unwrap()].doc_line,
            v.rope().byte_to_line(r.head)
        );
        if to <= 1200. {
            assert_ne!(sel.anchor.node, sel.focus.node);
            assert_eq!(
                window.runs()[window.anchor_run_index().unwrap()].doc_line,
                v.rope().byte_to_line(r.anchor)
            );
        } else {
            assert_eq!(sel.anchor.node, sel.focus.node);
        }
    }
}

#[test]
fn empty_fold_headers_have_a_window_text_stop_in_both_directions() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (text, line) in [("\nbody", 0), ("before\n\nbody", 1), ("\nbody\nafter", 0)] {
        let mut v = long_line(text, false);
        v.toggle_fold_range(FoldRange::new(line, line + 1));
        let at = v.rope().line_start_byte(line).unwrap();
        for (a, b) in [(0, text.len()), (text.len(), 0)] {
            v.set_selection(SelectionSet::single(SelectionRange::new(a, b)));
            v.prepare_frame(bounds(), &mut cache);
            assert!(v.a11y_selection().is_some());
            let window = v.project_windowed_a11y(&mut cache);
            for (byte, i) in [
                (a, window.anchor_run_index()),
                (b, window.focus_run_index()),
            ] {
                let run = &window.runs()[i.unwrap()];
                if (line..=line + 1).contains(&v.rope().byte_to_line(byte)) {
                    assert_eq!(run.doc_line, line);
                    assert_eq!(run.rope_bytes, at..at);
                    assert_eq!(run.window_bytes, at..at);
                    assert!(run.bounds.height > 0.);
                }
            }
        }
    }
}

#[test]
fn warmed_word_drag_across_rope_leaves_preserves_unicode_without_allocating() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let line = format!("cafe\u{301} {}\n", "word ".repeat(900));
    let mut v = long_line(&line.repeat(32), false);
    let x = v
        .prepare_frame(bounds(), &mut cache)
        .primary_caret()
        .unwrap()
        .x;
    assert!(
        v.pointer_down([x + 8., 5.], 2, Default::default(), 0, &mut cache)
            .handled
    );
    let word = "cafe\u{301}".len();
    assert_eq!(v.selection().primary().range(), 0..word);
    let mut scroll = || {
        for y in [110., 0.] {
            v.set_scroll(0., y);
            v.prepare_frame(bounds(), &mut cache);
            let head = v.selection().primary().head;
            assert_eq!(head % line.len(), word);
            assert_eq!(head > word, y > 0.);
        }
    };
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
}

#[test]
fn external_same_value_and_aba_writes_retire_published_drag_before_rehit() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for aba in [false, true] {
        let (store, mut v) = shared_drag_view();
        let key = v.view_key();
        let held = begin_drag(&mut v, &mut cache);
        v.prepare_frame(bounds(), &mut cache);
        let original = v.selection().clone();
        assert_eq!(store.borrow().view(key).unwrap().selection(), &original);
        v.scroll_by(0., 110.);
        if aba {
            store
                .borrow_mut()
                .set_selection(key, SelectionSet::caret(37))
                .unwrap();
        }
        store
            .borrow_mut()
            .set_selection_ref(key, &original)
            .unwrap();
        let generation = store.borrow().view(key).unwrap().selection_generation();
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(v.selection(), &original);
        assert!(!v.pointer_move([held[0], held[1] + 30.], &mut cache).handled);
        let read = store.borrow();
        let view = read.view(key).unwrap();
        assert_eq!(view.selection(), &original);
        assert_eq!(view.selection_generation(), generation);
    }
}

#[test]
fn explicit_selection_uses_current_store_generation_and_reports_borrow_conflicts() {
    let request = |v: &EditorView, at| {
        let s = stamp(v);
        TextInputRequest::SetSelection {
            expected_target: s.target,
            expected_content: s.content,
            selection_utf16: [at, at],
        }
    };
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for native in [false, true] {
        let (store, mut v) = shared_drag_view();
        let k = v.view_key();
        v.prepare_frame(bounds(), &mut cache);
        store
            .borrow_mut()
            .set_selection_ref(k, v.selection())
            .unwrap();
        if native {
            assert_eq!(v.apply_input(request(&v, 7)), Ok(TextInputOutcome::Applied));
            assert_eq!(public(&v).selection_utf16(), [7, 7]);
        } else {
            v.set_selection(SelectionSet::caret(7));
        }
        assert_eq!(v.selection(), &SelectionSet::caret(7));
        assert_eq!(store.borrow().view(k).unwrap().selection(), v.selection());
        v.prepare_frame(bounds(), &mut cache);
        let read = store.borrow();
        assert_eq!(
            v.apply_input(request(&v, 9)),
            Err(TextInputError::Unavailable)
        );
        assert_eq!(v.selection(), &SelectionSet::caret(7));
        drop(read);
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(
            store.borrow().view(k).unwrap().selection(),
            &SelectionSet::caret(7)
        );
        assert_eq!(v.apply_input(request(&v, 9)), Ok(TextInputOutcome::Applied));
        assert_eq!(
            store.borrow().view(k).unwrap().selection(),
            &SelectionSet::caret(9)
        );
    }
}

#[test]
fn wrapped_ghost_removal_rehits_the_stationary_pointer_on_shorter_geometry() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"line\n".repeat(80), true);
    let rect = Rect::new(0., 0., 165., 220.);
    let caret = v.prepare_frame(rect, &mut cache).primary_caret().unwrap();
    let held = [caret.x + 16., caret.height * 0.5];
    assert!(
        v.pointer_down(held, 1, Default::default(), 0, &mut cache)
            .handled
    );
    assert!(v.selection().primary().is_collapsed());
    v.set_ghost_text("sample ".repeat(5));
    let line = v
        .prepare_frame(rect, &mut cache)
        .line_screen_y_range(0)
        .unwrap();
    assert_eq!(line.end - line.start, 3. * caret.height);
    v.scroll_by(0., f64::from(2.75 * caret.height));
    let f = v.prepare_frame(rect, &mut cache);
    let EditorViewHit::Text { byte, doc_line, .. } = f.hit_test(held) else {
        panic!("expected text after ghost removal")
    };
    assert!(v.ghost_text().is_none());
    assert_eq!(v.selection().primary().head, byte);
    assert_eq!(v.snapshot().active_line(), doc_line);
}

#[test]
fn deferred_band_rehit_wakes_until_stationary_selection_settles() {
    struct ResizingBand(f32);
    impl EditorLayer for ResizingBand {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare(&mut self, ctx: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            let lines = match ctx.snapshot().active_line() {
                10 => 1.,
                9 => 2.,
                _ => return,
            };
            ctx.resize(
                BlockBand::new(
                    BlockId::new(1),
                    BlockOwnerId::new(1),
                    BlockPlacement::BeforeLine(4),
                    self.0 * lines,
                )
                .unwrap(),
            );
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"alpha beta\n".repeat(100), false);
    v.set_config(v.config().clone().with(|c| c.caret_blink_interval_ms = 0));
    let [x, _] = begin_drag(&mut v, &mut cache);
    let h = v.snapshot().primary_caret().unwrap().height;
    let held = [x + 10., 8.5 * h];
    v.pointer_move(held, &mut cache);
    v.add_layer(ResizingBand(h));
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
    v.scroll_by(0., f64::from(2. * h));
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.snapshot().active_line(), 9);
    assert!(v.needs_layout());
    assert!(!v.background_pending());
    assert_eq!(v.snapshot().pending_measurements(), 0);
    assert_eq!(v.wake_demand(0), WakeDemand::ContinuousFrame);
    let f = v.prepare_frame(bounds(), &mut cache);
    let EditorViewHit::Text { byte, doc_line, .. } = f.hit_test(held) else {
        panic!("expected settled text")
    };
    assert_eq!(doc_line, 8);
    assert_eq!(v.selection().primary().head, byte);
    assert!(!v.needs_layout());
    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
}

#[test]
fn bounded_accessibility_window_keeps_both_directed_endpoints_when_the_span_fits() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = long_line(&"abc\n".repeat(32), false);
    v.set_config(v.config().clone().with(|c| {
        c.projection.max_window_bytes = 16;
        c.projection.max_runs = 2;
    }));
    v.set_focused(true, 0);
    for (a, b) in [
        (1, 13),
        (13, 1),
        (41, 57),
        (57, 41),
        (0, 16),
        (16, 0),
        (3, 19),
        (19, 3),
    ] {
        v.set_selection(SelectionSet::single(SelectionRange::new(a, b)));
        v.prepare_frame(bounds(), &mut cache);
        let published = fret_a11y::TextA11yAdapter::default().publish(&v).unwrap();
        let sel = published.nodes()[0].1.text_selection().unwrap();
        assert_ne!(sel.anchor.node, sel.focus.node);
        let window = v.project_windowed_a11y(&mut cache);
        let range = window.ime().window_rope_bytes();
        assert!(range.len() <= 16 && range.start <= a.min(b) && range.end >= a.max(b));
        assert_eq!(window.runs().len(), 2);
        assert_eq!(
            window.runs()[window.anchor_run_index().unwrap()].doc_line,
            a / 4
        );
        assert_eq!(
            window.runs()[window.focus_run_index().unwrap()].doc_line,
            b / 4
        );
    }
}

#[test]
fn one_line_scroll_back_keeps_recent_gutter_numbers_without_allocating() {
    let mut v = EditorView::from_text(&"row\n".repeat(50));
    v.set_config(v.config().clone().with(|c| {
        c.max_cached_lines = 4;
        c.overscan_lines = 0;
        c.show_minimap = false;
    }));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let small = Rect::new(0., 0., 360., 18.);
    let h = v
        .prepare_frame(small, &mut cache)
        .line_screen_y_range(0)
        .unwrap()
        .end;
    for i in 0..=4 {
        v.set_scroll(0., f64::from(h) * f64::from(i));
        assert_eq!(
            v.prepare_frame(small, &mut cache).first_visible_line(),
            Some(i as usize)
        );
    }
    let before = v.shaped_cache_stats().misses;
    let info = allocation_counter::measure(|| {
        v.set_scroll(0., f64::from(h) * 3.);
        assert_eq!(
            v.prepare_frame(small, &mut cache).first_visible_line(),
            Some(3)
        );
    });
    assert_eq!(before, v.shaped_cache_stats().misses);
    assert_eq!(info.bytes_total, 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(
    expected = "layers contributing top occlusion must compute it in prepare_occlusion()"
)]
fn late_foreground_occlusion_is_a_contract_violation() {
    struct Late(f32);
    impl EditorLayer for Late {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            if frame.is_read_only() {
                self.0 = 8.;
            }
        }
        fn top_occlusion(&self, _: &PreparedViewportSnapshot) -> f32 {
            self.0
        }
        fn paint(&self, _: &PreparedViewportSnapshot, _: &mut EditorPaintContext<'_>) {}
    }
    let mut v = EditorView::from_text("line");
    v.add_layer(Late(0.));
    v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
}

#[test]
fn generation_commit_admits_the_store_before_running_policy() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let (store, mut v) = shared_drag_view();
    let generation = v
        .ime_begin_or_update(ActivePreedit::new(0, "ab", 1..1))
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    v.set_before_input_hook(move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
        fret_core::text::BeforeInputDecision::Accept
    });
    let before = stamp(&v);
    let doc = v.rope().to_string();
    let read = store.borrow();
    assert!(matches!(
        v.ime_commit_for_generation(generation, "z", 1),
        Err(TransactionError::InvalidHandle)
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(v.last_commit_result().is_none());
    assert_eq!(stamp(&v), before);
    assert_eq!(v.active_preedit().unwrap().text, "ab");
    assert_eq!(v.rope(), doc.as_str());
    drop(read);
    assert!(v.ime_commit_for_generation(generation, "z", 2).unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn surrounding_delete_rejects_merged_graphemes_before_snapping() {
    for (text, anchor, head, before_bytes, after_bytes) in [
        ("🇦X🇧", 5, 5, 1, 0),
        ("\rX\n", 1, 1, 0, 1),
        ("🇦XY🇧", 5, 5, 1, 1),
        ("🇦X🇧Y", 9, 5, 1, 1),
        ("X\rY\n", 2, 1, 1, 1),
    ] {
        let mut v = EditorView::from_text(text);
        v.set_selection(SelectionSet::single(SelectionRange::new(anchor, head)));
        v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
        let s = stamp(&v);
        let selection = v.selection().clone();
        v.set_before_input_hook(|_| panic!("invalid seam reached policy"));
        assert_eq!(
            v.apply_input(TextInputRequest::DeleteSurrounding {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                before_bytes,
                after_bytes,
            }),
            Err(TextInputError::InvalidBoundary),
            "{text:?}"
        );
        assert_eq!(stamp(&v), s);
        assert_eq!(v.selection(), &selection);
        assert_eq!(v.rope(), text);
    }
}

#[test]
fn stamped_writes_require_exclusive_store_before_touching_local_state() {
    use TextInputRequest::*;
    let (store, mut v) = shared_drag_view();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.type_text(stamp(&v), "q", 0).unwrap();
    for marked in [false, true] {
        if marked {
            v.ime_begin_or_update(ActivePreedit::new(0, "ab", 1..1))
                .unwrap();
        }
        v.prepare_frame(bounds(), &mut cache);
        let expected = stamp(&v);
        let expected_target = expected.target;
        let expected_content = expected.content;
        let expected_composition = expected.composition;
        let selection = v.selection().clone();
        let read = store.borrow();
        for request in [
            SetMarkedText {
                expected_target,
                expected_content,
                expected_composition,
                replace_range_utf16: None,
                text: "x".into(),
                relative_selection_utf16: [1; 2],
                clauses: vec![],
            },
            ClearMarkedText { expected },
            CancelComposition { expected },
            UnmarkText { expected },
            CommitComposition {
                expected,
                text: "x".into(),
            },
            InsertText {
                expected,
                text: "x".into(),
            },
            TypeText {
                expected,
                text: "x".into(),
                time_ns: 0,
            },
            ReplaceRange {
                expected_target,
                expected_content,
                range_utf16: Utf16Range::new(0, 1),
                selection_after_utf16: None,
                text: "x".into(),
            },
            DeleteSurrounding {
                expected_target,
                expected_content,
                expected_composition,
                before_bytes: 0,
                after_bytes: 1,
            },
        ] {
            assert_eq!(v.apply_input(request), Err(TextInputError::Unavailable));
            assert_eq!(stamp(&v), expected);
            assert_eq!(v.selection(), &selection);
            assert_eq!(v.active_preedit().is_some(), marked);
            assert_eq!(
                read.view(v.view_key()).unwrap().composition().is_some(),
                marked
            );
        }
    }
}

#[test]
fn absolute_replacement_maps_current_store_cursors() {
    let (store, mut v) = shared_drag_view();
    let s = stamp(&v);
    let live = SelectionSet::from_ranges(
        [SelectionRange::caret(1), SelectionRange::caret(8)],
        0,
        v.rope(),
    );
    store
        .borrow_mut()
        .set_selection(v.view_key(), live)
        .unwrap();
    v.apply_input(TextInputRequest::ReplaceRange {
        expected_target: s.target,
        expected_content: s.content,
        range_utf16: Utf16Range::new(0, 1),
        text: "XY".into(),
        selection_after_utf16: None,
    })
    .unwrap();
    assert_eq!(
        v.selection().ranges(),
        [SelectionRange::caret(2), SelectionRange::caret(9)]
    );
}

#[test]
fn native_edits_and_directed_endpoints_reject_partial_clusters() {
    for (cluster, units, bytes) in [
        ("a\u{301}", 1, 1),
        ("👩‍💻", 2, 4),
        ("🚀", 1, 1),
        ("\r\n", 1, 1),
    ] {
        let mut v = EditorView::from_text(cluster);
        let s = stamp(&v);
        for (end, value, directed) in [(units, "", None), (0, cluster, Some([units, 0]))] {
            assert_eq!(
                v.apply_input(TextInputRequest::ReplaceRange {
                    expected_target: s.target,
                    expected_content: s.content,
                    range_utf16: Utf16Range::new(0, end),
                    text: value.into(),
                    selection_after_utf16: directed
                }),
                Err(TextInputError::InvalidBoundary)
            );
        }
        assert_eq!(
            v.apply_input(TextInputRequest::DeleteSurrounding {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                before_bytes: 0,
                after_bytes: bytes
            }),
            Err(TextInputError::InvalidBoundary)
        );
        assert_eq!(v.rope(), cluster);
    }
}

#[test]
fn surrounding_delete_only_filters_deleted_spans() {
    let mut v = EditorView::from_text("xabcdy");
    v.set_before_input_policy(fret_core::text::BeforeInputPolicy::charset(
        fret_core::text::InputCharset::AsciiDigits,
        fret_core::text::FilterMode::Reject,
    ));
    v.set_config(v.config().clone().with(|c| c.max_paste_expanded_bytes = 1));
    v.set_selection(SelectionSet::single(SelectionRange::new(5, 1)));
    v.set_before_input_hook(|event| {
        assert_eq!(event.kind(), BeforeInputKind::DeleteContentBackward);
        assert_eq!((event.replaced_scalars(), event.data()), (2, ""));
        fret_core::text::BeforeInputDecision::Accept
    });
    v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
    let s = stamp(&v);
    assert_eq!(
        v.apply_input(TextInputRequest::DeleteSurrounding {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            before_bytes: 1,
            after_bytes: 1
        }),
        Ok(TextInputOutcome::Applied)
    );
    assert_eq!(v.rope(), "abcd");
    assert_eq!(v.selection().primary(), SelectionRange::new(4, 0));
    assert!(v.undo().unwrap());
    assert_eq!(v.rope(), "xabcdy");
}

#[test]
fn text_coverage_tracks_budget_independently_of_layout() {
    let v = EditorView::from_text(&"a".repeat(16 * 1024 + 10));
    assert_eq!(public(&v).window_origin_utf16(), 0);
    assert!(!public(&v).covers_document());
    let mut v = EditorView::from_text("abc");
    assert!(public(&v).clipped());
    assert!(public(&v).covers_document());
    v.set_config(
        v.config()
            .clone()
            .with(|c| c.projection.max_window_bytes = 4),
    );
    v.apply_input(TextInputRequest::InsertText {
        expected: stamp(&v),
        text: "xy".into(),
    })
    .unwrap();
    assert!(!public(&v).covers_document());
}

#[test]
fn offscreen_caret_and_truncated_mark_report_independent_coverage() {
    let mut v = EditorView::from_text(&"line\n".repeat(80));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    v.scroll_by(0., 900.);
    v.prepare_frame(bounds(), &mut cache);
    let p = public(&v);
    assert!(p.clipped() && p.covers_document());
    let mut v = EditorView::from_text("");
    v.set_config(
        v.config()
            .clone()
            .with(|c| c.projection.max_window_bytes = 4),
    );
    v.apply_input(marked(stamp(&v), "abcdef", [3, 3], None))
        .unwrap();
    let p = public(&v);
    assert_eq!(p.window_origin_utf16(), 0);
    assert!(!p.covers_document());
}

#[test]
fn nearest_text_hit_snaps_a_gutter_point_to_the_first_column() {
    let mut v = EditorView::from_text("ab\ncd");
    v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
    let first = v.bounds_for_range(Utf16Range::new(0, 1)).unwrap().rect();
    let gutter = [0., first.y + first.height / 2.];
    assert_eq!(
        v.position_at_point(gutter),
        Err(TextInputError::OutOfWindow)
    );
    assert_eq!(
        v.nearest_position_at_point(gutter).unwrap().offset_utf16(),
        0
    );
}
