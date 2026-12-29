use super::*;

struct Rewrite(ChangeSet);
impl TransactionRewriter for Rewrite {
    fn rewrite(
        &self,
        _: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(Some(TransactionRewrite::new(self.0.clone())))
    }
}
struct BadFollowUp;
impl FollowUpReactor for BadFollowUp {
    fn follow_up(&self, _: &EditorStore, _: &StoreDelta) -> Option<Transaction> {
        Some(Transaction::new(ChangeSet::empty(0), EditOrigin::Programmatic, 2).at_revision(0))
    }
}
#[test]
fn canonical_membership_controls_acceptance_in_both_modes() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        for edits in [
            vec![],
            vec![TextEdit::replace(0, 1, "NEW")],
            vec![TextEdit::replace(0, 1, "alt"), TextEdit::delete(3, 6)],
            vec![
                TextEdit::replace(0, 1, "NEW"),
                TextEdit::replace(3, 6, "NEW"),
            ],
        ] {
            for fail in [false, true] {
                let mut c = Case::new(mode, Default::default());
                c.ready(A, 0..1);
                c.ready(B, 3..6);
                let canonical = ChangeSet::from_edits(SOURCE.len(), edits.iter().copied()).unwrap();
                if mode == SettlementMode::Standalone {
                    c.store.add_rewriter(Rewrite(canonical.clone()));
                }
                if fail {
                    c.store.add_follow_up(BadFollowUp);
                }
                let result = match c.all().unwrap() {
                    TransactionOutcome::Proposed(p) => c
                        .store
                        .settle_host_proposal(
                            p.proposal_id(),
                            HostSettlementDecision::Applied {
                                canonical,
                                revision: 7,
                            },
                        )
                        .unwrap(),
                    result => result,
                };
                if fail && !edits.is_empty() {
                    assert!(
                        matches!(
                            result,
                            TransactionOutcome::CommittedWithFollowUpError { .. }
                        ),
                        "{result:?}"
                    );
                }
                c.ai.reconcile(&c.store);
                match edits.as_slice() {
                    [] => assert_eq!((c.state(A), c.state(B)), (Ready, Ready)),
                    [_] => {
                        assert_eq!((c.state(A), c.state(B)), (Accepted, Ready));
                        assert_eq!(c.ai.hunk(B).unwrap().anchor_range(), 5..8);
                    }
                    [a, _] if a.insert == "alt" => {
                        assert!(matches!(c.state(A), Conflicted { .. }));
                        assert!(matches!(c.state(B), Conflicted { .. }));
                    }
                    _ => assert_eq!((c.state(A), c.state(B)), (Accepted, Accepted)),
                }
            }
        }
    }
}
#[test]
fn shared_receipt_survives_document_close() {
    for approve in [true, false] {
        let mut c = Case::new(SettlementMode::HostSettled, Default::default());
        c.ready(A, 0..1);
        c.ready(B, 3..6);
        let TransactionOutcome::Proposed(p) = c.all().unwrap() else {
            panic!()
        };
        if approve {
            c.store
                .settle_host_proposal(
                    p.proposal_id(),
                    HostSettlementDecision::Applied {
                        canonical: p.changes().clone(),
                        revision: 1,
                    },
                )
                .unwrap();
        }
        assert!(c.store.close_document(c.doc));
        if !approve {
            assert!(matches!(
                p.settlement(),
                Some(TransactionOutcome::Superseded)
            ));
        }
        c.ai.reconcile(&c.store);
        for id in [A, B] {
            assert_eq!(
                c.state(id),
                if approve {
                    Accepted
                } else {
                    Stale {
                        reason: StaleReason::DocumentDetached,
                    }
                }
            );
        }
    }
}
#[test]
fn noops_preserve_history_and_do_not_participate_in_batches() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        let mut c = Case::new(mode, Default::default());
        if mode == SettlementMode::Standalone {
            c.edit(0..0, "!");
            c.store.execute_command(c.view, CommandId::Undo, 1).unwrap();
        }
        let rev = c.store.document(c.doc).unwrap().revision();
        for (id, r) in [(A, 3..3), (B, 3..6)] {
            c.begin(id, r.clone());
            c.packet(delta(id, 1, &SOURCE[r])).unwrap();
            c.packet(finish(id, 2)).unwrap();
            assert_eq!(c.state(id), NoOp);
            for _ in 0..2 {
                assert!(matches!(
                    c.ai.accept_hunk(&mut c.store, c.view, id, 1),
                    Ok(TransactionOutcome::Unchanged)
                ));
            }
        }
        assert!(matches!(c.all(), Ok(TransactionOutcome::Unchanged)));
        let doc = c.store.document(c.doc).unwrap();
        assert_eq!(doc.revision(), rev);
        assert_eq!(doc.history().undo_depth(), 0);
        if mode == SettlementMode::Standalone {
            assert_eq!(doc.history().redo_depth(), 1);
        }
        c.ready(AiHunkId(3), 3..4);
        let outcome = c.all().unwrap();
        let changes = match &outcome {
            TransactionOutcome::Proposed(p) => p.changes(),
            TransactionOutcome::Committed(d) => d.canonical_changes(),
            _ => panic!(),
        };
        assert_eq!(
            changes.edits().collect::<Vec<_>>(),
            [TextEdit::replace(3, 4, "NEW")]
        );
    }
}
#[test]
fn last_sequence_is_reserved_for_terminal_packets() {
    let max = u64::MAX;
    for first in [max - 2, max - 1, max] {
        for cancel in [true, false] {
            let mut c = Case::local();
            let mut p = begin(A, 3..6);
            if let BeginHunk { seq, .. } = &mut p {
                *seq = StreamSeq(first);
            }
            if first == max {
                assert_eq!(c.packet(p), Err(AiError::SequenceExhausted));
                continue;
            }
            c.packet(p.clone()).unwrap();
            assert_eq!(c.packet(p), Ok(PacketOutcome::DuplicateIgnored));
            if first == max - 2 {
                c.packet(delta(A, max - 1, "ok")).unwrap();
            }
            assert_eq!(
                c.packet(delta(A, max, "x")),
                Err(AiError::SequenceExhausted)
            );
            assert_eq!(
                c.packet(AttachCitation {
                    hunk_id: A,
                    seq: StreamSeq(max),
                    citation: CitationSpec::new(CitationId(0), 0..1)
                }),
                Err(AiError::SequenceExhausted)
            );
            let end = if cancel {
                CancelHunk {
                    hunk_id: A,
                    seq: StreamSeq(max),
                }
            } else {
                finish(A, max)
            };
            c.packet(end.clone()).unwrap();
            assert_eq!(c.packet(end), Ok(PacketOutcome::DuplicateIgnored));
            assert_eq!(
                c.state(A),
                if cancel {
                    Stale {
                        reason: StaleReason::CancelledByStream,
                    }
                } else {
                    Ready
                }
            );
        }
    }
}
#[test]
fn citation_tracks_raw_bytes_through_crlf_and_undo() {
    for step in [false, true] {
        let mut store = EditorStore::new();
        let doc = store.open_document("x\n", SettlementMode::Standalone);
        let view = store.open_view(doc).unwrap();
        let mut ai = AiEditSession::new(AiSessionId(1), &store, doc, Default::default()).unwrap();
        ai.apply_packet(&store, begin(A, 0..0)).unwrap();
        let id = CitationId(1);
        ai.apply_packet(
            &store,
            AttachCitation {
                hunk_id: A,
                seq: StreamSeq(1),
                citation: CitationSpec::new(id, 1..2),
            },
        )
        .unwrap();
        store
            .dispatch_transaction(
                doc,
                Some(view),
                Transaction::new(
                    ChangeSet::from_edits(2, [TextEdit::insert(1, "\r")]).unwrap(),
                    EditOrigin::UserInput,
                    0,
                ),
            )
            .unwrap();
        if step {
            ai.reconcile(&store);
            assert_eq!(
                ai.citation(id).unwrap().state(),
                &CitationAnchorState::BoundarySplit(2..3)
            );
        }
        store.execute_command(view, CommandId::Undo, 1).unwrap();
        ai.reconcile(&store);
        assert_eq!(
            ai.citation(id).unwrap().state(),
            &CitationAnchorState::Live(1..2)
        );
    }
}
#[test]
fn shared_rebase_and_pending_polling_are_bounded() {
    let mut c = Case::new(SettlementMode::HostSettled, Default::default());
    for i in 0..1000 {
        c.ready(AiHunkId(i), 3..6);
    }
    let changes = ChangeSet::from_edits(SOURCE.len(), [TextEdit::insert(0, "!")]).unwrap();
    c.store.sync_host_authoritative(c.doc, changes, 2).unwrap();
    let report = allocation_counter::measure(|| c.ai.reconcile(&c.store));
    assert!(report.count_total <= 4, "{report:?}");
    assert!(c.ai.hunks().all(|h| h.anchor_range() == (4..7)));
    let TransactionOutcome::Proposed(p) = c.ai.accept_hunk(&mut c.store, c.view, A, 3).unwrap()
    else {
        panic!()
    };
    let generation = c.ai.generation();
    let poll = allocation_counter::measure(|| {
        for _ in 0..1000 {
            c.ai.reconcile(&c.store)
        }
    });
    assert_eq!(poll.bytes_total, 0);
    assert_eq!(c.ai.generation(), generation);
    c.store
        .settle_host_proposal(p.proposal_id(), HostSettlementDecision::Rejected)
        .unwrap();
    c.ai.reconcile(&c.store);
    assert_eq!(
        c.ai.changed_since(generation)
            .map(AiHunk::id)
            .collect::<Vec<_>>(),
        [A]
    );
}

#[test]
fn observer_sees_publication_before_partial_batch_receipt() {
    use std::{cell::RefCell, rc::Rc};
    for touched in [false, true] {
        let mut store = EditorStore::new();
        let doc = store.open_document("abcd", SettlementMode::HostSettled);
        let view = store.open_view(doc).unwrap();
        let mut ai = AiEditSession::new(AiSessionId(1), &store, doc, Default::default()).unwrap();
        for (id, range, text) in [(A, 0..1, "NEW"), (B, 3..3, "X")] {
            for packet in [begin(id, range), delta(id, 1, text), finish(id, 2)] {
                ai.apply_packet(&store, packet).unwrap();
            }
        }
        let TransactionOutcome::Proposed(batch) = ai
            .accept_all(&mut store, view, Default::default(), 1)
            .unwrap()
        else {
            panic!()
        };
        let shared = Rc::new(RefCell::new(ai));
        let observer = shared.clone();
        store.observe(move |store, _| observer.borrow_mut().reconcile(store));
        let mut edits = vec![TextEdit::replace(0, 1, "NEW")];
        if touched {
            edits.push(TextEdit::insert(3, "Y"));
        }
        store
            .settle_host_proposal(
                batch.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: ChangeSet::from_edits(4, edits).unwrap(),
                    revision: 1,
                },
            )
            .unwrap();
        let mut ai = shared.borrow_mut();
        assert!(matches!(
            ai.hunk(B).unwrap().state(),
            PendingSettlement { .. }
        ));
        ai.reconcile(&store);
        assert_eq!(ai.hunk(A).unwrap().state(), Accepted);
        let b = ai.hunk(B).unwrap();
        if touched {
            assert!(matches!(b.state(), Conflicted { .. }));
            assert!(ai.accept_hunk(&mut store, view, B, 2).is_err());
        } else {
            assert_eq!(b.state(), Ready);
            assert_eq!(b.anchor_range(), 5..5);
            assert_eq!(
                b.tracked_rope().id(),
                store.document(doc).unwrap().rope().id()
            );
            let TransactionOutcome::Proposed(single) =
                ai.accept_hunk(&mut store, view, B, 2).unwrap()
            else {
                panic!()
            };
            drop(ai);
            store
                .settle_host_proposal(
                    single.proposal_id(),
                    HostSettlementDecision::Applied {
                        canonical: single.changes().clone(),
                        revision: 2,
                    },
                )
                .unwrap();
            assert_eq!(store.document(doc).unwrap().rope().to_string(), "NEWbcXd");
        }
    }
}

#[test]
fn canonical_rewrite_survives_observer_and_eviction_and_blocks_new_sibling() {
    use std::{cell::RefCell, rc::Rc};
    for capacity in [0, 1] {
        for range in [3..3, 3..4, 4..5] {
            let mut c = Case::new(SettlementMode::HostSettled, Default::default());
            c.store
                .set_revision_limits(c.doc, capacity, 1 << 20)
                .unwrap();
            c.ready(A, range);
            let TransactionOutcome::Proposed(p) = c.all().unwrap() else {
                panic!()
            };
            let ai = Rc::new(RefCell::new(c.ai));
            let observer = ai.clone();
            c.store
                .observe(move |s, _| observer.borrow_mut().reconcile(s));
            c.store
                .settle_host_proposal(
                    p.proposal_id(),
                    HostSettlementDecision::Applied {
                        canonical: ChangeSet::from_edits(
                            SOURCE.len(),
                            [TextEdit::replace(0, 4, "alt")],
                        )
                        .unwrap(),
                        revision: 1,
                    },
                )
                .unwrap();
            assert!(matches!(
                ai.borrow().hunk(A).unwrap().state(),
                PendingSettlement { .. }
            ));
            if capacity == 1 {
                // Evict r0 before the next reconciliation of this receipt.
                let len = c.store.document(c.doc).unwrap().rope().len_bytes();
                c.store
                    .sync_host_authoritative(
                        c.doc,
                        ChangeSet::from_edits(len, [TextEdit::insert(len, "!")]).unwrap(),
                        2,
                    )
                    .unwrap();
            }
            let mut ai = ai.borrow_mut();
            ai.reconcile(&c.store);
            let h = ai.hunk(A).unwrap();
            assert!(matches!(h.state(), Conflicted { .. }));
            assert!(h.display_anchor().is_some());
            let doc = c.store.document(c.doc).unwrap();
            let end = doc.rope().len_bytes();
            for packet in [
                BeginHunk {
                    hunk_id: B,
                    base_revision: doc.revision(),
                    range: end..end,
                    expected_base: String::new(),
                    seq: StreamSeq(0),
                },
                delta(B, 1, "ok"),
                finish(B, 2),
            ] {
                ai.apply_packet(&c.store, packet).unwrap();
            }
            assert!(matches!(
                ai.accept_all(
                    &mut c.store,
                    c.view,
                    AcceptAllPolicy::RejectOnAnyConflict,
                    3
                ),
                Err(AiError::UnresolvedConflict { hunk_id: A, .. })
            ));
            assert_eq!(ai.hunk(B).unwrap().state(), Ready);
            assert_eq!(c.store.document(c.doc).unwrap().proposals().len(), 0);
        }
    }
}

#[test]
fn debug_redacts_stream_ledger_and_citation_payloads() {
    let mut store = EditorStore::new();
    let doc = store.open_document("secret-source", SettlementMode::Standalone);
    let mut ai = AiEditSession::new(AiSessionId(42), &store, doc, Default::default()).unwrap();
    let mut citation = CitationSpec::new(CitationId(1), 0..13);
    citation.title = "secret-title".into();
    citation.uri = "secret-uri".into();
    citation.excerpt = "secret-excerpt".into();
    let check = |v: &dyn std::fmt::Debug| {
        for text in [format!("{v:?}"), format!("{v:#?}")] {
            assert!(!text.contains("secret"));
        }
    };
    check(&citation);
    for packet in [
        BeginHunk {
            hunk_id: A,
            base_revision: 0,
            range: 0..13,
            expected_base: "secret-source".into(),
            seq: StreamSeq(0),
        },
        delta(A, 1, "secret-output"),
        AttachCitation {
            hunk_id: A,
            citation,
            seq: StreamSeq(2),
        },
        finish(A, 3),
    ] {
        check(&packet);
        ai.apply_packet(&store, packet).unwrap();
    }
    check(&ai);
    check(ai.hunk(A).unwrap());
    check(ai.citation(CitationId(1)).unwrap());
    let view = store.open_view(doc).unwrap();
    let outcome: AcceptOutcome = ai.accept_hunk(&mut store, view, A, 1).unwrap();
    check(&outcome);
    check(&AiError::Transaction(TransactionError::Rejected(
        TransactionRejection::new("secret-reason"),
    )));
    #[cfg(feature = "editor-view")]
    {
        let mut header = InlinePromptHeader::default();
        header.title = "secret-title".into();
        header.status_label = "secret-status".into();
        check(&header);
    }
}

#[test]
fn one_standalone_rewrite_conflicts_with_every_covered_intent_without_history() {
    let mut c = Case::local();
    c.store.set_revision_limits(c.doc, 0, 0).unwrap();
    c.ready(A, 0..1);
    c.ready(B, 3..3);
    let canonical =
        ChangeSet::from_edits(SOURCE.len(), [TextEdit::replace(0, SOURCE.len(), "猫")]).unwrap();
    c.store.add_rewriter(Rewrite(canonical));
    assert!(matches!(c.all().unwrap(), TransactionOutcome::Committed(_)));
    for id in [A, B] {
        let h = c.ai.hunk(id).unwrap();
        assert!(matches!(h.state(), Conflicted { .. }));
        let r = h.display_anchor().unwrap();
        assert!(c.store.document(c.doc).unwrap().rope().slice(r).is_ok());
    }
    c.blocked();
}

#[test]
fn endpoint_conflict_precedes_stream_exhaustion() {
    for ready in [false, true] {
        for session_limit in [false, true] {
            for reconcile_first in [false, true] {
                for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
                    let mut c = Case::new(
                        mode,
                        AiSessionLimits::default().with(|l| {
                            if session_limit {
                                l.max_session_bytes = 8
                            } else {
                                l.max_hunk_bytes = 4
                            }
                        }),
                    );
                    if ready {
                        c.ready(A, 0..1);
                    } else {
                        c.begin(A, 0..1);
                    }
                    c.ready(B, 3..4);
                    if mode == SettlementMode::Standalone {
                        c.edit(1..1, "X");
                    } else {
                        c.store
                            .sync_host_authoritative(
                                c.doc,
                                ChangeSet::from_edits(SOURCE.len(), [TextEdit::insert(1, "X")])
                                    .unwrap(),
                                1,
                            )
                            .unwrap();
                    }
                    if reconcile_first {
                        c.ai.reconcile(&c.store);
                    }
                    assert_eq!(
                        c.packet(delta(A, if ready { 3 } else { 1 }, "abcd")),
                        Err(AiError::InvalidTransition(A))
                    );
                    assert_eq!(
                        c.state(A),
                        Conflicted {
                            reason: ConflictReason::TouchingUserEdit
                        }
                    );
                    c.blocked();
                    assert_eq!(c.state(B), Ready);
                    assert_eq!(c.store.document(c.doc).unwrap().proposals().len(), 0);
                }
            }
        }
    }
}

#[test]
fn omitted_member_uses_receipt_before_retained_suffix() {
    for (capacity, later) in [(0, false), (0, true), (1, true)] {
        let mut c = Case::new(SettlementMode::HostSettled, Default::default());
        c.store
            .set_revision_limits(c.doc, capacity, 1 << 20)
            .unwrap();
        c.ready(A, 0..1);
        c.begin(B, 3..4);
        c.packet(delta(B, 1, "D")).unwrap();
        c.packet(finish(B, 2)).unwrap();
        let TransactionOutcome::Proposed(batch) = c.all().unwrap() else {
            panic!()
        };
        c.store
            .settle_host_proposal(
                batch.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: ChangeSet::from_edits(
                        SOURCE.len(),
                        [TextEdit::replace(0, 1, "NEW")],
                    )
                    .unwrap(),
                    revision: 7,
                },
            )
            .unwrap();
        if later {
            c.store
                .sync_host_authoritative(
                    c.doc,
                    ChangeSet::from_edits(SOURCE.len() + 2, [TextEdit::insert(0, "!")]).unwrap(),
                    8,
                )
                .unwrap();
        }
        c.ai.reconcile(&c.store);
        assert_eq!(c.state(A), Accepted);
        if later && capacity == 0 {
            assert_eq!(
                c.state(B),
                Stale {
                    reason: StaleReason::RevisionLogEvicted
                }
            );
            continue;
        }
        let b = c.ai.hunk(B).unwrap();
        assert_eq!(b.state(), Ready);
        assert_eq!(b.anchor_range(), if later { 6..7 } else { 5..6 });
        assert_eq!(&c.text()[b.anchor_range()], b.expected_base());
        assert!(matches!(c.all(), Ok(TransactionOutcome::Proposed(_))));
    }
}

#[test]
fn illegal_ready_packets_cannot_retire_an_overlapping_peer_at_capacity() {
    for illegal in [
        delta(A, 3, "x"),
        finish(A, 3),
        delta(A, 5, "x"),
        finish(A, 5),
    ] {
        let mut c = Case::new(
            SettlementMode::Standalone,
            AiSessionLimits::default().with(|l| l.max_packets = 6),
        );
        c.ready(A, 3..5);
        c.ready(B, 4..6);
        let generation = c.ai.generation();
        assert_eq!(c.packet(illegal), Err(AiError::InvalidTransition(A)));
        assert_eq!(c.ai.generation(), generation);
        assert_eq!(c.state(A), Ready);
        assert!(matches!(
            c.all(),
            Err(AiError::UnresolvedConflict {
                reason: Some(ConflictReason::PeerHunkOverlap),
                ..
            })
        ));
        assert_eq!(c.text(), SOURCE);
    }
}

#[test]
fn buffered_cancellation_blocks_submission_until_gap_fills() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        for cancel_first in [false, true] {
            let mut c = Case::new(mode, Default::default());
            c.begin(A, 3..6);
            c.ready(B, 0..1);
            let mut packets = [
                finish(A, 1),
                CancelHunk {
                    hunk_id: A,
                    seq: StreamSeq(3),
                },
            ];
            if cancel_first {
                packets.reverse()
            }
            for p in packets {
                c.packet(p).unwrap();
            }
            assert_eq!(c.state(A), Ready);
            assert!(c.ai.hunk(A).unwrap().has_pending_cancel());
            assert!(matches!(
                c.ai.accept_hunk(&mut c.store, c.view, A, 0),
                Err(AiError::InvalidTransition(A))
            ));
            assert!(matches!(c.all(), Err(AiError::InvalidTransition(A))));
            assert_eq!(c.state(B), Ready);
            assert_eq!(c.text(), SOURCE);
            let outcome =
                c.ai.accept_all(
                    &mut c.store,
                    c.view,
                    AcceptAllPolicy::ReadyNonConflicting,
                    1,
                )
                .unwrap();
            let changes = match &outcome {
                TransactionOutcome::Committed(d) => d.canonical_changes(),
                TransactionOutcome::Proposed(p) => p.changes(),
                _ => panic!(),
            };
            assert_eq!(
                changes.edits().collect::<Vec<_>>(),
                [TextEdit::replace(0, 1, "NEW")]
            );
            c.packet(AttachCitation {
                hunk_id: A,
                seq: StreamSeq(2),
                citation: CitationSpec::new(CitationId(1), 3..6),
            })
            .unwrap();
            assert_eq!(
                c.state(A),
                Stale {
                    reason: StaleReason::CancelledByStream
                }
            );
            assert!(!c.ai.hunk(A).unwrap().has_pending_cancel());
        }
    }
}

#[test]
fn invalid_in_order_citations_preserve_ready_overlap_at_capacity() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        let mut c = Case::new(mode, AiSessionLimits::default().with(|l| l.max_packets = 7));
        c.ready(A, 3..5);
        c.ready(B, 4..6);
        let used = CitationId(1);
        c.packet(AttachCitation {
            hunk_id: B,
            seq: StreamSeq(3),
            citation: CitationSpec::new(used, 0..1),
        })
        .unwrap();
        let generation = c.ai.generation();
        for seq in [StreamSeq(3), StreamSeq(4)] {
            for (id, range, error) in [
                (used, 3..5, AiError::DuplicateCitation(used)),
                (CitationId(2), 2..3, AiError::InvalidRange),
                (CitationId(2), 3..3, AiError::InvalidRange),
                (CitationId(2), 7..8, AiError::InvalidRange),
            ] {
                let mut citation = CitationSpec::new(id, range);
                citation.excerpt = "no payload copy".repeat(32);
                let packet = AttachCitation {
                    hunk_id: A,
                    seq,
                    citation,
                };
                let alloc =
                    allocation_counter::measure(|| assert_eq!(c.packet(packet), Err(error)));
                assert_eq!(alloc.bytes_total, 0);
                assert_eq!(c.ai.generation(), generation);
                assert_eq!(c.state(A), Ready);
                assert_eq!(c.state(B), Ready);
                assert!(matches!(
                    c.all(),
                    Err(AiError::UnresolvedConflict {
                        reason: Some(ConflictReason::PeerHunkOverlap),
                        ..
                    })
                ));
                assert_eq!(c.text(), SOURCE);
            }
        }
    }
}

#[test]
fn valid_over_budget_ready_citation_preserves_ready_overlap_in_both_modes() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        let mut c = Case::new(mode, AiSessionLimits::default().with(|l| l.max_packets = 6));
        c.ready(A, 3..5);
        c.ready(B, 4..6);
        let generation = c.ai.generation();
        // Valid citation packet arriving after A is already Ready exceeds max_packets.
        let err = c.packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(3),
            citation: CitationSpec::new(CitationId(1), 0..1),
        });
        assert_eq!(err, Err(AiError::StreamBudgetExceeded));
        // A must remain Ready (not demoted to Stale), preserving PeerHunkOverlap on accept_all.
        assert_eq!(c.ai.generation(), generation);
        assert_eq!(c.state(A), Ready);
        assert_eq!(c.state(B), Ready);
        assert!(matches!(
            c.all(),
            Err(AiError::UnresolvedConflict {
                reason: Some(ConflictReason::PeerHunkOverlap),
                ..
            })
        ));
        assert_eq!(c.text(), SOURCE);
    }
}

#[test]
fn accept_hunk_discards_and_refunds_buffered_ready_citations() {
    let mut c = Case::new(
        SettlementMode::Standalone,
        AiSessionLimits::default().with(|l| l.max_packets = 7),
    );
    // A uses 3 packets (seq 0..=2) and becomes Ready.
    c.ready(A, 0..1);
    // Buffer an out-of-order citation at seq 4 (leaving gap at seq 3): packet count = 4.
    let outcome = c
        .packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(4),
            citation: CitationSpec::new(CitationId(1), 3..6),
        })
        .unwrap();
    assert_eq!(outcome, PacketOutcome::Buffered);

    // Accepting A while seq 4 is buffered must discard and refund the buffered packet.
    c.ai.accept_hunk(&mut c.store, c.view, A, 1).unwrap();
    assert_eq!(c.state(A), Accepted);
    assert!(c.ai.hunk(A).unwrap().citations().is_empty());

    // Neither filling the old gap nor resending seq 4 may claim DuplicateIgnored.
    assert_eq!(
        c.packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(3),
            citation: CitationSpec::new(CitationId(2), 3..6),
        }),
        Err(AiError::InvalidTransition(A))
    );
    assert_eq!(
        c.packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(4),
            citation: CitationSpec::new(CitationId(1), 3..6),
        }),
        Err(AiError::InvalidTransition(A))
    );

    // Refunded packet budget must allow B (3 packets) + 1 citation = 4 packets (total 3 + 4 = 7).
    c.ready(B, 5..7);
    assert_eq!(
        c.packet(AttachCitation {
            hunk_id: B,
            seq: StreamSeq(3),
            citation: CitationSpec::new(CitationId(1), 5..7),
        }),
        Ok(PacketOutcome::Applied)
    );
}

#[test]
fn over_budget_ready_citation_after_edit_still_publishes_shift_generation() {
    let mut c = Case::new(
        SettlementMode::Standalone,
        AiSessionLimits::default().with(|l| l.max_packets = 3),
    );
    c.ready(A, 3..5);
    let old_gen = c.ai.generation();

    // Edit strictly before A without calling session.reconcile first.
    let len = c.store.document(c.doc).unwrap().rope().len_bytes();
    let cs = ChangeSet::from_edits(len, [TextEdit::insert(0, "!")]).unwrap();
    c.store
        .dispatch_transaction(
            c.doc,
            Some(c.view),
            Transaction::new(cs, EditOrigin::UserInput, 1),
        )
        .unwrap();

    // Delivering an over-budget valid citation reconciles A to 4..6 before returning StreamBudgetExceeded.
    assert_eq!(
        c.packet(AttachCitation {
            hunk_id: A,
            seq: StreamSeq(3),
            citation: CitationSpec::new(CitationId(1), 0..1),
        }),
        Err(AiError::StreamBudgetExceeded)
    );
    assert_eq!(c.state(A), Ready);
    assert_eq!(c.ai.hunk(A).unwrap().anchor_range(), 4..6);
    assert!(
        c.ai.generation() > old_gen,
        "reconciled shift before StreamBudgetExceeded must advance generation"
    );
    assert_eq!(
        c.ai.changed_since(old_gen)
            .map(AiHunk::id)
            .collect::<Vec<_>>(),
        vec![A]
    );
    // Subsequent reconcile must be idempotent without dropping the recorded shift.
    c.ai.reconcile(&c.store);
    assert_eq!(c.ai.hunk(A).unwrap().anchor_range(), 4..6);
}

#[test]
fn host_settled_partial_batch_omitted_hunks_reconcile_cleanly() {
    let mut store = EditorStore::new();
    let text = "aa bb ".repeat(64);
    let doc = store.open_document(&text, SettlementMode::HostSettled);
    let view = store.open_view(doc).unwrap();
    let mut ai = AiEditSession::new(AiSessionId(1), &store, doc, Default::default()).unwrap();

    // Create 32 disjoint Ready hunks (at offsets 0, 12, 24, ...).
    let mut half_edits = Vec::new();
    for i in 0..32usize {
        let id = AiHunkId(i as u64 + 1);
        let at = i * 12;
        for p in [
            BeginHunk {
                hunk_id: id,
                base_revision: 0,
                range: at..at + 2,
                expected_base: "aa".into(),
                seq: StreamSeq(0),
            },
            DeltaChunk {
                hunk_id: id,
                seq: StreamSeq(1),
                chunk: "XXXX".into(),
            },
            FinishHunk {
                hunk_id: id,
                seq: StreamSeq(2),
            },
        ] {
            ai.apply_packet(&store, p).unwrap();
        }
        if i % 2 == 0 {
            half_edits.push(TextEdit::replace(at, at + 2, "XXXX"));
        }
    }
    let TransactionOutcome::Proposed(p) = ai
        .accept_all(&mut store, view, AcceptAllPolicy::RejectOnAnyConflict, 1)
        .unwrap()
    else {
        panic!("expected HostSettled proposal");
    };
    let canonical = ChangeSet::from_edits(text.len(), half_edits).unwrap();
    store
        .settle_host_proposal(
            p.proposal_id(),
            HostSettlementDecision::Applied {
                canonical,
                revision: 1,
            },
        )
        .unwrap();
    ai.reconcile(&store);

    let after = store.document(doc).unwrap().rope().to_string();
    for i in 0..32usize {
        let id = AiHunkId(i as u64 + 1);
        let h = ai.hunk(id).unwrap();
        if i % 2 == 0 {
            assert_eq!(h.state(), Accepted);
        } else {
            assert_eq!(h.state(), Ready);
            // Each preceding even hunk grew by +2 bytes ("aa" -> "XXXX").
            let prior_even = i.div_ceil(2);
            let expected_start = i * 12 + prior_even * 2;
            assert_eq!(h.anchor_range(), expected_start..expected_start + 2);
            assert_eq!(&after[h.anchor_range()], "aa");
        }
    }
}
