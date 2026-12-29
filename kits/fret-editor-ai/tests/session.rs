#![forbid(unsafe_code)]
use fret_editor_ai::{AiStreamPacket::*, HunkState::*, *};
use fret_editor_core::*;
use std::ops::Range;
const SOURCE: &str = "a\r\nbcd 🦀\nz";
const A: AiHunkId = AiHunkId(1);
const B: AiHunkId = AiHunkId(2);
struct Case {
    store: EditorStore,
    doc: DocumentKey,
    view: ViewKey,
    ai: AiEditSession,
}
impl Case {
    fn new(mode: SettlementMode, limits: AiSessionLimits) -> Self {
        let mut store = EditorStore::new();
        let doc = store.open_document(SOURCE, mode);
        let view = store.open_view(doc).unwrap();
        let ai = AiEditSession::new(AiSessionId(0), &store, doc, limits).unwrap();
        Self {
            store,
            doc,
            view,
            ai,
        }
    }
    fn local() -> Self {
        Self::new(SettlementMode::Standalone, Default::default())
    }
    fn packet(&mut self, p: AiStreamPacket) -> Result<PacketOutcome, AiError> {
        self.ai.apply_packet(&self.store, p)
    }
    fn begin(&mut self, id: AiHunkId, r: Range<usize>) {
        self.packet(begin(id, r)).unwrap();
    }
    fn ready(&mut self, id: AiHunkId, r: Range<usize>) {
        self.begin(id, r);
        self.packet(delta(id, 1, "NEW")).unwrap();
        self.packet(finish(id, 2)).unwrap();
    }
    fn state(&self, id: AiHunkId) -> HunkState {
        self.ai.hunk(id).unwrap().state()
    }
    fn text(&self) -> String {
        self.store.document(self.doc).unwrap().rope().to_string()
    }
    fn edit(&mut self, r: Range<usize>, s: &str) {
        let changes =
            ChangeSet::from_edits(self.text().len(), [TextEdit::replace(r.start, r.end, s)])
                .unwrap();
        self.store
            .dispatch_transaction(
                self.doc,
                Some(self.view),
                Transaction::new(changes, EditOrigin::UserInput, 0),
            )
            .unwrap();
    }
    fn all(&mut self) -> Result<AcceptAllOutcome, AiError> {
        self.ai
            .accept_all(&mut self.store, self.view, Default::default(), 99)
    }
    fn blocked(&mut self) {
        let before = self.text();
        assert!(matches!(
            self.all(),
            Err(AiError::UnresolvedConflict { .. })
        ));
        assert_eq!(self.text(), before);
    }
}
fn begin(hunk_id: AiHunkId, range: Range<usize>) -> AiStreamPacket {
    BeginHunk {
        hunk_id,
        base_revision: 0,
        expected_base: SOURCE.get(range.clone()).unwrap_or_default().into(),
        range,
        seq: StreamSeq(0),
    }
}
fn delta(hunk_id: AiHunkId, n: u64, s: &str) -> AiStreamPacket {
    DeltaChunk {
        hunk_id,
        seq: StreamSeq(n),
        chunk: s.into(),
    }
}
fn finish(hunk_id: AiHunkId, n: u64) -> AiStreamPacket {
    FinishHunk {
        hunk_id,
        seq: StreamSeq(n),
    }
}
#[test]
fn reorder_replay_budget_and_cancellation() {
    let mut c = Case::new(
        SettlementMode::Standalone,
        AiSessionLimits::default().with(|l| {
            l.max_buffered_packets_per_hunk = 2;
            l.max_buffered_bytes_per_hunk = 3;
        }),
    );
    c.begin(A, 3..6);
    for p in [delta(A, 2, "two"), finish(A, 3)] {
        assert_eq!(c.packet(p.clone()), Ok(PacketOutcome::Buffered));
        let g = c.ai.generation();
        assert_eq!(c.packet(p), Ok(PacketOutcome::DuplicateIgnored));
        assert_eq!(c.ai.generation(), g);
    }
    assert!(matches!(
        c.packet(delta(A, 4, "")),
        Err(AiError::ReorderBufferFull { .. })
    ));
    assert!(matches!(
        c.packet(delta(A, 2, "xyz")),
        Err(AiError::ConflictingDuplicatePacket { .. })
    ));
    c.packet(delta(A, 1, "one")).unwrap();
    let h = c.ai.hunk(A).unwrap();
    assert_eq!(h.state(), Ready);
    assert_eq!(h.replacement(), "onetwo");
    assert_eq!(h.next_seq(), StreamSeq(4));
    assert!(h.cached_diff().is_some());
    for p in [begin(A, 3..6), delta(A, 2, "two"), finish(A, 3)] {
        assert_eq!(c.packet(p), Ok(PacketOutcome::DuplicateIgnored))
    }
    assert!(matches!(
        c.packet(delta(A, 1, "xyz")),
        Err(AiError::ConflictingDuplicatePacket { .. })
    ));
    c.packet(CancelHunk {
        hunk_id: A,
        seq: StreamSeq(4),
    })
    .unwrap();
    assert_eq!(
        c.state(A),
        Stale {
            reason: StaleReason::CancelledByStream
        }
    );
    c.begin(B, 0..1);
    assert!(matches!(
        c.packet(delta(B, 2, "🦀")),
        Err(AiError::ReorderBufferFull { .. })
    ));
    c.ai.reject_hunk(B).unwrap();
    assert_eq!(c.state(B), Rejected);
}
#[test]
fn packet_permutations_preserve_exact_bytes() {
    for mut seed in 1..=100u64 {
        let mut c = Case::local();
        c.begin(A, 3..6);
        let mut packets = [
            delta(A, 1, "🦀"),
            delta(A, 2, "\r"),
            delta(A, 3, "\n"),
            delta(A, 4, "A"),
            finish(A, 5),
        ];
        for i in 1..packets.len() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            packets.swap(i, (seed as usize) % (i + 1))
        }
        for p in packets {
            c.packet(p.clone()).unwrap();
            assert_eq!(c.packet(p), Ok(PacketOutcome::DuplicateIgnored))
        }
        c.all().unwrap();
        assert_eq!(c.text(), SOURCE.replace("bcd", "🦀\r\nA"));
    }
}
#[test]
fn limits_only_tighten_and_account_for_buffered_payloads() {
    let normal = AiSessionLimits::default();
    let small = normal.with(|l| {
        l.max_packets = 5;
        l.max_hunks = 2;
        l.max_session_bytes = 6;
        l.max_hunk_bytes = 4;
        l.max_buffered_bytes_per_hunk = 3;
        l.max_buffered_packets_per_hunk = 2;
        l.diff_options = l
            .diff_options
            .with_max_ops(0)
            .with_max_bytes(256)
            .with_max_output_bytes(32)
            .with_intraline_limits(1, 1)
    });
    assert_eq!(normal.tightened(small), small);
    assert_eq!(small.tightened(normal), small);
    for session in [false, true] {
        let mut c = Case::new(SettlementMode::Standalone, small);
        c.begin(A, 0..1);
        c.packet(delta(A, 2, "abc")).unwrap();
        let id = if session {
            c.begin(B, 3..5);
            B
        } else {
            A
        };
        assert_eq!(
            c.packet(delta(id, 1, "x")),
            Err(AiError::StreamBudgetExceeded)
        );
        assert_eq!(
            c.state(id),
            Stale {
                reason: StaleReason::StreamBudgetExceeded
            }
        );
    }
}
#[test]
fn sixty_frames_with_disjoint_edits_and_transient_touches() {
    let mut c = Case::local();
    c.begin(A, 3..6);
    for frame in 1..=60 {
        c.edit(0..0, "_");
        c.packet(delta(A, frame, "x")).unwrap();
        c.ai.reconcile(&c.store);
        let n = frame as usize;
        assert_eq!(c.ai.hunk(A).unwrap().anchor_range(), 3 + n..6 + n);
    }
    c.packet(finish(A, 61)).unwrap();
    c.all().unwrap();
    assert_eq!(
        c.text(),
        format!(
            "{}{}",
            "_".repeat(60),
            SOURCE.replace("bcd", &"x".repeat(60))
        )
    );
    let mut c = Case::local();
    c.ready(A, 3..6);
    c.edit(3..3, "X");
    c.edit(3..4, "");
    c.blocked();
    assert!(matches!(c.state(A), Conflicted { .. }));
}
#[test]
fn conservative_ranges_for_early_and_late_begins() {
    for r in [2..2, 1..2, 2..3, 8..9, 8..11] {
        let mut c = Case::local();
        assert_eq!(c.packet(begin(A, r)), Err(AiError::InvalidRange))
    }
    for anchor in [3..6, 4..4] {
        for a in [0, 1, 3, 4, 5, 6, 7, 11] {
            for b in [a, 11] {
                for late in [false, true] {
                    let mut c = Case::local();
                    if !late {
                        c.begin(A, anchor.clone())
                    }
                    c.edit(a..b, "!");
                    if late {
                        c.begin(A, anchor.clone())
                    }
                    c.ai.reconcile(&c.store);
                    if a <= anchor.end && b >= anchor.start {
                        let reason = if a == anchor.end || b == anchor.start {
                            ConflictReason::TouchingUserEdit
                        } else {
                            ConflictReason::OverlappingUserEdit
                        };
                        assert_eq!(c.state(A), Conflicted { reason });
                        c.blocked();
                        c.ai.reject_hunk(A).unwrap();
                        assert_eq!(c.state(A), Rejected)
                    } else {
                        assert_eq!(c.state(A), Streaming);
                        let h = c.ai.hunk(A).unwrap();
                        assert_eq!(&c.text()[h.anchor_range()], h.expected_base());
                    }
                    assert_eq!(c.text(), format!("{}!{}", &SOURCE[..a], &SOURCE[b..]));
                }
            }
        }
    }
    let mut c = Case::local();
    let mut p = begin(A, 3..6);
    if let BeginHunk { expected_base, .. } = &mut p {
        *expected_base = "bad".into()
    }
    c.packet(p).unwrap();
    assert_eq!(
        c.state(A),
        Conflicted {
            reason: ConflictReason::PreconditionMismatch
        }
    );
}
#[test]
fn citations_retain_metadata_across_collapse_eviction_and_close() {
    for scenario in 0..3 {
        let mut c = Case::local();
        c.begin(A, 0..1);
        let id = CitationId(19);
        let mut spec = CitationSpec::new(id, 3..6);
        spec.title = "Site".into();
        spec.uri = "file:source".into();
        spec.excerpt = "bcd".into();
        c.packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(1),
            citation: spec.clone(),
        })
        .unwrap();
        c.edit(1..1, "!!");
        c.ai.reconcile(&c.store);
        assert_eq!(
            c.ai.citation(id).unwrap().state(),
            &CitationAnchorState::Live(5..8)
        );
        c.begin(B, 7..11);
        match scenario {
            0 => c.edit(5..8, ""),
            1 => {
                c.store.set_revision_limits(c.doc, 0, 0).unwrap();
                c.edit(0..0, "x");
                assert_eq!(
                    c.packet(begin(AiHunkId(3), 0..1)),
                    Err(AiError::UnavailableBase(0))
                )
            }
            _ => {
                c.store.close_view(c.view);
                assert!(c.store.close_document(c.doc))
            }
        }
        c.ai.reconcile(&c.store);
        if scenario > 0 {
            assert_eq!(
                c.state(B),
                Stale {
                    reason: if scenario == 1 {
                        StaleReason::RevisionLogEvicted
                    } else {
                        StaleReason::DocumentDetached
                    }
                }
            )
        }
        let source = c.ai.citation(id).unwrap();
        assert_eq!(source.state(), &CitationAnchorState::Orphaned);
        assert_eq!(source.spec(), &spec);
        assert_eq!(source.hunk_id(), A);
    }
}
#[test]
fn accept_all_preflight_and_single_undo() {
    for (a, b) in [(3..6, 5..6), (3..4, 4..6), (4..4, 4..4), (3..6, 4..4)] {
        let mut c = Case::local();
        c.ready(A, a);
        c.ready(B, b);
        c.blocked();
        assert!(
            c.ai.accept_all(
                &mut c.store,
                c.view,
                AcceptAllPolicy::ReadyNonConflicting,
                2
            )
            .is_err()
        );
        assert_eq!(c.text(), SOURCE);
    }
    let mut c = Case::local();
    c.ready(A, 7..11);
    c.ready(B, 0..1);
    let TransactionOutcome::Committed(d) = c.all().unwrap() else {
        panic!()
    };
    assert_eq!(d.transaction().origin(), EditOrigin::Programmatic);
    assert_eq!(d.transaction().changes().edits().count(), 2);
    assert_eq!(c.text(), "NEW\r\nbcd NEW\nz");
    assert_eq!(c.store.document(c.doc).unwrap().history().undo_depth(), 1);
    c.store
        .execute_command(c.view, CommandId::Undo, 100)
        .unwrap();
    assert_eq!(c.text(), SOURCE);
    let mut c = Case::local();
    c.ready(A, 0..1);
    c.begin(B, 3..6);
    c.blocked();
    c.ai.accept_all(
        &mut c.store,
        c.view,
        AcceptAllPolicy::ReadyNonConflicting,
        2,
    )
    .unwrap();
    assert_eq!(c.ai.hunk(B).unwrap().anchor_range(), 5..8);
}
#[test]
fn host_approval_and_veto_use_the_exact_shared_receipt() {
    for batch in [false, true] {
        let mut c = Case::new(SettlementMode::HostSettled, Default::default());
        c.ready(A, 0..1);
        c.ready(B, 3..6);
        for veto in [true, false] {
            let outcome = if batch {
                c.all()
            } else {
                c.ai.accept_hunk(&mut c.store, c.view, A, 1)
            }
            .unwrap();
            let TransactionOutcome::Proposed(p) = outcome else {
                panic!()
            };
            let id = p.proposal_id();
            assert_eq!(c.state(A), PendingSettlement { proposal_id: id });
            c.blocked();
            assert_eq!(c.text(), SOURCE);
            c.store
                .settle_host_proposal(
                    id,
                    if veto {
                        HostSettlementDecision::Rejected
                    } else {
                        HostSettlementDecision::Applied {
                            canonical: p.changes().clone(),
                            revision: 13,
                        }
                    },
                )
                .unwrap();
            c.ai.reconcile(&c.store);
            assert_eq!(c.state(A), if veto { Ready } else { Accepted });
            assert_eq!(c.state(B), if batch && !veto { Accepted } else { Ready });
        }
    }
}

#[test]
fn other_retained_snapshots_are_identity_checked() {
    let mut c = Case::local();
    let foreign = Case::local().store.snapshot(c.doc).unwrap();
    assert_eq!(
        c.ai.apply_packet_at(&c.store, begin(A, 3..6), &foreign),
        Err(AiError::UnavailableBase(0))
    );
    c.edit(0..0, "+");
    let snapshot = c.store.snapshot(c.doc).unwrap();
    c.edit(0..0, "++");
    let packet = BeginHunk {
        hunk_id: A,
        seq: StreamSeq(4),
        base_revision: snapshot.revision(),
        range: 4..7,
        expected_base: "bcd".into(),
    };
    c.ai.apply_packet_at(&c.store, packet, &snapshot).unwrap();
    assert_eq!(c.ai.hunk(A).unwrap().anchor_range(), 6..9);
}
#[test]
fn superseded_approval_rechecks_latest_bytes_and_late_receipt_cannot_commit() {
    let mut c = Case::new(SettlementMode::HostSettled, Default::default());
    c.ready(A, 3..6);
    c.ready(B, 0..1);
    let TransactionOutcome::Proposed(p) = c.ai.accept_hunk(&mut c.store, c.view, A, 4).unwrap()
    else {
        panic!()
    };
    let changes = ChangeSet::from_edits(SOURCE.len(), [TextEdit::insert(4, "!")]).unwrap();
    c.store.sync_host_authoritative(c.doc, changes, 7).unwrap();
    c.blocked();
    assert_eq!(
        c.state(A),
        Conflicted {
            reason: ConflictReason::OverlappingUserEdit
        }
    );
    assert_eq!(c.state(B), Ready);
    assert!(matches!(
        p.settlement(),
        Some(TransactionOutcome::Superseded)
    ));
    assert!(
        c.store
            .settle_host_proposal(
                p.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: 8
                }
            )
            .is_err()
    );
    assert_eq!(c.text(), SOURCE.replace("bcd", "b!cd"));
}
#[test]
fn durable_primary_is_never_retried_after_reactor_failure() {
    struct InvalidFollowUp;
    impl FollowUpReactor for InvalidFollowUp {
        fn follow_up(&self, _: &EditorStore, _: &StoreDelta) -> Option<Transaction> {
            Some(
                Transaction::new(
                    ChangeSet::from_edits(0, [TextEdit::insert(0, "!")]).unwrap(),
                    EditOrigin::Programmatic,
                    4,
                )
                .at_revision(0),
            )
        }
    }
    let mut c = Case::local();
    c.ready(A, 3..6);
    c.store.add_follow_up(InvalidFollowUp);
    assert!(matches!(
        c.all(),
        Ok(TransactionOutcome::CommittedWithFollowUpError { depth: 1, .. })
    ));
    assert_eq!(c.state(A), Accepted);
    assert!(matches!(c.all(), Ok(TransactionOutcome::Unchanged)));
    assert_eq!(c.text(), SOURCE.replace("bcd", "NEW"));
}
#[test]
fn invalid_queued_successor_can_be_corrected_without_losing_prefix() {
    let mut c = Case::local();
    c.begin(A, 3..6);
    let first_cite = AttachCitation {
        hunk_id: A,
        seq: StreamSeq(2),
        citation: CitationSpec::new(CitationId(3), 3..6),
    };
    let dup_cite = AttachCitation {
        hunk_id: A,
        seq: StreamSeq(3),
        citation: CitationSpec::new(CitationId(3), 3..6),
    };
    assert_eq!(c.packet(first_cite), Ok(PacketOutcome::Buffered));
    assert_eq!(c.packet(dup_cite), Ok(PacketOutcome::Buffered));
    assert_eq!(
        c.packet(delta(A, 1, "first")),
        Err(AiError::DuplicateCitation(CitationId(3)))
    );
    assert_eq!(
        c.packet(delta(A, 1, "first")),
        Ok(PacketOutcome::DuplicateIgnored)
    );
    c.packet(finish(A, 3)).unwrap();
    assert_eq!(c.ai.hunk(A).unwrap().replacement(), "first");
    assert!(c.ai.citation(CitationId(3)).is_some());
}

#[path = "session/reconciliation.rs"]
mod reconciliation;
