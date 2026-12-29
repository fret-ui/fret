#![cfg(feature = "editor-view")]
#![forbid(unsafe_code)]
use fret_core::{
    WakeDemand,
    text::{TextA11ySource, TextInputProjection, TextInputTarget},
};
use fret_editor::*;
use fret_editor_ai::{AiStreamPacket::*, *};
use fret_render::{DrawList, Rect};
fn scene(count: usize) -> (EditorView, AiEditSession, TextLayoutCache) {
    let shared = SharedEditorStore::default();
    let mut s = shared.borrow_mut();
    let doc = s.open_document(&"old name\n".repeat(count), SettlementMode::Standalone);
    let key = s.open_view(doc).unwrap();
    let mut ai = AiEditSession::new(AiSessionId(2), &s, doc, Default::default()).unwrap();
    for i in 0..count {
        let hunk_id = AiHunkId(i as u64);
        let start = i * 9;
        for p in [
            BeginHunk {
                hunk_id,
                seq: StreamSeq(0),
                range: start..start + 8,
                expected_base: "old name".into(),
                base_revision: 0,
            },
            DeltaChunk {
                hunk_id,
                seq: StreamSeq(1),
                chunk: "virtual name\nnew row".into(),
            },
            FinishHunk {
                hunk_id,
                seq: StreamSeq(2),
            },
        ] {
            ai.apply_packet(&s, p).unwrap();
        }
    }
    drop(s);
    let mut v = EditorView::from_store(shared, key).unwrap();
    while v.advance_background_work(StepBudget::UNLIMITED) {}
    (v, ai, TextLayoutCache::with_bundled_fonts())
}
#[test]
fn scroll_reuses_resident_paragraphs_and_visits_only_visible_bands() {
    let (mut v, ai, mut cache) = scene(1010);
    let mut ghost = GhostDiffSession::attach(&mut v);
    let bounds = Rect::new(0., 0., 740., 460.);
    let mut list = DrawList::default();
    ghost.sync(&ai, &mut v, &mut cache).unwrap();
    assert_eq!(v.block_bands(ghost.owner()).count(), 1010);
    let mut peak = 0;
    let mut cycle = || {
        for y in [0., 24., 72., 118., 170., 80., 10.] {
            list.clear();
            v.set_scroll(0., y);
            ghost.sync(&ai, &mut v, &mut cache).unwrap();
            v.prepare_frame(bounds, &mut cache);
            v.paint_prepared(bounds, 1., &mut list);
            let t = v.snapshot().telemetry();
            peak = peak.max(t.visited_bands());
            assert!(t.visited_bands() < 64);
            assert_eq!(v.wake_demand(0), WakeDemand::Parked);
        }
    };
    cycle();
    cycle();
    let alloc = allocation_counter::measure(cycle);
    assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
    assert!(peak > 0);
    let stats = ghost.cache_stats();
    assert!(stats.hits > stats.misses && stats.entries <= 256 && stats.bytes <= 4 << 20);
    eprintln!("{alloc:?} peak visits {peak} {stats:?}");
}
#[test]
fn committed_authority_and_removable_owners() {
    for dropped in [true, false] {
        let (mut v, ai, mut cache) = scene(1);
        let mut ghost = GhostDiffSession::attach(&mut v);
        let owner = ghost.owner();
        let bounds = Rect::new(0., 0., 640., 300.);
        ghost.sync(&ai, &mut v, &mut cache).unwrap();
        let original = "old name\n";
        v.set_selection(SelectionSet::single(SelectionRange::new(0, original.len())));
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(v.snapshot().bands().len(), 1);
        assert_eq!(v.snapshot().overview_markers().len(), 1);
        let TextInputProjection::Public(input) = v.input_projection() else {
            panic!()
        };
        assert_eq!(input.text(), original);
        assert_eq!(v.selected_text().as_deref(), Some(original));
        assert_eq!(
            v.project_windowed_a11y(&mut cache).ime().window_text(),
            original
        );
        let mut text = String::new();
        v.visit_a11y_runs(&mut |r| text.push_str(r.text()));
        assert_eq!(text.trim_end(), original.trim_end());
        let access = fret_a11y::TextA11yAdapter::default().publish(&v).unwrap();
        let published: String = access.nodes()[1..]
            .iter()
            .filter_map(|(_, n)| n.value())
            .collect();
        assert_eq!(published.trim_end(), original.trim_end());
        let hit = v.snapshot().overlay_hits()[0];
        assert_eq!(
            ghost.resolve_hit(&hit),
            Some(GhostDiffAction::Accept(AiHunkId(0)))
        );
        v.prepare_frame(bounds, &mut cache);
        assert!(ghost.resolve_hit(&hit).is_none());
        let hit = v.snapshot().overlay_hits()[1];
        if dropped {
            drop(ghost)
        } else {
            assert!(ghost.detach(&mut v));
            assert!(!ghost.detach(&mut v));
            assert!(ghost.resolve_hit(&hit).is_none())
        }
        let f = v.prepare_frame(bounds, &mut cache);
        assert!(
            f.bands().is_empty() && f.overlay_hits().is_empty() && f.overview_markers().is_empty()
        );
        assert_eq!(v.block_bands(owner).count(), 0);
    }
}

#[test]
fn closing_parent_revokes_hits_before_the_next_sync() {
    let store = SharedEditorStore::default();
    let doc = store
        .borrow_mut()
        .open_document("foo", SettlementMode::Standalone);
    let key = store.borrow_mut().open_view(doc).unwrap();
    let mut ai =
        AiEditSession::new(AiSessionId(1), &store.borrow(), doc, Default::default()).unwrap();
    let mut v = EditorView::from_store(store.clone(), key).unwrap();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut ghost = GhostDiffSession::attach(&mut v);
    let hunk_id = AiHunkId(0);
    for p in [
        BeginHunk {
            hunk_id,
            seq: StreamSeq(0),
            range: 0..3,
            expected_base: "foo".into(),
            base_revision: 0,
        },
        FinishHunk {
            hunk_id,
            seq: StreamSeq(1),
        },
    ] {
        ai.apply_packet(&store.borrow(), p).unwrap();
    }
    ghost.sync(&ai, &mut v, &mut cache).unwrap();
    let f = v.prepare_frame(Rect::new(0., 0., 600., 300.), &mut cache);
    let hit = f.overlay_hits()[0];
    assert!(ghost.resolve_hit(&hit).is_some());
    assert!(store.borrow_mut().close_view(key));
    assert!(ghost.resolve_hit(&hit).is_none());
    assert_eq!(
        ghost.sync(&ai, &mut v, &mut cache),
        Err(AiError::WrongDocument)
    );
}

#[test]
fn stream_only_replaces_the_growing_row_in_a_resident_projection() {
    let shared = SharedEditorStore::default();
    let doc = shared
        .borrow_mut()
        .open_document("a\nb\nc", SettlementMode::Standalone);
    let key = shared.borrow_mut().open_view(doc).unwrap();
    let mut v = EditorView::from_store(shared.clone(), key).unwrap();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut ai =
        AiEditSession::new(AiSessionId(1), &shared.borrow(), doc, Default::default()).unwrap();
    let bounds = Rect::new(0., 0., 690., 480.);
    let mut ghost = GhostDiffSession::attach(&mut v);
    for i in 0..3 {
        let hunk_id = AiHunkId(i);
        let pos = i as usize * 2;
        for p in [
            BeginHunk {
                hunk_id,
                base_revision: 0,
                range: pos..pos,
                expected_base: String::new(),
                seq: StreamSeq(0),
            },
            DeltaChunk {
                hunk_id,
                seq: StreamSeq(1),
                chunk: "alpha\nbeta".into(),
            },
        ] {
            ai.apply_packet(&shared.borrow(), p).unwrap();
        }
    }
    ghost.sync(&ai, &mut v, &mut cache).unwrap();
    v.prepare_frame(bounds, &mut cache);
    fn ghost_ids(v: &EditorView, owner: BlockOwnerId) -> Vec<BlockId> {
        v.block_bands(owner).map(|b| b.id()).collect()
    }
    let original = ghost_ids(&v, ghost.owner());
    let mut seq = 2;
    let mut misses = ghost.cache_stats().misses;
    for chunk in ["!", "\r\nnext", "\nlast"] {
        for ch in chunk.chars() {
            ai.apply_packet(
                &shared.borrow(),
                DeltaChunk {
                    hunk_id: AiHunkId(1),
                    seq: StreamSeq(seq),
                    chunk: ch.to_string(),
                },
            )
            .unwrap();
            seq += 1;
        }
        ghost.sync(&ai, &mut v, &mut cache).unwrap();
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(ghost_ids(&v, ghost.owner()), original);
        misses += 1;
        assert_eq!(ghost.cache_stats().misses, misses);
    }
}

#[path = "views/projection.rs"]
mod projection;
