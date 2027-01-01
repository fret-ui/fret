use super::*;
use BlockPlacement::*;
#[test]
fn dense_row_and_folded_stack_seek_directly_and_split_without_rebuilds() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for folded in [false, true] {
        let mut v = EditorView::from_text(&"a\n".repeat(100_000));
        v.prepare_frame(bounds(), &mut cache);
        if folded {
            v.toggle_fold_range(FoldRange::new(0, 99_999));
        }
        let bands = (0..100_000)
            .map(|i| {
                band(i, 4, BeforeLine(if folded { i as usize } else { 0 }), 20.)
                    .with_hide_when_folded(false)
            })
            .collect();
        assert!(v.replace_owner_bands(BlockOwnerId::new(4), bands));
        assert!(v.upsert_block_band(band(77, 4, BeforeLine(0), 21.)));
        assert!(v.remove_block_band(BlockId::new(78)));
        for y in [0., 1_000_000., 1_999_200.] {
            v.set_scroll(0., y);
            let f = v.prepare_frame(bounds(), &mut cache);
            assert!((30..=31).contains(&f.bands().len()));
            assert!(f.telemetry().visited_bands() <= 80);
            assert_eq!(f.telemetry().extent_rebuilds(), 0);
        }
        let mut scroll = || {
            for y in [502_000., 502_040., 502_060.] {
                v.set_scroll(0., y);
                v.prepare_frame(bounds(), &mut cache);
            }
        };
        scroll();
        assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
        if !folded {
            let before = v.viewport().extents().line_height(0);
            let eof = v.rope().len_bytes();
            v.set_selection(SelectionSet::single(SelectionRange::caret(eof)));
            v.paste("z", 0).unwrap();
            v.toggle_fold_range(FoldRange::new(90_000, 90_010));
            assert_eq!(v.viewport().extents().line_height(0), before);
            assert_eq!(
                v.prepare_frame(bounds(), &mut cache)
                    .telemetry()
                    .extent_rebuilds(),
                0
            );
        }
    }
}
#[test]
fn active_preedit_scroll_and_sparse_point_churn_allocate_nothing_when_warm() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut draw = DrawList::new();
    let mut v = EditorView::from_text(&"abc\n".repeat(100_000));
    assert_eq!(
        v.prepare_frame(bounds(), &mut cache)
            .telemetry()
            .extent_rebuilds(),
        0
    );
    for i in 0..2500 {
        assert!(v.upsert_block_band(padding(i, i as usize + 100, 12.)));
    }
    let eof = v.rope().len_bytes();
    v.set_selection(SelectionSet::single(SelectionRange::caret(eof)));
    v.paste("X", 0).unwrap();
    v.toggle_fold_range(FoldRange::new(80_000, 80_010));
    v.set_selection(SelectionSet::default());
    v.ime_begin_or_update(ActivePreedit::new(0, "输入", 0..3))
        .unwrap();
    let mut scroll = || {
        for y in [0., 10., 20., 40., 60., 30., 10.] {
            v.set_scroll(0., y);
            draw.clear();
            v.paint(bounds(), 1., &mut cache, &mut draw);
            assert_eq!(v.snapshot().telemetry().extent_rebuilds(), 0);
            assert!(v.active_preedit().is_some());
        }
    };
    scroll();
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
    for i in 0..2500 {
        assert!(v.remove_block_band(BlockId::new(i)));
    }
    assert_eq!(
        v.prepare_frame(bounds(), &mut cache)
            .telemetry()
            .extent_rebuilds(),
        0
    );
}
#[test]
fn fractional_alignment_has_one_boundary_and_spacer_identity_is_disjoint() {
    let mut v = EditorView::from_text(&"x\n".repeat(100));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    let bands = (0..10_000)
        .map(|i| {
            if i % 2 == 0 {
                padding(i, 0, 0.1)
            } else {
                band(i, 1, BeforeLine(0), 0.1)
            }
        })
        .collect();
    assert!(v.replace_owner_bands(BlockOwnerId::new(1), bands));
    let expected = f64::from(0.1_f32) * 10_000.;
    v.set_scroll(0., expected - 100.);
    let f = v.prepare_frame(bounds(), &mut cache);
    let last = f.bands().last().unwrap().rect();
    assert_eq!(last.y + last.height, f.primary_caret().unwrap().y);
    assert_eq!(last.y + last.height, bounds().y + 100.);
    assert!(v.upsert_block_band(band(u64::MAX, 7, BeforeLine(0), 8.)));
    assert!(v.set_block_spacers(vec![BlockSpacer::new(0, 2.).unwrap()]));
    assert!(v.remove_block_band(BlockId::new(u64::MAX)));
    assert!(v.upsert_block_band(padding(20_000, 1, f32::MAX * 0.75)));
    assert!(!v.upsert_block_band(padding(20_001, 1, f32::MAX * 0.75)));
    assert!(v.remove_block_band(BlockId::new(20_000)));
    assert!(!v.remove_block_band(BlockId::new(20_001)));
}
#[test]
fn logical_line_survival_column_zero_and_empty_line_endings() {
    for (s, from, to, text, expected) in [
        ("a\nabc", 2, 3, "A", Some(1)),
        ("a\nabc", 2, 3, "", Some(1)),
        ("a\nabc\n", 2, 5, "", Some(1)),
        ("a\nabc\n", 2, 6, "", None),
        ("a\nabc", 1, 2, "", Some(0)),
        ("a\nabc", 2, 2, "xyz\n", Some(2)),
    ] {
        let mut v = EditorView::from_text(s);
        assert!(v.upsert_block_band(padding(4, 1, 12.)));
        let c = ChangeSet::from_edits(s.len(), [TextEdit::replace(from, to, text)]).unwrap();
        v.apply_change_set(&c, SelectionSet::default(), 0, HistoryGroupKind::Isolated)
            .unwrap();
        assert_eq!(
            v.block_bands(BlockOwnerId::new(1))
                .next()
                .map(|b| b.placement()),
            expected.map(BeforeLine)
        );
    }
    let mut v = EditorView::from_text("a\n\n\nb\n");
    for i in 0..5 {
        assert!(v.upsert_block_band(padding(i, i as usize, 10.)));
    }
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for eol in [LineEnding::CrLf, LineEnding::Lf] {
        v.status_command(EditorStatusCommand::SetEol(eol), 0, &mut cache)
            .unwrap();
        assert!(
            v.block_bands(BlockOwnerId::new(1))
                .enumerate()
                .all(|(i, b)| b.placement() == BeforeLine(i))
        );
        assert_eq!(v.prepare_frame(bounds(), &mut cache).bands().len(), 5);
    }
}
#[test]
fn trailing_readable_line_and_tall_band_anchor_report_effective_shift() {
    let mut v = EditorView::from_text(&"abc\n".repeat(100));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.upsert_block_band(band(1, 2, AfterLine(1), 50.)));
    let y = v.viewport().extents().line_offset(2) - 30.;
    v.set_scroll(0., y);
    let before = v
        .prepare_frame(bounds(), &mut cache)
        .byte_rect(8, VisualAffinity::Downstream)
        .unwrap()
        .y;
    assert!(v.upsert_block_band(band(1, 2, AfterLine(1), 80.)));
    v.record_alignment_rounds(3);
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.telemetry().alignment_rounds(), 3);
    assert_eq!(f.telemetry().anchor_compensation_px(), 30.);
    assert_eq!(
        f.byte_rect(8, VisualAffinity::Downstream).unwrap().y,
        before
    );
    assert_eq!(
        v.prepare_frame(bounds(), &mut cache)
            .telemetry()
            .alignment_rounds(),
        0
    );
    assert!(v.upsert_block_band(band(3, 2, BeforeLine(4), 1200.)));
    v.set_scroll(0., v.viewport().extents().line_offset(4) + 230.);
    let rect = v.prepare_frame(bounds(), &mut cache).bands()[0].rect();
    assert!(v.upsert_block_band(padding(5, 4, 28.).with_order(-2)));
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.bands()[0].rect(), rect);
    assert_eq!(f.telemetry().anchor_compensation_px(), 28.);
}

#[test]
fn folded_header_keeps_projected_content_and_document_end_after_edit() {
    let mut v = EditorView::from_text("abc\nb\nc");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    v.upsert_block_band(band(1, 1, BeforeLine(1), 45.).with_hide_when_folded(false));
    v.upsert_block_band(band(2, 1, DocumentEnd, 7.));
    v.toggle_fold_range(FoldRange::new(0, 2));
    let h = v.viewport().extents().default_line_height();
    assert_eq!(v.viewport().extents().line_height(0), h + 52.);
    v.set_selection(SelectionSet::single(SelectionRange::caret(1)));
    v.paste("x", 0).unwrap();
    assert_eq!(v.viewport().extents().line_height(0), h + 52.);
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.bands().len(), 2);
    assert_eq!(f.row_height(0).unwrap().content_bands_after(), 7.);
    v.toggle_fold_range(FoldRange::new(0, 2));
    assert_eq!(v.viewport().extents().line_height(2), h + 7.);
}

#[test]
fn dispersed_rows_stream_prefixes_without_allocation() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut costs = [0; 2];
    for (cost, count) in costs.iter_mut().zip([1000, 100_000]) {
        let mut v = EditorView::from_text(&"x\n".repeat(count));
        v.prepare_frame(bounds(), &mut cache);
        assert!(v.replace_owner_bands(
            BlockOwnerId::new(1),
            (0..count).map(|l| padding(l as u64, l, 3.)).collect()
        ));
        let y = v.viewport().extents().line_offset(count / 2);
        let mut scroll = || {
            for offset in [y, y + 30., y + 60.] {
                v.set_scroll(0., offset);
                let f = v.prepare_frame(bounds(), &mut cache);
                *cost = (*cost).max(f.telemetry().extent_visits());
                assert!(f.bands().len() > 15);
            }
        };
        scroll();
        scroll();
        assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
    }
    assert!(
        costs[0] > 0 && costs[1] <= costs[0] + 96 && costs[1] < 300,
        "{costs:?}"
    );
}
#[test]
fn dense_suffix_moves_as_one_stack() {
    let mut v = EditorView::from_text(&"x\n".repeat(1000));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    assert!(v.replace_owner_bands(
        BlockOwnerId::new(1),
        (0..100_000).map(|i| padding(i, 999, 3.)).collect()
    ));
    v.set_scroll(0., v.viewport().extents().line_offset(999) + 600.);
    for (edit, line) in [
        (TextEdit::insert(0, "x\n"), 1000),
        (TextEdit::delete(0, 2), 999),
    ] {
        v.apply_change_set(
            &ChangeSet::from_edits(v.rope().len_bytes(), [edit]).unwrap(),
            SelectionSet::default(),
            0,
            HistoryGroupKind::Isolated,
        )
        .unwrap();
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.telemetry().migrated_bands(), 0);
        assert_eq!(f.telemetry().reprojected_rows(), 1);
        assert_eq!(f.bands()[0].band().placement(), BeforeLine(line));
        assert_eq!(f.bands()[0].band().id(), BlockId::new(200));
        assert!(
            v.block_bands(BlockOwnerId::new(1))
                .all(|b| b.placement() == BeforeLine(line))
        );
    }
    assert!(v.remove_block_band(BlockId::new(77)));
}
#[test]
fn huge_band_clips_before_narrowing() {
    let mut v = EditorView::from_text(&"x\n".repeat(100));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let h = 33554432.;
    assert!(v.upsert_block_band(padding(1, 1, h)));
    v.prepare_frame(bounds(), &mut cache);
    let y = v.viewport().extents().line_offset(1);
    for (offset, top, height) in [(y - 1., 1., 599.), (y + f64::from(h) - 1., 0., 1.)] {
        v.set_scroll(0., offset);
        let f = v.prepare_frame(bounds(), &mut cache);
        let rect = f.bands()[0].clipped_rect();
        assert_eq!((rect.y, rect.height), (bounds().y + top, height));
        assert_eq!(
            f.hit_test([rect.x + 10., rect.y + 0.5]),
            EditorViewHit::Outside
        );
    }
}
#[test]
fn explicit_baseline_measurements_survive_default_changes_and_churn() {
    let mut e = LineExtentIndex::new(20.);
    e.set_line_height(0, 30.);
    e.set_default_line_height(30.);
    e.set_default_line_height(40.);
    assert_eq!(e.line_height(0), 30.);
    e.clear_line_height(0);
    assert_eq!(e.line_height(0), 40.);
    for i in 2..18 {
        e.set_line_height(i, 21.);
    }
    let mut churn = || {
        for l in [0, 1] {
            e.set_line_height(l, 22.);
            e.clear_line_height(l);
        }
    };
    churn();
    assert_eq!(allocation_counter::measure(churn).bytes_total, 0);
}
#[test]
fn deferred_wrap_measurements_anchor_current_scroll_jump() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = format!(
        "{}{}\n{}",
        "x\n".repeat(80),
        "界 ".repeat(20000),
        "y\n".repeat(160)
    );
    let mut v = EditorView::new(
        &text,
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.max_off_viewport_measurements_per_frame = 1;
        }),
        EditorTheme::dark(),
    );
    v.prepare_frame(bounds(), &mut cache);
    v.set_scroll(0., v.viewport().extents().line_offset(80));
    assert!(v.prepare_frame(bounds(), &mut cache).pending_measurements() > 2);
    for line in [120, 20] {
        let before = v.viewport().extents().line_height(80);
        let y = v.viewport().extents().line_offset(line) + 3.;
        v.set_scroll(0., y);
        let f = v.prepare_frame(bounds(), &mut cache);
        assert_eq!(f.offscreen_measurements(), 1);
        assert_ne!(v.viewport().extents().line_height(80), before);
        assert_eq!(
            v.scroll_offset().1,
            v.viewport().extents().line_offset(line) + 3.
        );
    }
}

#[test]
fn multi_hunk_join_merges_shifted_and_stationary_sources() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for first in [1, 2] {
        let mut v = EditorView::from_text("a\nb\nc");
        for id in [1, 2] {
            assert!(v.upsert_block_band(band(id, id, BeforeLine(id as usize), 12.)));
        }
        let changes =
            ChangeSet::from_edits(5, [TextEdit::insert(0, "\n"), TextEdit::delete(3, 4)]).unwrap();
        v.apply_change_set(
            &changes,
            SelectionSet::default(),
            0,
            HistoryGroupKind::Isolated,
        )
        .unwrap();
        for step in 0..3 {
            if step == 1 {
                assert!(v.undo().unwrap());
            }
            if step == 2 {
                assert!(v.redo().unwrap());
            }
            let line = if step == 1 { 1 } else { 2 };
            let f = v.prepare_frame(bounds(), &mut cache);
            assert_eq!(f.bands().len(), 2);
            assert_eq!(f.row_height(line).unwrap().content_bands_before(), 24.);
            for id in [1, 2] {
                assert_eq!(
                    v.block_bands(BlockOwnerId::new(id))
                        .next()
                        .unwrap()
                        .placement(),
                    BeforeLine(line)
                );
            }
        }
        assert!(v.remove_block_band(BlockId::new(first)));
        let remaining = v.prepare_frame(bounds(), &mut cache).bands();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].band().id(), BlockId::new(3 - first));
        assert!(v.remove_block_band(BlockId::new(3 - first)));
        assert!(v.prepare_frame(bounds(), &mut cache).bands().is_empty());
    }
}

#[test]
fn multi_hunk_shift_into_document_end_row_merges_without_panic() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for first in [1u64, 2] {
        let mut v = EditorView::from_text("a\nb\nc");
        assert!(v.upsert_block_band(band(1, 1, BeforeLine(1), 10.)));
        assert!(v.upsert_block_band(band(2, 2, DocumentEnd, 14.)));
        let h = f64::from(v.viewport().extents().default_line_height());
        v.prepare_frame(bounds(), &mut cache);
        let changes =
            ChangeSet::from_edits(5, [TextEdit::insert(0, "\n"), TextEdit::delete(3, 4)]).unwrap();
        v.apply_change_set(
            &changes,
            SelectionSet::default(),
            0,
            HistoryGroupKind::Isolated,
        )
        .unwrap();
        assert_eq!(v.rope().to_string(), "\na\nbc");
        for (step, line) in [(0usize, 2usize), (1, 1), (2, 2)] {
            let f = v.prepare_frame(bounds(), &mut cache);
            assert_eq!(f.bands().len(), 2);
            if line == 2 {
                let row = f.row_height(2).unwrap();
                assert_eq!(row.content_bands_before(), 10.);
                assert_eq!(row.content_bands_after(), 14.);
            }
            assert_eq!(v.viewport().extents().total_height(3), 3. * h + 24.);
            assert_eq!(
                v.block_bands(BlockOwnerId::new(1))
                    .next()
                    .unwrap()
                    .placement(),
                BeforeLine(line)
            );
            assert_eq!(
                v.block_bands(BlockOwnerId::new(2))
                    .next()
                    .unwrap()
                    .placement(),
                DocumentEnd
            );
            if step == 0 {
                assert!(v.undo().unwrap());
            } else if step == 1 {
                assert!(v.redo().unwrap());
            }
        }
        assert!(v.remove_block_band(BlockId::new(first)));
        let remaining = v.prepare_frame(bounds(), &mut cache).bands();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].band().id(), BlockId::new(3 - first));
        let left_height = if first == 1 { 14. } else { 10. };
        assert_eq!(v.viewport().extents().total_height(3), 3. * h + left_height);
        assert!(v.remove_block_band(BlockId::new(3 - first)));
        assert!(v.prepare_frame(bounds(), &mut cache).bands().is_empty());
        assert_eq!(v.viewport().extents().total_height(3), 3. * h);
    }

    // Target last line has both a deleted BeforeLine band and surviving DocumentEnd.
    let mut v = EditorView::from_text("a\nb\nc\n");
    assert!(v.upsert_block_band(band(1, 1, BeforeLine(1), 10.)));
    assert!(v.upsert_block_band(band(2, 2, BeforeLine(2), 12.)));
    assert!(v.upsert_block_band(band(3, 3, DocumentEnd, 14.)));
    let h = f64::from(v.viewport().extents().default_line_height());
    v.prepare_frame(bounds(), &mut cache);
    let changes =
        ChangeSet::from_edits(6, [TextEdit::insert(0, "\n"), TextEdit::delete(4, 6)]).unwrap();
    v.apply_change_set(
        &changes,
        SelectionSet::default(),
        0,
        HistoryGroupKind::Isolated,
    )
    .unwrap();
    assert_eq!(v.rope().to_string(), "\na\nb\n");
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.bands().len(), 2);
    assert_eq!(v.viewport().extents().total_height(4), 4. * h + 24.);
}

#[test]
fn shifted_edited_offscreen_stack_restores_extents_and_anchor() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::from_text(&"abc\n".repeat(300));
    assert!(v.upsert_block_band(padding(1, 100, 90.)));
    v.prepare_frame(bounds(), &mut cache);
    let h = f64::from(v.viewport().extents().default_line_height());
    v.set_scroll(0., v.viewport().extents().line_offset(200) + 7.);
    v.prepare_frame(bounds(), &mut cache);
    let changes = ChangeSet::from_edits(
        1200,
        [TextEdit::insert(0, "\n"), TextEdit::replace(401, 402, "X")],
    )
    .unwrap();
    v.apply_change_set(
        &changes,
        SelectionSet::default(),
        0,
        HistoryGroupKind::Isolated,
    )
    .unwrap();
    let e = v.viewport().extents();
    assert_eq!(e.line_offset(101), 101. * h);
    assert_eq!(e.line_offset(102), 102. * h + 90.);
    assert_eq!(e.total_height(302), 302. * h + 90.);
    assert_eq!(e.line_at_offset(102. * h + 89., 302), 101);
    assert_eq!(e.line_at_offset(102. * h + 90., 302), 102);
    assert_eq!(v.scroll_offset().1, 201. * h + 97.);
    assert!(v.prepare_frame(bounds(), &mut cache).bands().is_empty());
    assert_eq!(v.scroll_offset().1, 201. * h + 97.);
}

#[test]
fn first_visible_wrap_preserves_after_line_band_pixel_in_both_directions() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut lines = vec!["abc"; 400];
    let long = "hello world ".repeat(90);
    lines[100] = &long;
    lines[230] = &long;
    let mut v = EditorView::new(
        &lines.join("\n"),
        EditorViewConfig::default().with(|c| c.word_wrap = true),
        EditorTheme::dark(),
    );
    for line in [100, 230] {
        assert!(v.upsert_block_band(band(line as u64, 1, AfterLine(line), 1600.)));
    }
    v.prepare_frame(bounds(), &mut cache);
    let h = v.viewport().extents().default_line_height();
    for line in [230, 100] {
        let top = v.viewport().extents().line_offset(line);
        v.set_scroll(0., top + f64::from(h) + 200.);
        for _ in 0..3 {
            let f = v.prepare_frame(bounds(), &mut cache);
            let natural = f.row_height(line).unwrap().natural_content();
            assert!(natural > h);
            assert_eq!(f.pending_measurements(), 0);
            assert_eq!(f.bands()[0].rect().y, bounds().y - 200.);
            assert_eq!(f.scroll_offset().1, top + f64::from(natural) + 200.);
        }
    }
}
