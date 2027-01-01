use fret_core::text::{TextLayoutCache, Utf16Range};
use fret_editor::{
    ActivePreedit, ChangeSet, EditorTheme, EditorView, EditorViewConfig, FoldRange,
    HistoryGroupKind, Rope, SelectionRange, SelectionSet, TextEdit, VisualAffinity,
    WindowedImeRequest, WindowedImeSnapshot, WindowedProjectionConfig,
};
use fret_render::{DrawList, Rect};
use std::ops::Range;

const BOUNDS: Rect = Rect::new(0., 0., 540., 160.);

fn surface(text: &str) -> EditorView {
    EditorView::new(
        text,
        EditorViewConfig::default().with(|c| {
            c.show_minimap = false;
            c.show_gutter = false;
        }),
        EditorTheme::dark(),
    )
}
fn select(s: &mut EditorView, range: Range<usize>) {
    s.apply_change_set(
        &ChangeSet::empty(s.rope().len_bytes()),
        SelectionSet::single(SelectionRange::new(range.start, range.end)),
        0,
        HistoryGroupKind::Isolated,
    )
    .unwrap();
}
fn draw(s: &mut EditorView, cache: &mut TextLayoutCache) -> DrawList {
    let mut out = DrawList::new();
    s.paint(BOUNDS, 1., cache, &mut out);
    out
}
fn assert_frame(a: &DrawList, b: &DrawList) {
    assert_eq!(a.font_scope(), b.font_scope());
    assert_eq!(a.commands(), b.commands());
    assert_eq!(a.glyphs(), b.glyphs());
}

#[test]
fn preview_runs_glyphs_cancel_commit_and_undo_share_the_same_splice() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (text, range, expected) in [
        ("abc", 1..2, "aXc"),
        ("alpha\nbeta\ngamma", 2..8, "alXta\ngamma"),
        ("alpha\r\nfirst\r\nbeta\r\ngamma", 2..16, "alXta\r\ngamma"),
    ] {
        let mut s = surface(text);
        select(&mut s, range.clone());
        let initial = draw(&mut s, &mut cache);
        let reference = draw(&mut surface(expected), &mut cache);
        let revision = s.revision();
        for pass in 0..2 {
            s.ime_set_preedit(Some(ActivePreedit::new(range.start, "zz", 2..2)))
                .unwrap();
            draw(&mut s, &mut cache);
            s.ime_set_preedit(Some(ActivePreedit::new(range.start, "X", 1..1)))
                .unwrap();
            assert_eq!(s.active_preedit().unwrap().replace_range(), range);
            let preview = draw(&mut s, &mut cache);
            assert_eq!(preview.glyphs(), reference.glyphs());
            assert_eq!(s.revision(), revision);
            assert_eq!(s.rope(), text);
            let end_line = s.rope().byte_to_line(range.end);
            for line in 1..=end_line {
                assert!(s.viewport().slot_for_line(line).is_none());
            }
            let ime = s.project_windowed_ime(&mut cache);
            assert_eq!(ime.window_text(), expected);
            let marked = ime.marked_range_utf16().unwrap();
            assert_eq!(ime.window_utf16_to_rope_range(marked), Some(range.clone()));
            assert_eq!(ime.rope_range_to_window_utf16(range.clone()), Some(marked));
            let a11y = s.project_windowed_a11y(&mut cache);
            assert_eq!(a11y.ime().window_text(), expected);
            let lines = a11y
                .runs()
                .iter()
                .map(|run| &expected[run.window_bytes.clone()])
                .collect::<Vec<_>>();
            assert_eq!(lines, expected.lines().collect::<Vec<_>>());
            assert_eq!(
                a11y.runs()[0].rope_bytes,
                0..s.rope().line_content_range(end_line).unwrap().end
            );
            assert_eq!(
                s.byte_rect(range.end, VisualAffinity::Downstream, &mut cache)
                    .unwrap()
                    .x,
                ime.caret_rect().x
            );
            if pass == 0 {
                s.ime_set_preedit(None).unwrap();
                assert_frame(&initial, &draw(&mut s, &mut cache));
                assert_eq!(s.project_windowed_ime(&mut cache).window_text(), text);
            } else {
                assert!(s.ime_commit("X", 1).unwrap());
                assert_eq!(s.rope(), expected);
                assert_eq!(draw(&mut s, &mut cache).glyphs(), reference.glyphs());
                assert!(s.undo().unwrap());
                assert_eq!(s.rope(), text);
                assert!(!s.undo().unwrap());
            }
        }
    }
}

#[test]
fn clipped_unicode_splice_skips_the_entire_selection_in_both_directions() {
    let text = format!("🐈{}é", "abc\r\n".repeat(5000));
    let rope = Rope::from_text(&text);
    let end = text.len() - 2;
    let pre = ActivePreedit::new(4, "漢字", 3..3).with_replace_range(4..end);
    let ime = WindowedImeSnapshot::project(
        WindowedImeRequest::new(&rope, 0, SelectionRange::new(end, 4))
            .with_preedit(Some(&pre), None)
            .with_config(WindowedProjectionConfig::default().with(|c| c.max_window_bytes = 12)),
    );
    assert_eq!(ime.window_text(), "🐈漢字é");
    assert_eq!(
        ime.window_utf16_to_rope_range(Utf16Range::new(2, 4)),
        Some(4..end)
    );
    assert_eq!(ime.rope_byte_to_window_byte(5), None);
    assert_eq!(ime.rope_byte_to_window_utf16(end), Some(4));
    assert_eq!(ime.window_utf16_to_rope_byte(5), Some(text.len()));
    assert_eq!(ime.window_utf16_to_rope_byte(1), None);
    let tiny = WindowedImeSnapshot::project(
        WindowedImeRequest::new(&rope, 0, SelectionRange::caret(4))
            .with_preedit(Some(&pre), None)
            .with_config(WindowedProjectionConfig::default().with(|c| c.max_window_bytes = 3)),
    );
    assert!(tiny.is_preedit_clipped());
    assert_eq!(tiny.window_text().len(), 3);
    assert_eq!(
        tiny.window_utf16_to_rope_range(tiny.marked_range_utf16().unwrap()),
        Some(4..end)
    );
}

#[test]
fn conflicting_edit_rejects_late_commit_and_restores_user_folds() {
    let mut s = surface("alpha\nbeta\ngamma\ndelta");
    s.toggle_fold_range(FoldRange::new(2, 3));
    select(&mut s, 2..8);
    s.ime_set_preedit(Some(ActivePreedit::new(2, "X", 1..1)))
        .unwrap();
    assert!(s.viewport().folds().is_line_hidden(1));
    let generation = s.composition_generation();
    let edit = ChangeSet::from_edits(s.rope().len_bytes(), [TextEdit::replace(0, 1, "Z")]).unwrap();
    s.apply_change_set(
        &edit,
        SelectionSet::single(SelectionRange::new(11, 16)),
        1,
        HistoryGroupKind::Isolated,
    )
    .unwrap();
    assert!(s.active_preedit().is_none());
    assert!(!s.viewport().folds().is_line_hidden(1));
    assert!(s.viewport().folds().is_line_hidden(3));
    let rev = s.revision();
    assert!(!s.ime_commit_for_generation(generation, "stale", 2).unwrap());
    assert_eq!(s.revision(), rev);
    assert_eq!(s.rope(), "Zlpha\nbeta\ngamma\ndelta");
    s.ime_set_preedit(Some(ActivePreedit::new(11, "Y", 1..1)))
        .unwrap();
    assert!(s.ime_commit("Y", 3).unwrap());
    assert_eq!(s.rope(), "Zlpha\nbeta\nY\ndelta");
}

#[test]
fn prepared_frame_survives_alternate_slices_and_lru_pressure() {
    let text = format!(
        "{}{}\n{}",
        "abc".repeat(9000),
        "Z".repeat(25000),
        "row\n".repeat(64)
    );
    let mut s = surface(&text);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    s.set_config(s.config().clone().with(|c| {
        c.max_cached_lines = 16;
        c.overscan_lines = 0;
    }));
    select(&mut s, 49000..49000);
    let direct = draw(&mut s, &mut cache);
    s.prepare_frame(BOUNDS, &mut cache);
    for byte in [49000, 23000, 40000] {
        assert!(
            s.byte_rect(byte, VisualAffinity::Downstream, &mut cache)
                .is_some()
        );
    }
    let projection = s.project_windowed_a11y(&mut cache);
    assert!(!projection.runs().is_empty());
    let mut actual = DrawList::new();
    s.paint_prepared(BOUNDS, 1., &mut actual);
    assert_frame(&direct, &actual);
}

#[test]
fn live_config_propagates_overscan_and_restores_bracket_pair() {
    let mut s = surface(&format!("(abc)\n{}", "line\n".repeat(80)));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    s.set_config(s.config().clone().with(|c| c.overscan_lines = 0));
    let on = draw(&mut s, &mut cache);
    let n = s.viewport().window_lines().len();
    s.set_config(s.config().clone().with(|c| {
        c.overscan_lines = 9;
        c.highlight_matching_brackets = false;
    }));
    let off = draw(&mut s, &mut cache);
    assert_eq!(s.viewport().window_lines().len(), n + 9);
    assert_ne!(on.commands(), off.commands());
    s.set_config(s.config().clone().with(|c| {
        c.highlight_matching_brackets = true;
        c.overscan_lines = 0;
    }));
    assert_frame(&on, &draw(&mut s, &mut cache));
}

#[test]
fn moving_a_composition_restores_the_previous_paragraph_and_handles_empty_suffix() {
    let mut s = surface("abc\ndef\nghi\njkl");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    s.ime_set_preedit(Some(
        ActivePreedit::new(1, "Q", 1..1).with_replace_range(1..6),
    ))
    .unwrap();
    assert_eq!(
        draw(&mut s, &mut cache).glyphs(),
        draw(&mut surface("aQf\nghi\njkl"), &mut cache).glyphs()
    );
    s.ime_set_preedit(Some(
        ActivePreedit::new(9, "X", 1..1).with_replace_range(9..15),
    ))
    .unwrap();
    assert_eq!(
        draw(&mut s, &mut cache).glyphs(),
        draw(&mut surface("abc\ndef\ngX"), &mut cache).glyphs()
    );
    let projection = s.project_windowed_a11y(&mut cache);
    assert_eq!(projection.ime().window_text(), "abc\ndef\ngX");
    assert_eq!(projection.runs().last().unwrap().rope_bytes, 8..15);
    assert_eq!(
        s.byte_rect(15, VisualAffinity::Downstream, &mut cache),
        Some(projection.ime().caret_rect())
    );
    s.ime_set_preedit(None).unwrap();
    assert_eq!(
        s.project_windowed_ime(&mut cache).window_text(),
        "abc\ndef\nghi\njkl"
    );
}

#[test]
fn standalone_snapshot_resolves_reverse_selection_and_clamps_grapheme_edges() {
    let rope = Rope::from_text("ae\u{301}\r\nb");
    let pre = ActivePreedit::new(1, "X", 1..1);
    assert_eq!(pre.replace_range(), 1..1);
    for pre in [pre.clone(), pre.with_replace_range(2..5)] {
        let snapshot = WindowedImeSnapshot::project(
            WindowedImeRequest::new(&rope, 0, SelectionRange::new(6, 1))
                .with_preedit(Some(&pre), None),
        );
        assert_eq!(snapshot.window_text(), "aXb");
        assert_eq!(snapshot.translate_window_edit(1..2), Some(1..6));
    }
}

#[test]
fn composition_generations_isolate_direct_late_and_empty_commits() {
    let mut s = surface("abc");
    let a = s
        .ime_begin_or_update(ActivePreedit::new(0, "A", 1..1))
        .unwrap();
    s.ime_set_preedit(None).unwrap();
    assert!(s.ime_commit("新", 1).unwrap());
    assert_eq!(s.rope(), "新abc");
    assert!(!s.ime_commit_for_generation(a, "late", 2).unwrap());
    let a = s
        .ime_begin_or_update(ActivePreedit::new(3, "A", 1..1))
        .unwrap();
    s.ime_set_preedit(None).unwrap();
    let b = s
        .ime_begin_or_update(ActivePreedit::new(3, "B", 1..1))
        .unwrap();
    assert_ne!(a, b);
    assert!(!s.ime_commit_for_generation(a, "late", 3).unwrap());
    assert_eq!(s.active_preedit().unwrap().text, "B");
    assert_eq!(
        s.ime_begin_or_update(ActivePreedit::new(3, "", 0..0))
            .unwrap(),
        b
    );
    assert!(s.ime_commit_for_generation(b, "好", 4).unwrap());
    assert!(!s.ime_commit_for_generation(b, "duplicate", 5).unwrap());
    assert_eq!(s.rope(), "新好abc");
}

#[test]
fn explicit_insertion_supersedes_selection_and_previous_replacement() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for update in [false, true] {
        let mut s = surface("abc");
        select(&mut s, 1..2);
        if update {
            s.ime_begin_or_update(ActivePreedit::new(1, "Y", 1..1))
                .unwrap();
            assert_eq!(s.project_windowed_ime(&mut cache).window_text(), "aYc");
        }
        s.ime_begin_or_update(ActivePreedit::new(1, "X", 1..1).with_replace_range(1..1))
            .unwrap();
        assert_eq!(s.project_windowed_ime(&mut cache).window_text(), "aXbc");
        assert_eq!(
            draw(&mut s, &mut cache).glyphs(),
            draw(&mut surface("aXbc"), &mut cache).glyphs()
        );
        assert!(s.ime_commit("X", 1).unwrap());
        assert_eq!(s.rope(), "aXbc");
    }
}

#[test]
fn clipped_empty_mark_still_identifies_the_hidden_selection() {
    let rope = Rope::from_text("abc");
    let pre = ActivePreedit::new(1, "🐈", 4..4).with_replace_range(1..2);
    for budget in 0..4 {
        let ime = WindowedImeSnapshot::project(
            WindowedImeRequest::new(&rope, 0, SelectionRange::caret(1))
                .with_preedit(Some(&pre), None)
                .with_config(
                    WindowedProjectionConfig::default().with(|c| c.max_window_bytes = budget),
                ),
        );
        assert!(ime.window_text().len() <= budget && ime.is_preedit_clipped());
        assert!(!ime.window_text().contains('b'));
        let mark = ime.marked_range_utf16().unwrap();
        assert_eq!(mark.start, mark.end);
        assert_eq!(ime.preedit_replace_rope_bytes(), Some(1..2));
        assert_eq!(ime.window_utf16_to_rope_range(mark), Some(1..2));
        assert_eq!(
            ime.translate_window_edit(ime.preedit_window_bytes().unwrap()),
            Some(1..2)
        );
    }
}

#[test]
fn crlf_join_marks_a_whole_break_without_repeating_the_suffix() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (doc, range, pre) in [("aX\nb", 1..2, "\r"), ("a\rXb", 2..3, "\n")] {
        let mut s = surface(doc);
        select(&mut s, range.clone());
        s.ime_begin_or_update(ActivePreedit::new(range.start, pre, 1..1))
            .unwrap();
        let frame = draw(&mut s, &mut cache);
        let projection = s.project_windowed_a11y(&mut cache);
        let ime = projection.ime();
        assert_eq!(ime.window_text(), "a\r\nb");
        let mark = Utf16Range::new(1, 3);
        assert_eq!(ime.marked_range_utf16(), Some(mark));
        assert_eq!(ime.rope_range_to_window_utf16(range.clone()), Some(mark));
        assert_eq!(ime.window_utf16_to_rope_range(mark), Some(range.clone()));
        assert_eq!(ime.translate_window_edit(1..3), Some(range.clone()));
        assert_eq!(ime.window_byte_to_rope_byte(2), None);
        assert_eq!(ime.rope_byte_to_window_byte(range.start), Some(1));
        assert_eq!(ime.rope_byte_to_window_byte(range.end), Some(3));
        assert_eq!(
            projection
                .runs()
                .iter()
                .map(|r| r.window_bytes.clone())
                .collect::<Vec<_>>(),
            [0..1, 3..4]
        );
        assert_eq!(
            frame.glyphs(),
            draw(&mut surface("a\r\nb"), &mut cache).glyphs()
        );
    }
}

#[test]
fn preedit_visual_runs_partition_raw_bytes_and_use_per_row_geometry() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (text, budget) in [
        ("X\nY", 512),
        ("X\r\nY", 512),
        ("abc def ghi jkl mno pqr stu vwx yz", 512),
        ("abc def ghi jkl mno pqr stu vwx yz", 17),
    ] {
        let mut s = surface("aXb");
        s.set_config(s.config().clone().with(|c| {
            c.word_wrap = true;
            c.projection.max_window_bytes = budget;
        }));
        select(&mut s, 1..2);
        let cursor = text.len() / 2;
        s.ime_begin_or_update(ActivePreedit::new(1, text, cursor..cursor))
            .unwrap();
        s.paint(
            Rect::new(0., 0., 86., 300.),
            1.,
            &mut cache,
            &mut DrawList::new(),
        );
        let projection = s.project_windowed_a11y(&mut cache);
        let runs = projection.runs();
        let window = projection.ime().window_text();
        assert!(runs.len() >= 2, "{text:?}: {runs:?}");
        let mut end = 0;
        for run in runs {
            assert_eq!(run.window_bytes.start, end);
            assert!(!run.window_bytes.is_empty(), "{text:?}: {runs:?}");
            assert!(run.bounds.width > 0. && run.bounds.height > 0.);
            assert_eq!(
                run.character_lengths
                    .iter()
                    .map(|&n| n as usize)
                    .sum::<usize>(),
                run.window_bytes.len()
            );
            end = run.window_bytes.end;
        }
        assert_eq!(end, window.len());
        assert!(runs.windows(2).all(|w| w[0].bounds.y < w[1].bounds.y));
        if text.contains('\n') {
            assert_eq!(&window[runs[1].window_bytes.clone()], "Yb");
            assert!(runs[0].hard_break);
            assert_eq!(runs[0].character_widths.last(), Some(&0.));
            let mut committed = surface("aX\nYb");
            draw(&mut committed, &mut cache);
            let reference = committed.project_windowed_a11y(&mut cache);
            for (run, expected) in runs.iter().zip(reference.runs()) {
                assert_eq!(run.bounds, expected.bounds);
                assert_eq!(&run.character_widths[..2], &expected.character_widths);
            }
        }
    }
}

#[test]
fn hover_maps_suffix_tokens_back_to_original_bytes() {
    let mut s = surface("abc SELECT xyz");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    select(&mut s, 4..10);
    s.ime_begin_or_update(ActivePreedit::new(4, "猫", 3..3))
        .unwrap();
    draw(&mut s, &mut cache);
    let rect = s
        .byte_rect(12, VisualAffinity::Downstream, &mut cache)
        .unwrap();
    let (token, bounds) = s
        .hovered_token_rect([rect.x + 0.1, rect.y + rect.height / 2.], &mut cache)
        .unwrap();
    assert_eq!(token, 11..14);
    assert!(bounds.x <= rect.x && rect.x < bounds.x + bounds.width);
}

#[test]
fn composing_on_a_hidden_line_temporarily_reveals_it_even_when_empty() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for pre in ["", "字"] {
        let mut s = surface("a\nb\nc\nd");
        select(&mut s, 2..2);
        s.toggle_fold_range(FoldRange::new(0, 2));
        assert!(s.viewport().folds().is_line_hidden(1));
        s.ime_begin_or_update(ActivePreedit::new(2, pre, 0..0))
            .unwrap();
        draw(&mut s, &mut cache);
        assert!(!s.viewport().folds().is_line_hidden(1));
        let caret = s.primary_caret_rect(&mut cache).unwrap();
        assert!(
            caret.y
                > s.byte_rect(0, VisualAffinity::Downstream, &mut cache)
                    .unwrap()
                    .y
        );
        s.ime_set_preedit(None).unwrap();
        assert_eq!(
            s.viewport().folds().ranges().collect::<Vec<_>>(),
            [FoldRange::new(0, 2)]
        );
    }
}

#[test]
fn scrolled_replacement_matches_committed_glyphs_carets_and_hits() {
    use fret_editor::{EditorViewHit, InlayHint, InlayHintKind};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let tail = "0".repeat(12000);
    for (pre, with_hint) in [("中文\t", false), ("中文\t", true), ("中\n文\t", true)] {
        let mut preview = surface(&format!("start\nSELECT{tail}"));
        let mut committed = surface(&format!("start\n{pre}{tail}"));
        let original_start = 12;
        let committed_start = 6 + pre.len();
        for (s, base) in [
            (&mut preview, original_start),
            (&mut committed, committed_start),
        ] {
            s.set_config(s.config().clone().with(|c| c.word_wrap = false));
            if with_hint {
                s.set_inlay_hints(vec![
                    InlayHint::themed(base, InlayHintKind::Type, "arg"),
                    InlayHint::themed(base + 20, InlayHintKind::Type, "type"),
                ]);
            }
        }
        select(&mut preview, 6..12);
        preview
            .ime_begin_or_update(ActivePreedit::new(6, pre, 0..0))
            .unwrap();
        draw(&mut preview, &mut cache);
        draw(&mut committed, &mut cache);
        for offset in [600, 1200, 2400] {
            let reference = committed
                .byte_rect(
                    committed_start + offset,
                    VisualAffinity::Downstream,
                    &mut cache,
                )
                .unwrap();
            let scroll = committed.scroll_offset().0 + f64::from(reference.x - 200.);
            preview.set_scroll(scroll, 0.);
            committed.set_scroll(scroll, 0.);
            let a = draw(&mut preview, &mut cache);
            let b = draw(&mut committed, &mut cache);
            let actual = preview
                .byte_rect(
                    original_start + offset,
                    VisualAffinity::Downstream,
                    &mut cache,
                )
                .unwrap();
            let expected = committed
                .byte_rect(
                    committed_start + offset,
                    VisualAffinity::Downstream,
                    &mut cache,
                )
                .unwrap();
            assert!(
                (actual.x - expected.x).abs() < 0.5 && (actual.y - expected.y).abs() < 0.5,
                "{pre:?}/{with_hint}/{offset}: {actual:?} vs {expected:?}"
            );
            let pos = [expected.x + 0.1, expected.y + expected.height / 2.];
            for (s, base) in [
                (&mut preview, original_start),
                (&mut committed, committed_start),
            ] {
                assert!(
                    matches!(s.hit_test(pos, &mut cache), EditorViewHit::Text { byte, .. } if byte == base + offset)
                );
            }
            let visible = |frame: &DrawList| {
                frame
                    .glyphs()
                    .iter()
                    .filter(|g| {
                        g.x > 15.
                            && g.x < 510.
                            && g.y >= expected.y
                            && g.y < expected.y + expected.height
                    })
                    .map(|g| g.x)
                    .collect::<Vec<_>>()
            };
            let (xs, ys) = (visible(&a), visible(&b));
            assert!(!xs.is_empty());
            assert_eq!(xs.len(), ys.len());
            assert!(xs.iter().zip(ys).all(|(x, y)| (x - y).abs() < 0.5));
        }
    }
}
