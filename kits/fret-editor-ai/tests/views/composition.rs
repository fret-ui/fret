use super::*;
use fret_editor_diff::{SideBySideDiffCoordinator, UnifiedInlineDiffView, diff};
use fret_render::{DrawCmd, GlyphRunSource};

#[test]
fn tab_deletions_have_one_ink_span_per_source_island() {
    let mut f = Fixture::new(&"\t".repeat(2048), false);
    for id in 0..4096 {
        f.add(id, 0..2048, "", false);
    }
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    for split in [false, true] {
        if split {
            f.view
                .set_inlay_hints(vec![InlayHint::themed(1024, InlayHintKind::Type, "real")]);
        }
        let mut list = DrawList::new();
        let alloc = allocation_counter::measure(|| {
            f.view.prepare_frame(f.bounds, &mut f.cache);
            f.view.paint_prepared(f.bounds, 1., &mut list);
        });
        assert!(alloc.bytes_total < 32 << 20, "{alloc:?}");
        let map = f.view.snapshot().display_map();
        let (_, transform, _, _) = map.paragraphs().next().unwrap();
        let expected = if split { 2 } else { 1 };
        assert_eq!(transform.source_intervals(0..2048).count(), expected);
        assert_eq!(map.paint_span_count(), expected + usize::from(split));
        let theme = GhostDiffTheme::for_background(f.view.theme().background);
        assert_eq!(
            list.commands()
                .iter()
                .filter(
                    |cmd| matches!(cmd,DrawCmd::SdfQuad{fill,..} if *fill==theme.deleted.gutter)
                )
                .count(),
            1
        );
    }
}

#[test]
fn prompt_does_not_survive_transient_line_deletion() {
    for action in ["insert", "undo", "evict", "prefix"] {
        let mut f = Fixture::new("a\nb\nc", false);
        let prompt =
            InlinePromptSession::open(1, Default::default(), Default::default(), &mut f.view)
                .unwrap();
        f.frame();
        let doc = f.view.document_key();
        let key = f.view.view_key();
        let mut store = f.store.borrow_mut();
        if action == "evict" {
            store.set_revision_limits(doc, 0, 0).unwrap();
        }
        let edit = |store: &mut EditorStore, change| {
            let len = store.document(doc).unwrap().rope().len_bytes();
            let changes = ChangeSet::from_edits(len, [change]).unwrap();
            store
                .dispatch_transaction(
                    doc,
                    Some(key),
                    Transaction::new(changes, EditOrigin::UserInput, 0),
                )
                .unwrap();
        };
        if action == "prefix" {
            edit(&mut store, TextEdit::insert(2, "new\n"));
            edit(&mut store, TextEdit::replace(6, 8, ""));
        } else {
            edit(&mut store, TextEdit::replace(2, 4, ""));
        }
        if action == "insert" {
            edit(&mut store, TextEdit::insert(2, "new\n"));
        } else if action != "prefix" {
            store.execute_command(key, CommandId::Undo, 1).unwrap();
        }
        drop(store);
        f.view.synchronize();
        assert!(!prompt.is_open(&f.view));
        f.frame();
        assert!(f.view.snapshot().bands().is_empty());
        assert_eq!(
            f.view.rope().to_string(),
            if matches!(action, "insert" | "prefix") {
                "a\nnew\nc"
            } else {
                "a\nb\nc"
            }
        );
    }
}

#[test]
fn inline_capacity_is_shared_and_released_across_owners() {
    for size in [3, 90] {
        let mut f = Fixture::new("ab", false);
        let mut peer = GhostDiffSession::attach(&mut f.view);
        for id in 1..=16 {
            f.add(id, 1..1, &"x".repeat(size), true);
            f.frame();
            peer.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        }
        let inspect = |f: &mut Fixture| {
            f.frame();
            let (_, map, p, _) = f.view.snapshot().display_map().paragraphs().next().unwrap();
            let mut boxes = 0;
            p.inline_boxes(|_, _| boxes += 1);
            let extra = map.text().unwrap().len() - 2;
            assert!(boxes <= 32 && extra <= 1024);
            assert_eq!(boxes, if size == 3 { 32 } else { 20 });
            (boxes, extra)
        };
        let incremental = inspect(&mut f);
        assert!(f.ghost.detach(&mut f.view));
        assert!(peer.detach(&mut f.view));
        f.ghost = GhostDiffSession::attach(&mut f.view);
        peer = GhostDiffSession::attach(&mut f.view);
        f.frame();
        peer.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        assert_eq!(inspect(&mut f), incremental);
        assert_eq!(f.view.block_bands(peer.owner()).count(), 16);
        assert!(f.ghost.detach(&mut f.view));
        peer.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        assert!(f.view.block_bands(peer.owner()).count() < 16);
    }
}

#[test]
fn demoted_actions_follow_full_hunk_identity_across_rebuilds() {
    for base in [0, 1 << 50] {
        let mut f = Fixture::new("ab", false);
        for id in (1..=18).rev() {
            f.add(base + id, 1..1, "x", true);
            f.frame();
        }
        for _ in 0..2 {
            f.frame();
            let mut hits: Vec<_> = f
                .view
                .snapshot()
                .overlay_hits()
                .iter()
                .filter_map(|h| {
                    let GhostDiffAction::Accept(id) = f.ghost.resolve_hit(h)? else {
                        return None;
                    };
                    (id.0 > base + 16).then_some((h.bounds().y, id.0))
                })
                .collect();
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(
                hits.iter().map(|h| h.1).collect::<Vec<_>>(),
                [base + 17, base + 18]
            );
            assert!(f.ghost.detach(&mut f.view));
            f.ghost = GhostDiffSession::attach(&mut f.view);
        }
    }
}

#[test]
fn offscreen_inline_width_survives_visible_pass() {
    let mut f = Fixture::new(
        &format!("{}\n{}", "w".repeat(200), "a\n".repeat(200)),
        false,
    );
    f.add(1, 1..1, "x", false);
    f.frame();
    f.view.set_scroll(170., 2000.);
    f.frame();
    assert!(
        f.view
            .snapshot()
            .display_map()
            .paragraphs()
            .all(|(line, ..)| line > 0)
    );
    f.append(1, "x");
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.set_bounds(f.bounds);
    f.view.prepare_frame(f.bounds, &mut f.cache);
    assert_eq!(f.view.scroll_offset().0, 170.);
}

#[test]
fn offscreen_wrap_retirement_preserves_independent_band_and_reading_anchor() {
    for detach in [false, true] {
        let mut f = Fixture::new(&"ab\n".repeat(200), true);
        f.bounds.width = 190.;
        let _prompt =
            InlinePromptSession::open(0, Default::default(), Default::default(), &mut f.view)
                .unwrap();
        f.frame();
        let initial = f.view.row_height_breakdown(0).unwrap();
        let limit = f.view.current_scroll_limits().1;
        f.add(1, 1..1, &"word ".repeat(46), false);
        f.frame();
        assert!(
            f.view.row_height_breakdown(0).unwrap().natural_content()
                > initial.natural_content() * 2.
        );
        f.view.set_scroll(0., 2000.);
        f.frame();
        let top = f.view.snapshot().first_visible_line().unwrap();
        assert!(top > 20);
        if detach {
            assert!(f.ghost.detach(&mut f.view));
        } else {
            f.ai.reject_hunk(AiHunkId(1)).unwrap();
            f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        }
        assert!(!f.view.row_height_breakdown(0).unwrap().measured());
        f.view.prepare_frame(f.bounds, &mut f.cache);
        assert_eq!(f.view.snapshot().first_visible_line(), Some(top));
        assert_eq!(f.view.row_height_breakdown(0).unwrap(), initial);
        assert_eq!(f.view.current_scroll_limits().1, limit);
    }
}

#[test]
fn unified_prefetch_and_ghost_share_only_writable_grants() {
    for (budget, unified_first) in [(0, true), (1, true), (3, true), (1, false)] {
        let mut f = Fixture::new("here\n", true);
        f.bounds.height = 120.;
        f.view.set_config(
            f.view
                .config()
                .clone()
                .with(|c| c.max_off_viewport_measurements_per_frame = budget),
        );
        f.add(1, 0..4, &"more\n".repeat(30), true);
        let old = Rope::from(format!("{}here\n", "gone\n".repeat(100)).as_str());
        let diff = diff(&old, f.view.rope(), Default::default());
        let unified = UnifiedInlineDiffView::attach(diff, &mut f.view, &mut f.cache).unwrap();
        if unified_first {
            assert!(f.ghost.detach(&mut f.view));
            f.ghost = GhostDiffSession::attach(&mut f.view);
        }
        f.frame();
        let grant = f.view.snapshot().offscreen_measurements();
        assert_eq!(grant, budget);
        let stats = unified.cache_stats();
        assert!(stats.pinned_chunks > 0 && stats.misses <= stats.pinned_chunks + budget);
        if unified_first && budget > 0 {
            assert!(stats.misses > stats.pinned_chunks);
        }
        f.view
            .reproject_without_new_measurements(f.bounds, &mut f.cache);
        assert_eq!(unified.cache_stats().misses, stats.misses);
        assert_eq!(f.view.snapshot().offscreen_measurements(), grant);
    }
}

#[test]
fn structural_word_ink_stops_at_inline_chip_and_action_box() {
    let mut f = Fixture::new("abcdef", false);
    let mut right = Fixture::new("uvwxyz", false);
    let doc = diff(f.view.rope(), right.view.rope(), Default::default());
    let _split = SideBySideDiffCoordinator::attach(doc, &mut f.view, &mut right.view).unwrap();
    f.add(1, 3..3, "chip", true);
    f.frame();
    let (_, map, p, origin) = f.view.snapshot().display_map().paragraphs().next().unwrap();
    let spans = map
        .source_intervals(0..6)
        .map(|r| p.selection_bounds(r).unwrap().translated(origin))
        .collect::<Vec<_>>();
    assert_eq!(spans.len(), 2);
    let (lo, hi) = (spans[0].x + spans[0].width, spans[1].x);
    assert!(hi - lo > 132.);
    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let word = GhostDiffTheme::for_background(f.view.theme().background)
        .modified
        .word;
    let mut count = 0;
    for cmd in list.commands() {
        if let DrawCmd::SdfQuad { fill, bounds, .. } = *cmd
            && fill == word
        {
            assert!(bounds.x + bounds.width <= lo + 0.01 || bounds.x >= hi - 0.01);
            count += 1;
        }
    }
    assert_eq!(count, 2);
}

#[test]
fn consecutive_blank_deletions_paint_count_and_empty_row_and_commit_exactly() {
    let mut headers = Vec::new();
    for (source, range, expected) in [
        ("a\n\nb", 1..3, "ab"),
        ("a\n\nb", 2..3, "a\nb"),
        ("a\n\r\n\rb", 1..5, "ab"),
    ] {
        let mut f = Fixture::new(source, false);
        f.add(1, range, "", true);
        f.frame();
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        let top = f.view.snapshot().bands()[0].rect().y;
        let word = GhostDiffTheme::for_background(f.view.theme().background)
            .deleted
            .word;
        assert!(list.commands().iter().any(|cmd|matches!(cmd,DrawCmd::SdfQuad{fill,bounds,..} if *fill==word && bounds.y<top && bounds.width==10.)));
        let keys = list
            .glyphs()
            .iter()
            .filter(|g| g.y >= top && g.y < top + 30.)
            .map(|g| g.key)
            .collect::<Vec<_>>();
        assert!(!keys.is_empty() && !headers.contains(&keys));
        headers.push(keys);
        f.accept(1);
        assert_eq!(f.view.rope().to_string(), expected);
    }
}

#[test]
fn prompt_and_deleted_rows_follow_protection_round_trip() {
    let mut f = Fixture::new("here", false);
    f.bounds.width = 900.;
    let mut header = InlinePromptHeader::default();
    header.title = "confidential prompt".into();
    let _prompt = InlinePromptSession::open(0, header, Default::default(), &mut f.view).unwrap();
    let doc = diff(
        &Rope::from("hidden deletion\nhere"),
        f.view.rope(),
        Default::default(),
    );
    let unified = UnifiedInlineDiffView::attach(doc, &mut f.view, &mut f.cache).unwrap();
    for protected in [false, true, false] {
        f.view.set_protected(protected);
        f.frame();
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        for band in f.view.snapshot().bands() {
            let mut seen = 0;
            for cmd in list.commands() {
                let DrawCmd::GlyphRun { source, .. } = *cmd else {
                    continue;
                };
                let (start, count, private) = match source {
                    GlyphRunSource::Text { start, count } => (start, count, false),
                    GlyphRunSource::PrivateText { start, count } => (start, count, true),
                    _ => continue,
                };
                let r = band.rect();
                for glyph in &list.glyphs()[start as usize..(start + count) as usize] {
                    if glyph.x < r.x + 220. && glyph.y >= r.y && glyph.y < r.y + r.height {
                        assert_eq!(private, protected);
                        seen += 1;
                    }
                }
            }
            assert!(
                seen >= 10,
                "{seen} {:?}",
                band.band().owner() == unified.owner()
            );
        }
        assert_eq!(f.view.snapshot().bands().len(), 2);
    }
}

#[test]
fn buffered_cancel_revokes_inline_and_band_accept_actions() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        for cancel_first in [false, true] {
            for range in [0..1, 0..3] {
                let mut f = Fixture::with_mode("abc", false, mode);
                let hunk_id = AiHunkId(1);
                let begin = BeginHunk {
                    hunk_id,
                    seq: StreamSeq(0),
                    expected_base: "abc"[range.clone()].into(),
                    range,
                    base_revision: 0,
                };
                f.ai.apply_packet(&f.store.borrow(), begin).unwrap();
                let actions = |f: &Fixture| {
                    f.view
                        .snapshot()
                        .overlay_hits()
                        .iter()
                        .filter_map(|hit| f.ghost.resolve_hit(hit))
                        .collect::<Vec<_>>()
                };
                let mut packets = [
                    FinishHunk {
                        hunk_id,
                        seq: StreamSeq(1),
                    },
                    CancelHunk {
                        hunk_id,
                        seq: StreamSeq(3),
                    },
                ];
                if cancel_first {
                    packets.reverse()
                }
                for (i, p) in packets.into_iter().enumerate() {
                    f.ai.apply_packet(&f.store.borrow(), p).unwrap();
                    f.frame();
                    assert_eq!(
                        actions(&f).contains(&GhostDiffAction::Accept(hunk_id)),
                        !cancel_first && i == 0
                    );
                }
                assert_eq!(actions(&f), [GhostDiffAction::Reject(hunk_id)]);
                f.ai.apply_packet(
                    &f.store.borrow(),
                    AttachCitation {
                        hunk_id,
                        seq: StreamSeq(2),
                        citation: CitationSpec::new(CitationId(1), 0..1),
                    },
                )
                .unwrap();
                f.frame();
                assert!(actions(&f).is_empty());
                assert!(f.view.snapshot().bands().is_empty());
                assert_eq!(
                    f.ai.hunk(hunk_id).unwrap().state(),
                    HunkState::Stale {
                        reason: StaleReason::CancelledByStream
                    }
                );
            }
        }
    }
}

#[test]
fn recycled_host_ids_never_reuse_a_previous_utf8_prefix() {
    let mut f = Fixture::new("abc", false);
    for text in ["long replacement", "x", "🦀", "é"] {
        f.ai = AiEditSession::new(
            f.ai.id(),
            &f.store.borrow(),
            f.view.document_key(),
            Default::default(),
        )
        .unwrap();
        f.add(1, 1..2, text, false);
        assert_eq!(f.ai.generation(), 2);
        f.frame();
        assert!(f.display().contains(text));
    }
    f.append(1, "!");
    f.frame();
    assert!(f.display().contains("é!"));
}

#[test]
fn streaming_inside_a_wrapped_reading_line_preserves_visual_offset() {
    for budget in [
        0,
        EditorViewConfig::default().max_off_viewport_measurements_per_frame,
    ] {
        let mut f = Fixture::new(
            &format!("{}\n{}", "w".repeat(1000), "a\n".repeat(200)),
            true,
        );
        f.bounds.width = 220.;
        f.view.set_config(
            f.view
                .config()
                .clone()
                .with(|c| c.max_off_viewport_measurements_per_frame = budget),
        );
        f.add(1, 1000..1000, "x", false);
        f.frame();
        let y = 10. * f64::from(f.view.viewport().extents().default_line_height());
        f.view.set_scroll(0., y);
        f.frame();
        for _ in 0..32 {
            f.append(1, "x");
            f.frame();
            let frame = f.view.snapshot();
            assert_eq!(frame.first_visible_line(), Some(0));
            assert_eq!(frame.scroll_offset().1, y);
            assert_eq!(frame.line_screen_y_range(0).unwrap().start, -y as f32);
            assert!(frame.row_height(0).unwrap().measured());
            assert_eq!(frame.offscreen_measurements(), 0);
        }
    }
}

#[test]
fn prompt_tracks_splits_joins_and_permanent_deletions_between_publications() {
    for (first, second, survives) in [
        (
            TextEdit::insert(3, "\n"),
            Some(TextEdit::delete(2, 4)),
            false,
        ),
        (TextEdit::delete(2, 5), None, false),
        (TextEdit::delete(4, 5), Some(TextEdit::delete(2, 4)), true),
        (TextEdit::delete(1, 2), Some(TextEdit::delete(1, 4)), true),
    ] {
        for batched in [true, false] {
            let mut f = Fixture::new("a\nbc\nz", false);
            let prompt =
                InlinePromptSession::open(1, Default::default(), Default::default(), &mut f.view)
                    .unwrap();
            f.frame();
            let doc = f.view.document_key();
            let key = f.view.view_key();
            for edit in [Some(first), second] {
                if let Some(edit) = edit {
                    let len = f.store.borrow().document(doc).unwrap().rope().len_bytes();
                    let changes = ChangeSet::from_edits(len, [edit]).unwrap();
                    f.store
                        .borrow_mut()
                        .dispatch_transaction(
                            doc,
                            Some(key),
                            Transaction::new(changes, EditOrigin::UserInput, 0),
                        )
                        .unwrap();
                } else {
                    f.store
                        .borrow_mut()
                        .execute_command(key, CommandId::Undo, 1)
                        .unwrap();
                }
                if !batched {
                    f.frame();
                }
            }
            f.frame();
            assert_eq!(prompt.is_open(&f.view), survives, "{first:?} {batched}");
        }
    }
}

#[test]
fn ordinary_owner_changes_rearbitrate_full_and_waiting_ghost_lines() {
    for ordinary_first in [false, true] {
        let mut f = Fixture::new("ab", false);
        let ordinary = f.view.fresh_band_owner();
        let mut points = RangeSetBuilder::new();
        for i in 0..32 {
            let mut mark = Decoration::default();
            let mut metric = MetricStyle::default();
            metric.inline_width = Some(5.);
            metric.inline_id = Some(i + 1000);
            mark.metrics = Some(metric);
            points.add_point(1, mark);
        }
        let points = points.build();
        for id in 0..16 {
            f.add(id, 1..1, "x", true);
        }
        let inspect = |f: &mut Fixture, demoted| {
            f.frame();
            let mut boxes = 0;
            let (_, _, p, _) = f.view.snapshot().display_map().paragraphs().next().unwrap();
            p.inline_boxes(|_, _| boxes += 1);
            assert_eq!(boxes, 32);
            assert_eq!(f.view.block_bands(f.ghost.owner()).count(), demoted);
        };
        if !ordinary_first {
            inspect(&mut f, 0);
        }
        f.view.set_owner_decorations(ordinary, points.clone());
        inspect(&mut f, 16);
        f.view.clear_owner_decorations(ordinary);
        inspect(&mut f, 0);
        f.view.set_owner_decorations(ordinary, points);
        inspect(&mut f, 16);
        assert!(f.ghost.detach(&mut f.view));
        assert_eq!(f.view.owner_inline_usage(0, f.ghost.owner()).count(), 32);
        f.view.clear_owner_decorations(ordinary);
        assert_eq!(f.view.owner_inline_usage(0, f.ghost.owner()).count(), 0);
    }
}

#[test]
fn offscreen_inline_retirement_shrinks_the_horizontal_limit() {
    for detach in [false, true] {
        let mut f = Fixture::new(&"ab\n".repeat(200), false);
        f.add(1, 1..1, &"w".repeat(200), false);
        f.frame();
        f.view.set_scroll(170., 2000.);
        f.frame();
        assert_eq!(f.view.scroll_offset().0, 170.);
        assert!(f.view.snapshot().first_visible_line().unwrap() > 0);
        if detach {
            assert!(f.ghost.detach(&mut f.view));
        } else {
            f.ai.reject_hunk(AiHunkId(1)).unwrap();
            f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        }
        f.view.prepare_frame(f.bounds, &mut f.cache);
        assert_eq!(f.view.scroll_offset().0, 0.);
        assert_eq!(f.view.current_scroll_limits().0, 0.);
    }
}

#[test]
fn revision_retirement_remeasures_offscreen_inlays_in_new_line_coordinates() {
    for (line, at, insert, mapped) in [(0, 599, "x", 0), (4, 0, "new\n", 5)] {
        let mut f = Fixture::new(&"ab\n".repeat(200), true);
        f.bounds.width = 180.;
        let owner = f.view.fresh_band_owner();
        let mut points = RangeSetBuilder::new();
        let mut mark = Decoration::default();
        mark.label = Some("word ".repeat(45).into());
        points.add_point(3 * line + 1, mark);
        f.view.set_owner_decorations(owner, points.build());
        f.frame();
        let baseline = f.view.viewport().extents().default_line_height();
        assert!(f.view.row_height_breakdown(line).unwrap().natural_content() > 2. * baseline);
        f.view.set_scroll(0., 2000.);
        f.frame();
        let top = f.view.snapshot().first_visible_line().unwrap();
        f.insert(at, insert);
        assert_eq!(
            f.view.snapshot().first_visible_line(),
            Some(top + mapped - line)
        );
        let row = f.view.row_height_breakdown(mapped).unwrap();
        assert!(row.measured());
        assert_eq!(row.natural_content(), baseline);
    }
}

#[test]
fn privacy_flip_revokes_direct_and_mounted_public_runs_before_preparation() {
    use fret_core::{
        NodeKind, NodeStyle, UiTree,
        layout::{LayoutPass, Length, ViewportMetrics},
        paint::extract_draw_list_with_overlay,
    };
    let mut f = Fixture::new("here", false);
    let mut tree = UiTree::default();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(900.);
            s.height = Length::Px(480.);
        }),
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([900., 480.])));
    f.bounds = tree.bounds(root).unwrap();
    f.view.mount_overlay(root);
    let mut header = InlinePromptHeader::default();
    header.title = "confidential title".into();
    let _prompt = InlinePromptSession::open(0, header, Default::default(), &mut f.view).unwrap();
    let doc = diff(
        &Rope::from("hidden deletion\nhere"),
        f.view.rope(),
        Default::default(),
    );
    let unified = UnifiedInlineDiffView::attach(doc, &mut f.view, &mut f.cache).unwrap();
    f.frame();
    assert_eq!(f.view.snapshot().bands().len(), 2);
    assert!(unified.cache_stats().pinned_chunks > 0);
    let public = |list: &DrawList| {
        list.commands()
            .iter()
            .filter(|cmd| {
                matches!(
                    cmd,
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::Text { .. },
                        ..
                    }
                )
            })
            .count()
    };
    for protected in [false, true] {
        f.view.set_protected(protected);
        let mut list = DrawList::new();
        f.view.paint_prepared(f.bounds, 1., &mut list);
        assert_eq!(public(&list) == 0, protected);
        list.clear();
        extract_draw_list_with_overlay(
            &tree,
            root,
            &mut f.cache,
            &mut Default::default(),
            1.,
            &mut list,
            &mut f.view,
        );
        assert_eq!(public(&list) == 0, protected);
    }
    assert_eq!(unified.cache_stats().pinned_chunks, 0);
    assert_eq!(unified.cache_stats().entries, 0);
}

#[test]
fn disjoint_edits_shift_static_hunks_incrementally_and_preserve_retirement_and_conflict() {
    let mut text = String::new();
    for i in 0..600 {
        text.push_str(&format!("line_{i:04}_content\n"));
    }
    let mut f = Fixture::new(&text, false);
    for i in 100..500 {
        let range = f.view.rope().line_content_range(i).unwrap();
        f.add(i as u64, range, "replacement_a\nreplacement_b", false);
    }
    f.frame();
    let initial_bands = f.view.block_bands(f.ghost.owner()).count();
    assert_eq!(initial_bands, 400);

    // 1) Same-line disjoint edit above all static hunks shifts without rebuilding them.
    f.insert(0, "!");
    assert!(!f.view.take_owner_marks_reset(f.ghost.owner()));
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 400);
    assert_eq!(f.view.snapshot().overview_markers().len(), 400);

    // 2) Multi-line (newline) disjoint edit above all static hunks shifts bands & ticks cleanly.
    f.insert(0, "extra_a\nextra_b\n");
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 400);
    assert_eq!(f.view.snapshot().overview_markers().len(), 400);
    assert!(
        f.view
            .snapshot()
            .overview_markers()
            .iter()
            .all(|m| m.line >= 102 && m.line < 502)
    );

    // 3) Rejecting a hunk in the same revision step as a disjoint edit cleanly retires its shifted ink/band.
    f.ai.reject_hunk(AiHunkId(200)).unwrap();
    f.insert(0, "#");
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 399);
    assert_eq!(f.view.snapshot().overview_markers().len(), 399);

    // 4) Overlapping edit inside a hunk cleanly resets and marks that hunk Conflicted.
    let target = f.ai.hunk(AiHunkId(100)).unwrap().anchor_range().start + 2;
    f.insert(target, "X");
    assert!(matches!(
        f.ai.hunk(AiHunkId(100)).unwrap().state(),
        HunkState::Conflicted { .. }
    ));
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 399);
    assert_eq!(f.view.snapshot().overview_markers().len(), 399);
}

#[test]
fn undo_canceled_edit_conflict_clears_stale_body_like_fresh_attach() {
    let mut f = Fixture::new("abc", false);
    f.add(1, 0..3, "X\nY", true);
    f.frame();
    let initial_band = f.view.block_bands(f.ghost.owner()).next().unwrap();
    assert!(
        initial_band.height() > 30.,
        "ready multi-line hunk must include suggestion body rows"
    );

    // Insert and immediately delete at byte 1 through the store without syncing the view,
    // so the composed ChangeDesc is identity while stepwise reconciliation marks Conflicted.
    let doc = f.view.document_key();
    let key = f.view.view_key();
    let ins = ChangeSet::from_edits(3, [TextEdit::insert(1, "z")]).unwrap();
    f.store
        .borrow_mut()
        .dispatch_transaction(
            doc,
            Some(key),
            Transaction::new(ins, EditOrigin::UserInput, 1),
        )
        .unwrap();
    let del = ChangeSet::from_edits(4, [TextEdit::delete(1, 2)]).unwrap();
    f.store
        .borrow_mut()
        .dispatch_transaction(
            doc,
            Some(key),
            Transaction::new(del, EditOrigin::UserInput, 2),
        )
        .unwrap();

    f.ai.reconcile(&f.store.borrow());
    assert!(matches!(
        f.ai.hunk(AiHunkId(1)).unwrap().state(),
        HunkState::Conflicted { .. }
    ));
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.prepare_frame(f.bounds, &mut f.cache);

    // Compare directly against a freshly attached GhostDiffSession on a second view.
    let key2 = f.store.borrow_mut().open_view(doc).unwrap();
    let mut fresh_view = EditorView::from_store(f.store.clone(), key2).unwrap();
    let mut fresh_ghost = GhostDiffSession::attach(&mut fresh_view);
    fresh_ghost
        .sync(&f.ai, &mut fresh_view, &mut f.cache)
        .unwrap();
    fresh_view.prepare_frame(f.bounds, &mut f.cache);

    let band = f.view.block_bands(f.ghost.owner()).next().unwrap();
    let fresh_band = fresh_view.block_bands(fresh_ghost.owner()).next().unwrap();
    assert_eq!(band.height(), 30.);
    assert_eq!(band.height(), fresh_band.height());
    assert_eq!(f.ghost.cache_stats().pinned_chunks, 0);
    assert_eq!(fresh_ghost.cache_stats().pinned_chunks, 0);
    assert_eq!(
        f.view.current_scroll_limits().0,
        fresh_view.current_scroll_limits().0
    );
}

#[test]
fn cross_owner_same_inline_id_cannot_spoof_ghost_actions_or_paint() {
    let mut f = Fixture::new("ab\ncd", false);
    f.add(1, 0..1, "x", true);
    f.frame();
    // Steal the exact numeric inline_id published by Ghost on line 0.
    let stolen_id = f
        .view
        .snapshot()
        .display_map()
        .paragraphs()
        .next()
        .unwrap()
        .1
        .runs()
        .iter()
        .find_map(|r| r.inline_label().map(|(id, _)| id))
        .expect("inline ghost label id");

    let other = f.view.fresh_band_owner();
    let mut spoof = RangeSetBuilder::new();
    let mut mark = Decoration::default();
    mark.label = Some("spoof".into());
    let mut metric = MetricStyle::default();
    metric.inline_id = Some(stolen_id);
    metric.inline_width = Some(132.);
    mark.metrics = Some(metric);
    spoof.add_point(4, mark);
    f.view.set_owner_decorations(other, spoof.build());
    f.frame();

    let line0_y = f.view.snapshot().line_screen_y_range(0).unwrap();
    let line1_y = f.view.snapshot().line_screen_y_range(1).unwrap();
    let hits: Vec<_> = f
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .filter(|h| f.ghost.resolve_hit(h).is_some())
        .collect();
    assert_eq!(hits.len(), 2, "only Accept and Reject on line 0");
    for hit in hits {
        assert!(
            hit.bounds().y >= line0_y.start && hit.bounds().y < line0_y.end,
            "Ghost hit leaked onto spoofed line: {:?}",
            hit.bounds()
        );
    }

    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let theme = GhostDiffTheme::for_background(f.view.theme().background);
    let spoof_word_fills = list
        .commands()
        .iter()
        .filter(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == theme.inserted.word => {
                bounds.y >= line1_y.start && bounds.y < line1_y.end
            }
            _ => false,
        })
        .count();
    assert_eq!(
        spoof_word_fills, 0,
        "other owner's label with colliding inline_id must not receive Ghost word highlight"
    );
}

#[test]
fn ordinary_owner_edit_retirement_re_admits_waiting_ghost_inline() {
    let mut f = Fixture::new("a\nbc", false);
    let ordinary = f.view.fresh_band_owner();
    let mut points = RangeSetBuilder::new();
    for i in 0..32 {
        let mut mark = Decoration::default();
        let mut metric = MetricStyle::default();
        metric.inline_width = Some(5.);
        metric.inline_id = Some(i + 5000);
        mark.metrics = Some(metric);
        points.add_point(3, mark);
    }
    f.view.set_owner_decorations(ordinary, points.build());
    f.add(1, 3..3, "x", true);
    f.frame();
    assert_eq!(
        f.view.block_bands(f.ghost.owner()).count(),
        1,
        "full line must demote Ghost hunk to a band"
    );

    // Same-line edit on line 0 retires ordinary owner decorations and must notify waiting Ghost on line 1.
    f.insert(0, "!");
    assert_eq!(
        f.view.block_bands(f.ghost.owner()).count(),
        0,
        "retired ordinary decorations must re-admit waiting Ghost hunk back to inline"
    );
}

#[test]
fn local_view_delete_retires_inline_prompt_layer_and_hits() {
    let mut f = Fixture::new("a\nb\nc", false);
    let prompt =
        InlinePromptSession::open(1, Default::default(), Default::default(), &mut f.view).unwrap();
    f.frame();
    assert!(prompt.is_open(&f.view));
    assert_eq!(f.view.snapshot().bands().len(), 1);
    assert!(prompt.handle().content_rect(f.view.snapshot()).is_some());
    assert!(
        f.view
            .snapshot()
            .overlay_hits()
            .iter()
            .any(|h| prompt.resolve_hit(h).is_some())
    );

    // Local direct commit through the SAME EditorView deleting line 1 (`b\n`).
    f.view
        .set_selection(SelectionSet::single(fret_editor_core::SelectionRange::new(
            2, 4,
        )));
    assert!(f.view.backspace(1).unwrap());
    f.frame();

    assert!(!prompt.is_open(&f.view));
    assert_eq!(f.view.snapshot().bands().len(), 0);
    assert!(prompt.handle().content_rect(f.view.snapshot()).is_none());
    assert!(
        f.view
            .snapshot()
            .overlay_hits()
            .iter()
            .all(|h| prompt.resolve_hit(h).is_none()),
        "retired transient prompt layer must not keep active overlay hit regions"
    );
    // Layer registration itself must already have been removed during retirement.
    assert!(!prompt.close(&mut f.view));
}

#[test]
fn cross_owner_band_with_inline_id_cannot_hijack_ghost_overlay_or_actions() {
    let mut f = Fixture::new("ab\ncd", false);
    f.add(1, 0..1, "x", true);
    f.frame();

    // Steal the exact numeric inline_id published by Ghost on line 0.
    let stolen_id = f
        .view
        .snapshot()
        .display_map()
        .paragraphs()
        .next()
        .unwrap()
        .1
        .runs()
        .iter()
        .find_map(|r| r.inline_label().map(|(id, _)| id))
        .expect("inline ghost label id");

    // Another owner registers a visible BlockBand on line 1 with the stolen numeric ID.
    let other = f.view.fresh_band_owner();
    let foreign_band = BlockBand::new(
        BlockId::new(stolen_id),
        other,
        BlockPlacement::AfterLine(1),
        60.,
    )
    .unwrap();
    assert!(f.view.upsert_block_band(foreign_band));
    f.frame();

    let line0_y = f.view.snapshot().line_screen_y_range(0).unwrap();
    let foreign_rect = f
        .view
        .snapshot()
        .bands()
        .iter()
        .find(|b| b.band().id() == foreign_band.id() && b.band().owner() == other)
        .expect("foreign band must be visible")
        .rect();

    // Ghost must publish ONLY the two inline Accept/Reject hits on line 0, never on the foreign band.
    let hits: Vec<_> = f
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .filter(|h| f.ghost.resolve_hit(h).is_some())
        .collect();
    assert_eq!(hits.len(), 2, "only Accept and Reject on line 0");
    for hit in hits {
        assert!(
            hit.bounds().y >= line0_y.start && hit.bounds().y < line0_y.end,
            "Ghost hit leaked onto foreign band: {:?}",
            hit.bounds()
        );
        assert!(
            hit.bounds().intersection(foreign_rect).is_none(),
            "Ghost action hit must not intersect foreign band"
        );
    }

    // Ghost must NOT paint its band background fill or header over the foreign band.
    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let theme = GhostDiffTheme::for_background(f.view.theme().background);
    let foreign_ghost_fills = list
        .commands()
        .iter()
        .filter(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. }
                if *fill == theme.inserted.line || *fill == theme.padding =>
            {
                bounds.intersection(foreign_rect).is_some()
            }
            _ => false,
        })
        .count();
    assert_eq!(
        foreign_ghost_fills, 0,
        "foreign BlockBand with stolen inline numeric ID must not be painted by Ghost"
    );
}

#[test]
fn band_rejected_leaves_projection_and_coverage_atomic_across_retry() {
    use AiStreamPacket::*;
    let mut f = Fixture::new("ab\ncd", false);
    // Streaming inline hunk covering "a" (0..1).
    f.ai.apply_packet(
        &f.store.borrow(),
        BeginHunk {
            hunk_id: AiHunkId(1),
            base_revision: 0,
            range: 0..1,
            expected_base: "a".into(),
            seq: StreamSeq(0),
        },
    )
    .unwrap();
    f.ai.apply_packet(
        &f.store.borrow(),
        DeltaChunk {
            hunk_id: AiHunkId(1),
            seq: StreamSeq(1),
            chunk: "x".into(),
        },
    )
    .unwrap();
    f.frame();
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 0);

    // Exhaust EditorView's reserved band pixel budget via another owner so Ghost's
    // inline -> block transition hits BandRejected.
    let other = f.view.fresh_band_owner();
    let blocker = BlockBand::new_exact(
        BlockId::new(99_999),
        other,
        BlockPlacement::AfterLine(1),
        f64::from(f32::MAX) - 8.,
    )
    .unwrap();
    assert!(f.view.upsert_block_band(blocker));

    f.ai.apply_packet(
        &f.store.borrow(),
        DeltaChunk {
            hunk_id: AiHunkId(1),
            seq: StreamSeq(2),
            chunk: "\nline2".into(),
        },
    )
    .unwrap();
    assert_eq!(
        f.ghost.sync(&f.ai, &mut f.view, &mut f.cache),
        Err(AiError::BandRejected)
    );

    // Release the blocker and retry sync; stale inline decorations must clear and
    // band reservation must succeed cleanly without doubling ink coverage.
    assert!(f.view.remove_owner_block_band(other, blocker.id()));
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.prepare_frame(f.bounds, &mut f.cache);
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 1);
    assert!(
        f.view
            .snapshot()
            .display_map()
            .paragraphs()
            .next()
            .unwrap()
            .1
            .runs()
            .iter()
            .all(|r| r.inline_owner() != Some(f.ghost.owner())),
        "stale inline decoration must be cleared after BandRejected retry"
    );

    // Reject the hunk and verify ZERO residual deleted line/word underlay or dimmed ink.
    f.ai.reject_hunk(AiHunkId(1)).unwrap();
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.prepare_frame(f.bounds, &mut f.cache);
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 0);
    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let theme = GhostDiffTheme::for_background(f.view.theme().background);
    let residual = list
        .commands()
        .iter()
        .filter(|cmd| match cmd {
            DrawCmd::SdfQuad { fill, .. } => {
                *fill == theme.deleted.line
                    || *fill == theme.deleted.word
                    || *fill == theme.deleted.gutter
            }
            _ => false,
        })
        .count();
    assert_eq!(
        residual, 0,
        "BandRejected retry + reject must leave zero residual deletion ink"
    );
}

#[test]
fn try_shift_revision_preserves_pending_wrap_resize_after_readonly_reflow() {
    let mut f = Fixture::new("top\nmid\ntarget\nend", true);
    let long = "wrapping_token ".repeat(24);
    f.add(1, 8..14, &long, true);
    let wide = Rect::new(0., 0., 760., 360.);
    f.bounds = wide;
    f.frame();
    let wide_h = f
        .view
        .block_bands(f.ghost.owner())
        .next()
        .expect("block band in wide viewport")
        .height();

    // Narrow read-only reproject measures a taller wrapped height and queues pending_heights
    // without mutating EditorView's accepted band height yet.
    let narrow = Rect::new(0., 0., 220., 360.);
    f.view
        .reproject_without_new_measurements(narrow, &mut f.cache);
    assert_eq!(
        f.view.block_bands(f.ghost.owner()).next().unwrap().height(),
        wide_h,
        "read-only reproject must not commit band height yet"
    );

    // Insert a line ABOVE the hunk so sync() takes the try_shift_revision fast path.
    let len = f.view.rope().len_bytes();
    let changes = ChangeSet::from_edits(len, [TextEdit::insert(0, "inserted\n")]).unwrap();
    f.store
        .borrow_mut()
        .dispatch_transaction(
            f.view.document_key(),
            None,
            Transaction::new(changes, EditOrigin::UserInput, 1),
        )
        .unwrap();
    f.ai.reconcile(&f.store.borrow());
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();

    // Next writable prepare_frame at narrow width MUST still flush the pending resize!
    f.bounds = narrow;
    f.view.prepare_frame(narrow, &mut f.cache);
    let narrow_h = f
        .view
        .block_bands(f.ghost.owner())
        .next()
        .expect("shifted block band")
        .height();
    assert!(
        narrow_h > wide_h + 10.,
        "pending wrap resize must survive try_shift_revision: wide={wide_h}, narrow={narrow_h}"
    );
}

#[test]
fn peer_inline_demotion_survives_band_rejected_without_new_packets() {
    let mut f = Fixture::new("ab", false);
    f.add(1, 0..1, "x", true);
    f.frame();
    assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 0);

    // Another owner saturates line 0's inline box budget AND exhausts band pixel budget.
    let peer = f.view.fresh_band_owner();
    let mut points = RangeSetBuilder::new();
    for i in 0..32 {
        let mut mark = Decoration::default();
        let mut metric = MetricStyle::default();
        metric.inline_width = Some(5.);
        metric.inline_id = Some(i + 7000);
        mark.metrics = Some(metric);
        points.add_point(1, mark);
    }
    f.view.set_owner_decorations(peer, points.build());
    let blocker = BlockBand::new_exact(
        BlockId::new(88_888),
        peer,
        BlockPlacement::AfterLine(0),
        f64::from(f32::MAX) - 8.,
    )
    .unwrap();
    assert!(f.view.upsert_block_band(blocker));

    // First sync fails BandRejected because Ghost tried to demote inline -> block.
    assert_eq!(
        f.ghost.sync(&f.ai, &mut f.view, &mut f.cache),
        Err(AiError::BandRejected)
    );

    // Release ONLY the blocking band (keep all 32 peer inline boxes, send ZERO new AI packets).
    assert!(f.view.remove_owner_block_band(peer, blocker.id()));
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.prepare_frame(f.bounds, &mut f.cache);

    assert_eq!(
        f.view.block_bands(f.ghost.owner()).count(),
        1,
        "peer-triggered inline demotion must create block band on retry with zero new AI packets"
    );
    let hits = f
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .filter(|h| f.ghost.resolve_hit(h).is_some())
        .count();
    assert_eq!(hits, 2, "Ready block band must expose Accept and Reject");
}

#[test]
fn shift_revision_and_session_switch_stay_atomic_across_band_rejected() {
    use AiStreamPacket::*;
    // Case A: revision shift + inline -> block BandRejected must NOT double-shift p.anchor
    // or leak dimmed foreground ink after retry + reject.
    let mut f = Fixture::new("abc\nfoo\nend", false);
    f.ai.apply_packet(
        &f.store.borrow(),
        BeginHunk {
            hunk_id: AiHunkId(1),
            base_revision: 0,
            range: 4..5,
            expected_base: "f".into(),
            seq: StreamSeq(0),
        },
    )
    .unwrap();
    f.ai.apply_packet(
        &f.store.borrow(),
        DeltaChunk {
            hunk_id: AiHunkId(1),
            seq: StreamSeq(1),
            chunk: "X".into(),
        },
    )
    .unwrap();
    f.frame();

    // Insert 1 byte at offset 0 (same line 0 -> shifts 4..5 to 5..6).
    let len = f.view.rope().len_bytes();
    let cs = ChangeSet::from_edits(len, [TextEdit::insert(0, "!")]).unwrap();
    f.store
        .borrow_mut()
        .dispatch_transaction(
            f.view.document_key(),
            None,
            Transaction::new(cs, EditOrigin::UserInput, 1),
        )
        .unwrap();
    f.ai.reconcile(&f.store.borrow());
    f.view.synchronize();

    let peer = f.view.fresh_band_owner();
    let blocker = BlockBand::new_exact(
        BlockId::new(77_777),
        peer,
        BlockPlacement::AfterLine(2),
        f64::from(f32::MAX) - 8.,
    )
    .unwrap();
    assert!(f.view.upsert_block_band(blocker));

    f.ai.apply_packet(
        &f.store.borrow(),
        DeltaChunk {
            hunk_id: AiHunkId(1),
            seq: StreamSeq(2),
            chunk: "\nmore".into(),
        },
    )
    .unwrap();
    assert_eq!(
        f.ghost.sync(&f.ai, &mut f.view, &mut f.cache),
        Err(AiError::BandRejected)
    );
    assert!(f.view.remove_owner_block_band(peer, blocker.id()));
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.ai.reject_hunk(AiHunkId(1)).unwrap();
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
    f.view.prepare_frame(f.bounds, &mut f.cache);

    // Verify ZERO residual owner foreground dimmed ink AND zero deletion quads.
    let mut list = DrawList::new();
    f.view.paint_prepared(f.bounds, 1., &mut list);
    let fg = f.view.theme().foreground;
    let dimmed = fg.modulate_alpha(0.75);
    assert!(
        list.commands().iter().all(|cmd| !matches!(
            cmd,
            DrawCmd::GlyphRun { color, .. } if *color == dimmed
        )),
        "BandRejected after revision shift must not leak dimmed foreground ink"
    );

    // Case B: switching from session A to session B while replace_owner_bands fails
    // must keep session A intact without mixing partial markers or clearing A's decorations.
    let mut f2 = Fixture::new("ab\ncd", false);
    f2.add(1, 0..1, "x", true);
    f2.frame();
    let mut session_b = AiEditSession::new(
        AiSessionId(2),
        &f2.store.borrow(),
        f2.view.document_key(),
        Default::default(),
    )
    .unwrap();
    session_b
        .apply_packet(
            &f2.store.borrow(),
            BeginHunk {
                hunk_id: AiHunkId(10),
                base_revision: 0,
                range: 3..5,
                expected_base: "cd".into(),
                seq: StreamSeq(0),
            },
        )
        .unwrap();
    session_b
        .apply_packet(
            &f2.store.borrow(),
            DeltaChunk {
                hunk_id: AiHunkId(10),
                seq: StreamSeq(1),
                chunk: "line1\nline2".into(),
            },
        )
        .unwrap();
    let peer2 = f2.view.fresh_band_owner();
    let blocker2 = BlockBand::new_exact(
        BlockId::new(77_778),
        peer2,
        BlockPlacement::AfterLine(1),
        f64::from(f32::MAX) - 8.,
    )
    .unwrap();
    assert!(f2.view.upsert_block_band(blocker2));
    assert_eq!(
        f2.ghost.sync(&session_b, &mut f2.view, &mut f2.cache),
        Err(AiError::BandRejected)
    );
    // Session A's inline label and Ready hits must still be intact!
    f2.view.prepare_frame(f2.bounds, &mut f2.cache);
    assert_eq!(
        f2.view
            .snapshot()
            .overlay_hits()
            .iter()
            .filter(|h| f2.ghost.resolve_hit(h) == Some(GhostDiffAction::Accept(AiHunkId(1))))
            .count(),
        1,
        "failed session switch must keep previous session A projection intact"
    );
}

#[test]
fn out_of_order_buffered_packet_preserves_pending_wrap_resize_offscreen() {
    use AiStreamPacket::*;
    let mut text = String::from("top\nmid\ntarget\n");
    for i in 0..80 {
        text.push_str(&format!("tail line {i}\n"));
    }
    let mut f = Fixture::new(&text, true);
    let long = "wrapping_token ".repeat(24);
    f.ai.apply_packet(
        &f.store.borrow(),
        BeginHunk {
            hunk_id: AiHunkId(1),
            base_revision: 0,
            range: 8..14,
            expected_base: "target".into(),
            seq: StreamSeq(0),
        },
    )
    .unwrap();
    f.ai.apply_packet(
        &f.store.borrow(),
        DeltaChunk {
            hunk_id: AiHunkId(1),
            seq: StreamSeq(1),
            chunk: long,
        },
    )
    .unwrap();
    let wide = Rect::new(0., 0., 760., 360.);
    f.bounds = wide;
    f.frame();
    let wide_h = f.view.block_bands(f.ghost.owner()).next().unwrap().height();

    // Narrow read-only reproject measures the taller wrapped row and queues pending_heights.
    let narrow = Rect::new(0., 0., 220., 360.);
    f.view
        .reproject_without_new_measurements(narrow, &mut f.cache);

    // Insert a line above AND deliver an out-of-order skipped packet (bumps content_gen
    // with empty tail so commit_update takes its no-op early return).
    let len = f.view.rope().len_bytes();
    let cs = ChangeSet::from_edits(len, [TextEdit::insert(0, "ins\n")]).unwrap();
    f.store
        .borrow_mut()
        .dispatch_transaction(
            f.view.document_key(),
            None,
            Transaction::new(cs, EditOrigin::UserInput, 1),
        )
        .unwrap();
    f.ai.reconcile(&f.store.borrow());
    let outcome =
        f.ai.apply_packet(
            &f.store.borrow(),
            DeltaChunk {
                hunk_id: AiHunkId(1),
                seq: StreamSeq(3),
                chunk: "later".into(),
            },
        )
        .unwrap();
    assert_eq!(outcome, PacketOutcome::Buffered);
    f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();

    // Scroll the band completely offscreen BEFORE the next writable layout frame.
    f.view.scroll_line_to_viewport_y(60, 0.);
    f.view.prepare_frame(narrow, &mut f.cache);
    let narrow_h = f.view.block_bands(f.ghost.owner()).next().unwrap().height();
    assert!(
        narrow_h > wide_h + 10.,
        "offscreen pending wrap resize must survive out-of-order buffered packet: wide={wide_h}, narrow={narrow_h}"
    );
}

#[test]
fn fresh_band_owner_skips_decoration_only_owners() {
    let mut f = Fixture::new("hello world", false);
    // Probe one fresh owner, then pre-occupy the next 32 IDs with decoration-only registrations.
    let seed = f.view.fresh_band_owner().get();
    for offset in 1..=32 {
        let reserved = BlockOwnerId::new(seed + offset);
        let mut marks = RangeSetBuilder::new();
        let mut d = Decoration::default();
        d.label = Some("tag".into());
        marks.add_point(5, d);
        f.view.set_owner_decorations(reserved, marks.build());
    }
    let next = f.view.fresh_band_owner();
    assert!(
        next.get() > seed + 32,
        "fresh_band_owner must skip decoration-only owners (got {} after seed {})",
        next.get(),
        seed
    );
}

#[test]
fn saturated_band_budget_allows_simultaneous_hunk_add_and_remove_in_either_id_order() {
    use AiStreamPacket::*;
    // Decompose `f32::MAX - 30` across 3 bands on 3 distinct lines so each height is exact in f64:
    // h1 + h2 + h3 = f32::MAX - 30, leaving exact headroom for one 30px deletion-only hunk band.
    let max_u128 = f32::MAX as u128;
    let h1 = ((max_u128 >> 80) - 1) << 80;
    let h2 = ((1u128 << 40) - 1) << 40;
    let h3 = (1u128 << 40) - 30;
    assert_eq!(h1 + h2 + h3 + 30, max_u128);
    assert_eq!((h1 as f64).ceil() as u128, h1);
    assert_eq!((h2 as f64).ceil() as u128, h2);
    assert_eq!((h3 as f64).ceil() as u128, h3);

    for (existing_id, added_id) in [(2u64, 1u64), (1u64, 2u64)] {
        let mut f = Fixture::new("line0\nline1\nline2\nold_a\nold_b\n", false);
        let peer = f.view.fresh_band_owner();
        for (idx, h) in [(0usize, h1), (1, h2), (2, h3)] {
            let blocker = BlockBand::new_exact(
                BlockId::new(90_000 + idx as u64),
                peer,
                BlockPlacement::AfterLine(idx),
                h as f64,
            )
            .unwrap();
            assert!(f.view.upsert_block_band(blocker));
        }

        // First hunk: multiline deletion (empty replacement -> non-inline band of exact height 30px).
        let pos_existing = f.view.rope().line_start_byte(3).unwrap();
        let end_existing = f.view.rope().line_start_byte(4).unwrap();
        f.ai.apply_packet(
            &f.store.borrow(),
            BeginHunk {
                hunk_id: AiHunkId(existing_id),
                base_revision: 0,
                range: pos_existing..end_existing,
                expected_base: "old_a\n".into(),
                seq: StreamSeq(0),
            },
        )
        .unwrap();
        f.ai.apply_packet(
            &f.store.borrow(),
            FinishHunk {
                hunk_id: AiHunkId(existing_id),
                seq: StreamSeq(1),
            },
        )
        .unwrap();
        f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).unwrap();
        assert_eq!(f.view.block_bands(f.ghost.owner()).count(), 1);
        let old_band = f.view.block_bands(f.ghost.owner()).next().unwrap();
        assert_eq!(old_band.height_f64(), 30.);

        // In ONE sync: reject `existing_id` (-30px) and add `added_id` (+30px).
        // Even when `added_id < existing_id` (BTreeMap order), the net delta is 0px and must commit atomically.
        f.ai.reject_hunk(AiHunkId(existing_id)).unwrap();
        let pos_added = f.view.rope().line_start_byte(4).unwrap();
        let end_added = f.view.rope().len_bytes();
        f.ai.apply_packet(
            &f.store.borrow(),
            BeginHunk {
                hunk_id: AiHunkId(added_id),
                base_revision: 0,
                range: pos_added..end_added,
                expected_base: "old_b\n".into(),
                seq: StreamSeq(0),
            },
        )
        .unwrap();
        f.ai.apply_packet(
            &f.store.borrow(),
            FinishHunk {
                hunk_id: AiHunkId(added_id),
                seq: StreamSeq(1),
            },
        )
        .unwrap();
        f.ghost.sync(&f.ai, &mut f.view, &mut f.cache).expect(
            "atomic band remove+upsert at f32::MAX must succeed regardless of hunk ID order",
        );

        let bands: Vec<_> = f.view.block_bands(f.ghost.owner()).collect();
        assert_eq!(bands.len(), 1);
        assert_ne!(bands[0].id(), old_band.id());
        assert_eq!(bands[0].height_f64(), 30.);
        assert_eq!(f.view.block_band(old_band.id()), None);
    }
}
