use super::*;
fn change(len: usize) -> ChangeSet {
    ChangeSet::from_edits(len, [TextEdit::insert(0, "!")]).unwrap()
}
fn tx(len: usize) -> Transaction {
    Transaction::new(change(len), EditOrigin::LspApply, 0)
}
fn docs(store: &mut EditorStore) -> [DocumentKey; 3] {
    std::array::from_fn(|_| store.open_document("a", SettlementMode::Standalone))
}
fn edits(keys: [DocumentKey; 3]) -> Vec<BatchEdit> {
    keys.map(|k| BatchEdit::new(k, 0, tx(1))).into()
}
struct Veto(DocumentKey);
impl TransactionValidator for Veto {
    fn validate(&self, view: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        if view.document() == self.0 {
            return Err(TransactionRejection::new("injected"));
        }
        Ok(())
    }
}
struct Reactor(Rc<Cell<usize>>);
impl FollowUpReactor for Reactor {
    fn follow_up(&self, _: &EditorStore, _: &StoreDelta) -> Option<Transaction> {
        self.0.set(self.0.get() + 1);
        Some(tx(0).at_revision(999))
    }
}
#[test]
fn veto_at_any_position_never_publishes_or_notifies() {
    for i in 0..3 {
        let mut s = EditorStore::new();
        let keys = docs(&mut s);
        let calls = Rc::new(Cell::new(0));
        let observed = calls.clone();
        s.observe(move |_, _| observed.set(observed.get() + 1));
        s.add_follow_up(Reactor(calls.clone()));
        s.add_validator(Veto(keys[i]));
        assert!(
            matches!(s.commit_batch(edits(keys)),Err(BatchCommitError::Rejected(j,TransactionError::Rejected(_))) if j==i)
        );
        for k in keys {
            let d = s.document(k).unwrap();
            assert_eq!(d.revision(), 0);
            assert_eq!(d.rope(), "a");
            assert_eq!(d.history().undo_depth(), 0);
        }
        assert_eq!(calls.get(), 0);
    }
}
#[test]
fn revision_authority_duplicates_and_closed_members_are_checked() {
    use BatchCommitError::*;
    let mut s = EditorStore::new();
    let keys = docs(&mut s);
    let host = s.open_document("a", SettlementMode::HostSettled);
    for (item, error) in [
        (BatchEdit::new(host, 0, tx(1)), HostSettledUnsupported(1)),
        (BatchEdit::new(keys[0], 0, tx(1)), DuplicateDocument(1)),
        (BatchEdit::new(keys[1], 1, tx(1)), RevisionMismatch(1)),
    ] {
        let mut batch = edits(keys);
        batch[1] = item;
        assert_eq!(s.commit_batch(batch).unwrap_err(), error);
    }
    let id = s.commit_batch(edits(keys)).unwrap().batch_id();
    s.close_document(keys[2]);
    assert_eq!(s.undo_batch(id).unwrap_err(), BatchBroken(2));
    assert_eq!(s.document(keys[0]).unwrap().revision(), 1);
}
#[test]
fn publication_and_grouped_traversal_are_indivisible() {
    for redo in [false, true] {
        let mut s = EditorStore::new();
        let keys = docs(&mut s);
        let view = s.open_view(keys[0]).unwrap();
        let calls = Rc::new(Cell::new(0));
        let observed = calls.clone();
        s.observe(move |s, delta| {
            if observed.get() < 9 {
                for k in keys {
                    assert_eq!(s.document(k).unwrap().revision(), delta.revision());
                }
            }
            observed.set(observed.get() + 1);
        });
        let mut batch = edits(keys);
        batch[0] = batch[0].clone().with_view(view);
        let id = s.commit_batch(batch).unwrap().batch_id();
        assert!(
            matches!(s.execute_command(view,CommandId::Undo,1),Err(TransactionError::BatchRequired(g)) if g==id)
        );
        s.undo_batch(id).unwrap();
        for k in keys {
            assert_eq!(s.document(k).unwrap().rope(), "a");
        }
        s.redo_batch(id).unwrap();
        for k in keys {
            assert_eq!(s.document(k).unwrap().rope(), "!a");
        }
        assert_eq!(calls.get(), 9);
        if redo {
            s.undo_batch(id).unwrap();
        }
        s.dispatch_transaction(keys[2], None, tx(if redo { 1 } else { 2 }))
            .unwrap();
        let before = keys.map(|k| s.document(k).unwrap().revision());
        let result = if redo {
            s.redo_batch(id)
        } else {
            s.undo_batch(id)
        };
        assert_eq!(
            result.unwrap_err(),
            if redo {
                BatchCommitError::BatchBroken(2)
            } else {
                BatchCommitError::HistoryDiverged(2)
            }
        );
        assert_eq!(before, keys.map(|k| s.document(k).unwrap().revision()));
    }
}
#[test]
fn pending_snippets_rejection_and_supersession_are_not_commits() {
    let mut s = EditorStore::new();
    let doc = s.open_document("", SettlementMode::HostSettled);
    let key = s.open_view(doc).unwrap();
    let mut v = EditorView::from_store(Rc::new(RefCell::new(s)), key).unwrap();
    v.start_completion(snippet());
    assert!(v.handle_ide_key(IdeKey::Tab, 1, 0).unwrap());
    assert!(!v.snippet_active());
    let id = v
        .document()
        .unwrap()
        .proposals()
        .next()
        .unwrap()
        .proposal_id();
    assert!(matches!(
        v.settle_host_proposal(id, HostSettlementDecision::Rejected),
        Ok(TransactionOutcome::Rejected)
    ));
    assert!(!v.snippet_active());
    let outcome = v
        .apply_change_set_with_outcome(
            &change(0),
            SelectionSet::default(),
            2,
            EditOrigin::LspApply,
            HistoryPolicy::RecordSeparate,
        )
        .unwrap();
    let TransactionOutcome::Proposed(p) = outcome else {
        panic!()
    };
    assert_eq!(p.origin(), EditOrigin::LspApply);
    assert!(matches!(
        v.settle_host_proposal(p.proposal_id(), HostSettlementDecision::Superseded),
        Ok(TransactionOutcome::Superseded)
    ));
    assert_eq!(v.revision(), 0);
}
#[test]
fn primary_survives_failed_reaction_in_view_and_batch() {
    let mut s = EditorStore::new();
    let keys = docs(&mut s);
    let key = s.open_view(keys[0]).unwrap();
    let calls = Rc::new(Cell::new(0));
    s.add_follow_up(Reactor(calls.clone()));
    let receipt = s.commit_batch(edits(keys)).unwrap();
    assert!(
        receipt
            .outcomes()
            .iter()
            .all(|o| matches!(o, TransactionOutcome::CommittedWithFollowUpError { .. }))
    );
    let mut v = EditorView::from_store(Rc::new(RefCell::new(s)), key).unwrap();
    let outcome = v
        .apply_change_set_with_outcome(
            &change(2),
            SelectionSet::default(),
            9,
            EditOrigin::Format,
            HistoryPolicy::RecordSeparate,
        )
        .unwrap();
    let TransactionOutcome::CommittedWithFollowUpError {
        delta,
        error: TransactionError::StaleRevision,
        ..
    } = outcome
    else {
        panic!()
    };
    assert_eq!(delta.transaction().origin(), EditOrigin::Format);
    assert_eq!(v.rope(), "!!a");
    assert_eq!(v.revision(), 2);
    assert_eq!(calls.get(), 4);
}
struct Policy(DocumentKey, Rc<Cell<bool>>);
impl TransactionValidator for Policy {
    fn validate(&self, v: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        if v.document() == self.0
            && self.1.get()
            && v.transaction().history_policy() == HistoryPolicy::RecordSeparate
        {
            Err(TransactionRejection::new("isolated denied"))
        } else {
            Ok(())
        }
    }
}
struct Switch(Rc<Cell<bool>>);
impl TransactionAmender for Switch {
    fn amend(
        &self,
        before: &Rope,
        _: &Rope,
        _: &ChangeSet,
        _: &SelectionSet,
        _: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection> {
        if before == "b" {
            self.0.set(true);
        }
        Ok(None)
    }
}
#[test]
fn isolated_policy_rechecked_after_last_amender() {
    for initial in [true, false] {
        let mut s = EditorStore::new();
        let a = s.open_document("a", SettlementMode::Standalone);
        let b = s.open_document("b", SettlementMode::Standalone);
        let flag = Rc::new(Cell::new(initial));
        s.add_validator(Policy(a, flag.clone()));
        s.add_amender(Switch(flag));
        let batch = [a, b].map(|d| {
            BatchEdit::new(
                d,
                0,
                tx(1).with_history(HistoryPolicy::Record(HistoryGroupKind::Typing)),
            )
        });
        assert!(matches!(
            s.commit_batch(batch.into()),
            Err(BatchCommitError::Rejected(0, _))
        ));
        assert_eq!(s.document(a).unwrap().revision(), 0);
    }
}
#[test]
fn broken_branches_require_explicit_recovery() {
    for cause in 0..5 {
        for unlink in [false, true] {
            let mut s = EditorStore::new();
            let keys = docs(&mut s);
            let [a, b, _] = keys;
            let v = s.open_view(a).unwrap();
            let id = s.commit_batch(edits(keys)).unwrap().batch_id();
            assert_eq!(s.batch_status(id, false), BatchStatus::Ready);
            let redo = cause == 4;
            match cause {
                0 => {
                    s.dispatch_transaction(b, None, tx(2)).unwrap();
                    assert_eq!(
                        s.batch_status(id, false),
                        BatchStatus::Shadowed { blocked_index: 1 }
                    );
                    assert_eq!(
                        s.retire_broken_batch(id, false).unwrap_err(),
                        BatchCommitError::BatchIntact
                    );
                    s.configure_history(b, HistoryConfig::default().with(|c| c.max_depth = 1));
                }
                1 => {
                    s.close_document(b);
                }
                2 => {
                    s.clear_history(b);
                }
                3 => {
                    let remove = ChangeSet::from_edits(2, [TextEdit::delete(0, 1)]).unwrap();
                    s.dispatch_transaction(
                        b,
                        None,
                        Transaction::new(remove, EditOrigin::RemoteSync, 0),
                    )
                    .unwrap();
                }
                _ => {
                    s.undo_batch(id).unwrap();
                    s.dispatch_transaction(b, None, tx(1)).unwrap();
                }
            }
            assert_eq!(
                s.batch_status(id, redo),
                BatchStatus::Broken { missing_index: 1 }
            );
            let cmd = if redo {
                CommandId::Redo
            } else {
                CommandId::Undo
            };
            assert_eq!(
                s.execute_command(v, cmd, 0).unwrap_err(),
                TransactionError::BatchRequired(id)
            );
            assert_eq!(
                if redo {
                    s.redo_batch(id)
                } else {
                    s.undo_batch(id)
                }
                .unwrap_err(),
                BatchCommitError::BatchBroken(1)
            );
            if unlink {
                assert_eq!(s.break_batch(id), Ok(2));
                s.execute_command(v, cmd, 0).unwrap();
                assert_eq!(s.document(a).unwrap().rope(), if redo { "!a" } else { "a" });
            } else {
                assert_eq!(s.retire_broken_batch(id, redo), Ok(2));
                let h = s.document(a).unwrap().history();
                assert!(!h.can_undo() && !h.can_redo());
                assert_eq!(h.total_bytes(), 0);
            }
            assert_eq!(s.batch_status(id, redo), BatchStatus::Unknown);
        }
    }
}

fn proposed(view: &EditorView) -> ProposedTransaction {
    let Some(Ok(TransactionOutcome::Proposed(p))) = view.last_commit_result() else {
        panic!("{:?}", view.last_commit_result())
    };
    p.clone()
}
fn approve(p: &ProposedTransaction) -> HostSettlementDecision {
    HostSettlementDecision::Applied {
        canonical: p.changes().clone(),
        revision: p.base_revision() + 1,
    }
}
fn host(text: &str) -> (SharedEditorStore, EditorView) {
    let mut s = EditorStore::new();
    let d = s.open_document(text, SettlementMode::HostSettled);
    let k = s.open_view(d).unwrap();
    let store = Rc::new(RefCell::new(s));
    let v = EditorView::from_store(store.clone(), k).unwrap();
    (store, v)
}
#[test]
fn approval_after_a_frame_immediately_publishes_the_new_input_stamp() {
    use fret_core::text::{TextInputOutcome, TextInputRequest, TextInputTarget};
    let (_, mut v) = host("");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (revision, value) in [(0, "a"), (1, "b")] {
        let expected = v.input_status().stamp();
        assert_eq!(expected.content.doc_rev, revision);
        assert_eq!(
            v.apply_input(TextInputRequest::InsertText {
                expected,
                text: value.into(),
            }),
            Ok(TextInputOutcome::Pending)
        );
        let p = proposed(&v);
        v.prepare_frame(bounds(), &mut cache);
        v.settle_host_proposal(p.proposal_id(), approve(&p))
            .unwrap();
    }
    assert_eq!(v.rope(), "ab");
}

#[test]
fn ordinary_proposal_blocks_input_during_store_contention_until_detach() {
    use fret_core::text::TextInputTarget;
    let (store, mut v) = host("");
    assert!(matches!(
        v.paste_with_outcome("edit", 1),
        Ok(TransactionOutcome::Proposed(_))
    ));
    let p = proposed(&v);
    let exclusive = store.borrow_mut();
    assert!(v.has_pending_input());
    drop(exclusive);
    v.settle_host_proposal(p.proposal_id(), HostSettlementDecision::Rejected)
        .unwrap();
    assert!(!v.has_pending_input());
    let mut exclusive = store.borrow_mut();
    assert!(v.has_pending_input());
    exclusive.close_view(v.view_key());
    drop(exclusive);
    v.synchronize();
    let _exclusive = store.borrow_mut();
    assert!(!v.has_pending_input());
}

#[test]
fn deferred_completion_only_installs_for_exact_owner_and_receipt() {
    for external in [false, true] {
        let (s, mut v) = host("");
        let other_doc = s
            .borrow_mut()
            .open_document("", SettlementMode::HostSettled);
        v.start_completion(snippet());
        v.handle_ide_key(IdeKey::Enter, 1, 0).unwrap();
        let p = proposed(&v);
        assert!(v.completion().is_some() && !v.snippet_active());
        for doc in [v.document_key(), other_doc] {
            let key = s.borrow_mut().open_view(doc).unwrap();
            let mut other = EditorView::from_store(s.clone(), key).unwrap();
            assert_eq!(
                other
                    .settle_host_proposal(p.proposal_id(), approve(&p))
                    .unwrap_err(),
                TransactionError::InvalidHandle
            );
        }
        if external {
            s.borrow_mut()
                .settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
            v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
        } else {
            v.settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
        }
        assert!(v.snippet_active() && v.completion().is_none());
        assert_eq!(v.selection().primary().range(), 3..7);
        assert!(v.handle_ide_key(IdeKey::Tab, 1, 1).unwrap());
        assert_eq!(v.selection().primary().range(), 8..9);
        assert!(v.last_commit_result().is_none());
    }
    let (_, mut v) = host("");
    v.start_completion(snippet());
    v.commit_completion_with_outcome(0).unwrap();
    let p = proposed(&v);
    v.settle_host_proposal(
        p.proposal_id(),
        HostSettlementDecision::Applied {
            canonical: change(0),
            revision: 1,
        },
    )
    .unwrap();
    assert!(!v.snippet_active());
    assert!(v.completion().is_some());
}
#[test]
fn deferred_ghost_eol_and_query_only_advance_on_approval() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for approve_it in [false, true] {
        let settle = |v: &mut EditorView| {
            let p = proposed(v);
            v.settle_host_proposal(
                p.proposal_id(),
                if approve_it {
                    approve(&p)
                } else {
                    HostSettlementDecision::Superseded
                },
            )
            .unwrap();
        };
        let (_, mut v) = host("");
        v.set_ghost_text("first second");
        assert!(v.handle_ide_key(IdeKey::CtrlRight, 1, 0).unwrap());
        assert_eq!(v.ghost_text(), Some("first second"));
        settle(&mut v);
        assert_eq!(
            v.ghost_text(),
            Some(if approve_it {
                " second"
            } else {
                "first second"
            })
        );
        let (_, mut v) = host("");
        v.start_completion(snippet());
        v.insert_text("c", fret_core::text::BeforeInputKind::InsertText, 0)
            .unwrap();
        assert_eq!(v.completion().unwrap().query(), "");
        settle(&mut v);
        assert_eq!(
            v.completion().unwrap().query(),
            if approve_it { "c" } else { "" }
        );
        let (s, mut v) = host("a\nb");
        v.status_command(EditorStatusCommand::SetEol(LineEnding::CrLf), 0, &mut cache)
            .unwrap();
        assert_eq!(v.status_snapshot().eol, LineEnding::Lf);
        settle(&mut v);
        let n = v.rope().len_bytes();
        s.borrow_mut()
            .sync_host_authoritative(
                v.document_key(),
                ChangeSet::from_edits(n, [TextEdit::delete(1, n)]).unwrap(),
                2,
            )
            .unwrap();
        v.prepare_frame(bounds(), &mut cache);
        assert_eq!(
            v.status_snapshot().eol,
            if approve_it {
                LineEnding::CrLf
            } else {
                LineEnding::Lf
            }
        );
    }
}
#[test]
fn all_edit_routes_publish_exact_outcomes_including_mouse_and_ime() {
    use fret_core::text::BeforeInputKind;
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for pending in [true, false] {
        let (s, mut v) = if pending {
            host("")
        } else {
            let mut s = EditorStore::new();
            let d = s.open_document("", SettlementMode::Standalone);
            let k = s.open_view(d).unwrap();
            s.add_follow_up(Reactor(Default::default()));
            let s = Rc::new(RefCell::new(s));
            (s.clone(), EditorView::from_store(s, k).unwrap())
        };
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..7 {
            match i {
                0 => {
                    v.insert_text_with_outcome("a", BeforeInputKind::InsertText, 0)
                        .unwrap();
                }
                1 => {
                    v.paste_with_outcome("b", 1).unwrap();
                }
                2 => {
                    v.execute_command_with_outcome(CommandId::InsertNewline, 2)
                        .unwrap();
                }
                3 => {
                    v.undo_with_outcome().unwrap();
                }
                4 => {
                    v.redo_with_outcome().unwrap();
                }
                5 => {
                    v.ime_commit("字", 5).unwrap();
                }
                _ => {
                    v.start_completion(snippet());
                    let f = v.prepare_frame(bounds(), &mut cache);
                    let r = f.completion_bounds().unwrap();
                    let pt = [r.x + 4., r.y + 6.];
                    assert!(matches!(f.hit_test(pt), EditorViewHit::Completion(_)));
                    assert!(
                        v.pointer_down(pt, 1, EditorModifiers::default(), 6, &mut cache)
                            .handled
                    );
                }
            }
            if pending {
                let p = proposed(&v);
                assert!(seen.insert(p.proposal_id()));
                assert_eq!(v.document().unwrap().proposals().count(), i + 1);
                assert_eq!(
                    s.borrow()
                        .document(v.document_key())
                        .unwrap()
                        .proposal(p.proposal_id())
                        .unwrap()
                        .changes(),
                    p.changes()
                );
            } else {
                assert!(
                    matches!(
                        v.last_commit_result(),
                        Some(Ok(TransactionOutcome::CommittedWithFollowUpError {
                            depth: 1,
                            error: TransactionError::StaleRevision,
                            ..
                        }))
                    ),
                    "{i} {:?}",
                    v.last_commit_result()
                );
            }
            assert!(v.take_last_commit_result().is_some());
            assert!(v.take_last_commit_result().is_none());
        }
    }
    let (s, mut v) = host("");
    s.borrow_mut().add_validator(Veto(v.document_key()));
    v.start_completion(snippet());
    let r = v
        .prepare_frame(bounds(), &mut cache)
        .completion_bounds()
        .unwrap();
    v.pointer_down([r.x + 2., r.y + 2.], 1, Default::default(), 0, &mut cache);
    assert!(matches!(
        v.last_commit_result(),
        Some(Err(TransactionError::Rejected(_)))
    ));
}
struct MoveSelection;
impl TransactionRewriter for MoveSelection {
    fn rewrite(
        &self,
        v: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(Some(
            TransactionRewrite::new(v.transaction().changes().clone())
                .with_selection(SelectionSet::default()),
        ))
    }
}
impl FollowUpReactor for MoveSelection {
    fn follow_up(&self, s: &EditorStore, d: &StoreDelta) -> Option<Transaction> {
        Some(
            Transaction::new(
                ChangeSet::empty(s.document(d.doc()).unwrap().rope().len_bytes()),
                EditOrigin::Format,
                0,
            )
            .with_selection(SelectionSet::default()),
        )
    }
}
struct Prefix;
impl TransactionAmender for Prefix {
    fn amend(
        &self,
        _: &Rope,
        after: &Rope,
        _: &ChangeSet,
        _: &SelectionSet,
        _: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection> {
        Ok(Some(AmendSpec::new(change(after.len_bytes()))))
    }
}
#[test]
fn canonical_selection_and_amended_parallel_ranges_guard_snippets() {
    for reaction in 0..3 {
        let mut s = EditorStore::new();
        let d = s.open_document("\n", SettlementMode::Standalone);
        let k = s.open_view(d).unwrap();
        if reaction == 0 {
            s.add_rewriter(MoveSelection)
        } else if reaction == 1 {
            s.add_follow_up(MoveSelection)
        }
        let s = Rc::new(RefCell::new(s));
        let mut v = EditorView::from_store(s.clone(), k).unwrap();
        v.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(0), SelectionRange::caret(1)],
            0,
            v.rope(),
        ));
        v.start_completion(snippet());
        v.commit_completion_with_outcome(0).unwrap();
        assert_eq!(v.snippet_active(), reaction == 2);
        if reaction == 2 {
            s.borrow_mut().add_amender(Prefix);
            v.insert_text("Z", fret_core::text::BeforeInputKind::InsertText, 1)
                .unwrap();
            assert!(v.handle_ide_key(IdeKey::Tab, 1, 2).unwrap());
            assert_eq!(v.selection().len(), 2);
            for r in v.selection().iter() {
                assert_eq!(v.rope().slice(r.range()).unwrap().to_cow(), "x");
            }
        }
    }
}

#[test]
fn rewritten_proposal_preserves_completion_without_installing_tabstops() {
    let (store, mut v) = host("");
    store.borrow_mut().add_rewriter(MoveSelection);
    v.start_completion(snippet());
    v.commit_completion_with_outcome(0).unwrap();
    let p = proposed(&v);
    assert_eq!(p.selection(), &SelectionSet::default());
    v.settle_host_proposal(p.proposal_id(), approve(&p))
        .unwrap();
    assert!(!v.snippet_active());
    assert!(v.completion().is_some());
}

#[test]
fn retirement_discards_only_dependent_history_on_each_branch() {
    for redo in [false, true] {
        let mut s = EditorStore::new();
        let [a, b, _] = docs(&mut s);
        let v = s.open_view(a).unwrap();
        s.dispatch_transaction(a, None, tx(1)).unwrap();
        let id = s
            .commit_batch(vec![
                BatchEdit::new(a, 1, tx(2)),
                BatchEdit::new(b, 0, tx(1)),
            ])
            .unwrap()
            .batch_id();
        s.dispatch_transaction(a, None, tx(3)).unwrap();
        if redo {
            s.execute_command(v, CommandId::Undo, 0).unwrap();
            s.undo_batch(id).unwrap();
            s.execute_command(v, CommandId::Undo, 0).unwrap();
        }
        assert_eq!(
            s.batch_status(id, redo),
            BatchStatus::Shadowed { blocked_index: 0 }
        );
        s.clear_history(b);
        assert_eq!(s.retire_broken_batch(id, redo), Ok(2));
        let cmd = if redo {
            CommandId::Redo
        } else {
            CommandId::Undo
        };
        s.execute_command(v, cmd, 0).unwrap();
        let doc = s.document(a).unwrap();
        assert_eq!(doc.rope(), if redo { "!a" } else { "!!a" });
        assert_eq!(doc.history().can_undo(), redo);
        assert_eq!(doc.history().can_redo(), !redo);
    }
}

struct Redirect;
fn unrelated() -> SelectionSet {
    SelectionSet::from_ranges(
        [SelectionRange::caret(0), SelectionRange::caret(3)],
        0,
        &Rope::from_text("z + z"),
    )
}
impl TransactionRewriter for Redirect {
    fn rewrite(
        &self,
        v: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(
            (v.transaction().origin() == EditOrigin::UserInput).then(|| {
                TransactionRewrite::new(v.transaction().changes().clone())
                    .with_selection(unrelated())
            }),
        )
    }
}
impl FollowUpReactor for Redirect {
    fn follow_up(&self, _: &EditorStore, d: &StoreDelta) -> Option<Transaction> {
        (d.transaction().origin() == EditOrigin::UserInput).then(|| {
            Transaction::new(ChangeSet::empty(5), EditOrigin::Format, 0).with_selection(unrelated())
        })
    }
}
#[test]
fn selection_only_redirects_detach_ime_mirrors() {
    for follow in [false, true] {
        let mut store = EditorStore::new();
        let d = store.open_document("", SettlementMode::Standalone);
        let k = store.open_view(d).unwrap();
        let s = Rc::new(RefCell::new(store));
        let mut v = EditorView::from_store(s.clone(), k).unwrap();
        v.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("x", "${1:x} + $1$0")],
            "",
        ));
        v.commit_completion_with_outcome(0).unwrap();
        if follow {
            s.borrow_mut().add_follow_up(Redirect);
        } else {
            s.borrow_mut().add_rewriter(Redirect);
        }
        v.insert_text("z", fret_core::text::BeforeInputKind::InsertText, 1)
            .unwrap();
        assert_eq!(v.selection(), &unrelated());
        v.ime_commit("值", 2).unwrap();
        assert_eq!(v.rope(), "值z + z");
    }
}
#[test]
fn adjacent_mirrors_survive_host_and_ime_commits() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for mode in 0..3 {
        for ime in [false, true] {
            let (s, mut v) = host("xx");
            if mode == 0 {
                v = EditorView::from_text("xx");
            }
            let mut settle = |v: &mut EditorView| {
                if mode == 0 {
                    return;
                }
                let p = proposed(v);
                if mode == 1 {
                    v.settle_host_proposal(p.proposal_id(), approve(&p))
                        .unwrap();
                } else {
                    s.borrow_mut()
                        .settle_host_proposal(p.proposal_id(), approve(&p))
                        .unwrap();
                    v.prepare_frame(bounds(), &mut cache);
                }
            };
            v.set_selection(SelectionSet::from_ranges(
                [SelectionRange::new(0, 1), SelectionRange::new(1, 2)],
                1,
                v.rope(),
            ));
            v.start_completion(CompletionSession::new(
                vec![CompletionItem::snippet("a", "${1:a}$0")],
                "",
            ));
            v.commit_completion_with_outcome(0).unwrap();
            settle(&mut v);
            if ime {
                v.ime_commit("值", 1).unwrap();
            } else {
                v.insert_text("值", fret_core::text::BeforeInputKind::InsertText, 1)
                    .unwrap();
            }
            settle(&mut v);
            assert_eq!(
                v.selection().ranges(),
                [SelectionRange::caret(3), SelectionRange::caret(6)]
            );
            v.ime_commit("!", 2).unwrap();
            settle(&mut v);
            assert_eq!(v.rope(), "值!值!");
            assert!(v.handle_ide_key(IdeKey::Tab, 1, 3).unwrap());
            assert_eq!(
                v.selection().ranges(),
                [SelectionRange::caret(4), SelectionRange::caret(8)]
            );
        }
    }
}
#[test]
fn continuations_are_feature_local_bounded_and_invalidated_on_foreign_sync() {
    let (s, mut v) = host("");
    v.start_completion(snippet());
    v.commit_completion_with_outcome(0).unwrap();
    let first = proposed(&v);
    for _ in 1..65 {
        v.commit_completion_with_outcome(0).unwrap();
    }
    assert_eq!(v.document().unwrap().proposals().count(), 64);
    assert!(
        v.document()
            .unwrap()
            .proposal(first.proposal_id())
            .is_none()
    );
    let p = proposed(&v);
    v.set_ghost_text("later");
    v.settle_host_proposal(p.proposal_id(), approve(&p))
        .unwrap();
    assert!(v.snippet_active());
    v.set_selection(SelectionSet::default());
    assert_eq!(v.ghost_text(), Some("later"));
    v.handle_ide_key(IdeKey::CtrlRight, 1, 1).unwrap();
    let p = proposed(&v);
    v.start_completion(snippet());
    v.settle_host_proposal(p.proposal_id(), approve(&p))
        .unwrap();
    assert!(v.completion().is_some() && v.ghost_text().is_none());
    v.set_ghost_text("stale");
    v.commit_completion_with_outcome(2).unwrap();
    s.borrow_mut()
        .sync_host_authoritative(v.document_key(), change(v.rope().len_bytes()), 3)
        .unwrap();
    v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
    assert!(v.completion().is_none() && v.ghost_text().is_none());
}
#[test]
fn boundary_edits_are_unchanged() {
    let mut v = EditorView::from_text("abc");
    assert!(matches!(
        v.execute_command_with_outcome(CommandId::DeleteBackward, 0),
        Ok(TransactionOutcome::Unchanged)
    ));
    assert!(matches!(
        v.insert_text_with_outcome("", fret_core::text::BeforeInputKind::InsertText, 0),
        Ok(TransactionOutcome::Unchanged)
    ));
    assert!(
        !v.apply_change_set(
            &ChangeSet::empty(3),
            SelectionSet::default(),
            0,
            HistoryGroupKind::Isolated
        )
        .unwrap()
    );
    assert!(matches!(
        v.last_commit_result(),
        Some(Ok(TransactionOutcome::Unchanged))
    ));
}
#[test]
fn consecutive_empty_lines_keep_reading_anchor_and_boundaries() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = "\n".repeat(140);
    for external in [false, true] {
        let (store, mut v) = host(&text);
        if !external {
            v = EditorView::from_text(&text);
        }
        v.set_selection(SelectionSet::single(SelectionRange::caret(60)));
        v.prepare_frame(bounds(), &mut cache);
        let y = v.viewport().extents().line_offset(60) + 2.;
        v.set_scroll(0., y);
        let pixel = v
            .prepare_frame(bounds(), &mut cache)
            .primary_caret()
            .unwrap()
            .y;
        v.status_command(EditorStatusCommand::SetEol(LineEnding::CrLf), 0, &mut cache)
            .unwrap();
        if external {
            let p = proposed(&v);
            store
                .borrow_mut()
                .settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
        }
        for undo in [false, true] {
            if undo {
                if external {
                    break;
                }
                v.undo().unwrap();
            }
            assert_eq!(
                v.prepare_frame(bounds(), &mut cache)
                    .primary_caret()
                    .unwrap()
                    .y,
                pixel
            );
            assert_eq!(v.viewport().visible_lines().start, 60);
            assert_eq!(v.scroll_offset().1, y);
        }
    }
}

#[test]
fn host_eol_approval_retains_empty_line_tabstops() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for direct in [true, false] {
        let (s, mut v) = host("");
        v.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("a", "${1:a}\n$2\n$0b")],
            "",
        ));
        v.commit_completion_with_outcome(0).unwrap();
        let p = proposed(&v);
        v.settle_host_proposal(p.proposal_id(), approve(&p))
            .unwrap();
        v.status_command(EditorStatusCommand::SetEol(LineEnding::CrLf), 1, &mut cache)
            .unwrap();
        let p = proposed(&v);
        if direct {
            s.borrow_mut()
                .settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
            v.prepare_frame(bounds(), &mut cache);
        } else {
            v.settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
        }
        for at in [3, 5] {
            assert!(v.handle_ide_key(IdeKey::Tab, 1, 2).unwrap());
            assert_eq!(v.selection().primary().head, at);
        }
    }
}

#[test]
fn approval_reclaims_stale_proposals_across_full_cycles() {
    let (store, mut v) = host("");
    for revision in 1..=6 {
        v.start_completion(snippet());
        for _ in 0..64 {
            v.commit_completion_with_outcome(0).unwrap();
        }
        assert_eq!(v.document().unwrap().proposals().len(), 64);
        let stale = v.document().unwrap().proposals().next().unwrap().clone();
        let p = proposed(&v);
        v.settle_host_proposal(p.proposal_id(), approve(&p))
            .unwrap();
        assert_eq!(v.revision(), revision);
        assert_eq!(v.document().unwrap().proposals().len(), 0);
        assert!(matches!(
            v.settle_host_proposal(stale.proposal_id(), approve(&stale)),
            Err(TransactionError::StaleRevision)
        ));
        assert!(matches!(
            store
                .borrow_mut()
                .settle_host_proposal(p.proposal_id(), approve(&p)),
            Err(TransactionError::InvalidHandle)
        ));
    }
}

#[test]
fn withdrawing_proposals_preserves_store_decisions_and_exact_snippet_state() {
    for approved in [Some(true), Some(false), None] {
        let (store, mut v) = host("");
        v.start_completion(snippet());
        v.commit_completion_with_outcome(0).unwrap();
        let p = proposed(&v);
        if let Some(accept) = approved {
            let decision = if accept {
                approve(&p)
            } else {
                HostSettlementDecision::Rejected
            };
            store
                .borrow_mut()
                .settle_host_proposal(p.proposal_id(), decision)
                .unwrap();
        }
        for _ in 0..2 {
            v.cancel_pending_host_proposals();
            assert!(!v.has_pending_host_proposals());
            let result = v.last_commit_result().unwrap().as_ref().unwrap();
            match approved {
                Some(true) => {
                    assert!(
                        matches!(result, TransactionOutcome::Committed(delta) if delta.revision() == 1)
                    );
                    assert!(v.snippet_active() && v.completion().is_none());
                    assert_eq!(v.selection().primary().range(), 3..7);
                    assert_eq!(v.rope(), &"fn name(x)");
                }
                Some(false) => assert!(matches!(result, TransactionOutcome::Rejected)),
                None => assert!(matches!(result, TransactionOutcome::Superseded)),
            }
            if approved != Some(true) {
                assert!(!v.snippet_active() && v.completion().is_some());
                assert_eq!(v.rope(), &"");
            }
        }
    }
}

#[test]
fn evicted_receipts_settle_even_beyond_the_stale_id_limit() {
    for route in ["approve", "sync", "close"] {
        let (store, mut v) = host("");
        let doc = v.document_key();
        v.paste_with_outcome("pending", 0).unwrap();
        let mut evicted = vec![proposed(&v)];
        let mut s = store.borrow_mut();
        for _ in 0..65 {
            let TransactionOutcome::Proposed(p) = s.dispatch_transaction(doc, None, tx(0)).unwrap()
            else {
                panic!()
            };
            evicted.push(p);
        }
        match route {
            "approve" => {
                let sibling = evicted.pop().unwrap();
                s.settle_host_proposal(sibling.proposal_id(), approve(&sibling))
                    .unwrap();
            }
            "sync" => {
                s.sync_host_authoritative(doc, tx(0).changes().clone(), 1)
                    .unwrap();
            }
            _ => assert!(s.close_document(doc)),
        }
        drop(s);
        for p in evicted {
            assert!(matches!(
                p.settlement(),
                Some(TransactionOutcome::Superseded)
            ));
        }
        v.prepare_frame(bounds(), &mut TextLayoutCache::default());
        assert!(matches!(
            v.last_commit_result(),
            Some(Ok(TransactionOutcome::Superseded))
        ));
    }
}

#[test]
fn settlement_rejects_reentrant_store_borrows_before_inspecting_handles() {
    let (store, mut v) = host("");
    let (_other, mut foreign) = host("");
    let submit = |v: &mut EditorView| {
        v.start_completion(snippet());
        v.commit_completion_with_outcome(0).unwrap();
        proposed(v)
    };
    let stale = submit(&mut v);
    v.settle_host_proposal(stale.proposal_id(), HostSettlementDecision::Rejected)
        .unwrap();
    let valid = submit(&mut v);
    let foreign = submit(&mut foreign);
    for p in [&stale, &foreign, &valid] {
        let mut check = || {
            assert!(matches!(
                v.settle_host_proposal(p.proposal_id(), approve(p)),
                Err(TransactionError::InvalidHandle)
            ))
        };
        let shared = store.borrow();
        check();
        drop(shared);
        let exclusive = store.borrow_mut();
        check();
        drop(exclusive);
    }
    assert!(matches!(
        v.settle_host_proposal(valid.proposal_id(), approve(&valid)),
        Ok(TransactionOutcome::Committed(_))
    ));
    assert_eq!(v.revision(), 1);
}

#[test]
fn superseded_proposal_fences_input_until_the_new_revision_is_imported() {
    use fret_core::text::{TextInputOutcome, TextInputRequest, TextInputTarget};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for sibling in [false, true] {
        let (store, mut a) = host("");
        let doc = a.document_key();
        a.paste_with_outcome("old", 0).unwrap();
        let old = proposed(&a);
        a.prepare_frame(bounds(), &mut cache);
        if sibling {
            let key = store.borrow_mut().open_view(doc).unwrap();
            let mut b = EditorView::from_store(store.clone(), key).unwrap();
            b.paste_with_outcome("!", 0).unwrap();
            let p = proposed(&b);
            b.settle_host_proposal(p.proposal_id(), approve(&p))
                .unwrap();
        } else {
            store
                .borrow_mut()
                .sync_host_authoritative(doc, change(0), 1)
                .unwrap();
        }
        assert!(matches!(
            old.settlement(),
            Some(TransactionOutcome::Superseded)
        ));
        assert!(a.has_pending_host_proposals());
        a.synchronize();
        assert!(!a.has_pending_host_proposals());
        assert_eq!(a.rope(), "!");
        let expected = a.input_status().stamp();
        assert_eq!(expected.content.doc_rev, 1);
        assert_eq!(
            a.apply_input(TextInputRequest::InsertText {
                expected,
                text: "new".into()
            }),
            Ok(TextInputOutcome::Pending)
        );
    }
}

#[test]
fn same_revision_rejection_releases_input_before_synchronization() {
    let (store, mut v) = host("");
    v.paste_with_outcome("edit", 0).unwrap();
    let p = proposed(&v);
    store
        .borrow_mut()
        .settle_host_proposal(p.proposal_id(), HostSettlementDecision::Rejected)
        .unwrap();
    assert!(!v.has_pending_host_proposals());
}

#[test]
fn withdrawal_and_retirement_defer_cleanup_under_either_store_guard() {
    use fret_core::text::TextInputTarget;
    for exclusive in [false, true] {
        for retire in [false, true] {
            let (store, mut v) = host("");
            v.paste_with_outcome("edit", 0).unwrap();
            let p = proposed(&v);
            v.ime_set_preedit(Some(ActivePreedit::new(0, "ni", 2..2)))
                .unwrap();
            assert!(v.has_composition());
            let mut withdraw = || {
                if retire {
                    v.retire_surface();
                    assert!(!v.has_composition());
                } else {
                    v.cancel_pending_host_proposals();
                }
                assert!(v.has_pending_host_proposals());
                assert!(p.settlement().is_none());
            };
            if exclusive {
                let _guard = store.borrow_mut();
                withdraw();
            } else {
                let _guard = store.borrow();
                withdraw();
            }
            v.synchronize();
            assert!(!v.has_pending_host_proposals());
            assert!(matches!(
                p.settlement(),
                Some(TransactionOutcome::Superseded)
            ));
            assert_eq!(v.has_composition(), !retire);
            assert_eq!(
                store
                    .borrow()
                    .view(v.view_key())
                    .unwrap()
                    .composition()
                    .is_some(),
                !retire
            );
        }
    }
}

#[test]
fn deferred_withdrawal_beats_late_settlement_and_preserves_newer_generations() {
    use fret_core::text::TextInputTarget;
    let (store, mut v) = host("base");
    v.paste_with_outcome("old", 0).unwrap();
    let old_p = proposed(&v);
    v.ime_set_preedit(Some(ActivePreedit::new(0, "ni", 2..2)))
        .unwrap();
    {
        let _guard = store.borrow();
        v.retire_surface();
    }
    // Late settlement through EditorView must flush deferred withdrawal first.
    assert!(matches!(
        v.settle_host_proposal(old_p.proposal_id(), approve(&old_p)),
        Err(TransactionError::InvalidHandle)
    ));
    assert!(matches!(
        old_p.settlement(),
        Some(TransactionOutcome::Superseded)
    ));
    assert_eq!(v.rope(), "base");
    assert_eq!(v.revision(), 0);

    // Generation & proposal-id scoping: deferred cleanup on an old view must not
    // cancel a newer composition or proposal opened on the same ViewKey.
    let (store, mut old_view) = host("base");
    let key = old_view.view_key();
    let doc = old_view.document_key();
    old_view.paste_with_outcome("old", 0).unwrap();
    let old_p = proposed(&old_view);
    old_view
        .ime_set_preedit(Some(ActivePreedit::new(0, "old", 3..3)))
        .unwrap();
    {
        let _guard = store.borrow_mut();
        old_view.retire_surface();
    }
    let (new_gen, new_p) = {
        let mut s = store.borrow_mut();
        let old_gen = s.view(key).unwrap().composition().unwrap().generation();
        assert!(s.cancel_composition(key, old_gen));
        let new_gen = s.start_composition(key, None, vec![]).unwrap();
        let outcome = s
            .dispatch_transaction(
                doc,
                Some(key),
                Transaction::new(change(4), EditOrigin::UserInput, 1).at_revision(0),
            )
            .unwrap();
        let TransactionOutcome::Proposed(new_p) = outcome else {
            panic!("expected proposal");
        };
        (new_gen, new_p)
    };
    old_view.synchronize();
    assert!(matches!(
        old_p.settlement(),
        Some(TransactionOutcome::Superseded)
    ));
    assert!(new_p.settlement().is_none());
    assert_eq!(
        store
            .borrow()
            .view(key)
            .unwrap()
            .composition()
            .map(ActiveComposition::generation),
        Some(new_gen)
    );
}

#[test]
fn superseded_undo_redo_and_reattached_ide_proposals_fence_input_until_sync() {
    use fret_core::text::{TextInputOutcome, TextInputRequest, TextInputTarget, TextTargetStamp};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for mode in 0..3 {
        let (store, mut a) = host("seed");
        let doc = a.document_key();
        // Seed one history step so undo/redo have work in HostSettled mode.
        store
            .borrow_mut()
            .sync_host_authoritative(doc, change(4), 1)
            .unwrap();
        a.synchronize();
        let old = match mode {
            0 => {
                // Undo proposal
                a.paste_with_outcome("x", 0).unwrap();
                let p = proposed(&a);
                a.settle_host_proposal(p.proposal_id(), approve(&p))
                    .unwrap();
                a.undo_with_outcome().unwrap();
                proposed(&a)
            }
            1 => {
                // Redo proposal
                a.paste_with_outcome("x", 0).unwrap();
                let p = proposed(&a);
                a.settle_host_proposal(p.proposal_id(), approve(&p))
                    .unwrap();
                a.undo_with_outcome().unwrap();
                let u = proposed(&a);
                a.settle_host_proposal(u.proposal_id(), approve(&u))
                    .unwrap();
                a.redo_with_outcome().unwrap();
                proposed(&a)
            }
            _ => {
                // IDE proposal followed by attach_input clearing ide.pending
                a.start_completion(snippet());
                a.commit_completion_with_outcome(0).unwrap();
                let p = proposed(&a);
                let seat = a.input_status().stamp().target.seat;
                a.attach_input(TextTargetStamp::new(99, 1, seat));
                p
            }
        };
        let rev_before = a.revision();
        let len_before = a.rope().len_bytes();
        a.prepare_frame(bounds(), &mut cache);
        store
            .borrow_mut()
            .sync_host_authoritative(doc, change(len_before), rev_before + 1)
            .unwrap();
        assert!(matches!(
            old.settlement(),
            Some(TransactionOutcome::Superseded)
        ));
        assert!(a.has_pending_host_proposals());
        a.synchronize();
        assert!(!a.has_pending_host_proposals());
        let expected = a.input_status().stamp();
        assert_eq!(expected.content.doc_rev, rev_before + 1);
        assert_eq!(
            a.apply_input(TextInputRequest::InsertText {
                expected,
                text: "ok".into(),
            }),
            Ok(TextInputOutcome::Pending)
        );
    }
}
