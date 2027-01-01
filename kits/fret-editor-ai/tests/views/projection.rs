use super::*;
use std::ops::Range;

struct Fixture {
    store: SharedEditorStore,
    view: EditorView,
    ai: AiEditSession,
    ghost: GhostDiffSession,
    cache: TextLayoutCache,
    bounds: Rect,
}
impl Fixture {
    fn new(text: &str, wrap: bool) -> Self {
        Self::with_mode(text, wrap, SettlementMode::Standalone)
    }
    fn with_mode(text: &str, wrap: bool, mode: SettlementMode) -> Self {
        let store = SharedEditorStore::default();
        let doc = store.borrow_mut().open_document(text, mode);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        view.set_config(EditorViewConfig::default().with(|c| {
            c.word_wrap = wrap;
            c.show_gutter = false;
            c.show_minimap = false;
        }));
        let ai =
            AiEditSession::new(AiSessionId(1), &store.borrow(), doc, Default::default()).unwrap();
        let ghost = GhostDiffSession::attach(&mut view);
        Self {
            store,
            view,
            ai,
            ghost,
            cache: TextLayoutCache::with_bundled_fonts(),
            bounds: Rect::new(0., 0., 480., 320.),
        }
    }
    fn add(&mut self, id: u64, range: Range<usize>, replacement: &str, finish: bool) {
        let hunk_id = AiHunkId(id);
        let expected_base = self
            .view
            .rope()
            .slice(range.clone())
            .unwrap()
            .to_cow()
            .into_owned();
        self.ai
            .apply_packet(
                &self.store.borrow(),
                BeginHunk {
                    hunk_id,
                    range,
                    expected_base,
                    seq: StreamSeq(0),
                    base_revision: 0,
                },
            )
            .unwrap();
        self.append(id, replacement);
        if finish {
            self.finish(id);
        }
    }
    fn append(&mut self, id: u64, text: &str) {
        let hunk_id = AiHunkId(id);
        let seq = self.ai.hunk(hunk_id).unwrap().next_seq();
        self.ai
            .apply_packet(
                &self.store.borrow(),
                DeltaChunk {
                    hunk_id,
                    seq,
                    chunk: text.into(),
                },
            )
            .unwrap();
    }
    fn finish(&mut self, id: u64) {
        let hunk_id = AiHunkId(id);
        let seq = self.ai.hunk(hunk_id).unwrap().next_seq();
        self.ai
            .apply_packet(&self.store.borrow(), FinishHunk { hunk_id, seq })
            .unwrap();
    }
    fn frame(&mut self) {
        self.ai.reconcile(&self.store.borrow());
        self.ghost
            .sync(&self.ai, &mut self.view, &mut self.cache)
            .unwrap();
        self.view.prepare_frame(self.bounds, &mut self.cache);
    }
    fn insert(&mut self, at: usize, text: &str) {
        let changes =
            ChangeSet::from_edits(self.view.rope().len_bytes(), [TextEdit::insert(at, text)])
                .unwrap();
        self.store
            .borrow_mut()
            .dispatch_transaction(
                self.view.document_key(),
                Some(self.view.view_key()),
                Transaction::new(changes, EditOrigin::UserInput, 0),
            )
            .unwrap();
        self.frame();
    }
}
#[test]
fn virtual_line_uses_real_paragraph_width_and_wrapped_height() {
    let text = "long wide words ".repeat(100);
    for wrap in [false, true] {
        let mut f = Fixture::new("a", wrap);
        f.add(0, 0..1, &text, true);
        let mut oracle = EditorView::new(&text, f.view.config().clone(), EditorTheme::dark());
        for width in [480., 330.] {
            f.bounds.width = width;
            oracle.prepare_frame(f.bounds, &mut f.cache);
            let (_, _, paragraph, _) = oracle.snapshot().display_map().paragraphs().next().unwrap();
            f.frame();
            let band = f.view.snapshot().bands()[0].band();
            assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 1);
            assert_eq!(band.height(), 30. + paragraph.height());
            if wrap {
                assert!(paragraph.visual_lines().len() > 20);
                assert_eq!(f.view.current_scroll_limits().0, 0.);
                f.view.set_scroll(0., f.view.current_scroll_limits().1);
                f.frame();
                assert_eq!(f.ghost.cache_stats().pinned_bytes, text.len());
                f.view.set_scroll(0., 0.);
            } else {
                assert!(f.view.owner_min_content_width(f.ghost.owner()) >= paragraph.width());
                let end = f.view.current_scroll_limits().0;
                f.view.set_scroll(end, 0.);
                f.frame();
                assert_eq!(f.view.scroll_offset().0, end);
                assert!(end + f64::from(width) >= f64::from(paragraph.width() + 34.));
            }
        }
    }
}
#[test]
fn oversized_visible_set_is_pinned_without_repaint_allocations() {
    let mut f = Fixture::new("a", false);
    f.add(1, 0..1, &format!("{}\n", "x".repeat(2040)).repeat(9), true);
    let mut list = DrawList::default();
    let mut paint = |f: &mut Fixture| {
        list.clear();
        f.frame();
        f.view.paint_prepared(f.bounds, 1., &mut list);
    };
    paint(&mut f);
    paint(&mut f);
    let before = f.ghost.cache_stats();
    assert!(before.pinned_charge > 4 << 20);
    assert!(before.bytes <= 4 << 20);
    let report = allocation_counter::measure(|| paint(&mut f));
    assert_eq!(before.misses, f.ghost.cache_stats().misses);
    assert_eq!(report.bytes_total, 0, "{report:?}");
}
#[test]
fn interleaved_streams_and_status_updates_keep_the_reading_band() {
    let mut f = Fixture::new(&"abc\n".repeat(1000), false);
    let tall = "row\n".repeat(100);
    for i in 0..1000 {
        let start = i * 4;
        f.add(
            i as u64,
            start..start + 3,
            if i == 0 { &tall } else { "new" },
            false,
        );
    }
    f.frame();
    let owner = f.ghost.owner();
    let ids = f
        .view
        .block_bands(owner)
        .map(|b| b.id())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 1000);
    f.view.set_scroll(0., 537.);
    f.frame();
    let scroll = f.view.scroll_offset();
    let band = f.view.block_band_at_offset(scroll.1).unwrap();
    assert_eq!(band.0.id(), ids[0]);
    let misses = f.ghost.cache_stats().misses;
    for i in 0..5 {
        f.append(1, "\nmore");
        f.append(2, "!");
        f.append(1, "!");
        match i {
            0 => f.finish(3),
            1 => f.ai.reject_hunk(AiHunkId(3)).unwrap(),
            2 => {
                f.ai.apply_packet(
                    &f.store.borrow(),
                    AttachCitation {
                        hunk_id: AiHunkId(4),
                        seq: StreamSeq(2),
                        citation: CitationSpec::new(CitationId(7), 0..1),
                    },
                )
                .unwrap();
            }
            3 => f.finish(0),
            _ => {}
        }
        f.frame();
        assert_eq!(f.view.scroll_offset(), scroll);
        assert_eq!(f.view.block_band_at_offset(scroll.1), Some(band));
        assert_eq!(f.ghost.cache_stats().misses, misses);
        assert!(
            f.view
                .block_bands(owner)
                .map(|b| b.id())
                .eq(ids.iter().copied().filter(|id| i == 0 || *id != ids[3]))
        );
    }
    f.insert(4000, "more");
    assert!(
        f.view
            .block_bands(owner)
            .map(|b| b.id())
            .eq(ids.iter().copied().filter(|id| *id != ids[3]))
    );
}
#[test]
fn conflict_badge_tracks_display_bytes_only_until_eviction() {
    let mut f = Fixture::new("a\nabc\nz", false);
    f.add(1, 2..5, "ok", true);
    f.frame();
    let id = f.view.snapshot().bands()[0].band().id();
    for (at, text, line) in [(3, "!", 1), (0, "1\n2\n", 3), (0, "3\n", 4)] {
        f.insert(at, text);
        let h = f.ai.hunk(AiHunkId(1)).unwrap();
        assert!(matches!(h.state(), HunkState::Conflicted { .. }));
        assert_eq!(h.anchor_range(), 2..5);
        assert_eq!(
            f.view
                .rope()
                .byte_to_line(h.display_anchor().unwrap().start),
            line
        );
        assert_eq!(
            f.view.block_band(id).unwrap().placement(),
            BlockPlacement::AfterLine(line)
        );
        assert_eq!(f.view.snapshot().overview_markers()[0].line, line);
    }
    f.store
        .borrow_mut()
        .set_revision_limits(f.view.document_key(), 0, 0)
        .unwrap();
    f.insert(0, "!");
    assert!(f.ai.hunk(AiHunkId(1)).unwrap().display_anchor().is_none());
    assert!(f.view.snapshot().bands().is_empty());
    assert!(f.view.snapshot().overview_markers().is_empty());
}
#[test]
fn inline_projection_coexists_with_diagnostics_and_committed_native_text() {
    let text = "one\ttwo 🦀 three";
    for wrap in [false, true] {
        let mut f = Fixture::new(text, wrap);
        f.bounds.width = if wrap { 270. } else { 1000. };
        let mut marks = RangeSetBuilder::new();
        marks.add(
            0,
            3,
            Decoration::wavy_underline(Rgba8::new([255, 0, 0, 255])),
        );
        marks.add_point(
            1,
            Decoration::inlay("hint", Default::default(), Default::default()),
        );
        let diagnostics = marks.build();
        f.view.set_diagnostics(diagnostics.clone(), vec![]);
        f.add(1, 4..7, "\t🌊", true);
        f.add(2, 13..13, "plus", true);
        f.add(5, 14..17, "end", true);
        f.add(3, 0..0, "", true);
        f.add(4, 0..3, "one", true);
        f.view
            .set_selection(SelectionSet::single(SelectionRange::new(0, text.len())));
        f.frame();
        let snapshot = f.view.snapshot();
        assert!(snapshot.bands().is_empty());
        assert_eq!(snapshot.overview_markers().len(), 3);
        let (_, map, p, _) = snapshot.display_map().paragraphs().next().unwrap();
        let display = map.text().unwrap();
        assert!(display.contains("hint"));
        assert!(!display.contains('\t'));
        assert!(display.find("🌊").unwrap() < display.find("plus").unwrap());
        assert_eq!(p.visual_lines().len() > 1, wrap);
        let mut actions = snapshot
            .overlay_hits()
            .iter()
            .filter_map(|h| f.ghost.resolve_hit(h))
            .collect::<Vec<_>>();
        assert!(display.find("plus").unwrap() < display.find("end").unwrap());
        for id in [AiHunkId(1), AiHunkId(2), AiHunkId(5)] {
            for action in [GhostDiffAction::Accept(id), GhostDiffAction::Reject(id)] {
                let i = actions
                    .iter()
                    .position(|a| *a == action)
                    .unwrap_or_else(|| panic!("{actions:?} {display:?}"));
                actions.remove(i);
            }
        }
        assert!(actions.is_empty());
        let TextInputProjection::Public(input) = f.view.input_projection() else {
            panic!()
        };
        assert_eq!(input.text(), text);
        assert_eq!(f.view.selected_text().as_deref(), Some(text));
        assert_eq!(
            f.view
                .project_windowed_a11y(&mut f.cache)
                .ime()
                .window_text(),
            text
        );
        let access = fret_a11y::TextA11yAdapter::default()
            .publish(&f.view)
            .unwrap();
        assert_eq!(
            access.nodes()[1..]
                .iter()
                .filter_map(|(_, n)| n.value())
                .collect::<String>(),
            text
        );
        f.ai.reject_hunk(AiHunkId(5)).unwrap();
        f.ai.reject_hunk(AiHunkId(2)).unwrap();
        f.frame();
        assert_eq!(f.view.snapshot().overlay_hits().len(), 2);
        drop(f.ghost);
        let frame = f
            .view
            .reproject_without_new_measurements(f.bounds, &mut f.cache);
        let (_, map, _, _) = frame.display_map().paragraphs().next().unwrap();
        assert!(!map.text().unwrap().contains("🌊"));
        assert!(map.text().unwrap().contains("hint"));
        assert!(frame.overlay_hits().is_empty() && frame.overview_markers().is_empty());
        assert_eq!(f.view.diagnostics(), &diagnostics);
    }
}
#[test]
fn drop_retires_bands_and_prompt_on_reprojection_alone() {
    let mut f = Fixture::new("abc\ndef", false);
    f.add(1, 0..3, "hello", true);
    let prompt =
        InlinePromptSession::open(1, Default::default(), Default::default(), &mut f.view).unwrap();
    f.frame();
    assert_eq!(f.view.snapshot().bands().len(), 2);
    assert!(!f.view.snapshot().overlay_hits().is_empty());
    drop(prompt);
    drop(f.ghost);
    let frame = f
        .view
        .reproject_without_new_measurements(f.bounds, &mut f.cache);
    assert!(
        frame.bands().is_empty()
            && frame.overlay_hits().is_empty()
            && frame.overview_markers().is_empty()
    );
}
#[test]
fn external_selection_changes_revoke_copies_but_deferred_local_selection_remains_readable() {
    let mut f = Fixture::new("abc", false);
    f.frame();
    let key = f.view.view_key();
    for next in [SelectionRange::new(2, 2), SelectionRange::new(1, 3)] {
        let borrow = f.store.borrow();
        f.view
            .set_selection(SelectionSet::single(SelectionRange::new(0, 2)));
        assert_eq!(f.view.selected_text().as_deref(), Some("ab"));
        drop(borrow);
        f.view.synchronize();
        assert_eq!(f.view.selected_text().as_deref(), Some("ab"));
        f.store
            .borrow_mut()
            .set_selection(key, SelectionSet::single(next))
            .unwrap();
        assert!(f.view.selected_text().is_none());
        f.view.synchronize();
        assert_eq!(
            f.view.selected_text().as_deref(),
            (!next.is_collapsed()).then_some("bc")
        );
    }
}

impl Fixture {
    fn accept(&mut self, id: u64) {
        let outcome = self
            .ai
            .accept_hunk(
                &mut self.store.borrow_mut(),
                self.view.view_key(),
                AiHunkId(id),
                1,
            )
            .unwrap();
        assert!(matches!(outcome, TransactionOutcome::Committed(_)));
        self.frame();
    }
    fn display(&self) -> &str {
        self.view
            .snapshot()
            .display_map()
            .paragraphs()
            .next()
            .unwrap()
            .1
            .text()
            .unwrap()
    }
}

#[test]
fn mid_grapheme_edits_preview_as_blocks_and_commit_exact_bytes() {
    for (text, range) in [
        ("e\u{301}x", 1..1),
        ("e\u{301}x", 0..1),
        ("e\u{301}x", 1..3),
        ("👩‍💻!", 4..4),
        ("👩‍💻!", 7..11),
    ] {
        let mut f = Fixture::new(text, false);
        f.add(1, range.clone(), "Z", true);
        f.frame();
        assert_eq!(f.display(), text);
        assert_eq!(f.view.snapshot().bands().len(), 1);
        assert_eq!(f.ghost.cache_stats().pinned_bytes, 1);
        assert_eq!(f.view.snapshot().overlay_hits().len(), 2);
        f.accept(1);
        let mut expected = text.to_owned();
        expected.replace_range(range, "Z");
        assert_eq!(f.view.rope().to_string(), expected);
    }
}

#[test]
fn wrapped_huge_band_seeks_and_measures_with_one_budget_per_frame() {
    for budget in [0, 2, 16, 1000] {
        let mut f = Fixture::new("a", true);
        f.view.set_config(
            f.view
                .config()
                .clone()
                .with(|c| c.max_off_viewport_measurements_per_frame = budget),
        );
        f.add(1, 0..1, &"x\n".repeat(100_000), false);
        while f.view.advance_background_work(StepBudget::UNLIMITED) {}
        for width in [480., 211.] {
            f.bounds.width = width;
            let before = f.ghost.cache_stats().misses;
            f.frame();
            let stats = f.ghost.cache_stats();
            assert!(stats.misses - before <= 64);
            assert!(stats.misses - before <= stats.pinned_chunks + budget.min(16));
            let base = f.view.viewport().extents().default_line_height();
            assert_eq!(
                f.view.snapshot().bands()[0].band().height(),
                30. + 100_000. * base
            );
            assert_eq!(
                f.view.wake_demand(0) == WakeDemand::ContinuousFrame,
                budget > 0
            );
            f.view.set_scroll(0., 80_000. * f64::from(base));
            f.frame();
            assert!(f.ghost.cache_stats().misses - stats.misses <= 64);
            assert!(f.ghost.cache_stats().pinned_chunks > 0);
            let before = f.ghost.cache_stats().misses;
            f.view
                .reproject_without_new_measurements(f.bounds, &mut f.cache);
            assert_eq!(f.ghost.cache_stats().misses, before);
            f.view.set_scroll(0., 0.);
        }
    }
}

#[test]
fn wrapped_estimates_converge_to_editor_heights_and_park() {
    let mut f = Fixture::new("a", true);
    let text = "wide words ".repeat(15);
    f.add(1, 0..1, &format!("{text}\n").repeat(48), false);
    while f.view.advance_background_work(StepBudget::UNLIMITED) {}
    for width in [410., 230.] {
        f.bounds.width = width;
        let mut oracle = EditorView::new(&text, f.view.config().clone(), EditorTheme::dark());
        oracle.prepare_frame(f.bounds, &mut f.cache);
        let h = oracle
            .snapshot()
            .display_map()
            .paragraphs()
            .next()
            .unwrap()
            .2
            .height();
        assert!(h > 40.);
        f.frame();
        assert_eq!(f.view.wake_demand(0), WakeDemand::ContinuousFrame);
        for _ in 0..25 {
            let old = f.ghost.cache_stats().misses;
            f.frame();
            assert!(f.ghost.cache_stats().misses - old <= 2);
            if f.view.wake_demand(0) == WakeDemand::Parked {
                break;
            }
        }
        assert_eq!(f.view.wake_demand(0), WakeDemand::Parked);
        assert_eq!(f.view.snapshot().bands()[0].band().height(), 30. + 48. * h);
    }
}

#[test]
fn growing_wrapped_tail_keeps_the_band_reading_offset() {
    let mut f = Fixture::new("a", true);
    f.bounds.width = 200.;
    f.add(1, 0..1, &"word ".repeat(250), false);
    f.frame();
    f.view.set_scroll(0., 530.5);
    f.frame();
    let reading = |f: &Fixture| {
        let y = f.view.scroll_offset().1;
        let (band, top) = f.view.block_band_at_offset(y).unwrap();
        (band.id(), y - top)
    };
    let before = reading(&f);
    assert!(before.1 > 400.);
    for _ in 0..32 {
        f.append(1, "x");
        f.frame();
        assert_eq!(reading(&f), before);
    }
}

#[test]
fn growing_inline_and_amplified_tabs_switch_to_bounded_virtual_rows() {
    for (ch, limit) in [("x", 256), ("\t", 32)] {
        let mut f = Fixture::new("ab", false);
        f.view.set_config(f.view.config().clone().with(|c| {
            c.tab_width = 16;
            c.max_cached_lines = 4;
        }));
        f.add(1, 1..1, &ch.repeat(limit), false);
        f.frame();
        assert!(f.view.snapshot().bands().is_empty());
        f.append(1, ch);
        f.frame();
        assert_eq!(f.view.snapshot().bands().len(), 1);
        let chunk = ch.repeat(4096);
        let initial = f.ghost.cache_stats().misses;
        for _ in 0..255 {
            f.append(1, &chunk);
            f.frame();
            assert_eq!(f.display(), "ab");
            let stats = f.ghost.cache_stats();
            assert_eq!(stats.pinned_chunks, 1);
            assert!(stats.pinned_bytes <= 2048);
            assert!(stats.pinned_charge <= 600_000);
            assert_eq!(stats.misses, initial + 1);
            assert!(stats.entries <= 256 && stats.bytes <= 4 << 20);
            assert!(f.view.snapshot().stats().cached_lines <= 4);
        }
        f.finish(1);
        f.frame();
        let replacement = f.ai.hunk(AiHunkId(1)).unwrap().replacement();
        assert_eq!(replacement.len(), limit + 1 + 255 * 4096);
    }
    let mut f = Fixture::new(&"a".repeat(258), false);
    f.add(1, 1..258, "x", true);
    f.frame();
    assert_eq!(f.view.snapshot().bands().len(), 1);
    f.accept(1);
    assert_eq!(f.view.rope().to_string(), "ax");
}

#[test]
fn owner_retirement_shrinks_width_and_clamps_horizontal_scroll() {
    for reproject in [false, true] {
        for mode in ["reject", "noop", "detach", "drop"] {
            let text = "x".repeat(160);
            let mut f = Fixture::new(&format!("a{text}"), false);
            f.frame();
            f.bounds.width += f.view.current_scroll_limits().0 as f32 + 40.;
            f.frame();
            assert_eq!(f.view.current_scroll_limits().0, 0.);
            f.add(1, 1..161, &text, false);
            f.frame();
            let x = f.view.current_scroll_limits().0;
            assert!(x > 500.);
            f.view.set_scroll(x, 0.);
            f.frame();
            assert_eq!(f.view.scroll_offset().0, x);
            match mode {
                "reject" => {
                    f.ai.reject_hunk(AiHunkId(1)).unwrap();
                    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
                }
                "noop" => {
                    f.finish(1);
                    assert_eq!(f.ai.hunk(AiHunkId(1)).unwrap().state(), HunkState::NoOp);
                    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
                }
                "detach" => assert!(f.ghost.detach(&mut f.view)),
                _ => drop(f.ghost),
            }
            let frame = if reproject {
                f.view
                    .reproject_without_new_measurements(f.bounds, &mut f.cache)
            } else {
                f.view.prepare_frame(f.bounds, &mut f.cache)
            };
            assert_eq!(frame.scroll_limits().0, 0., "{mode}");
            assert_eq!(frame.scroll_offset().0, 0., "{mode}");
        }
    }
}

#[test]
fn fractional_origins_scale_and_scroll_preserve_only_visible_actions() {
    let mut f = Fixture::new(&"abc\n".repeat(80), false);
    f.view
        .set_config(f.view.config().clone().with(|c| c.scale_factor = 1.25));
    f.add(1, 4..7, "replacement", true);
    f.add(2, 9..10, "inline", true);
    let prompt =
        InlinePromptSession::open(3, Default::default(), Default::default(), &mut f.view).unwrap();
    for n in 0..24 {
        let fraction = n as f32 / 29.;
        f.bounds = Rect::new(11.11 + fraction, 20.37 + fraction, 600.77, 350.55);
        f.view.set_scroll(0., f64::from(fraction));
        f.frame();
        let hits = f.view.snapshot().overlay_hits();
        assert_eq!(
            hits.iter()
                .filter(|h| f.ghost.resolve_hit(h).is_some())
                .count(),
            4
        );
        assert_eq!(
            hits.iter()
                .filter(|h| prompt.resolve_hit(h).is_some())
                .count(),
            4
        );
    }
    for id in [1, 2, 3] {
        let hits = f.view.snapshot().overlay_hits();
        let hit = hits
            .iter()
            .find(|h| {
                if id == 3 {
                    prompt.resolve_hit(h).is_some()
                } else {
                    f.ghost.resolve_hit(h) == Some(GhostDiffAction::Accept(AiHunkId(id)))
                }
            })
            .unwrap();
        let y = f.view.scroll_offset().1 + f64::from(hit.bounds().y - f.bounds.y + 3.);
        f.view.set_scroll(0., y);
        f.frame();
        for hit in f.view.snapshot().overlay_hits() {
            if id == 3 {
                assert!(prompt.resolve_hit(hit).is_none());
            } else {
                assert!(
                    !matches!(f.ghost.resolve_hit(hit), Some(GhostDiffAction::Accept(h) | GhostDiffAction::Reject(h)) if h == AiHunkId(id))
                );
            }
        }
    }
}

#[test]
fn underline_ticks_survive_contributed_overview_markers() {
    use fret_render::{Color, DrawCmd};
    let mut f = Fixture::new(&"abc\n".repeat(80), false);
    f.add(1, 4..7, "new", true);
    let diagnostic = Color::from_srgb8(255, 0, 255, 255);
    let mut marks = RangeSetBuilder::new();
    marks.add(
        120,
        123,
        Decoration::wavy_underline(palette_color(diagnostic)),
    );
    let marks = marks.build();
    for explicit in [false, true] {
        let markers = if explicit {
            vec![OverviewMarker::new(30, DiagnosticSeverity::Error)]
        } else {
            vec![]
        };
        f.view.set_diagnostics(marks.clone(), markers);
        f.frame();
        let mut list = DrawList::new();
        f.view
            .paint_minimap(Rect::new(0., 0., 100., 400.), 1., &mut list);
        let has_tick = |color| {
            list.commands().iter().any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, bounds, .. } if *fill == color && bounds.height == 2.5))
        };
        assert!(has_tick(
            GhostDiffTheme::for_background(f.view.theme().background)
                .inserted
                .gutter
        ));
        assert_eq!(has_tick(diagnostic), !explicit);
        assert_eq!(has_tick(f.view.theme().minimap.error_tick), explicit);
    }
}

#[test]
fn streaming_keeps_static_diagnostics_overview_and_unrelated_slices() {
    use std::{cell::Cell, rc::Rc};
    struct Counter(Rc<Cell<usize>>);
    impl OverviewContributor for Counter {
        fn is_dynamic(&self) -> bool {
            false
        }
        fn contribute(&self, _: &PreparedViewportSnapshot, _: &mut Vec<OverviewMarker>) {
            self.0.set(self.0.get() + 1);
        }
    }
    let text = format!("ab\n{}\n{}", "w".repeat(40_000), "abc\n".repeat(8_000));
    let mut f = Fixture::new(&text, false);
    let mut marks = RangeSetBuilder::new();
    for at in (40_004..text.len()).step_by(4) {
        marks.add(at, at + 1, Decoration::wavy_underline(Default::default()));
    }
    let diagnostics = marks.build();
    f.view.set_diagnostics(diagnostics.clone(), vec![]);
    let counter = Rc::new(Cell::new(0));
    f.view.add_overview_contributor(Counter(counter.clone()));
    f.add(1, 1..1, "a", false);
    f.frame();
    let calls = counter.get();
    assert!(calls > 0);
    let width = f.view.current_scroll_limits().0;
    assert!(width > 100_000.);
    f.view.set_scroll(0., 2000.);
    f.frame();
    for _ in 0..10 {
        f.append(1, "x");
        let cost =
            allocation_counter::measure(|| f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap());
        assert!(cost.bytes_total < 32_768, "{cost:?}");
        assert_eq!(f.view.current_scroll_limits().0, width);
        f.view.prepare_frame(f.bounds, &mut f.cache);
        assert_eq!(counter.get(), calls);
        assert_eq!(
            f.view.diagnostics().shared_chunk_count(&diagnostics),
            diagnostics.chunk_count()
        );
    }
}

#[test]
fn synthetic_only_line_keeps_accesskit_caret_without_exporting_preview() {
    for (text, at) in [("", 0), ("abc\n", 4), ("a\n\nb", 2)] {
        let mut f = Fixture::new(text, false);
        f.view
            .set_selection(SelectionSet::single(SelectionRange::new(at, at)));
        f.add(1, at..at, "preview", false);
        for ready in [false, true] {
            if ready {
                f.finish(1);
            }
            f.frame();
            let selection = f.view.a11y_selection().unwrap();
            assert_eq!(selection.anchor, selection.focus);
            let mut found = false;
            f.view.visit_a11y_runs(&mut |r| {
                assert!(!r.text().contains("preview"));
                if r.run_key() == selection.focus.0 {
                    assert_eq!(r.run().bytes(), at..at);
                    assert!(r.text().is_empty());
                    found = true;
                }
            });
            assert!(found);
            let published = fret_a11y::TextA11yAdapter::default()
                .publish(&f.view)
                .unwrap();
            let caret = published.nodes()[0].1.text_selection().unwrap();
            assert_eq!(caret.anchor, caret.focus);
        }
    }
}

#[test]
fn rtl_band_glyph_order_and_geometry_match_committed_paragraph() {
    let mut f = Fixture::new("old", false);
    f.view.set_config(
        f.view
            .config()
            .clone()
            .with(|c| c.show_line_numbers = false),
    );
    f.add(1, 0..3, "שלום (abc 123) مرحبا, 456!", true);
    f.frame();
    let glyphs = |f: &Fixture, y: f32| {
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        list.glyphs()
            .iter()
            .filter(|g| g.y >= y && g.y < y + 21.)
            .map(|g| (g.key, g.x, g.y - y))
            .collect::<Vec<_>>()
    };
    let before = glyphs(&f, f.view.snapshot().bands()[0].rect().y + 30.);
    assert!(before.len() > 15);
    f.accept(1);
    let after = glyphs(
        &f,
        f.view
            .snapshot()
            .display_map()
            .paragraphs()
            .next()
            .unwrap()
            .3[1],
    );
    assert_eq!(before, after);
}

#[test]
fn equal_anchor_streams_keep_identity_order_through_rebuilds() {
    let mut f = Fixture::new("ab", false);
    f.add(2, 1..1, "B", false);
    f.frame();
    f.add(1, 1..1, "A", false);
    for step in 0..6 {
        match step {
            1 => f.append(2, "2"),
            2 => f.append(1, "1"),
            3 => f.finish(2),
            4 => f.finish(1),
            5 => f
                .view
                .set_config(f.view.config().clone().with(|c| c.tab_width = 8)),
            _ => (),
        }
        f.frame();
        assert!(f.display().find('A').unwrap() < f.display().find('B').unwrap());
        let hits = f.view.snapshot().overlay_hits();
        let mut expected = vec![];
        for id in [1, 2] {
            if step >= 5 - id {
                expected.extend([
                    GhostDiffAction::Accept(AiHunkId(id)),
                    GhostDiffAction::Reject(AiHunkId(id)),
                ]);
            }
        }
        assert_eq!(
            hits.iter()
                .filter_map(|h| f.ghost.resolve_hit(h))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(
            hits.windows(2)
                .all(|pair| pair[0].bounds().x < pair[1].bounds().x)
        );
    }
}

#[test]
fn owner_updates_clamp_to_measured_width_without_resetting_valid_offsets() {
    let mut f = Fixture::new(&"w".repeat(200), false);
    f.add(1, 1..1, &"x".repeat(100), false);
    f.frame();
    let old_limit = f.view.current_scroll_limits().0;
    f.view.set_scroll(170., 0.);
    f.frame();
    f.append(1, "x");
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.set_bounds(f.bounds);
    assert_eq!(f.view.scroll_offset().0, 170.);
    f.view.prepare_frame(f.bounds, &mut f.cache);
    assert_eq!(f.view.scroll_offset().0, 170.);
    f.view.set_scroll(old_limit, 0.);
    f.frame();
    f.ai.reject_hunk(AiHunkId(1)).unwrap();
    f.frame();
    let limit = f.view.current_scroll_limits().0;
    assert!(limit > 170. && limit < old_limit);
    assert_eq!(f.view.scroll_offset().0, limit);
}

#[test]
fn same_line_allocation_is_bounded_and_independent_of_arrival_order() {
    for anchors in [1, 16] {
        let mut f = Fixture::with_mode("abcdefghijklmnopq", false, SettlementMode::HostSettled);
        f.view
            .set_config(f.view.config().clone().with(|c| c.tab_width = 16));
        let label = |id: u64| {
            if anchors == 1 {
                format!("{id:04}")
            } else {
                format!("{id:04}{}", "\t".repeat(12))
            }
        };
        let at = |id| (id as usize % anchors) + 1;
        for id in (0..4096).rev() {
            let pos = at(id);
            f.add(id, pos..pos, &label(id), true);
            if id % 512 == 0 {
                f.frame();
            }
        }
        let inspect = |f: &Fixture| {
            let (_, map, p, _) = f.view.snapshot().display_map().paragraphs().next().unwrap();
            let mut boxes = 0;
            p.inline_boxes(|_, _| boxes += 1);
            let mut labels = map
                .runs()
                .iter()
                .filter_map(|r| {
                    r.inline_label()
                        .map(|(_, range)| map.text().unwrap()[range].to_owned())
                })
                .collect::<Vec<_>>();
            labels.sort();
            let display = map.text().unwrap();
            assert!(display.len() - 17 <= 1024);
            assert!(TransformMap::advance_columns(display, 0, 16) - 17 <= 1024);
            assert!(boxes <= 32);
            assert_eq!(boxes, 2 * labels.len());
            assert_eq!(
                f.view.block_bands(f.ghost.owner()).count(),
                4096 - labels.len()
            );
            assert!(!labels.is_empty());
            for (i, label) in labels.iter().enumerate() {
                assert!(label.starts_with(&format!("{i:04}")));
            }
            (labels, display.to_owned())
        };
        let incremental = inspect(&f);
        assert!(f.ghost.detach(&mut f.view));
        f.ghost = GhostDiffSession::attach(&mut f.view);
        f.frame();
        assert_eq!(inspect(&f), incremental);
        for h in f.ai.hunks() {
            assert_eq!(h.state(), HunkState::Ready);
            assert_eq!(h.replacement(), label(h.id().0));
        }
        let mut expected = f.view.rope().to_string();
        expected.insert_str(at(4095), &label(4095));
        // Same-anchor proposals are mutually exclusive. Exercise each against
        // the same live base, then approve the last (demoted) replacement.
        for id in 0..4096 {
            let mut store = f.store.borrow_mut();
            let TransactionOutcome::Proposed(p) =
                f.ai.accept_hunk(&mut store, f.view.view_key(), AiHunkId(id), id)
                    .unwrap()
            else {
                panic!()
            };
            assert_eq!(p.changes().inserted_text(), label(id));
            let decision = if id == 4095 {
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: 1,
                }
            } else {
                HostSettlementDecision::Cancelled
            };
            store
                .settle_host_proposal(p.proposal_id(), decision)
                .unwrap();
        }
        f.frame();
        assert_eq!(f.view.rope().to_string(), expected);
    }
}

#[test]
fn source_chunks_and_ghost_layers_share_one_frame_grant() {
    for limit in [3, 100] {
        let mut f = Fixture::new(&"word ".repeat(25_000), true);
        f.view.set_config(
            f.view
                .config()
                .clone()
                .with(|c| c.max_off_viewport_measurements_per_frame = limit),
        );
        f.add(1, 1..1, &"virtual words \n".repeat(64), false);
        let mut second = GhostDiffSession::attach(&mut f.view);
        second.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        let mut saw_source = false;
        let mut saw_layers = false;
        for _ in 0..80 {
            let pending = f.view.snapshot().pending_measurements();
            let misses = f.ghost.cache_stats().misses + second.cache_stats().misses;
            f.frame();
            let frame = f.view.snapshot();
            let consumed = frame.offscreen_measurements();
            assert!(consumed <= limit.min(16));
            assert_eq!(frame.telemetry().offscreen_measurements(), consumed);
            let source = pending.saturating_sub(frame.pending_measurements());
            let shaped = f.ghost.cache_stats().misses + second.cache_stats().misses - misses;
            assert!(
                source + shaped <= consumed,
                "{source} + {shaped} > {consumed}"
            );
            assert_eq!(source + shaped, consumed);
            saw_source |= source > 0;
            saw_layers |= f.ghost.cache_stats().misses > 0 && second.cache_stats().misses > 0;
            let frame = f
                .view
                .reproject_without_new_measurements(f.bounds, &mut f.cache);
            assert_eq!(frame.offscreen_measurements(), consumed);
            if saw_source && saw_layers {
                break;
            }
        }
        assert!(saw_source && saw_layers);
    }
}

#[test]
fn offscreen_reservations_converge_after_reflow() {
    let mut f = Fixture::new(&format!("a{}b", "\n".repeat(100)), true);
    f.bounds.width = 184.;
    let rows = "some long words to wrap here repeatedly\n".repeat(8);
    f.add(1, 0..1, &rows, true);
    f.add(2, 101..102, &rows, true);
    while f.view.advance_background_work(StepBudget::UNLIMITED) {}
    for _ in 0..20 {
        f.frame();
    }
    let bands = f.view.block_bands(f.ghost.owner()).collect::<Vec<_>>();
    assert_eq!(bands.len(), 2);
    let (a, b) = (bands[0], bands[1]);
    let before = f.view.intrinsic_document_height();
    assert_eq!(a.height(), b.height());
    f.view
        .set_scroll(0., f.view.block_band_top(b.id()).unwrap() + 12.);
    f.frame();
    assert!(
        f.view
            .snapshot()
            .bands()
            .iter()
            .all(|r| r.band().id() == b.id())
    );
    f.bounds.width = 800.;
    f.frame();
    let estimate = 30. + 8. * f.view.viewport().extents().default_line_height();
    assert_eq!(f.view.block_band(a.id()).unwrap().height(), estimate);
    for _ in 0..20 {
        f.frame();
    }
    assert_eq!(f.view.wake_demand(0), WakeDemand::Parked);
    assert_eq!(f.view.block_band(b.id()).unwrap().height(), estimate);
    assert!(a.height() > estimate);
    assert_eq!(
        before - f.view.intrinsic_document_height(),
        f64::from(2. * (a.height() - estimate))
    );
    assert_eq!(f.view.scroll_offset().1, f.view.current_scroll_limits().1);
}

#[test]
fn writable_pass_can_request_another_frame() {
    struct Once(Option<BlockOwnerId>);
    impl EditorLayer for Once {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare(&mut self, frame: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            if frame.is_read_only() {
                return;
            }
            if let Some(owner) = self.0.take() {
                frame.request_frame();
                frame.reserve_width(owner, 900.);
            }
        }
        fn paint(
            &self,
            _: &PreparedViewportSnapshot,
            _: &mut fret_core::paint::EditorPaintContext<'_>,
        ) {
        }
    }
    let mut f = Fixture::new("abc", false);
    while f.view.advance_background_work(StepBudget::UNLIMITED) {}
    let owner = f.view.fresh_band_owner();
    f.view.add_layer(Once(Some(owner)));
    f.frame();
    assert_eq!(f.view.wake_demand(0), WakeDemand::ContinuousFrame);
    f.frame();
    assert_eq!(f.view.wake_demand(0), WakeDemand::Parked);
}

#[test]
fn wrapped_synthetic_caret_and_accessibility_share_affinity_and_visual_row() {
    for text in ["preview words ".repeat(6), "שלום עולם ".repeat(6)] {
        for affinity in [VisualAffinity::Upstream, VisualAffinity::Downstream] {
            let mut f = Fixture::new("", true);
            f.bounds.width = 165.;
            f.view.set_selection(SelectionSet::single(
                SelectionRange::caret(0).with_affinity(affinity),
            ));
            f.add(1, 0..0, &text, false);
            for ready in [false, true] {
                if ready {
                    f.finish(1);
                }
                f.frame();
                let caret = f.view.snapshot().primary_caret().unwrap();
                let (_, _, paragraph, origin) =
                    f.view.snapshot().display_map().paragraphs().next().unwrap();
                assert!(paragraph.visual_lines().len() > 1);
                let visual = paragraph
                    .visual_lines()
                    .iter()
                    .position(|line| {
                        line.y_range
                            .contains(&(caret.y - origin[1] + caret.height * 0.5))
                    })
                    .unwrap();
                let check = |bounds: Rect| {
                    assert_eq!(bounds.width, 0.);
                    assert_eq!(
                        (bounds.x, bounds.y, bounds.height),
                        (caret.x, caret.y, caret.height)
                    );
                };
                let projection = f.view.project_windowed_a11y(&mut f.cache);
                assert_eq!(projection.runs().len(), 1);
                assert_eq!(projection.runs()[0].visual_line, visual);
                check(projection.runs()[0].bounds);
                let mut count = 0;
                f.view.visit_a11y_runs(&mut |r| {
                    check(r.run().bounds());
                    count += 1;
                });
                assert_eq!(count, 1);
            }
        }
    }
}

#[test]
fn virtual_glyphs_switch_atlas_on_each_protection_change() {
    use fret_render::{DrawCmd, GlyphRunSource};
    let mut f = Fixture::new("old", false);
    f.add(1, 0..3, "private virtual row", true);
    for protected in [false, true, false] {
        f.view.set_protected(protected);
        f.frame();
        let start_y = f.view.snapshot().bands()[0].rect().y + 30.;
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        let mut seen = 0;
        for command in list.commands() {
            let DrawCmd::GlyphRun { source, .. } = *command else {
                continue;
            };
            let (start, count, private) = match source {
                GlyphRunSource::Text { start, count } => (start, count, false),
                GlyphRunSource::PrivateText { start, count } => (start, count, true),
                _ => continue,
            };
            for glyph in &list.glyphs()[start as usize..(start + count) as usize] {
                if glyph.y >= start_y {
                    assert_eq!(private, protected);
                    seen += 1;
                }
            }
        }
        assert!(seen >= 15);
    }
}

#[test]
fn line_ending_changes_paint_distinct_header_cues_and_commit_exact_bytes() {
    let mut headers = Vec::new();
    for (source, range, replacement, expected) in [
        ("a\nb", 1..2, "", "ab"),
        ("a\nb", 1..2, "\r\n", "a\r\nb"),
        ("foo", 0..3, "bar", "bar"),
        ("foo", 0..3, "bar\n", "bar\n"),
        ("a\r\nb", 1..3, "", "ab"),
        ("a\rb", 1..2, "", "ab"),
    ] {
        let mut f = Fixture::new(source, false);
        f.add(1, range, replacement, true);
        f.frame();
        let top = f.view.snapshot().bands()[0].rect().y;
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        let header = list
            .glyphs()
            .iter()
            .filter(|g| g.y >= top && g.y < top + 30.)
            .map(|g| g.key)
            .collect::<Vec<_>>();
        assert!(!header.is_empty());
        assert!(!headers.contains(&header));
        headers.push(header);
        f.accept(1);
        assert_eq!(f.view.rope().to_string(), expected);
    }
    assert!(headers[3].len() > headers[2].len());
}

#[test]
fn source_paint_skips_the_entire_inline_label_and_action_box() {
    use fret_render::{Color, DrawCmd, GlyphRunSource};
    let mut f = Fixture::new("abcdef", false);
    let red = Color::from_srgb8(255, 0, 0, 255);
    let magenta = Color::from_srgb8(255, 0, 255, 255);
    let mut mark = Decoration::wavy_underline(palette_color(red));
    mark.paint.background = Some(palette_color(magenta));
    let mut marks = RangeSetBuilder::new();
    marks.add(0, 6, mark);
    f.view.set_diagnostics(marks.build(), vec![]);
    f.add(1, 3..3, "chip", true);
    f.add(2, 0..6, "rewritten", true);
    f.frame();
    let (_, map, p, origin) = f.view.snapshot().display_map().paragraphs().next().unwrap();
    let intervals = map.source_intervals(0..6).collect::<Vec<_>>();
    assert_eq!(intervals.len(), 2);
    let left = p
        .selection_bounds(intervals[0].clone())
        .unwrap()
        .translated(origin);
    let right = p
        .selection_bounds(intervals[1].clone())
        .unwrap()
        .translated(origin);
    let start = left.x + left.width;
    assert!(right.x - start > 132.);
    let theme = GhostDiffTheme::for_background(f.view.theme().background);
    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let mut lines = 0;
    let mut fills = 0;
    for cmd in list.commands() {
        match *cmd {
            DrawCmd::SdfQuad { bounds, fill, .. }
                if [red, magenta, theme.deleted.word, theme.deleted.line].contains(&fill)
                    && bounds.y < left.y + left.height =>
            {
                assert!(
                    bounds.x + bounds.width <= start + 0.01 || bounds.x >= right.x - 0.01,
                    "{cmd:?}"
                );
                lines += usize::from(fill == red);
                fills += usize::from(fill == magenta);
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start: from, count },
                color,
                ..
            } if color == red => {
                for g in &list.glyphs()[from as usize..(from + count) as usize] {
                    assert!(g.x < start || g.x >= right.x - 0.01);
                }
            }
            _ => {}
        }
    }
    assert_eq!((lines, fills), (2, 2));
}

#[path = "composition.rs"]
mod composition;
