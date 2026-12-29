#![cfg(feature = "editor-view")]
#![forbid(unsafe_code)]
use fret_core::{WakeDemand, text::TextLayoutCache};
use fret_editor::*;
use fret_editor_diff::*;
use fret_render::{DrawList, Rect};

fn panes() -> [Rect; 2] {
    [
        Rect::new(0., 0., 630., 500.),
        Rect::new(630., 0., 580., 500.),
    ]
}
fn y(v: &EditorView, line: usize) -> f32 {
    v.snapshot()
        .byte_rect(
            v.rope().line_start_byte(line).unwrap(),
            VisualAffinity::Downstream,
        )
        .unwrap()
        .y
}
fn attach(l: &mut EditorView, r: &mut EditorView) -> SideBySideDiffCoordinator {
    let doc = diff(l.rope(), r.rope(), DiffOptions::default());
    assert!(!doc.was_truncated());
    SideBySideDiffCoordinator::attach(doc, l, r).unwrap()
}
#[test]
fn resident_scroll() {
    // Move one line across a unique anchor in each block to create thousands
    // of real diff reservations before the measured scroll window.
    let mut left = String::new();
    let mut right = String::new();
    for i in 0..2_500 {
        let unchanged = format!("{}fn anchor_{i}() {{}}\n", "let i = 1;\n".repeat(17));
        left.push_str(&format!("old_{i}\n{unchanged}end_{i}\n"));
        right.push_str(&format!("{unchanged}new_{i}\nend_{i}\n"));
    }
    let head = "let i = 1;\n".repeat(5);
    let tail = "let i = 1;\n".repeat(49_990);
    let mut l = EditorView::from_text(&format!("{left}{head}a\nb\nc\nd\n{tail}done"));
    let mut r = EditorView::from_text(&format!("{right}{head}inserted\na\nb\nc\n{tail}done"));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut draw = DrawList::new();
    for v in [&mut l, &mut r] {
        assert_eq!(v.rope().line_count(), 100_000);
        while v.advance_background_work(StepBudget::UNLIMITED) {}
    }
    let mut pair = attach(&mut l, &mut r);
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let reservations = l.block_bands(pair.owner()).count() + r.block_bands(pair.owner()).count();
    eprintln!("diff reservations: {reservations}");
    assert!(reservations > 1000);
    let origin = l.viewport().extents().line_offset(50000);
    let mut peak = 0;
    let mut cycle = || {
        for delta in [0., 24., 52., 96., 62., 8.] {
            l.set_scroll(0., origin + delta);
            draw.clear();
            let rounds = pair
                .prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
                .unwrap();
            assert_eq!(rounds, 0);
            assert_eq!(y(&l, 50005), y(&r, 50006));
            assert_eq!(y(&l, 50010), y(&r, 50010));
            for (v, bounds) in [(&l, panes()[0]), (&r, panes()[1])] {
                v.paint_prepared(bounds, 1., &mut draw);
                let t = v.snapshot().telemetry();
                peak = peak.max(t.visited_bands());
                assert!(t.visited_bands() <= 80);
                assert_eq!(t.extent_rebuilds(), 0);
                assert_eq!(t.alignment_rounds(), 0);
                assert_eq!(v.wake_demand(0), WakeDemand::Parked);
            }
            assert!(draw.commands().iter().any(|c|matches!(c,fret_render::DrawCmd::SdfQuad {fill,..} if *fill==DiffTheme::dark().hatch)));
        }
    };
    cycle();
    let alloc = allocation_counter::measure(cycle);
    eprintln!("resident scroll: {alloc:?}, peak band visits {peak}");
    assert_eq!(alloc.bytes_total, 0);
    assert!(peak > 0);
    let owner = pair.owner();
    pair.detach(&mut l, &mut r);
    for v in [&mut l, &mut r] {
        assert_eq!(v.block_bands(owner).count(), 0);
        assert!(
            v.prepare_frame(panes()[0], &mut cache)
                .overview_markers()
                .is_empty()
        )
    }
}
#[test]
fn wraps_leading_content_and_folds() {
    let tail = "next\n".repeat(80);
    let make = |s: &str| {
        EditorView::new(
            s,
            EditorViewConfig::default().with(|c| c.word_wrap = true),
            EditorTheme::dark(),
        )
    };
    let mut l = make(&format!("root\n{}\na\nb\n{tail}", "word ".repeat(38)));
    let mut r = make(&format!("root\nshort\na\nb\n{tail}"));
    let other = BlockOwnerId::new(5);
    assert!(r.upsert_block_band(
        BlockBand::new(BlockId::new(10), other, BlockPlacement::BeforeLine(1), 17.).unwrap()
    ));
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for folded in [false, true, false] {
        if folded != l.viewport().folds().is_line_hidden(2) {
            l.toggle_fold_range(FoldRange::new(1, 3))
        }
        let mut baseline = None;
        for i in 0..8 {
            r.set_scroll(0., 11.);
            let rounds = pair
                .prepare_frame(DiffPane::Right, &mut l, &mut r, panes(), &mut cache)
                .unwrap();
            assert!(rounds <= 2);
            if i > 0 {
                assert_eq!(rounds, 0)
            }
            assert_eq!(l.snapshot().telemetry().alignment_rounds(), rounds);
            // The leading band belongs inside the group. With no spare
            // pixels on the longer side its text begins at the group top.
            assert_eq!(y(&l, 1) + 17., y(&r, 1));
            assert_eq!(
                l.viewport().extents().line_offset(1),
                r.viewport().extents().line_offset(1)
            );
            assert_eq!(
                l.row_height_breakdown(1).unwrap().intrinsic_height_f64(),
                r.row_height_breakdown(1).unwrap().total_f64()
            );
            for line in [4, 5] {
                assert_eq!(y(&l, line), y(&r, line), "{folded} {line}")
            }
            assert_eq!(*baseline.get_or_insert(y(&l, 4)), y(&l, 4));
            if !folded {
                assert!(
                    l.snapshot().row_height(1).unwrap().natural_content()
                        > r.snapshot().row_height(1).unwrap().natural_content()
                )
            }
        }
    }
    // With the leading content on the taller side, the shorter side has
    // enough slack to align both the group and the first text baseline.
    assert!(r.remove_block_band(BlockId::new(10)));
    assert!(l.upsert_block_band(
        BlockBand::new(BlockId::new(10), other, BlockPlacement::BeforeLine(1), 17.).unwrap()
    ));
    for _ in 0..4 {
        pair.prepare_frame(DiffPane::Right, &mut l, &mut r, panes(), &mut cache)
            .unwrap();
        for line in [1, 4, 5] {
            assert_eq!(y(&l, line), y(&r, line));
        }
    }
    assert!(r.upsert_block_band(
        BlockBand::new(BlockId::new(10), other, BlockPlacement::BeforeLine(1), 17.).unwrap()
    ));
    assert!(pair.detach(&mut l, &mut r));
    assert_eq!(l.block_bands(other).count(), 1);
    assert_eq!(r.block_bands(other).count(), 1);
}
fn commit(v: &mut EditorView, changes: &ChangeSet) {
    let outcome = v
        .apply_change_set_with_outcome(
            changes,
            SelectionSet::default(),
            0,
            EditOrigin::UserInput,
            HistoryPolicy::Record(HistoryGroupKind::Isolated),
        )
        .unwrap();
    assert!(matches!(outcome, TransactionOutcome::Committed(_)));
}
#[test]
fn inline_actions_and_native_text() {
    let a = "old()\nsame\nremoved\n";
    let b = "new()\nsame\n";
    let mut v = EditorView::from_text(b);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = panes()[0];
    let x = v.prepare_frame(bounds, &mut cache).regions().code_rect.x;
    let doc = diff(&Rope::from(a), v.rope(), DiffOptions::default());
    let mut base = EditorView::from_text(a);
    commit(
        &mut base,
        &doc.plan_accept_hunks(&[HunkId::new(1), HunkId::new(0)], doc.base(), v.rope())
            .unwrap(),
    );
    assert_eq!(base.rope(), b);
    assert!(base.undo().unwrap());
    assert_eq!(base.rope(), a);
    let mut inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    let owner = inline.owner();
    let mut draw = DrawList::new();
    v.paint(bounds, 1., &mut cache, &mut draw);
    let f = v.snapshot();
    assert_eq!(f.bands().len(), 2);
    for band in f.bands() {
        let rect = band.rect();
        assert!(draw.glyphs().iter().any(|g| g.x >= rect.x
            && g.x < rect.x + 100.
            && g.y >= rect.y
            && g.y < rect.y + rect.height));
    }
    assert_eq!(f.bands()[1].band().placement(), BlockPlacement::DocumentEnd);
    assert_eq!(f.bands()[0].rect().y + f.bands()[0].rect().height, y(&v, 0));
    assert_eq!(f.overlay_hits().len(), 4);
    assert!(!f.overview_markers().is_empty());
    let hits = f.overlay_hits().to_vec();
    let mut actions = Vec::new();
    for hit in hits {
        let rect = hit.bounds();
        let point = [rect.x + 2., rect.y + 2.];
        let before = v.selection().clone();
        let result = v.pointer_down(point, 1, EditorModifiers::default(), 0, &mut cache);
        assert_eq!(v.selection(), &before);
        actions.push(inline.action(result.overlay_action.unwrap()).unwrap());
    }
    assert!(actions.contains(&HunkAction::Accept(HunkId::new(0))));
    assert!(actions.contains(&HunkAction::Reject(HunkId::new(0))));
    v.set_selection(SelectionSet::single(SelectionRange::new(0, b.len())));
    v.prepare_frame(bounds, &mut cache);
    let ime = v.project_windowed_ime(&mut cache);
    assert_eq!(ime.window_text(), b);
    assert_eq!(&ime.window_text()[ime.selection_rope_bytes()], b);
    assert_eq!(v.project_windowed_a11y(&mut cache).ime().window_text(), b);
    let d = inline.document();
    let undo = d
        .plan_reject_hunk(HunkId::new(0), d.base(), v.rope())
        .unwrap();
    inline.detach(&mut v);
    assert_eq!(v.block_bands(owner).count(), 0);
    let f = v.prepare_frame(bounds, &mut cache);
    assert!(f.bands().is_empty() && f.overlay_hits().is_empty() && f.overview_markers().is_empty());
    assert_eq!(f.regions().code_rect.x, x);
    commit(&mut v, &undo);
    assert_eq!(v.rope(), "old()\nsame\n");
    assert!(v.undo().unwrap());
    assert_eq!(v.rope(), b);
}

#[test]
fn newly_measured_rows_settle_without_invalidating_other_heights() {
    let prefix = "start\n".repeat(150);
    let tail = "end\n".repeat(150);
    let make = |mid: &str| {
        EditorView::new(
            &format!("{prefix}{mid}\n{tail}"),
            EditorViewConfig::default().with(|c| c.word_wrap = true),
            EditorTheme::dark(),
        )
    };
    let mut l = make(&"long word ".repeat(22));
    let mut r = make("short");
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let top = l.viewport().extents().line_offset(147);
    let mut settled = None;
    for (i, scroll) in [top, 0., top, top + 12., top].into_iter().enumerate() {
        l.set_scroll(0., scroll);
        let rounds = pair
            .prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
            .unwrap();
        if i == 0 {
            assert!((1..=2).contains(&rounds))
        } else {
            assert_eq!(rounds, 0)
        }
        let h = l.viewport().extents().line_height(150);
        assert_eq!(*settled.get_or_insert(h), h);
        assert_eq!(h, r.viewport().extents().line_height(150));
        if scroll > 0. {
            assert_eq!(y(&l, 151), y(&r, 151))
        }
    }
    commit(
        &mut r,
        &ChangeSet::from_edits(
            pair.document().target().len_bytes(),
            [TextEdit::insert(0, "changed\n")],
        )
        .unwrap(),
    );
    assert_eq!(
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
        Err(DiffError::StaleSnapshot)
    );
    pair.detach(&mut l, &mut r);
}

#[test]
fn attachment_identity_fences_stale_actions_and_swapped_panes() {
    let mut target = EditorView::from_text("new\n");
    let mut other = EditorView::from_text("new\n");
    let base = Rope::from("old\n");
    let doc = diff(&base, target.rope(), DiffOptions::default());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut inline = UnifiedInlineDiffView::attach(doc.clone(), &mut target, &mut cache).unwrap();
    let action_id = OverlayActionId::new(inline.owner().get());
    assert!(inline.action_for(&target, action_id).is_some());
    let target_len = target.rope().len_bytes();
    let edit = ChangeSet::from_edits(target_len, [TextEdit::insert(0, "x")]).unwrap();
    commit(&mut target, &edit);
    assert!(inline.action_for(&target, action_id).is_none());
    assert!(!inline.detach(&mut other));
    assert!(inline.detach(&mut target));
    assert!(inline.action(action_id).is_none());

    let mut left = EditorView::from_text("a\nb\n");
    let mut right = EditorView::from_text("b\n");
    let mut pair = attach(&mut left, &mut right);
    let mut swapped_left = EditorView::from_text("a\n");
    let mut swapped_right = EditorView::from_text("b\n");
    assert_eq!(
        pair.prepare_frame(
            DiffPane::Left,
            &mut swapped_left,
            &mut swapped_right,
            panes(),
            &mut cache,
        ),
        Err(DiffError::StaleSnapshot)
    );
    assert!(!pair.detach(&mut swapped_left, &mut swapped_right));
    pair.prepare_frame(DiffPane::Left, &mut left, &mut right, panes(), &mut cache)
        .unwrap();
    assert!(!left.snapshot().overview_markers().is_empty());
    assert!(left.block_bands(pair.owner()).count() + right.block_bands(pair.owner()).count() > 0);
    assert!(pair.detach(&mut left, &mut right));
}

#[test]
fn inline_deleted_width_and_wrap_are_bounded_and_reversible() {
    let base = format!("{}\n", "wide".repeat(50_000));
    let doc = diff(
        &Rope::from(base.as_str()),
        &Rope::from(""),
        DiffOptions::default(),
    );
    let mut target = EditorView::from_text("");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut inline = UnifiedInlineDiffView::attach(doc, &mut target, &mut cache).unwrap();
    target.set_scroll(1_000_000., 0.);
    target.prepare_frame(Rect::new(0., 0., 400., 200.), &mut cache);
    assert!(target.scroll_offset().0 > 0.);
    assert!(target.block_bands(inline.owner()).count() <= 1);
    assert!(inline.detach(&mut target));
    target.prepare_frame(Rect::new(0., 0., 400., 200.), &mut cache);
    assert_eq!(target.scroll_offset().0, 0.);

    let mut wrapped = EditorView::new(
        "",
        EditorViewConfig::default().with(|c| c.word_wrap = true),
        EditorTheme::dark(),
    );
    let doc = diff(
        &Rope::from(base.as_str()),
        wrapped.rope(),
        DiffOptions::default(),
    );
    let mut inline = UnifiedInlineDiffView::attach(doc, &mut wrapped, &mut cache).unwrap();
    wrapped.prepare_frame(Rect::new(0., 0., 400., 200.), &mut cache);
    assert!(
        wrapped
            .block_bands(inline.owner())
            .next()
            .is_some_and(|b| b.height() > 20.)
    );
    assert!(inline.detach(&mut wrapped));
}

fn reservation(id: u64, line: usize, height: f64) -> BlockBand {
    BlockBand::new_exact(
        BlockId::new(id),
        BlockOwnerId::new(id),
        BlockPlacement::BeforeLine(line),
        height,
    )
    .unwrap()
}
#[test]
fn equal_height_moves_and_opposite_edits_visit_only_dirty_groups() {
    let text = "line\n".repeat(1000);
    let (mut l, mut r) = (EditorView::from_text(&text), EditorView::from_text(&text));
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    for (line, n) in [(100, 1), (900, 2)] {
        assert!(l.upsert_block_band(reservation(5, line, 40.)));
        assert_eq!(
            pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
            Ok(1)
        );
        assert_eq!((pair.visited_groups(), pair.published_bands()), (n, n));
        assert_eq!(r.block_bands(pair.owner()).count(), 1);
        assert_eq!(
            r.row_height_breakdown(line)
                .unwrap()
                .alignment_padding_before_f64(),
            40.
        );
        assert_eq!(
            l.viewport().extents().line_offset(101),
            r.viewport().extents().line_offset(101)
        );
    }
    assert!(l.upsert_block_band(reservation(6, 300, 55.)));
    assert!(r.upsert_block_band(reservation(7, 600, 55.)));
    assert_eq!(
        pair.prepare_frame(DiffPane::Right, &mut l, &mut r, panes(), &mut cache),
        Ok(1)
    );
    assert_eq!((pair.visited_groups(), pair.published_bands()), (2, 2));
    for i in [301, 601, 901] {
        assert_eq!(
            l.viewport().extents().line_offset(i),
            r.viewport().extents().line_offset(i)
        );
    }
}
#[test]
fn fractional_offscreen_bands_never_trigger_steady_rebuilds() {
    let text = "x\n".repeat(11000);
    let (mut l, mut r) = (EditorView::from_text(&text), EditorView::from_text(&text));
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let owner = BlockOwnerId::new(100);
    assert!(
        l.replace_owner_bands(
            owner,
            (100..10100)
                .map(|i| BlockBand::new(
                    BlockId::new(i),
                    owner,
                    BlockPlacement::AfterLine(i as usize),
                    0.1
                )
                .unwrap())
                .collect()
        )
    );
    assert_eq!(
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
        Ok(1)
    );
    assert_eq!(
        l.row_height_breakdown(900)
            .unwrap()
            .content_bands_after_f64(),
        f64::from(0.1f32)
    );
    assert_eq!(
        l.viewport().extents().line_offset(10100),
        r.viewport().extents().line_offset(10100)
    );
    let mut cycle = || {
        for offset in [0., 14., 31., 0.] {
            l.set_scroll(0., offset);
            assert_eq!(
                pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
                Ok(0)
            );
            assert_eq!((pair.visited_groups(), pair.published_bands()), (0, 0));
            for v in [&l, &r] {
                assert_eq!(v.snapshot().telemetry().extent_rebuilds(), 0);
            }
        }
    };
    cycle();
    assert_eq!(allocation_counter::measure(cycle).bytes_total, 0);
}
#[test]
fn intrinsic_max_excludes_foreign_padding_and_never_sums_independent_maxima() {
    let make = || {
        EditorView::new(
            &"x\n".repeat(200),
            EditorViewConfig::default().with(|c| {
                c.font_size = 10.;
                c.line_height_multiplier = 2.;
            }),
            EditorTheme::dark(),
        )
    };
    let (mut l, mut r) = (make(), make());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut pair = attach(&mut l, &mut r);
    for (id, h) in [(1, 5.25), (2, 14.75)] {
        assert!(l.upsert_block_band(reservation(id, 100, h)));
    }
    assert!(
        r.upsert_block_band(
            BlockBand::new(
                BlockId::new(4),
                BlockOwnerId::new(4),
                BlockPlacement::AfterLine(100),
                20.
            )
            .unwrap()
        )
    );
    let gen_before = l.intrinsic_geometry_gen();
    assert!(
        l.upsert_block_band(reservation(3, 101, 33.).with_kind(BlockBandKind::AlignmentPadding))
    );
    assert_eq!(l.intrinsic_geometry_gen(), gen_before);
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    for v in [&l, &r] {
        let row = v.row_height_breakdown(100).unwrap();
        assert_eq!(row.natural_content_f64(), 20.);
        assert_eq!(row.total_f64(), 40.);
        assert_eq!(v.block_bands(pair.owner()).count(), 0);
    }
    let row = l.row_height_breakdown(101).unwrap();
    assert_eq!(row.intrinsic_height_f64(), 20.);
    assert_eq!(row.total_f64(), 53.);
    for (leader, line) in [
        (DiffPane::Left, 102),
        (DiffPane::Right, 130),
        (DiffPane::Left, 165),
    ] {
        let v = if leader == DiffPane::Left {
            &mut l
        } else {
            &mut r
        };
        v.set_scroll(0., v.viewport().extents().line_offset(line) + 3.5);
        let mem = allocation_counter::measure(|| assert!(pair.sync_scroll(leader, &mut l, &mut r)));
        assert_eq!(mem.bytes_total, 0);
        assert_eq!(
            pair.prepare_frame(leader, &mut l, &mut r, panes(), &mut cache),
            Ok(0)
        );
        assert_eq!(l.scroll_offset().1 - r.scroll_offset().1, 33.);
        for i in line..line + 8 {
            assert_eq!(y(&l, i), y(&r, i));
        }
    }
    assert!(pair.detach(&mut l, &mut r));
    assert_eq!(l.block_bands(BlockOwnerId::new(3)).count(), 1);
}
#[test]
fn deferred_wrap_measurement_is_frozen_at_publication() {
    let make = |s: &str| {
        EditorView::new(
            &format!("{s}\n{}", "next\n".repeat(200)),
            EditorViewConfig::default().with(|c| {
                c.word_wrap = true;
                c.max_off_viewport_measurements_per_frame = 1;
            }),
            EditorTheme::dark(),
        )
    };
    let (mut l, mut r) = (make(&"word ".repeat(14000)), make("short"));
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut measured = 0;
    for (i, y) in [0., 1800., 270., 11000., 0., 9000., 50.]
        .into_iter()
        .enumerate()
    {
        let leader = if i % 2 == 0 {
            l.set_scroll(0., y);
            DiffPane::Left
        } else {
            r.set_scroll(0., y);
            DiffPane::Right
        };
        let rounds = pair
            .prepare_frame(leader, &mut l, &mut r, panes(), &mut cache)
            .unwrap();
        assert!(rounds <= 1);
        assert_eq!(l.scroll_offset().1, r.scroll_offset().1);
        assert_eq!(
            l.row_height_breakdown(0).unwrap().total_f64(),
            r.row_height_breakdown(0).unwrap().total_f64()
        );
        assert_eq!(
            l.viewport().extents().line_offset(1),
            r.viewport().extents().line_offset(1)
        );
        let t = l.snapshot().telemetry();
        assert_eq!(t.alignment_rounds(), rounds);
        assert!(t.offscreen_measurements() <= 1);
        measured += t.offscreen_measurements();
        let state = |v: &EditorView| {
            (
                v.intrinsic_geometry_gen(),
                v.snapshot().pending_measurements(),
                v.snapshot().offscreen_measurements(),
            )
        };
        let before = state(&l);
        l.reproject_without_new_measurements(panes()[0], &mut cache);
        assert_eq!(state(&l), before);
    }
    assert!(measured > 0);
}

#[test]
fn deleted_lines_are_virtualized_and_bounded_even_on_truncation() {
    let original = Rope::from("gone\n".repeat(100_000).as_str());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for truncated in [false, true] {
        let mut v = EditorView::from_text("");
        let options = if truncated {
            DiffOptions::default().with_max_ops(1)
        } else {
            DiffOptions::default()
        };
        let doc = diff(&original, v.rope(), options);
        assert_eq!(doc.was_truncated(), truncated);
        let mut inline = None;
        let alloc = allocation_counter::measure(|| {
            inline = Some(UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap())
        });
        eprintln!("100k deleted lines attach: {} bytes", alloc.bytes_total);
        assert!(alloc.bytes_total < 64 * 1024);
        let mut inline = inline.unwrap();
        assert_eq!(inline.cache_stats(), InlineCacheStats::default());
        assert_eq!(v.block_bands(inline.owner()).count(), 1);
        v.prepare_frame(panes()[0], &mut cache);
        assert!(inline.cache_stats().entries < 32);
        if truncated {
            assert_eq!(inline.cache_stats().entries, 1);
            assert!(v.snapshot().bands()[0].rect().height < 32.);
        } else {
            assert!(v.snapshot().bands()[0].rect().height > 1_000_000.);
            for i in 0..25 {
                v.set_scroll(0., 50000. * i as f64);
                v.prepare_frame(panes()[0], &mut cache);
                let s = inline.cache_stats();
                assert!(s.entries <= 256 && s.bytes <= 4 << 20);
            }
            let s = inline.cache_stats();
            assert!(s.misses > 256);
            v.set_scroll(0., 1_150_000.);
            v.prepare_frame(panes()[0], &mut cache);
            assert_eq!(inline.cache_stats().misses, s.misses);
            assert!(inline.cache_stats().hits > s.hits);
        }
        assert!(inline.detach(&mut v));
    }
}
fn fills(list: &DrawList, color: fret_render::Color) -> Vec<Rect> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            fret_render::DrawCmd::SdfQuad { bounds, fill, .. } if *fill == color => Some(*bounds),
            _ => None,
        })
        .collect()
}
#[test]
fn inline_tabs_palette_and_font_scope_follow_target() {
    for prefix in ["\t", "界\t"] {
        let mut v = EditorView::new(
            &format!("{prefix}new()"),
            EditorViewConfig::default().with(|c| c.tab_width = 8),
            EditorTheme::dark(),
        );
        let original = Rope::from(format!("{prefix}old()").as_str());
        let doc = diff(&original, v.rope(), DiffOptions::default());
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let mut inline = UnifiedInlineDiffView::attach(doc.clone(), &mut v, &mut cache).unwrap();
        for (theme, diff_theme) in [
            (EditorTheme::dark(), DiffTheme::dark()),
            (EditorTheme::light(), DiffTheme::light()),
        ] {
            v.set_theme(theme);
            let mut list = DrawList::new();
            v.paint(panes()[0], 1., &mut cache, &mut list);
            let a = fills(&list, diff_theme.deleted.word);
            let b = fills(&list, diff_theme.inserted.word);
            assert_eq!((a.len(), b.len()), (1, 1));
            assert_eq!(a[0].x, b[0].x);
            assert_eq!(
                b[0].x,
                v.snapshot()
                    .byte_rect(prefix.len(), VisualAffinity::Downstream)
                    .unwrap()
                    .x
            );
            assert_eq!(
                v.snapshot().overview_markers()[0].color(),
                Some(diff_theme.inserted.gutter)
            );
            for expected in [
                theme.foreground,
                diff_theme.accept.text,
                diff_theme.reject.text,
            ] {
                assert!(list.commands().iter().any(
                    |c| matches!(c,fret_render::DrawCmd::GlyphRun{color,..} if *color==expected)
                ));
            }
            let misses = inline.cache_stats().misses;
            cache = TextLayoutCache::with_bundled_fonts();
            list.clear();
            v.paint(panes()[0], 1., &mut cache, &mut list);
            assert!(inline.cache_stats().misses > misses);
            assert_eq!(v.snapshot().overlay_hits().len(), 2);
            assert!(list.glyphs().len() >= 22);
        }
        assert!(inline.detach(&mut v));
        let mut custom = DiffTheme::light();
        custom.deleted.line = custom.conflict.gutter;
        let mut inline =
            UnifiedInlineDiffView::attach_with_theme(doc, &mut v, &mut cache, custom).unwrap();
        let mut list = DrawList::new();
        v.paint(panes()[0], 1., &mut cache, &mut list);
        assert_eq!(fills(&list, custom.deleted.line).len(), 1);
        assert!(inline.detach(&mut v));
    }
}
fn shared_pair() -> (SharedEditorStore, EditorView, EditorView) {
    let mut store = EditorStore::new();
    let doc = store.open_document("new", SettlementMode::Standalone);
    let a = store.open_view(doc).unwrap();
    let b = store.open_view(doc).unwrap();
    let s = std::rc::Rc::new(std::cell::RefCell::new(store));
    (
        s.clone(),
        EditorView::from_store(s.clone(), a).unwrap(),
        EditorView::from_store(s, b).unwrap(),
    )
}
#[test]
fn delayed_overlay_action_rejects_same_length_and_cross_view_edits() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for remote in [true, false] {
        let (_, mut v, mut peer) = shared_pair();
        let doc = diff(&Rope::from("old"), v.rope(), DiffOptions::default());
        let mut inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
        let id = v.prepare_frame(panes()[0], &mut cache).overlay_hits()[0].action();
        assert!(inline.action(id).is_some());
        assert!(inline.action_for(&peer, id).is_none());
        commit(
            if remote { &mut peer } else { &mut v },
            &ChangeSet::from_edits(3, [TextEdit::replace(0, 3, "NEW")]).unwrap(),
        );
        assert_eq!(inline.action(id), None);
        assert!(
            v.prepare_frame(panes()[0], &mut cache)
                .overlay_hits()
                .is_empty()
        );
        assert!(inline.detach(&mut v));
    }
}
#[test]
fn swapped_and_closed_views_cannot_drive_but_original_views_can_detach() {
    let (store, mut a, mut b) = shared_pair();
    let mut pair = attach(&mut a, &mut b);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    assert!(!pair.sync_scroll(DiffPane::Left, &mut b, &mut a));
    assert!(!pair.detach(&mut b, &mut a));
    assert_eq!(
        pair.prepare_frame(DiffPane::Right, &mut b, &mut a, panes(), &mut cache),
        Err(DiffError::StaleSnapshot)
    );
    assert!(pair.detach(&mut a, &mut b));
    let mut pair = attach(&mut a, &mut b);
    assert!(store.borrow_mut().close_view(a.view_key()));
    assert!(!pair.sync_scroll(DiffPane::Left, &mut a, &mut b));
    assert!(!pair.detach(&mut b, &mut a));
    assert!(pair.detach(&mut a, &mut b));
    assert!(!pair.detach(&mut a, &mut b));
    assert_eq!(
        pair.prepare_frame(DiffPane::Right, &mut a, &mut b, panes(), &mut cache),
        Err(DiffError::StaleSnapshot)
    );
}
#[test]
fn horizontal_chunks_paint_one_background_and_each_local_span_once() {
    let make = |text: &str| {
        EditorView::new(
            &text.repeat(190),
            EditorViewConfig::default().with(|c| {
                c.horizontal_slice_threshold_bytes = 512;
                c.horizontal_slice_margin_px = 50_000.;
            }),
            EditorTheme::dark(),
        )
    };
    let (mut l, mut r) = (make("x old "), make("x new "));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    let doc = diff(
        l.rope(),
        r.rope(),
        DiffOptions::default().with_intraline_limits(65536, 4096),
    );
    let mut pair = SideBySideDiffCoordinator::attach(doc, &mut l, &mut r).unwrap();
    let wide = [Rect::new(0., 0., 16000., 500.); 2];
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, wide, &mut cache)
        .unwrap();
    l.paint_prepared(wide[0], 1., &mut list);
    let colors = DiffTheme::dark().modified;
    assert!(l.snapshot().display_map().paragraphs().count() >= 3);
    assert_eq!(fills(&list, colors.line).len(), 1);
    assert_eq!(
        fills(&list, colors.gutter)
            .iter()
            .filter(|r| r.width == 2.5 && r.height > 10.)
            .count(),
        1
    );
    let doc = pair.document();
    let spans = &doc.base_spans()[doc.pairs()[doc.hunks()[0].intraline.start].base.clone()];
    assert_eq!(
        spans
            .iter()
            .filter(|s| s.kind == IntraLineKind::Delete)
            .count(),
        190
    );
    let expected: usize = l
        .snapshot()
        .display_map()
        .paragraphs()
        .map(|(_, m, _, _)| {
            let start = m.runs().first().unwrap().document().start;
            let end = m.runs().last().unwrap().document().end;
            spans
                .iter()
                .filter(|s| {
                    s.kind == IntraLineKind::Delete && s.range.start < end && s.range.end > start
                })
                .count()
        })
        .sum();
    assert_eq!(fills(&list, colors.word).len(), expected);
}

#[test]
fn deleted_tail_is_reachable_and_wrap_reflows_after_resize() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let original = Rope::from(format!("{}Z\n", "w".repeat(204800)));
    let narrow = Rect::new(0., 0., 400., 200.);
    let wide = Rect::new(0., 0., 780., 200.);
    let mut reference = EditorView::from_text("Z");
    let mut list = DrawList::new();
    reference.paint(narrow, 1., &mut cache, &mut list);
    let code = reference.snapshot().regions().code_rect;
    let z = list.glyphs().iter().find(|g| g.x >= code.x).unwrap().key;
    for text in ["", "short\n"] {
        for wrap in [false, true] {
            let mut v = EditorView::new(
                text,
                EditorViewConfig::default().with(|c| c.word_wrap = wrap),
                EditorTheme::dark(),
            );
            let doc = diff(&original, v.rope(), DiffOptions::default());
            let mut inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
            v.prepare_frame(narrow, &mut cache);
            let first = v.snapshot().bands()[0].rect().height;
            assert!(inline.cache_stats().misses <= 2);
            v.prepare_frame(wide, &mut cache);
            if wrap {
                assert!(v.snapshot().bands()[0].rect().height < first);
            }
            for _ in 0..2 {
                if wrap {
                    v.set_scroll(0., 1e9);
                } else {
                    v.set_scroll(1e9, 0.);
                }
                list.clear();
                v.paint(wide, 1., &mut cache, &mut list);
            }
            assert_eq!(v.scroll_offset().0 > 0., !wrap);
            let code = v.snapshot().regions().code_rect;
            assert!(
                list.glyphs().iter().any(|g| g.key == z
                    && g.x >= code.x
                    && g.x < code.x + code.width
                    && g.y >= code.y
                    && g.y < code.y + code.height),
                "{text:?} {wrap} {:?} {:?}",
                v.scroll_offset(),
                list.glyphs()
                    .iter()
                    .filter(|g| g.key == z)
                    .collect::<Vec<_>>()
            );
            assert!(inline.cache_stats().bytes <= 4 << 20);
            assert!(inline.cache_stats().entries < 10);
            assert!(inline.detach(&mut v));
            v.prepare_frame(wide, &mut cache);
            assert_eq!(v.scroll_offset(), (0., 0.));
        }
    }
}

#[test]
fn incremental_update_retains_tall_band_reading_anchor() {
    let text = "short\n".repeat(100_000);
    let (mut l, mut r) = (EditorView::from_text(&text), EditorView::from_text(&text));
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    assert!(l.upsert_block_band(reservation(5, 2000, 5000.)));
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let top = l.viewport().extents().line_offset(2000);
    r.set_scroll(0., top + 3200.);
    pair.prepare_frame(DiffPane::Right, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let before = r.snapshot().bands()[0].rect();
    assert!(before.y < -3000.);
    assert!(l.upsert_block_band(reservation(6, 100, 37.25)));
    assert_eq!(
        pair.prepare_frame(DiffPane::Right, &mut l, &mut r, panes(), &mut cache),
        Ok(1)
    );
    assert_eq!((pair.visited_groups(), pair.published_bands()), (1, 1));
    assert_eq!(r.snapshot().bands()[0].rect(), before);
    assert_eq!(r.scroll_offset().1, top + 3200. + 37.25);
    assert_eq!(l.scroll_offset().1, r.scroll_offset().1);
}

#[test]
fn newly_exposed_wrap_fits_on_first_publication_and_after_jumps() {
    let prefix = (0..100)
        .map(|i| format!("prefix {i}\n"))
        .collect::<String>();
    let head = (0..20).map(|i| format!("shared {i}\n")).collect::<String>();
    let tail = "tail\n".repeat(300);
    let make = |text: String| {
        EditorView::new(
            &text,
            EditorViewConfig::default().with(|c| c.word_wrap = true),
            EditorTheme::dark(),
        )
    };
    let mut left = make(format!("{prefix}{head}short\n{tail}"));
    let mut right = make(format!("{head}{}\n{tail}", "wrapped ".repeat(80)));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    left.prepare_frame(panes()[0], &mut cache);
    let mut pair = attach(&mut left, &mut right);
    assert_eq!(pair.document().hunks()[0].kind, HunkKind::Delete);
    assert_eq!(pair.document().hunks()[1].base_lines, 120..121);
    for (i, line) in [118, 230, 119, 310, 120, 118].into_iter().enumerate() {
        let leader = if i % 2 == 0 {
            left.set_scroll(0., left.viewport().extents().line_offset(line));
            DiffPane::Left
        } else {
            right.set_scroll(0., right.viewport().extents().line_offset(line - 100));
            DiffPane::Right
        };
        let rounds = pair
            .prepare_frame(leader, &mut left, &mut right, panes(), &mut cache)
            .unwrap();
        assert!(rounds <= 2);
        assert_eq!(left.scroll_offset().1, right.scroll_offset().1);
        if i == 0 {
            assert!(right.row_height_breakdown(20).unwrap().natural_content() > 100.);
        }
        for v in [&left, &right] {
            let mut bottom = f32::NEG_INFINITY;
            for (row, _, p, [_, top]) in v.snapshot().display_map().paragraphs() {
                assert!(top >= bottom, "overlap on {row}: {top} < {bottom}");
                assert!(v.snapshot().row_height(row).unwrap().natural_content() >= p.height());
                bottom = top + p.height();
            }
        }
        for row in 101..400 {
            assert_eq!(
                left.viewport().extents().line_offset(row),
                right.viewport().extents().line_offset(row - 100)
            );
        }
    }
}

#[test]
fn cleanup_after_peer_edit_or_close_removes_chrome_and_allows_reattach() {
    for close in [false, true] {
        let (store, mut left, mut peer) = shared_pair();
        let mut right = EditorView::from_text("");
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let old_x = right
            .prepare_frame(panes()[1], &mut cache)
            .regions()
            .code_rect
            .x;
        let mut pair = attach(&mut left, &mut right);
        assert!(left.upsert_block_band(reservation(22, 0, 30.)));
        pair.prepare_frame(DiffPane::Left, &mut left, &mut right, panes(), &mut cache)
            .unwrap();
        assert_eq!(right.snapshot().regions().code_rect.x, old_x + 14.);
        assert!(right.block_bands(pair.owner()).count() > 0);
        if close {
            assert!(store.borrow_mut().close_view(left.view_key()));
        } else {
            commit(
                &mut peer,
                &ChangeSet::from_edits(3, [TextEdit::insert(0, "edit")]).unwrap(),
            );
        }
        assert!(!pair.sync_scroll(DiffPane::Left, &mut left, &mut right));
        assert!(!pair.detach(&mut peer, &mut right));
        assert!(!pair.detach(&mut right, &mut left));
        assert!(pair.detach(&mut left, &mut right));
        for v in [&left, &right] {
            assert_eq!(v.block_bands(pair.owner()).count(), 0);
        }
        let f = right.prepare_frame(panes()[1], &mut cache);
        assert_eq!(f.regions().code_rect.x, old_x);
        assert!(f.overview_markers().is_empty());
        let mut fresh = attach(&mut peer, &mut right);
        fresh
            .prepare_frame(DiffPane::Left, &mut peer, &mut right, panes(), &mut cache)
            .unwrap();
        assert_eq!(right.snapshot().regions().code_rect.x, old_x + 14.);
        assert_eq!(right.snapshot().overview_markers().len(), 1);
        assert!(fresh.detach(&mut peer, &mut right));
    }
}

#[test]
fn rejected_padding_is_retryable_and_foreign_ids_are_never_removed() {
    let (mut l, mut r) = (
        EditorView::from_text("a\nb\n"),
        EditorView::from_text("a\nb\n"),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut pair = attach(&mut l, &mut r);
    let id = BlockId::new(pair.owner().get() + 2);
    let foreign = BlockOwnerId::new(333);
    let collision = BlockBand::new(id, foreign, BlockPlacement::BeforeLine(1), 5.)
        .unwrap()
        .with_kind(BlockBandKind::AlignmentPadding);
    assert!(l.upsert_block_band(reservation(1, 1, 22.)));
    assert!(r.upsert_block_band(collision));
    for _ in 0..2 {
        assert_eq!(
            pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
            Err(DiffError::BandRejected)
        );
    }
    assert!(!r.remove_owner_block_band(pair.owner(), id));
    assert!(r.remove_owner_block_band(foreign, id));
    assert_eq!(
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
        Ok(1)
    );
    assert!(r.remove_owner_block_band(pair.owner(), id));
    assert!(r.upsert_block_band(collision));
    for delta in [33., 0.] {
        assert!(l.upsert_block_band(reservation(1, 1, delta)));
        for _ in 0..2 {
            assert_eq!(
                pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
                Err(DiffError::BandRejected)
            );
        }
        assert_eq!(r.block_band(id), Some(collision));
    }
    assert!(r.remove_owner_block_band(foreign, id));
    assert_eq!(
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
        Ok(1)
    );
    assert_eq!(
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache),
        Ok(0)
    );
    assert!(r.upsert_block_band(collision));
    assert!(pair.detach(&mut l, &mut r));
    assert_eq!(r.block_band(id), Some(collision));
}

#[test]
fn coarse_alignment_is_constant_space_even_for_millions_of_rows() {
    let mut l = EditorView::from_text("");
    let mut r = EditorView::from_text(&"\n".repeat(2_000_000));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for opts in [
        DiffOptions::default(),
        DiffOptions::default().with_max_ops(1),
    ] {
        let doc = diff(l.rope(), r.rope(), opts);
        assert!(doc.was_truncated());
        let mem = allocation_counter::measure(|| {
            let mut pair = SideBySideDiffCoordinator::attach(doc, &mut l, &mut r).unwrap();
            pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
                .unwrap();
            assert_eq!(pair.visited_groups(), 1);
            assert_eq!(
                l.block_bands(pair.owner()).count() + r.block_bands(pair.owner()).count(),
                1
            );
            assert_eq!(
                l.viewport().extents().total_height(1),
                r.viewport().extents().total_height(2_000_001)
            );
            assert!(pair.detach(&mut l, &mut r));
        });
        assert!(mem.bytes_max < 4 << 20, "{mem:?}");
    }
}

#[test]
fn final_projection_moves_inline_ink_clip_and_hits_together() {
    let mut l = EditorView::from_text("prefix\nkeep\nnew\n");
    let mut r = EditorView::from_text("keep\nnew\n");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let doc = diff(&Rope::from("keep\nOLD\n"), r.rope(), DiffOptions::default());
    let inline = UnifiedInlineDiffView::attach(doc, &mut r, &mut cache).unwrap();
    let mut pair = attach(&mut l, &mut r);
    let inspect = |r: &EditorView| {
        let mut list = DrawList::new();
        r.paint_prepared(panes()[1], 1., &mut list);
        let band = r
            .snapshot()
            .bands()
            .iter()
            .find(|b| b.band().owner() == inline.owner())
            .unwrap();
        let rect = band.rect();
        assert_eq!(band.clipped_rect(), rect);
        assert!(list.commands().iter().any(|cmd| matches!(cmd,fret_render::DrawCmd::PushClip(clip) if *clip == fret_render::ClipShape::rect(rect))));
        let glyphs: Vec<_> = list
            .glyphs()
            .iter()
            .filter(|g| {
                g.x >= rect.x && g.x < rect.x + 100. && g.y >= rect.y && g.y < rect.y + rect.height
            })
            .map(|g| (g.key, g.x, g.y - rect.y))
            .collect();
        assert_eq!(glyphs.len(), 3);
        let hits = r.snapshot().overlay_hits();
        assert_eq!(hits.len(), 2);
        let palette = DiffTheme::dark();
        for hit in hits {
            let b = hit.bounds();
            assert!(b.y >= rect.y && b.y + b.height <= rect.y + rect.height + 0.5);
            let fill = match inline.action(hit.action()).unwrap() {
                HunkAction::Accept(_) => palette.accept.fill,
                HunkAction::Reject(_) => palette.reject.fill,
            };
            assert!(fills(&list, fill).contains(&b));
        }
        (rect.y, glyphs, hits[0].bounds().y, hits[1].bounds().y)
    };
    r.prepare_frame(panes()[1], &mut cache);
    let before = inspect(&r);
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let after = inspect(&r);
    let shift = after.0 - before.0;
    assert!(shift > 0.);
    assert_eq!(before.1, after.1);
    assert_eq!(after.2 - before.2, shift);
    assert_eq!(after.3 - before.3, shift);
}

#[test]
fn zero_advance_deleted_chunks_never_overflow_or_thrash() {
    for tail in ["", "Z"] {
        let original = Rope::from(format!("{}{tail}\n", "\u{200b}".repeat(70_000)));
        let mut v = EditorView::from_text("");
        let doc = diff(&original, v.rope(), DiffOptions::default());
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
        let bounds = Rect::new(0., 0., 400., 200.);
        let mut list = DrawList::new();
        v.paint(bounds, 1., &mut cache, &mut list);
        let first = inline.cache_stats();
        assert!(first.misses <= 16);
        if tail == "Z" {
            assert!(first.pinned_chunks > 0);
        }
        for _ in 0..4 {
            v.prepare_frame(bounds, &mut cache);
            let s = inline.cache_stats();
            assert!(s.entries <= 256 && s.bytes <= 4 << 20);
            assert!(s.pinned_chunks <= 16 && s.pinned_bytes <= 8192 && s.pinned_charge <= 4 << 20);
            assert_eq!(s.misses, first.misses);
        }
        assert_eq!(
            v.owner_min_content_width(inline.owner()) == 0.,
            tail.is_empty()
        );
    }
}

#[test]
fn insert_controls_reserve_a_row_only_when_ink_would_collide() {
    for wrap in [false, true] {
        let mut v = EditorView::new(
            &format!("{}\nshared\n", "W".repeat(100)),
            EditorViewConfig::default().with(|c| c.word_wrap = wrap),
            EditorTheme::dark(),
        );
        let doc = diff(&Rope::from("shared\n"), v.rope(), DiffOptions::default());
        assert_eq!(doc.hunks()[0].kind, HunkKind::Insert);
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let mut inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
        for x in [0., 260.] {
            v.set_scroll(x, 0.);
            v.prepare_frame(panes()[0], &mut cache);
            assert_eq!(v.scroll_offset().0 > 0., !wrap && x > 0.);
            let band = v.snapshot().bands()[0];
            assert_eq!(band.band().placement(), BlockPlacement::BeforeLine(0));
            let top = y(&v, 0);
            assert_eq!(band.rect().y + band.rect().height, top);
            let hits = v.snapshot().overlay_hits().to_vec();
            assert_eq!(hits.len(), 2);
            for hit in hits {
                let b = hit.bounds();
                assert!(b.y + b.height <= top);
                let point = [b.x + 2., b.y + 2.];
                assert_eq!(
                    v.pointer_down(point, 1, EditorModifiers::default(), 0, &mut cache)
                        .overlay_action,
                    Some(hit.action())
                );
                assert!(
                    v.pointer_down(
                        [point[0], top + 3.],
                        1,
                        EditorModifiers::default(),
                        0,
                        &mut cache
                    )
                    .overlay_action
                    .is_none()
                );
            }
        }
        v.prepare_frame(Rect::new(0., 0., 2200., 500.), &mut cache);
        assert_eq!(v.block_bands(inline.owner()).count(), 0);
        assert_eq!(v.snapshot().overlay_hits().len(), 2);
        v.prepare_frame(panes()[0], &mut cache);
        assert!(inline.detach(&mut v));
        assert_eq!(v.block_bands(inline.owner()).count(), 0);
    }
}

#[test]
fn proportional_deleted_width_shrinks_after_measurement_and_scale_reset() {
    let config = EditorViewConfig::default().with(|c| {
        c.font_family = "Inter Variable".into();
        c.font_size = 30.;
    });
    let mut v = EditorView::new("", config.clone(), EditorTheme::dark());
    let base = Rope::from(format!("{}\n", "i".repeat(100)));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = panes()[0];
    v.prepare_frame(bounds, &mut cache);
    let doc = diff(&base, v.rope(), DiffOptions::default());
    let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    let estimate = v.owner_min_content_width(inline.owner());
    v.set_scroll(1e6, 0.);
    v.prepare_frame(bounds, &mut cache);
    let measured = v.owner_min_content_width(inline.owner());
    assert!(
        measured < estimate && v.scroll_offset().0 > 0.,
        "{measured} {estimate}"
    );
    let old = v.scroll_offset().0;
    v.set_config(config.with(|c| {
        c.font_size = 10.;
        c.scale_factor = 2.;
    }));
    v.prepare_frame(bounds, &mut cache);
    assert!(v.owner_min_content_width(inline.owner()) < measured);
    v.set_scroll(old, 0.);
    assert_eq!(v.scroll_offset().0, 0.);
    assert_eq!(v.snapshot().scroll_offset().0, 0.);
}

#[test]
fn cross_leaf_first_line_is_allocation_free_after_warmup() {
    let prefix = "same\n".repeat(140);
    let tail = "tail\n".repeat(300);
    let original = Rope::from(format!("{prefix}{}\n{tail}", "abc\t".repeat(45)));
    assert!(
        original
            .slice(original.line_content_range(140).unwrap())
            .unwrap()
            .chunks()
            .count()
            > 1
    );
    let mut v = EditorView::from_text(&format!("{prefix}{tail}"));
    let doc = diff(&original, v.rope(), DiffOptions::default());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    v.prepare_frame(panes()[0], &mut cache);
    v.set_scroll(0., v.viewport().extents().line_offset(137));
    let mut cycle = || {
        for _ in 0..4 {
            v.prepare_frame(panes()[0], &mut cache);
            assert!(inline.cache_stats().pinned_chunks > 0);
        }
    };
    cycle();
    let mem = allocation_counter::measure(cycle);
    assert_eq!(mem.bytes_total, 0, "{mem:?}");
}

#[test]
fn cascading_band_exposure_wakes_until_sizing_is_published() {
    use std::{cell::Cell, rc::Rc};
    struct Shrink(Rc<Cell<usize>>);
    impl EditorLayer for Shrink {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ContentOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            for b in frame.snapshot().bands() {
                let band = b.band();
                if band.height() > 5. {
                    frame.resize(
                        BlockBand::new(band.id(), band.owner(), band.placement(), 5.).unwrap(),
                    );
                }
            }
        }
        fn sizing_result(&mut self, _: LayerSizing, accepted: bool) {
            assert!(accepted);
            self.0.set(self.0.get() + 1);
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut v = EditorView::from_text("x");
    while v.advance_background_work(StepBudget::UNLIMITED) {}
    for i in 0..6 {
        assert!(v.upsert_block_band(reservation(12 + i, 0, 800.)));
    }
    let count = Rc::new(Cell::new(0));
    v.add_layer(Shrink(count.clone()));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for n in [2, 4, 6] {
        v.prepare_frame(panes()[0], &mut cache);
        assert_eq!(count.get(), n);
        assert_eq!(
            v.wake_demand(0),
            if n < 6 {
                WakeDemand::ContinuousFrame
            } else {
                WakeDemand::Parked
            }
        );
    }
    assert!(v.snapshot().bands().iter().all(|b| b.rect().height == 5.));
}

#[test]
fn exact_group_budget_includes_unmatched_rows_and_caret() {
    for (limit, expected) in [(3, 1), (4, 4)] {
        let mut l = EditorView::from_text("a\nshared\n");
        let mut r = EditorView::from_text("shared\nb\n");
        let doc = diff(l.rope(), r.rope(), DiffOptions::default());
        assert!(!doc.was_truncated());
        let mut options = AlignmentOptions::default();
        options.max_alignment_groups = limit;
        let mut pair =
            SideBySideDiffCoordinator::attach_with_options(doc, &mut l, &mut r, options).unwrap();
        let mut cache = TextLayoutCache::with_bundled_fonts();
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
            .unwrap();
        assert_eq!(pair.visited_groups(), expected);
    }
}

#[test]
fn sliced_insert_keeps_controls_off_editable_text_at_the_tail() {
    let mut v = EditorView::new(
        &format!("{}\ntail\n", "a".repeat(2050)),
        EditorViewConfig::default().with(|c| {
            c.horizontal_slice_threshold_bytes = 512;
            c.horizontal_slice_margin_px = 0.;
        }),
        EditorTheme::dark(),
    );
    let doc = diff(&Rope::from("tail\n"), v.rope(), DiffOptions::default());
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    let wide = Rect::new(0., 0., 6200., 300.);
    for x in [0., 1e8, 0.] {
        v.set_scroll(x, 0.);
        v.prepare_frame(wide, &mut cache);
        let band = v.block_bands(inline.owner()).next().unwrap();
        assert_eq!(band.placement(), BlockPlacement::BeforeLine(0));
        assert_eq!(v.snapshot().overlay_hits().len(), 2);
        assert_eq!(v.snapshot().bands()[0].rect().height, band.height());
    }
}

#[test]
fn rejected_layer_sizing_reports_failure_and_keeps_published_geometry() {
    use std::{cell::Cell, rc::Rc};
    struct Invalid(Rc<Cell<usize>>);
    impl EditorLayer for Invalid {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ContentOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            let owner = BlockOwnerId::new(77);
            frame.resize(
                BlockBand::new(BlockId::new(23), owner, BlockPlacement::BeforeLine(0), 99.)
                    .unwrap(),
            );
            frame.reserve_width(owner, f32::NAN);
        }
        fn sizing_result(&mut self, _: LayerSizing, accepted: bool) {
            assert!(!accepted);
            self.0.set(self.0.get() + 1);
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut v = EditorView::from_text("x");
    while v.advance_background_work(StepBudget::UNLIMITED) {}
    let original = reservation(23, 0, 11.);
    assert!(v.upsert_block_band(original));
    assert!(v.set_owner_min_content_width(BlockOwnerId::new(77), 120.));
    let count = Rc::new(Cell::new(0));
    v.add_layer(Invalid(count.clone()));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(panes()[0], &mut cache);
    assert_eq!(count.get(), 2);
    assert_eq!(v.block_band(original.id()), Some(original));
    assert_eq!(v.owner_min_content_width(BlockOwnerId::new(77)), 120.);
    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
}

#[test]
fn mixed_zero_width_runs_keep_visible_tail_and_absolute_highlights() {
    let mut map = TransformMap::default();
    assert_eq!(map.append_expanded_tabs("aa", 510, 0, 4), 2);
    assert_eq!(map.append_expanded_tabs("Z", 1022, 2, 4), 3);
    assert_eq!(map.text(), Some("aaZ"));
    assert_eq!(map.interval(510..512), 0..2);
    assert_eq!(map.interval(512..1022), 2..2);
    assert_eq!(map.interval(1022..1023), 2..3);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = panes()[0];
    let mut list = DrawList::new();
    let mut reference = EditorView::from_text("Z");
    reference.paint(bounds, 1., &mut cache, &mut list);
    let z = list
        .glyphs()
        .iter()
        .find(|g| g.x >= reference.snapshot().regions().code_rect.x)
        .unwrap()
        .key;
    for space in ['\u{200b}', '\u{2060}', '\u{feff}'] {
        let base = Rope::from(format!(
            "{}Z\n",
            format!("{}aa", space.to_string().repeat(170)).repeat(16)
        ));
        let mut v = EditorView::from_text("");
        let inline = UnifiedInlineDiffView::attach(
            diff(&base, v.rope(), DiffOptions::default()),
            &mut v,
            &mut cache,
        )
        .unwrap();
        list.clear();
        v.paint(bounds, 1., &mut cache, &mut list);
        let code = v.snapshot().regions().code_rect;
        assert!(
            list.glyphs()
                .iter()
                .any(|g| g.key == z && g.x >= code.x && g.x < code.x + code.width)
        );
        let s = inline.cache_stats();
        assert_eq!((s.pinned_chunks, s.pinned_bytes), (1, 33));
        assert!(s.pinned_charge <= 4 << 20);
        v.set_scroll(1e6, 0.);
        assert_eq!(v.scroll_offset().0, 0.);
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(inline.cache_stats().misses, s.misses);
    }
}

#[test]
fn two_expanded_tab_rows_remain_resident() {
    let base = Rope::from(format!("{}\n", "\t".repeat(512)).repeat(2));
    let mut v = EditorView::new(
        "",
        EditorViewConfig::default().with(|c| c.tab_width = 16),
        EditorTheme::dark(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let inline = UnifiedInlineDiffView::attach(
        diff(&base, v.rope(), DiffOptions::default()),
        &mut v,
        &mut cache,
    )
    .unwrap();
    v.prepare_frame(panes()[0], &mut cache);
    let first = inline.cache_stats();
    assert!(first.pinned_chunks >= 2);
    for _ in 0..5 {
        v.prepare_frame(panes()[0], &mut cache);
        let s = inline.cache_stats();
        assert_eq!(s.misses, first.misses);
        assert!(s.pinned_charge <= 4 << 20 && s.bytes <= 4 << 20 && s.entries <= 256);
    }
}

#[test]
fn pending_sizing_keeps_painted_action_until_next_publication() {
    struct Shrink;
    impl EditorLayer for Shrink {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ContentOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            if let Some(b) = frame
                .snapshot()
                .bands()
                .iter()
                .find(|b| b.band().id() == BlockId::new(18))
            {
                frame.resize(reservation(
                    18,
                    0,
                    (f64::from(b.band().height()) - 40.).max(0.),
                ));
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
    let mut v = EditorView::new(
        "one\nshared\ntwo\n",
        EditorViewConfig::default().with(|c| {
            c.font_size = 10.;
            c.line_height_multiplier = 2.;
        }),
        EditorTheme::dark(),
    );
    while v.advance_background_work(StepBudget::UNLIMITED) {}
    v.add_layer(Shrink);
    assert!(v.upsert_block_band(reservation(18, 0, 120.)));
    let inline = UnifiedInlineDiffView::attach(
        diff(&Rope::from("shared\n"), v.rope(), DiffOptions::default()),
        &mut v,
        &mut cache,
    )
    .unwrap();
    v.paint(panes()[0], 1., &mut cache, &mut DrawList::new());
    assert_eq!(v.block_band(BlockId::new(18)).unwrap().height(), 40.);
    assert_eq!(v.wake_demand(0), WakeDemand::ContinuousFrame);
    let generation = v.snapshot().layout_generation();
    let hit = v
        .snapshot()
        .overlay_hits()
        .iter()
        .find(|r| inline.action(r.action()) == Some(HunkAction::Accept(HunkId::new(0))))
        .unwrap()
        .bounds();
    let point = [hit.x + 4., hit.y + 5.];
    v.project_windowed_ime(&mut cache);
    let click = v.pointer_down(point, 1, EditorModifiers::default(), 0, &mut cache);
    assert_eq!(
        inline.action(click.overlay_action.unwrap()),
        Some(HunkAction::Accept(HunkId::new(0)))
    );
    assert_eq!(v.snapshot().layout_generation(), generation);
    v.prepare_frame(panes()[0], &mut cache);
    assert_eq!(v.block_band(BlockId::new(18)).unwrap().height(), 0.);
    assert_eq!(
        inline.action(v.hit_test_overlay(point).unwrap().action()),
        Some(HunkAction::Accept(HunkId::new(1)))
    );
    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
}

#[test]
fn invalid_layer_anchors_and_reserved_owners_do_not_wake() {
    struct Invalid(BlockBand);
    impl EditorLayer for Invalid {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ContentOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            frame.resize(self.0);
        }
        fn sizing_result(&mut self, _: LayerSizing, accepted: bool) {
            assert!(!accepted);
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for band in [reservation(13, 1, 23.), reservation(u64::MAX, 0, 10.)] {
        let mut v = EditorView::from_text("x");
        while v.advance_background_work(StepBudget::UNLIMITED) {}
        v.add_layer(Invalid(band));
        for _ in 0..3 {
            v.prepare_frame(panes()[0], &mut cache);
            assert!(v.block_band(band.id()).is_none());
            assert_eq!(v.wake_demand(0), WakeDemand::Parked);
        }
    }
}

#[test]
fn document_start_content_follows_missing_prefix_groups_for_both_leaders() {
    let tail = "next\n".repeat(100);
    let mut l = EditorView::from_text(&format!("a\n{tail}"));
    let mut r = EditorView::from_text(&format!("x\na\n{tail}"));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut pair = attach(&mut l, &mut r);
    let content = BlockBand::new(
        BlockId::new(123),
        BlockOwnerId::new(5),
        BlockPlacement::DocumentStart,
        10.,
    )
    .unwrap()
    .with_order(i32::MIN);
    assert!(l.upsert_block_band(content));
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    assert_eq!(
        l.block_band_top(content.id()),
        Some(r.viewport().extents().line_offset(1))
    );
    for leader in [DiffPane::Left, DiffPane::Right] {
        for offset in [0., 5., 20., 23., 33., 55.] {
            let from = if leader == DiffPane::Left {
                &mut l
            } else {
                &mut r
            };
            from.set_scroll(0., offset);
            pair.prepare_frame(leader, &mut l, &mut r, panes(), &mut cache)
                .unwrap();
            assert_eq!(l.scroll_offset().1, offset);
            assert_eq!(r.scroll_offset().1, offset);
            for line in [0, 1, 6] {
                assert_eq!(y(&l, line), y(&r, line + 1));
            }
        }
    }
}

#[test]
fn bulk_bands_journal_one_projected_line_per_transaction() {
    let text = "x\n".repeat(99_999);
    let (mut l, mut r) = (EditorView::from_text(&text), EditorView::from_text(&text));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut pair = attach(&mut l, &mut r);
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let owner = BlockOwnerId::new(456);
    for n in [1025, 0] {
        let before = l.intrinsic_geometry_gen();
        assert!(
            l.replace_owner_bands(
                owner,
                (0..n)
                    .map(|i| BlockBand::new(
                        BlockId::new(i),
                        owner,
                        BlockPlacement::BeforeLine(90_000),
                        1.
                    )
                    .unwrap())
                    .collect()
            )
        );
        assert_eq!(
            l.intrinsic_changes_since(before)
                .unwrap()
                .collect::<Vec<_>>(),
            [90_000]
        );
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
            .unwrap();
        assert_eq!((pair.visited_groups(), pair.published_bands()), (1, 1));
        assert_eq!(
            l.viewport().extents().line_offset(90_001),
            r.viewport().extents().line_offset(90_001)
        );
    }
}

#[test]
fn rounded_word_ink_and_centered_gutter_marks() {
    use fret_render::{Corners, DrawCmd};
    let (mut l, mut r) = (
        EditorView::from_text("old()"),
        EditorView::from_text("new()"),
    );
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    pair.prepare_frame(DiffPane::Left, &mut l, &mut r, panes(), &mut cache)
        .unwrap();
    let colors = DiffTheme::dark().modified;
    for (index, v) in [&l, &r].into_iter().enumerate() {
        let mut draw = DrawList::new();
        v.paint_prepared(panes()[index], 1., &mut draw);
        let row = fills(&draw, colors.line)[0];
        let words = fills(&draw, colors.word);
        assert_eq!(words.len(), 1);
        assert_eq!(
            (words[0].y, words[0].height),
            (row.y + 1.5, row.height - 3.)
        );
        assert!(draw.commands().iter().any(|cmd|matches!(cmd,DrawCmd::SdfQuad {fill,paint:Some(id),..} if *fill==colors.word && draw.quad_paint(*id).unwrap().corners==Corners::all(2.5))));
        let gutter = fills(&draw, colors.gutter);
        let stripe = Rect::new(row.x - 2.5, row.y, 2.5, row.height);
        assert!(gutter.contains(&stripe));
        let center = (row.x - 14. + 5.75).round();
        let mid = (row.y + row.height.min(24.) / 2.).round();
        assert!(stripe.x - (center + 3.) >= 2.);
        assert!(gutter.contains(&Rect::new(center - 3., mid - 1., 6., 2.)));
        assert_eq!(
            gutter.contains(&Rect::new(center - 1., mid - 3., 2., 6.)),
            index == 1
        );
    }
}

#[test]
fn padding_merges_only_owned_adjacent_rows_and_clips_hatching() {
    use fret_render::{Affine2d, ClipShape, Color, DrawCmd};
    let (mut l, mut r) = (
        EditorView::from_text("a\nb\nc"),
        EditorView::from_text("a\nx\ny\nz\nb\nw\nc"),
    );
    let mut pair = attach(&mut l, &mut r);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    assert!(l.upsert_block_band(reservation(1, 2, 5.).with_kind(BlockBandKind::AlignmentPadding)));
    assert_eq!(
        DiffTheme::dark().hatch,
        Color::from_srgb8(255, 255, 255, 16)
    );
    assert_eq!(DiffTheme::light().hatch, Color::from_srgb8(24, 34, 52, 16));
    let small = [Rect::new(0., 0., 630., 80.); 2];
    for (bounds, scroll) in [(panes(), 0.), (small, 35.)] {
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, bounds, &mut cache)
            .unwrap();
        l.set_scroll(0., scroll);
        pair.prepare_frame(DiffPane::Left, &mut l, &mut r, bounds, &mut cache)
            .unwrap();
        let mut draw = DrawList::new();
        l.paint_prepared(bounds[0], 1., &mut draw);
        let theme = DiffTheme::dark();
        let bands = l.snapshot().bands();
        let first = bands[0].rect();
        let block = Rect::new(first.x, first.y, first.width, first.height * 3.);
        let clip = Rect {
            width: block.width,
            ..block
                .intersection(l.snapshot().regions().code_rect)
                .unwrap()
        };
        let pads = fills(&draw, theme.padding);
        let edges = fills(&draw, theme.separator);
        assert_eq!(pads[0], clip);
        if scroll == 0. {
            assert_eq!(pads, [block, bands[3].rect()]);
            assert_eq!(edges.len(), 4);
            assert_eq!(edges[0], Rect::new(block.x, block.y, block.width, 1.));
            assert_eq!(
                edges[1],
                Rect::new(block.x, block.y + block.height - 1., block.width, 1.)
            );
        } else {
            assert!(block.y < clip.y);
            let second = bands[3].rect();
            assert_eq!(pads, [clip, bands[3].clipped_rect()]);
            assert_eq!(
                edges,
                [
                    Rect::new(block.x, block.y + block.height - 1., block.width, 1.),
                    Rect::new(second.x, second.y, second.width, 1.)
                ]
            );
        }
        let shear = Affine2d::from_cols([1., 0.], [-1., 1.], [clip.x, clip.y]);
        assert!(draw.commands().windows(2).any(|cmd|matches!(cmd,[DrawCmd::PushClip(c),DrawCmd::PushTransform(t)] if *c==ClipShape::rect(clip) && *draw.transform(*t).unwrap()==shear.matrix())));
        let strokes: Vec<_> = fills(&draw, theme.hatch)
            .into_iter()
            .take_while(|r| r.height == clip.height)
            .collect();
        assert!(strokes.len() >= 40);
        assert!(
            strokes
                .windows(2)
                .all(|p| p[1].x - p[0].x == 10. && p[0].width == 1.)
        );
    }
}

#[test]
fn segmented_bar_shares_outline_but_routes_two_actions() {
    use fret_render::{BorderWidths, ClipShape, Corners, DrawCmd};
    let mut v = EditorView::from_text("new");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let inline = UnifiedInlineDiffView::attach(
        diff(&Rope::from("old"), v.rope(), DiffOptions::default()),
        &mut v,
        &mut cache,
    )
    .unwrap();
    let mut list = DrawList::new();
    v.paint(panes()[0], 1., &mut cache, &mut list);
    let theme = DiffTheme::dark();
    let left = fills(&list, theme.accept.fill)[0];
    let right = fills(&list, theme.reject.fill)[0];
    assert_eq!(
        (left.x + left.width, left.y, left.height),
        (right.x, right.y, right.height)
    );
    let bar = Rect::new(left.x, left.y, left.width + right.width, left.height);
    assert!(
        list.commands()
            .contains(&DrawCmd::PushClip(ClipShape::new(bar, Corners::all(4.))))
    );
    assert_eq!(
        fills(&list, theme.accept.text.modulate_alpha(0.32)),
        [Rect::new(right.x, bar.y + 1., 1., bar.height - 2.)]
    );
    assert_eq!(v.snapshot().overlay_hits().len(), 2);
    for (r, x, action, border) in [
        (
            left,
            right.x - 0.5,
            HunkAction::Accept(HunkId::new(0)),
            theme.accept.border,
        ),
        (
            right,
            right.x + 0.5,
            HunkAction::Reject(HunkId::new(0)),
            theme.reject.border,
        ),
    ] {
        let hit = v.hit_test_overlay([x, r.y + 5.]).unwrap();
        assert_eq!(hit.bounds(), r);
        assert_eq!(inline.action(hit.action()), Some(action));
        assert!(list.commands().iter().any(|cmd|matches!(cmd,DrawCmd::SdfQuad {bounds,paint:Some(id),border_width,..} if *bounds==bar && *border_width==BorderWidths::all(1.) && list.quad_paint(*id).is_some_and(|p|p.corners==Corners::all(4.) && p.border_color==border))));
    }
    for color in [theme.inserted, theme.deleted] {
        let row = fills(&list, color.line)[0];
        let word = fills(&list, color.word)[0];
        assert_eq!((word.y, word.height), (row.y + 1.5, row.height - 3.));
    }
}

#[test]
fn visible_chunk_limit_marks_truncation_and_keeps_the_budget() {
    let bounds = Rect::new(0., 0., 120_000., 180.);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    let mut reference = EditorView::from_text("…");
    reference.paint(bounds, 1., &mut cache, &mut list);
    let marker = list
        .glyphs()
        .iter()
        .find(|g| g.x >= reference.snapshot().regions().code_rect.x)
        .unwrap()
        .key;
    for (bytes, omitted) in [(8192, false), (8193, true)] {
        let mut v = EditorView::from_text("");
        let base = Rope::from("a".repeat(bytes));
        let inline = UnifiedInlineDiffView::attach(
            diff(&base, v.rope(), DiffOptions::default()),
            &mut v,
            &mut cache,
        )
        .unwrap();
        list.clear();
        v.paint(bounds, 1., &mut cache, &mut list);
        let stats = inline.cache_stats();
        assert_eq!(stats.pinned_chunks, 16);
        assert_eq!(
            stats.pinned_bytes,
            if omitted {
                15 * 512 + "…".len()
            } else {
                bytes
            }
        );
        assert_eq!(
            list.glyphs().iter().filter(|g| g.key == marker).count(),
            usize::from(omitted)
        );
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(inline.cache_stats().misses, stats.misses);
    }
}

#[test]
fn segmented_buttons_clip_check_uses_centered_rect_at_viewport_edges() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::new(
        "line0\nline1\nline2\nline3\ninserted\nline5\nline6\n",
        EditorViewConfig::default().with(|c| {
            c.font_size = 16.;
            c.line_height_multiplier = 1.5;
        }),
        EditorTheme::dark(),
    );
    let base = Rope::from("line0\nline1\nline2\nline3\nline5\nline6\n");
    let _inline = UnifiedInlineDiffView::attach(
        diff(&base, v.rope(), DiffOptions::default()),
        &mut v,
        &mut cache,
    )
    .unwrap();
    let bounds = Rect::new(0., 0., 560., 116.);
    // Line 4 starts at y = 96 (4 * 24), only 20 px from bottom (116).
    // With 24 px row height and ~19 px pill height, centered y rounds to ~99 and
    // bottom (~118) would clip below 116, so buttons must stay hidden until fully inside.
    let f = v.prepare_frame(bounds, &mut cache);
    let code = f.regions().code_rect;
    for hit in f.overlay_hits() {
        let r = hit.bounds();
        assert!(r.y >= code.y && r.y + r.height <= code.y + code.height);
    }
    assert!(f.overlay_hits().is_empty());
    // Scroll down by 4 px so the centered button fits fully within code_rect.
    v.set_scroll(0., 4.);
    let f = v.prepare_frame(bounds, &mut cache);
    assert_eq!(f.overlay_hits().len(), 2);
    for hit in f.overlay_hits() {
        let r = hit.bounds();
        assert!(r.y >= code.y && r.y + r.height <= code.y + code.height);
    }
}

#[test]
fn dropped_reviews_retire_on_frozen_projection_including_gutters() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut left = EditorView::from_text("old\nextra\ncommon");
    let mut right = EditorView::from_text("new\ncommon");
    let [l, r] = panes();
    let initial = right.prepare_frame(r, &mut cache).regions().code_rect;
    let mut pair = attach(&mut left, &mut right);
    pair.prepare_frame(DiffPane::Left, &mut left, &mut right, panes(), &mut cache)
        .unwrap();
    let owner = pair.owner();
    assert_ne!(right.snapshot().regions().code_rect, initial);
    assert!(right.block_bands(owner).count() > 0);
    drop(pair);
    for (view, bounds) in [(&mut left, l), (&mut right, r)] {
        let f = view.reproject_without_new_measurements(bounds, &mut cache);
        assert!(f.bands().is_empty() && f.overview_markers().is_empty());
        assert_eq!(view.block_bands(owner).count(), 0);
    }
    assert_eq!(right.snapshot().regions().code_rect, initial);
    let doc = diff(left.rope(), right.rope(), DiffOptions::default());
    let inline = UnifiedInlineDiffView::attach(doc, &mut right, &mut cache).unwrap();
    let owner = inline.owner();
    let f = right.prepare_frame(r, &mut cache);
    assert!(
        !f.bands().is_empty() && !f.overlay_hits().is_empty() && !f.overview_markers().is_empty()
    );
    drop(inline);
    let f = right.reproject_without_new_measurements(r, &mut cache);
    assert_eq!(f.regions().code_rect, initial);
    assert!(f.bands().is_empty() && f.overlay_hits().is_empty() && f.overview_markers().is_empty());
    assert_eq!(right.block_bands(owner).count(), 0);
    assert_eq!(right.owner_min_content_width(owner), 0.);
}

#[test]
fn wrapped_deletion_prefetch_charges_only_the_chunk_below_the_viewport() {
    for budget in [0, 1, 3] {
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let chunk = "w".repeat(512);
        let mut v = EditorView::new(
            "target",
            EditorViewConfig::default().with(|c| {
                c.word_wrap = true;
                c.show_minimap = false;
                c.show_gutter = false;
                c.max_off_viewport_measurements_per_frame = budget;
            }),
            EditorTheme::dark(),
        );
        let mut bounds = Rect::new(0., 0., 480., 200.);
        // Calibrate the first piece using the same gutter and action header.
        let probe = diff(&Rope::from(chunk.as_str()), v.rope(), Default::default());
        let mut probe = UnifiedInlineDiffView::attach(probe, &mut v, &mut cache).unwrap();
        v.prepare_frame(bounds, &mut cache);
        let first = v.block_bands(probe.owner()).next().unwrap().height();
        let header = v.viewport().extents().default_line_height();
        assert!(first > header * 2.);
        assert!(probe.detach(&mut v));
        bounds.height = first - header / 2.;
        let doc = diff(
            &Rope::from(chunk.repeat(2).as_str()),
            v.rope(),
            Default::default(),
        );
        let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
        let expected = usize::from(budget > 0);
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(inline.cache_stats().pinned_chunks, 1);
        assert_eq!(inline.cache_stats().misses, 1 + expected);
        assert_eq!(v.snapshot().offscreen_measurements(), expected);
        v.reproject_without_new_measurements(bounds, &mut cache);
        assert_eq!(inline.cache_stats().misses, 1 + expected);
        assert_eq!(v.snapshot().offscreen_measurements(), expected);
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(v.snapshot().offscreen_measurements(), 0);
        assert_eq!(inline.cache_stats().misses, 1 + expected);
    }
}

#[test]
fn fully_deferred_chunked_prefetch_retries_after_a_short_row_uses_the_grant() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = EditorView::new(
        "target",
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.max_off_viewport_measurements_per_frame = 1;
        }),
        EditorTheme::dark(),
    );
    let mut bounds = Rect::new(0., 0., 640., 100.);
    v.prepare_frame(bounds, &mut cache);
    bounds.height = v.viewport().extents().default_line_height();
    let base = Rope::from(format!("a\nb\n{}\ntarget", "w".repeat(1024)).as_str());
    let doc = diff(&base, v.rope(), Default::default());
    let inline = UnifiedInlineDiffView::attach(doc, &mut v, &mut cache).unwrap();
    for (misses, grant) in [(2, 1), (3, 1), (3, 0)] {
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(inline.cache_stats().pinned_chunks, 1);
        assert_eq!(inline.cache_stats().misses, misses);
        assert_eq!(v.snapshot().offscreen_measurements(), grant);
    }
}

#[test]
fn sticky_headers_exclude_inline_buttons_from_paint_and_hit_testing() {
    let src = format!(
        "fn main() {{\n{}    new();\n{}}}\n",
        "    a();\n".repeat(10),
        "    b();\n".repeat(60)
    );
    let base = src.replace("new();", "old();");
    let mut view = EditorView::with_grammar(
        &src,
        Box::new(RustGrammar),
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = panes()[0];
    view.prepare_frame(bounds, &mut cache);
    let doc = diff(&Rope::from_text(&base), view.rope(), DiffOptions::default());
    let inline = UnifiedInlineDiffView::attach(doc, &mut view, &mut cache).unwrap();
    view.add_layer(StickyScrollLayer::default());
    let f = view.prepare_frame(bounds, &mut cache);
    let y = f
        .bands()
        .iter()
        .find(|b| b.band().owner() == inline.owner())
        .unwrap()
        .rect()
        .y;
    for (offset, count) in [(55., 2), (0., 0), (55., 2)] {
        view.set_scroll(0., f64::from(y - offset));
        let mut list = DrawList::new();
        view.paint(bounds, 1., &mut cache, &mut list);
        let frame = view.snapshot();
        assert!(frame.top_occlusion_px() > 0.);
        let buttons = frame
            .overlay_hits()
            .iter()
            .filter(|h| inline.action(h.action()).is_some())
            .collect::<Vec<_>>();
        assert_eq!(buttons.len(), count);
        let painted = fills(&list, DiffTheme::dark().accept.fill);
        assert_eq!(painted.len(), count / 2);
        assert!(
            buttons
                .iter()
                .all(|h| h.bounds().y >= frame.interactive_code_rect().y)
        );
    }
}
