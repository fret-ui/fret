#![forbid(unsafe_code)]
use super::*;

#[test]
fn dense_clauses_preserve_native_order_and_scalar_boundaries() {
    use std::time::{Duration, Instant};
    let project = |n| {
        let mut v = horizontal("");
        let clauses: Vec<_> = (0..n)
            .rev()
            .map(|i| clause(i, i + 1, Style::Solid, i % 2 == 0))
            .collect();
        compose(&mut v, &"x".repeat(n), [n, n], None, clauses.clone());
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let start = Instant::now();
            let projection = public(&v);
            best = best.min(start.elapsed());
            assert_eq!(projection.marked().unwrap().clauses(), clauses);
        }
        best
    };
    // Quadrupling both dimensions used to cost 16x. Leave slack for noisy
    // runners and timer resolution on fast machines.
    let small = project(4096);
    let full = project(16384);
    assert!(
        full <= small * 8 + Duration::from_millis(10),
        "{small:?} -> {full:?}"
    );

    let mut v = horizontal("");
    compose(
        &mut v,
        "a🌏\r\nb",
        [1, 1],
        None,
        vec![clause(1, 3, Style::Solid, true)],
    );
    let projection = public(&v);
    let range = projection.marked().unwrap().range();
    for (start, end) in [(1, 2), (2, 3), (2, 2), (3, 1), (0, 7)] {
        let mark = MarkedRange::new(range, vec![clause(start, end, Style::Solid, false)]);
        assert_eq!(
            projection.clone().with_marked(mark).unwrap_err(),
            TextInputError::InvalidBoundary
        );
    }
}

#[test]
fn hard_break_left_of_view_positions_visible_slices_and_next_line() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for mark in ["x\n", "x\r", "x\r\n"] {
        let mut v = horizontal(&format!("{}\nnext", "a".repeat(5000)));
        let f = v.prepare_frame(bounds(), &mut cache);
        let row = f.line_screen_y_range(0).unwrap();
        let h = row.end - row.start;
        v.set_scroll(6000., 0.);
        compose(&mut v, mark, [0, 0], None, vec![]);
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.line_screen_y_range(0), Some(row.start..row.end + h));
        assert_eq!(f.line_screen_y_range(1).unwrap().start, row.end + h);
        let mut visible = false;
        for (line, map, _, origin) in f.display_map().paragraphs() {
            if line == 0 {
                visible = true;
                assert_eq!(origin[1], row.end);
                assert!(
                    map.runs()
                        .iter()
                        .all(|r| r.kind() != TransformKind::Preedit)
                );
            }
        }
        assert!(visible);
        let pos = [f.regions().code_rect.x + 50., row.end + h * 0.5];
        assert!(
            matches!(f.hit_test(pos), EditorViewHit::Text { doc_line: 0, visual_line: 1, byte, inside_text: true, .. } if byte > 510)
        );
    }
}

#[test]
fn reverse_hit_distinguishes_both_sides_of_a_pure_insertion() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (at, start, fraction, expected) in [(509, 512, 0.25, 512), (512, 511, 0.75, 512)] {
        let mut v = horizontal(&"a".repeat(3000));
        compose(&mut v, "abc", [3, 3], Some(Utf16Range::new(at, at)), vec![]);
        v.prepare_frame(Rect::new(0., 0., 12000., 120.), &mut cache);
        let r = v
            .bounds_for_range(Utf16Range::new(start, start + 1))
            .unwrap()
            .rect();
        let hit = v
            .position_at_point([r.x + r.width * fraction, r.y + r.height * 0.5])
            .unwrap();
        assert_eq!(hit.precision(), TextGeometryPrecision::Exact);
        assert_eq!(hit.offset_utf16(), expected);
    }
}

#[test]
fn exterior_source_ranges_exclude_inlays_at_both_mark_edges() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for mark in ["Q", ""] {
        let mut v = horizontal("aXb");
        v.set_inlay_hints(vec![
            InlayHint::themed(1, InlayHintKind::Type, "before"),
            InlayHint::themed(2, InlayHintKind::Type, "after"),
        ]);
        compose(
            &mut v,
            mark,
            [mark.len(); 2],
            Some(Utf16Range::new(1, 2)),
            vec![],
        );
        v.prepare_frame(bounds(), &mut cache);
        let end = 1 + mark.len();
        for (doc, win) in [(2, end), (0, 0)] {
            let mut source = vec![];
            v.snapshot()
                .selection_rects(doc..doc + 1, |r| source.push(r));
            let range = Utf16Range::new(win, win + 1);
            let b = v.bounds_for_range(range).unwrap();
            assert_eq!(b.actual(), range);
            assert_eq!(source, [b.rect()]);
        }
        assert_eq!(
            v.bounds_for_range(Utf16Range::new(end, end))
                .unwrap()
                .rect(),
            v.snapshot().primary_caret().unwrap()
        );
    }
}

#[test]
fn continuation_follows_the_visual_right_edge_of_an_rtl_tail() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal(&format!("{}א{}", "a".repeat(508), "b".repeat(3000)));
    compose(&mut v, "x\n", [0, 0], None, vec![]);
    let f = v.prepare_frame(Rect::new(0., 0., 12000., 120.), &mut cache);
    let mut paragraphs = f.display_map().paragraphs();
    let (_, m, p, origin) = paragraphs.next().unwrap();
    assert!(m.text().unwrap().ends_with('א'));
    let rtl = p.selection_bounds(510..512).unwrap().translated(origin);
    let next = paragraphs.next().unwrap().3;
    assert_eq!(next[1], rtl.y);
    assert!(
        rtl.width > 0. && next[0] >= rtl.x + rtl.width - 0.01,
        "{next:?} {rtl:?}"
    );
}

#[test]
fn wrapped_mark_end_owns_both_accessibility_endpoints_even_with_one_run() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for limit in [512, 1] {
        let mut v = horizontal(&"a".repeat(40000));
        v.set_config(v.config().clone().with(|c| {
            c.word_wrap = true;
            c.projection.max_runs = limit;
        }));
        compose(
            &mut v,
            "abc",
            [3, 3],
            Some(Utf16Range::new(4093, 4093)),
            vec![],
        );
        let mut list = DrawList::new();
        v.paint(Rect::new(0., 0., 50000., 140.), 1., &mut cache, &mut list);
        let f = v.snapshot();
        let caret = f.primary_caret().unwrap();
        assert!(list.commands().iter().any(|cmd| matches!(cmd,
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == v.theme().caret_primary
                && (bounds.x, bounds.y) == (caret.x, caret.y)
        )));
        {
            let mut parts = f.display_map().paragraphs();
            assert_eq!(caret.y, parts.next().unwrap().3[1]);
            assert!(parts.next().unwrap().3[1] > caret.y);
        }
        let sel = v.a11y_selection().unwrap();
        assert_eq!(sel.anchor, sel.focus);
        let mut owner = None;
        v.visit_a11y_runs(&mut |r| {
            if r.run_key() == sel.focus.0 {
                owner = Some((r.run().bytes.end, r.run().bounds.y));
            }
        });
        let a = v.project_windowed_a11y(&mut cache);
        let end = a.ime().preedit_window_bytes().unwrap().end;
        assert_eq!(end, 4096);
        // Glyph bounds can be inset from the full-height caret.
        let row = caret.y..caret.y + caret.height;
        let (access_end, y) = owner.unwrap();
        assert_eq!(access_end, end);
        assert!(row.contains(&y));
        assert_eq!(a.anchor_run_index(), a.focus_run_index());
        let run = &a.runs()[a.focus_run_index().unwrap()];
        assert_eq!(run.window_bytes.end, end);
        assert!(row.contains(&run.bounds.y));
    }
}

fn clear_offscreen_preview(ghost: bool) {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal(&"short\n".repeat(200));
    v.set_config(
        v.config()
            .clone()
            .with(|c| c.max_off_viewport_measurements_per_frame = 1),
    );
    let wide = "x".repeat(600);
    if ghost {
        v.set_ghost_text(wide);
    } else {
        compose(&mut v, &wide, [0, 0], None, vec![]);
    }
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.current_scroll_limits().0 > 1000.);
    v.set_scroll(1000., 2000.);
    assert!(
        v.prepare_frame(bounds(), &mut cache)
            .row_height(0)
            .is_none()
    );
    if ghost {
        v.set_ghost_text("");
    } else {
        v.ime_set_preedit(None).unwrap();
    }
    let f = v.prepare_frame(bounds(), &mut cache);
    assert!(f.row_height(0).is_none());
    assert_eq!(f.scroll_limits().0, 0.);
    assert_eq!(f.scroll_offset().0, 0.);
    assert_eq!(f.offscreen_measurements(), 1);
}

#[test]
fn offscreen_ghost_clear_retires_width() {
    clear_offscreen_preview(true);
}

#[test]
fn offscreen_preedit_cancel_retires_width() {
    clear_offscreen_preview(false);
}

#[test]
fn gutter_drag_clamps_to_document_ends_while_clicks_stay_strict() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal("a\nb");
    let owner = v.fresh_band_owner();
    let band = BlockBand::new(BlockId::new(1), owner, BlockPlacement::DocumentEnd, 24.).unwrap();
    assert!(v.upsert_block_band(band));
    let f = v.prepare_frame(bounds(), &mut cache);
    let x = f.regions().line_number_rect.x + 4.;
    let y = [0, 1].map(|i| f.line_screen_y_range(i).unwrap().start + 3.);
    let reserved = f.bands()[0].rect().y + 3.;
    assert!(matches!(f.hit_test([x, 160.]), EditorViewHit::Outside));
    for (i, target, head) in [(0, 160., 3), (1, -40., 0)] {
        v.pointer_down([x, y[i]], 1, EditorModifiers::default(), 0, &mut cache);
        let initial = v.selection().primary();
        v.pointer_move([x, reserved], &mut cache);
        assert_eq!(v.selection().primary(), initial);
        v.pointer_move([x, target], &mut cache);
        v.pointer_up();
        let sel = v.selection().primary();
        assert_eq!(sel.range(), 0..3);
        assert_eq!(sel.head, head);
    }
}

#[test]
fn temporary_splice_does_not_become_a_user_fold() {
    let mut v = horizontal("a\nb");
    compose(&mut v, "X", [1, 1], Some(Utf16Range::new(1, 2)), vec![]);
    assert!(!v.toggle_fold_at(0));
    assert!(v.active_preedit().is_some());
    v.ime_set_preedit(None).unwrap();
    assert!(!v.toggle_fold_at(0));

    // An overlapping user fold remains toggleable with its original extent.
    let mut v = horizontal("a\nb\nc");
    v.toggle_fold_range(FoldRange::new(0, 2));
    compose(&mut v, "X", [1, 1], Some(Utf16Range::new(1, 2)), vec![]);
    assert!(v.toggle_fold_at(0));
    assert!(v.active_preedit().is_none());
    assert!(!v.toggle_fold_at(0));
}

#[test]
fn suffix_owner_updates_recompute_spliced_tab_columns() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let doc = format!("a\n{}\t{}", "b".repeat(510), "c".repeat(3000));
    for incremental in [false, true] {
        let mut v = horizontal(&doc);
        compose(&mut v, "X", [1, 1], Some(Utf16Range::new(1, 2)), vec![]);
        let owner = v.fresh_band_owner();
        for (label, spaces) in [(false, 4), (true, 3), (false, 4)] {
            let mut marks = RangeSetBuilder::new();
            if label {
                marks.add_point(
                    3,
                    Decoration::inlay(
                        "Z",
                        palette_color(Color::WHITE),
                        palette_color(Color::BLACK),
                    ),
                );
            }
            if incremental {
                v.set_owner_inline_line(owner, 1, marks.build(), false);
            } else {
                v.set_owner_decorations(owner, marks.build());
            }
            let f = v.prepare_frame(Rect::new(0., 0., 12000., 80.), &mut cache);
            let tab = f
                .display_map()
                .paragraphs()
                .flat_map(|(_, m, _, _)| m.runs())
                .find(|r| r.kind() == TransformKind::Tab)
                .unwrap();
            assert_eq!(tab.display().len(), spaces);
        }
    }
}

#[test]
fn rtl_base_continuation_includes_last_line_alignment() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal(&"b".repeat(3000));
    let mark = format!("א{}\nz", "a".repeat(508));
    compose(&mut v, &mark, [0, 0], None, vec![]);
    let f = v.prepare_frame(Rect::new(0., 0., 12000., 120.), &mut cache);
    let mut parts = f.display_map().paragraphs();
    let (_, map, p, origin) = parts.next().unwrap();
    assert_eq!(map.text(), Some(mark.as_str()));
    let tail = p.selection_bounds(511..512).unwrap().translated(origin);
    let next = parts.next().unwrap().3;
    assert!(tail.x > origin[0] + p.last_line_advance());
    assert_eq!(next[1], tail.y);
    assert!(
        (next[0] - tail.x - tail.width).abs() < 0.01,
        "{next:?} {tail:?}"
    );
}

#[test]
fn mark_ending_in_a_hard_break_follows_the_downstream_caret_within_a_paragraph() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for limit in [512, 1] {
        let mut v = horizontal("b");
        v.set_config(v.config().clone().with(|c| c.projection.max_runs = limit));
        compose(&mut v, "x\n", [2, 2], None, vec![]);
        let f = v.prepare_frame(bounds(), &mut cache);
        let caret = f.primary_caret().unwrap();
        assert!(caret.y > f.line_screen_y_range(0).unwrap().start);
        let row = caret.y..caret.y + caret.height;
        let sel = v.a11y_selection().unwrap();
        assert_eq!(sel.anchor, sel.focus);
        let mut owner = None;
        v.visit_a11y_runs(&mut |r| {
            if r.run_key() == sel.focus.0 {
                owner = Some((r.run().bytes.clone(), r.run().bounds.y));
            }
        });
        let (bytes, y) = owner.unwrap();
        assert_eq!((bytes, sel.focus.1), (2..3, 0));
        assert!(row.contains(&y));
        let a = v.project_windowed_a11y(&mut cache);
        assert_eq!(a.anchor_run_index(), a.focus_run_index());
        let run = &a.runs()[a.focus_run_index().unwrap()];
        assert_eq!((run.window_bytes.clone(), run.visual_line), (2..3, 1));
        assert!(row.contains(&run.bounds.y));
    }
}

#[test]
fn folding_a_pending_preview_retires_its_horizontal_extent() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal("a\nb\nc");
    compose(
        &mut v,
        &"x".repeat(600),
        [0, 0],
        Some(Utf16Range::new(2, 2)),
        vec![],
    );
    assert!(v.prepare_frame(bounds(), &mut cache).scroll_limits().0 > 1000.);
    v.toggle_fold_range(FoldRange::new(0, 1));
    assert!(v.active_preedit().is_none());
    assert_eq!(v.prepare_frame(bounds(), &mut cache).scroll_limits().0, 0.);
    assert!(v.toggle_fold_at(0));
    assert_eq!(v.prepare_frame(bounds(), &mut cache).scroll_limits().0, 0.);
}

#[test]
fn offscreen_multiline_clear_restores_height_bands_and_reading_anchor() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (len, ghost) in [(5, false), (3000, true)] {
        let mut v = horizontal(&format!("{}\n{}", "a".repeat(len), "short\n".repeat(200)));
        v.set_config(
            v.config()
                .clone()
                .with(|c| c.max_off_viewport_measurements_per_frame = 1),
        );
        let owner = v.fresh_band_owner();
        let band =
            BlockBand::new(BlockId::new(1), owner, BlockPlacement::AfterLine(0), 24.).unwrap();
        assert!(v.upsert_block_band(band));
        let limit = v.prepare_frame(bounds(), &mut cache).scroll_limits().1;
        let base = v.row_height_breakdown(0).unwrap();
        if ghost {
            v.set_ghost_text("x\n");
        } else {
            compose(&mut v, "x\n", [0, 0], None, vec![]);
        }
        assert!(v.prepare_frame(bounds(), &mut cache).scroll_limits().1 > limit);
        v.set_scroll(0., 2000.);
        let f = v.prepare_frame(bounds(), &mut cache);
        let top = f.first_visible_line().unwrap();
        let range = f.line_screen_y_range(top).unwrap();
        assert!(f.row_height(0).is_none());
        if ghost {
            v.set_ghost_text("");
        } else {
            v.ime_set_preedit(None).unwrap();
        }
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.first_visible_line(), Some(top));
        assert_eq!(f.line_screen_y_range(top), Some(range));
        assert_eq!(f.offscreen_measurements(), 1);
        assert_eq!(f.scroll_limits().1, limit);
        let row = v.row_height_breakdown(0).unwrap();
        assert_eq!(row.natural_content(), base.natural_content());
        assert_eq!(row.total_f64(), base.natural_content_f64() + 24.);
    }
}

#[test]
fn gutter_drag_crosses_edge_bands_only_outside_the_viewport() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal("a\nb");
    let owner = v.fresh_band_owner();
    for (i, placement) in [BlockPlacement::DocumentStart, BlockPlacement::DocumentEnd]
        .into_iter()
        .enumerate()
    {
        assert!(v.upsert_block_band(
            BlockBand::new(BlockId::new(i as u64), owner, placement, 24.).unwrap()
        ));
    }
    v.prepare_frame(bounds(), &mut cache);
    let rect = Rect::new(0., 0., 680., v.intrinsic_document_height() as f32);
    let f = v.prepare_frame(rect, &mut cache);
    let x = f.regions().line_number_rect.x + 4.;
    let y = [0, 1].map(|i| f.line_screen_y_range(i).unwrap().start + 3.);
    for (i, reserved, target, head) in [
        (1, 12., -40., 0),
        (0, rect.height - 12., rect.height + 40., 3),
    ] {
        v.pointer_down([x, y[i]], 1, EditorModifiers::default(), 0, &mut cache);
        let initial = v.selection().primary();
        v.pointer_move([x, reserved], &mut cache);
        assert_eq!(v.selection().primary(), initial);
        v.pointer_move([x, target], &mut cache);
        v.pointer_up();
        let sel = v.selection().primary();
        assert_eq!(sel.range(), 0..3);
        assert_eq!(sel.head, head);
    }
}

#[test]
fn nested_manual_fold_is_toggleable_during_a_temporary_splice() {
    let mut v = horizontal("a\nb\nc\nd\ne");
    v.toggle_fold_range(FoldRange::new(1, 3));
    v.toggle_fold_range(FoldRange::new(0, 4));
    compose(&mut v, "X", [1, 1], Some(Utf16Range::new(3, 4)), vec![]);
    assert!(v.toggle_fold_at(1));
    assert!(v.active_preedit().is_none());
    assert!(v.row_height_breakdown(1).is_none());
    assert!(v.toggle_fold_at(0));
    assert!(v.row_height_breakdown(2).is_some());
    assert!(!v.toggle_fold_at(1));
}
