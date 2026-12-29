use super::*;
use std::{cell::Cell, rc::Rc};
struct Check(Rc<Cell<usize>>);
impl TransactionValidator for Check {
    fn validate(&self, v: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        self.0.set(self.0.get() + 1);
        if v.transaction().changes().inserted_text() == "!" {
            return Err(TransactionRejection::new("veto"));
        }
        Ok(())
    }
}
struct Rewrite(Rc<Cell<usize>>);
impl TransactionRewriter for Rewrite {
    fn rewrite(
        &self,
        v: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        assert!(self.0.get() > 0);
        let c = v.transaction().changes();
        assert_eq!(c.inserted_text(), "x");
        Ok(Some(TransactionRewrite::new(change(
            "",
            TextEdit::insert(0, "("),
        ))))
    }
}
struct Close;
impl TransactionAmender for Close {
    fn amend(
        &self,
        old: &Rope,
        post: &Rope,
        c: &ChangeSet,
        s: &SelectionSet,
        _: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection> {
        assert_eq!(old, "");
        assert_eq!(post, "(");
        assert_eq!(c.inserted_text(), "(");
        assert_eq!(s.primary().head, 1);
        Ok(Some(
            AmendSpec::new(change("(", TextEdit::insert(1, ")")))
                .with_selection(SelectionSet::caret(1)),
        ))
    }
}
#[test]
fn one_amended_commit_observer_reads_published_document_view_and_snapshot() {
    let (mut s, d, v) = setup("");
    let checks = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let counter = calls.clone();
    s.add_validator(Check(checks.clone()));
    s.add_rewriter(Rewrite(checks.clone()));
    s.add_amender(Close);
    s.observe(move |store, delta| {
        let doc = store.document(d).unwrap();
        let view = store.view(v).unwrap();
        let snapshot = store.snapshot(d).unwrap();
        assert_eq!(snapshot.revision(), delta.revision());
        assert!(snapshot.rope().ptr_eq(doc.rope()));
        assert_eq!(delta.transaction().selection(), Some(view.selection()));
        counter.set(counter.get() + 1);
    });
    assert!(matches!(
        s.dispatch_transaction(
            d,
            Some(v),
            Transaction::new(
                change("", TextEdit::insert(0, "!")),
                EditOrigin::UserInput,
                1
            )
        ),
        Err(TransactionError::Rejected(_))
    ));
    assert_eq!(calls.get(), 0);
    edit(&mut s, d, Some(v), TextEdit::insert(0, "x"));
    assert_eq!(text(&s, d), "()");
    assert_eq!(calls.get(), 1);
    assert_eq!(checks.get(), 4);
    assert_eq!(s.view(v).unwrap().selection().primary().head, 1);
    s.execute_command(v, CommandId::Undo, 2).unwrap();
    assert_eq!(text(&s, d), "");
    s.execute_command(v, CommandId::Redo, 3).unwrap();
    assert_eq!(text(&s, d), "()");
    assert_eq!(calls.get(), 3);
}
struct Repeat;
impl FollowUpReactor for Repeat {
    fn follow_up(&self, s: &EditorStore, delta: &StoreDelta) -> Option<Transaction> {
        let snap = s.snapshot(delta.doc())?;
        assert_eq!(delta.revision(), snap.revision());
        Some(Transaction::new(
            ChangeSet::from_edits(snap.rope().len_bytes(), [TextEdit::insert(0, "+")]).unwrap(),
            EditOrigin::Programmatic,
            1,
        ))
    }
}
#[test]
fn bounded_follow_up_stops_after_four_generations() {
    let (mut s, d, v) = setup("");
    s.add_follow_up(Repeat);
    let tx = Transaction::new(
        change("", TextEdit::insert(0, "x")),
        EditOrigin::UserInput,
        1,
    );
    assert!(matches!(
        s.dispatch_transaction(d, Some(v), tx),
        Ok(TransactionOutcome::CommittedWithFollowUpError { delta, depth: 5, error: TransactionError::FollowUpDepthExceeded }) if delta.revision() == 1
    ));
    assert_eq!(text(&s, d), "++++x");
}
#[test]
fn host_receipts_are_one_shot_revision_fenced_and_have_no_local_undo() {
    let mut s = EditorStore::new();
    let d = s.open_document("abc", SettlementMode::HostSettled);
    let v = s.open_view(d).unwrap();
    let proposal = |s: &mut EditorStore| {
        let tx = Transaction::new(
            change("abc", TextEdit::insert(0, "x")),
            EditOrigin::Paste,
            0,
        );
        let TransactionOutcome::Proposed(p) = s.dispatch_transaction(d, Some(v), tx).unwrap()
        else {
            panic!()
        };
        p.proposal_id()
    };
    for decision in [
        HostSettlementDecision::Rejected,
        HostSettlementDecision::Cancelled,
        HostSettlementDecision::Superseded,
    ] {
        let id = proposal(&mut s);
        s.settle_host_proposal(id, decision).unwrap();
        assert!(
            s.settle_host_proposal(id, HostSettlementDecision::Cancelled)
                .is_err()
        );
    }
    let stale = proposal(&mut s);
    let id = proposal(&mut s);
    assert_eq!(text(&s, d), "abc");
    assert_eq!(s.view(v).unwrap().selection().primary().head, 0);
    let decision = HostSettlementDecision::Applied {
        canonical: change("abc", TextEdit::insert(0, "XYZ")),
        revision: 17,
    };
    s.settle_host_proposal(id, decision.clone()).unwrap();
    assert!(matches!(
        s.settle_host_proposal(stale, decision),
        Err(TransactionError::StaleRevision)
    ));
    assert_eq!(text(&s, d), "XYZabc");
    assert_eq!(s.document(d).unwrap().revision(), 17);
    assert!(!s.document(d).unwrap().history().can_undo());
    let TransactionOutcome::Proposed(p) = s.execute_command(v, CommandId::Undo, 2).unwrap() else {
        panic!()
    };
    assert_eq!(p.origin(), EditOrigin::Undo);
    assert_eq!(text(&s, d), "XYZabc");
}
#[test]
fn ime_fences_cancel_and_never_duplicates_to_unlinked_cursors() {
    let (mut s, d, v) = setup("abcdef");
    let snap = s.snapshot(d).unwrap();
    let set = SelectionSet::from_ranges(
        [
            SelectionRange::caret(0),
            SelectionRange::new(3, 1).with_affinity(VisualAffinity::Upstream),
            SelectionRange::caret(6),
        ],
        1,
        snap.rope(),
    );
    s.set_selection(v, set.clone()).unwrap();
    let generation = s.start_composition(v, None, vec![]).unwrap();
    s.update_composition(v, generation, "猫", Some(DocByte(0)..DocByte(3)))
        .unwrap();
    assert!(s.cancel_composition(v, generation));
    assert_eq!(s.view(v).unwrap().selection(), &set);
    let g = s.start_composition(v, None, vec![]).unwrap();
    assert!(g > generation);
    assert!(s.commit_composition(v, generation, "stale", 1).is_err());
    s.commit_composition(v, g, "猫", 2).unwrap();
    assert_eq!(text(&s, d), "a猫def");
    assert_eq!(s.view(v).unwrap().selection().len(), 3);
    s.execute_command(v, CommandId::Undo, 3).unwrap();
    assert_eq!(s.view(v).unwrap().selection(), &set);
    let g = s
        .start_composition(
            v,
            Some(DocByte(1)..DocByte(3)),
            vec![DocByte(4)..DocByte(5)],
        )
        .unwrap();
    s.commit_composition(v, g, "!", 4).unwrap();
    assert_eq!(text(&s, d), "a!d!f");
    assert!(s.commit_composition(v, g, "late", 5).is_err());
}

#[test]
fn host_receipt_does_not_reset_follow_up_depth() {
    let mut s = EditorStore::new();
    let d = s.open_document("", SettlementMode::HostSettled);
    let v = s.open_view(d).unwrap();
    s.add_follow_up(Repeat);
    s.dispatch_transaction(
        d,
        Some(v),
        Transaction::new(
            change("", TextEdit::insert(0, "x")),
            EditOrigin::UserInput,
            0,
        ),
    )
    .unwrap();
    for depth in 0..=MAX_FOLLOW_UP_DEPTH {
        let p = s.document(d).unwrap().proposals().next().unwrap();
        let result = s.settle_host_proposal(
            p.proposal_id(),
            HostSettlementDecision::Applied {
                canonical: p.changes().clone(),
                revision: depth as u64 + 1,
            },
        );
        if depth == MAX_FOLLOW_UP_DEPTH {
            assert!(matches!(
                result,
                Ok(TransactionOutcome::CommittedWithFollowUpError { delta, depth: 5, error: TransactionError::FollowUpDepthExceeded }) if delta.revision() == 5
            ));
        } else {
            assert!(result.is_ok());
        }
    }
    assert_eq!(text(&s, d), "++++x");
    assert_eq!(s.document(d).unwrap().proposals().len(), 0);
}
struct BadRewrite;
impl TransactionRewriter for BadRewrite {
    fn rewrite(
        &self,
        _: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(Some(TransactionRewrite::new(
            ChangeSet::from_edits(3, [TextEdit::delete(0, 1), TextEdit::delete(1, 3)]).unwrap(),
        )))
    }
}
#[test]
fn invalid_hidden_boundary_from_rewriter_never_publishes() {
    let (mut s, d, v) = setup("猫");
    let before = s.snapshot(d).unwrap();
    s.add_rewriter(BadRewrite);
    let tx = Transaction::new(
        change("猫", TextEdit::insert(0, "x")),
        EditOrigin::Paste,
        42,
    );
    assert!(matches!(
        s.dispatch_transaction(d, Some(v), tx),
        Err(TransactionError::Change(ChangeError::InvalidUtf8Boundary {
            offset: 1
        }))
    ));
    assert!(s.snapshot(d).unwrap().rope().ptr_eq(before.rope()));
    assert!(!s.document(d).unwrap().history().can_undo());
}

struct Supply(ChangeSet);
impl TransactionRewriter for Supply {
    fn rewrite(
        &self,
        _: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(Some(TransactionRewrite::new(self.0.clone())))
    }
}
impl TransactionAmender for Supply {
    fn amend(
        &self,
        _: &Rope,
        _: &Rope,
        _: &ChangeSet,
        _: &SelectionSet,
        _: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection> {
        Ok(Some(AmendSpec::new(self.0.clone())))
    }
}
#[test]
fn structural_boundaries_at_every_stage_and_exact_inverse() {
    for (source, err) in [
        ("a\r\nb", ChangeError::SplitCrLf { offset: 2 }),
        ("a猫b", ChangeError::InvalidUtf8Boundary { offset: 2 }),
    ] {
        for bad in [
            change(source, TextEdit::insert(2, "X")),
            ChangeSet::from_edits(
                source.len(),
                [TextEdit::delete(1, 2), TextEdit::delete(2, 4)],
            )
            .unwrap(),
        ] {
            for stage in 0..3 {
                let (mut s, d, v) = setup(source);
                let mut changes = change(source, TextEdit::replace(0, 1, "q"));
                match stage {
                    0 => changes = bad.clone(),
                    1 => s.add_rewriter(Supply(bad.clone())),
                    _ => s.add_amender(Supply(bad.clone())),
                }
                let tx = Transaction::new(changes, EditOrigin::Undo, 0);
                assert_eq!(
                    s.dispatch_transaction(d, Some(v), tx).unwrap_err(),
                    TransactionError::Change(err)
                );
                assert_eq!(text(&s, d), source);
                assert_eq!(s.document(d).unwrap().revision(), 0);
            }
        }
    }
    let (mut s, d, v) = setup("\rX\n");
    edit(&mut s, d, Some(v), TextEdit::delete(1, 2));
    for (command, expected) in [(CommandId::Undo, "\rX\n"), (CommandId::Redo, "\r\n")] {
        s.execute_command(v, command, 0).unwrap();
        assert_eq!(text(&s, d), expected);
    }
}
struct Sibling(&'static str, Rc<Cell<usize>>);
impl FollowUpReactor for Sibling {
    fn follow_up(&self, s: &EditorStore, delta: &StoreDelta) -> Option<Transaction> {
        if delta.transaction().origin() != EditOrigin::UserInput {
            return None;
        }
        let snap = s.snapshot(delta.doc()).unwrap();
        assert_eq!(snap.revision(), delta.revision());
        assert_eq!(snap.rope(), "x");
        self.1.set(self.1.get() + 1);
        Some(Transaction::new(
            change("x", TextEdit::replace(0, 1, self.0)),
            EditOrigin::Programmatic,
            0,
        ))
    }
}
#[test]
fn siblings_share_snapshot_and_report_primary_on_conflict_or_veto() {
    for first in ["y", "!"] {
        let (mut s, d, v) = setup("");
        s.add_validator(Check(Rc::default()));
        let seen = Rc::new(Cell::new(0));
        for c in [first, "z"] {
            s.add_follow_up(Sibling(c, seen.clone()));
        }
        let tx = Transaction::new(
            change("", TextEdit::insert(0, "x")),
            EditOrigin::UserInput,
            0,
        );
        let TransactionOutcome::CommittedWithFollowUpError {
            delta,
            depth,
            error,
        } = s.dispatch_transaction(d, Some(v), tx).unwrap()
        else {
            panic!()
        };
        assert_eq!(seen.get(), 2);
        assert_eq!((delta.revision(), depth), (1, 1));
        assert_eq!(delta.transaction().changes().inserted_text(), "x");
        if first == "!" {
            assert!(matches!(error, TransactionError::Rejected(_)));
            assert_eq!(text(&s, d), "x");
        } else {
            assert_eq!(error, TransactionError::StaleRevision);
            assert_eq!(text(&s, d), "y");
        }
    }
}
fn propose(
    s: &mut EditorStore,
    d: DocumentKey,
    v: ViewKey,
    origin: EditOrigin,
    at: usize,
) -> ProposedTransaction {
    let tx = Transaction::new(change(&text(s, d), TextEdit::insert(at, "x")), origin, 42)
        .with_selection(SelectionSet::caret(at + 1));
    let TransactionOutcome::Proposed(p) = s.dispatch_transaction(d, Some(v), tx).unwrap() else {
        panic!()
    };
    p
}
#[test]
fn host_authority_retry_and_recovery_bypass_local_veto() {
    let mut s = EditorStore::new();
    let d = s.open_document("猫", SettlementMode::HostSettled);
    let v = s.open_view(d).unwrap();
    let checks = Rc::new(Cell::new(0));
    s.add_validator(Check(checks.clone()));
    let id = propose(&mut s, d, v, EditOrigin::UserInput, 0).proposal_id();
    for (revision, at) in [(0, 0), (1, 1)] {
        assert!(
            s.settle_host_proposal(
                id,
                HostSettlementDecision::Applied {
                    canonical: change("猫", TextEdit::insert(at, "!")),
                    revision
                }
            )
            .is_err()
        );
        assert_eq!(s.document(d).unwrap().proposals().len(), 1);
    }
    s.settle_host_proposal(
        id,
        HostSettlementDecision::Applied {
            canonical: change("猫", TextEdit::insert(0, "!")),
            revision: 8,
        },
    )
    .unwrap();
    assert_eq!(checks.get(), 1);
    assert_eq!(text(&s, d), "!猫");
    propose(&mut s, d, v, EditOrigin::Programmatic, 0);
    let repair = change("!猫", TextEdit::replace(0, 4, "!"));
    assert!(s.sync_host_authoritative(d, repair.clone(), 8).is_err());
    assert_eq!(s.document(d).unwrap().proposals().len(), 1);
    s.sync_host_authoritative(d, repair, 11).unwrap();
    assert_eq!(s.document(d).unwrap().proposals().len(), 0);
    assert_eq!(text(&s, d), "!");
}
#[test]
fn delayed_host_receipt_maps_current_view_and_preserves_live_preedit() {
    let mut s = EditorStore::new();
    let d = s.open_document("abc", SettlementMode::HostSettled);
    let v = s.open_view(d).unwrap();
    let p = propose(&mut s, d, v, EditOrigin::UserInput, 0);
    s.set_selection(v, SelectionSet::caret(3)).unwrap();
    let g = s
        .start_composition(v, Some(DocByte(3)..DocByte(3)), vec![])
        .unwrap();
    s.update_composition(v, g, "猫", None).unwrap();
    s.settle_host_proposal(
        p.proposal_id(),
        HostSettlementDecision::Applied {
            canonical: p.changes().clone(),
            revision: 1,
        },
    )
    .unwrap();
    let view = s.view(v).unwrap();
    assert_eq!(view.selection().primary().head, 4);
    let c = view.composition().unwrap();
    assert_eq!(c.generation(), g);
    assert_eq!(c.text(), "猫");
    assert_eq!(c.replacement(), Some(DocByte(4)..DocByte(4)));
    let TransactionOutcome::Proposed(p) = s.commit_composition(v, g, "猫", 2).unwrap() else {
        panic!()
    };
    assert_eq!(p.changes(), &change("xabc", TextEdit::insert(4, "猫")));
}
#[test]
fn ime_target_ownership_and_adjacent_mirrors() {
    for primary in [0, 1] {
        for reversed in [false, true] {
            let (mut s, d, v) = setup("ab");
            let ranges = [0, 1].map(|i| {
                if reversed {
                    SelectionRange::new(i + 1, i)
                } else {
                    SelectionRange::new(i, i + 1)
                }
            });
            let cursors = SelectionSet::from_ranges(ranges, primary, s.document(d).unwrap().rope());
            s.set_selection(v, cursors).unwrap();
            let g = s.start_composition(v, None, vec![]).unwrap();
            s.commit_composition(v, g, "X", 0).unwrap();
            let view = s.view(v).unwrap();
            let set = view.selection();
            assert_eq!(set.len(), 2);
            assert_eq!(set.primary_index(), primary);
            assert_eq!(set.primary(), SelectionRange::caret(primary + 1));
            assert_eq!(set.ranges()[1 - primary], ranges[1 - primary]);
        }
    }
    for i in [0, 1] {
        let (mut s, d, v) = setup("ab");
        let k = 1 - i;
        s.set_selection(v, SelectionSet::single(SelectionRange::new(i, i + 1)))
            .unwrap();
        let g = s
            .start_composition(v, None, vec![DocByte(k)..DocByte(k + 1)])
            .unwrap();
        s.commit_composition(v, g, "X", 0).unwrap();
        assert_eq!(text(&s, d), "XX");
        assert_eq!(s.view(v).unwrap().selection().primary().head, i + 1);
    }
}
#[test]
fn reveal_only_participating_targets_and_keep_host_intent() {
    let (mut s, d, v) = setup("a\nh\nb\ni\nc");
    let cursors = SelectionSet::from_ranges(
        [SelectionRange::caret(0), SelectionRange::caret(8)],
        0,
        s.document(d).unwrap().rope(),
    );
    s.set_selection(v, cursors).unwrap();
    let a = FoldRange::new(1, 2);
    let b = FoldRange::new(3, 4);
    s.folds_mut(v).unwrap().fold_all([a, b]);
    let g = s
        .start_composition(v, None, vec![DocByte(4)..DocByte(4)])
        .unwrap();
    s.commit_composition(v, g, "X", 0).unwrap();
    assert_eq!(s.view(v).unwrap().folds().ranges().collect::<Vec<_>>(), [b]);
    for origin in [EditOrigin::Programmatic, EditOrigin::RemoteSync] {
        let d = s.open_document("h\nx", SettlementMode::HostSettled);
        let v = s.open_view(d).unwrap();
        s.folds_mut(v).unwrap().collapse(FoldRange::new(0, 1));
        let p = propose(&mut s, d, v, origin, 2);
        let TransactionOutcome::Committed(delta) = s
            .settle_host_proposal(
                p.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: 1,
                },
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(delta.transaction().origin(), origin);
        assert!(s.view(v).unwrap().folds().is_line_hidden(1));
    }
}

#[test]
fn revealing_last_nested_fold_clears_visible_projection() {
    let (mut s, d, v) = setup("a\nb\nc");
    s.folds_mut(v)
        .unwrap()
        .fold_all([FoldRange::new(0, 2), FoldRange::new(1, 2)]);
    edit(&mut s, d, Some(v), TextEdit::insert(4, "!"));
    let folds = s.view(v).unwrap().folds();
    assert!(folds.is_empty());
    assert_eq!(folds.visible_line_count(3), 3);
    assert_eq!(folds.all_collapsed_ranges_including_nested().count(), 0);
}

#[test]
fn host_receipt_distinguishes_same_caret_from_new_preedit_and_rebases_mirrors() {
    for new_preedit in [true, false] {
        let mut s = EditorStore::new();
        let d = s.open_document("abc", SettlementMode::HostSettled);
        let v = s.open_view(d).unwrap();
        let p = propose(&mut s, d, v, EditOrigin::UserInput, 3);
        if new_preedit {
            s.start_composition(v, None, vec![DocByte(1)..DocByte(2)])
                .unwrap();
        }
        s.settle_host_proposal(
            p.proposal_id(),
            HostSettlementDecision::Applied {
                canonical: p.changes().clone(),
                revision: 1,
            },
        )
        .unwrap();
        assert_eq!(
            s.view(v).unwrap().selection().primary().head,
            if new_preedit { 0 } else { 4 }
        );
        if new_preedit {
            s.sync_host_authoritative(d, change("abcx", TextEdit::insert(0, "!")), 3)
                .unwrap();
            let c = s.view(v).unwrap().composition().unwrap();
            assert_eq!(c.linked(), &[DocByte(2)..DocByte(3)]);
            s.sync_host_authoritative(d, change("!abcx", TextEdit::delete(2, 3)), 4)
                .unwrap();
            assert!(s.view(v).unwrap().composition().is_none());
        }
    }
}

#[test]
fn proposal_authority_and_superseded_receipts_are_decision_independent() {
    let open = || {
        let mut store = EditorStore::new();
        let doc = store.open_document("abc", SettlementMode::HostSettled);
        let view = store.open_view(doc).unwrap();
        let p = propose(&mut store, doc, view, EditOrigin::Paste, 0);
        (store, doc, view, p)
    };
    let (_, d1, v1, foreign) = open();
    let (mut store, d, v, a) = open();
    assert_eq!((d1, v1), (d, v));
    assert_ne!(foreign.proposal_id(), a.proposal_id());
    let approve = HostSettlementDecision::Applied {
        canonical: a.changes().clone(),
        revision: 1,
    };
    assert!(matches!(
        store.settle_host_proposal(foreign.proposal_id(), approve.clone()),
        Err(TransactionError::InvalidHandle)
    ));
    assert_eq!(text(&store, d), "abc");
    assert_eq!(store.document(d).unwrap().revision(), 0);
    assert!(a.settlement().is_none());
    let b = propose(&mut store, d, v, EditOrigin::Paste, 0);
    store
        .settle_host_proposal(b.proposal_id(), approve.clone())
        .unwrap();
    for decision in [
        approve,
        HostSettlementDecision::Rejected,
        HostSettlementDecision::Cancelled,
        HostSettlementDecision::Superseded,
    ] {
        assert!(matches!(
            store.settle_host_proposal(a.proposal_id(), decision),
            Err(TransactionError::StaleRevision)
        ));
        assert!(matches!(
            a.settlement(),
            Some(TransactionOutcome::Superseded)
        ));
        assert_eq!(text(&store, d), "xabc");
    }
}

#[test]
fn text_edit_preflight_preserves_error_order_and_noop_boundaries() {
    let noop = ChangeSet::from_edits(2, [TextEdit::insert(1, "")]).unwrap();
    assert_eq!(
        noop.apply("é"),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    let invalid = TextEdit::replace(4, 3, "");
    assert_eq!(
        ChangeSet::from_edits(3, [invalid, TextEdit::insert(5, "")]).unwrap_err(),
        ChangeError::InvalidRange { from: 4, to: 3 }
    );
    let overlapping = [
        TextEdit::insert(0, "x"),
        TextEdit::replace(usize::MAX - 1, usize::MAX, "xx"),
        TextEdit::replace(usize::MAX - 1, usize::MAX, ""),
    ];
    assert!(matches!(
        ChangeSet::from_edits(usize::MAX, overlapping),
        Err(ChangeError::OverlappingEdits { .. })
    ));
    assert_eq!(
        ChangeSet::from_edits(usize::MAX, [TextEdit::insert(0, "x")]).unwrap_err(),
        ChangeError::LengthOverflow
    );
    let edits = [
        TextEdit::replace(2, 3, "C"),
        TextEdit::insert(1, ""),
        TextEdit::replace(0, 1, "A"),
        TextEdit::replace(1, 2, "B"),
    ];
    let changes = ChangeSet::from_edits(3, edits).unwrap();
    let mut rope = Rope::from_text("abc");
    let inverse = rope.apply_change_set(&changes).unwrap();
    assert_eq!(rope, "ABC");
    rope.apply_change_set(&inverse).unwrap();
    assert_eq!(rope, "abc");
}

#[test]
fn noop_split_boundaries_do_not_reserve_change_sections() {
    let edits = (0..2000)
        .map(|_| TextEdit::insert(1, ""))
        .chain([TextEdit::replace(0, 1, "A"), TextEdit::replace(2, 3, "C")]);
    let changes = ChangeSet::from_edits(3, edits).unwrap();
    assert_eq!(changes.apply("abc").unwrap(), "AbC");
    assert!(changes.desc().retained_bytes() <= 256);
}
