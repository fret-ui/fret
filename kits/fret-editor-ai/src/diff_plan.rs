use super::*;
use fret_editor_core::*;

/// Selection policy for one atomic editor request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AcceptAllPolicy {
    /// Require every unresolved proposal to be ready and mutually disjoint.
    #[default]
    RejectOnAnyConflict,
    /// Ignore non-ready proposals. Selected proposals must still be mutually disjoint.
    ReadyNonConflicting,
}
/// Complete outcome of a single edit request.
pub type AcceptOutcome = TransactionOutcome;
/// Complete outcome of a single, grouped request.
pub type AcceptAllOutcome = TransactionOutcome;
/// Disjoint, non-touching edits stay in one-to-one order in the canonical set.
/// Keep their identities parallel to `edits()` so the plan owns only one payload.
pub(crate) struct Submission {
    expected_changes: ChangeSet,
    expected_edits: Vec<AiHunkId>,
}
pub(crate) struct PendingGroup {
    pub receipt: ProposedTransaction,
    pub plan: Submission,
}
impl Submission {
    pub fn resolve(
        &self,
        outcome: &TransactionOutcome,
        mut settle: impl FnMut(AiHunkId, HunkState, Option<&StoreDelta>, Option<&ChangeMapIndex>),
    ) {
        let delta = match outcome {
            TransactionOutcome::Committed(delta)
            | TransactionOutcome::CommittedWithFollowUpError { delta, .. } => Some(delta),
            _ => None,
        };
        let canonical = delta.map(StoreDelta::canonical_changes);
        if canonical == Some(&self.expected_changes) {
            for &id in &self.expected_edits {
                settle(id, HunkState::Accepted, delta, None);
            }
            return;
        }
        let mut canonical_index: Option<ChangeMapIndex> = None;
        let mut realized = canonical.into_iter().flat_map(ChangeSet::edits).peekable();
        for (&id, edit) in self
            .expected_edits
            .iter()
            .zip(self.expected_changes.edits())
        {
            // A single canonical replacement can cover multiple intents. Keep it
            // until its closed interval is strictly behind the next intent.
            while realized.next_if(|other| other.to < edit.from).is_some() {}
            let state = match realized.peek() {
                Some(other) if *other == edit => HunkState::Accepted,
                Some(other) if other.from <= edit.to => HunkState::Conflicted {
                    reason: if other.from == edit.to || other.to == edit.from {
                        ConflictReason::TouchingUserEdit
                    } else {
                        ConflictReason::OverlappingUserEdit
                    },
                },
                _ => HunkState::Ready,
            };
            let index = if state == HunkState::Ready {
                delta.map(|d| {
                    canonical_index.get_or_insert_with(|| d.canonical_changes().desc().map_index())
                })
            } else {
                None
            };
            settle(id, state, delta, index.as_deref());
        }
    }
}
impl AiEditSession {
    /// Dismiss an edit without touching the document or undo stack.
    pub fn reject_hunk(&mut self, id: AiHunkId) -> Result<(), AiError> {
        let h = self.hunks.get_mut(&id).ok_or(AiError::UnknownHunk(id))?;
        if !matches!(
            h.state,
            HunkState::Streaming | HunkState::Ready | HunkState::Conflicted { .. }
        ) {
            return Err(AiError::InvalidTransition(id));
        }
        h.state = HunkState::Rejected;
        let (dropped_packets, dropped_bytes) = h.discard_reorder_buffer();
        self.packets -= dropped_packets;
        self.bytes -= dropped_bytes;
        self.changes.record(h);
        Ok(())
    }
    /// Submit one ready replacement to the editor's settlement authority.
    pub fn accept_hunk(
        &mut self,
        store: &mut EditorStore,
        view_key: ViewKey,
        hunk_id: AiHunkId,
        timestamp_ms: u64,
    ) -> Result<AcceptOutcome, AiError> {
        self.reconcile(store);
        self.submit(store, view_key, vec![hunk_id], timestamp_ms)
    }
    /// Validate all eligible edits before dispatching a single isolated transaction.
    pub fn accept_all(
        &mut self,
        store: &mut EditorStore,
        view_key: ViewKey,
        policy: AcceptAllPolicy,
        timestamp_ms: u64,
    ) -> Result<AcceptAllOutcome, AiError> {
        self.reconcile(store);
        let mut ids = Vec::new();
        for h in self.hunks() {
            match h.state() {
                HunkState::Ready | HunkState::Streaming if h.has_pending_cancel() => {
                    if policy == AcceptAllPolicy::RejectOnAnyConflict {
                        return Err(AiError::InvalidTransition(h.id()));
                    }
                }
                HunkState::Ready => ids.push(h.id()),
                HunkState::Streaming
                | HunkState::PendingSettlement { .. }
                | HunkState::Conflicted { .. }
                    if policy == AcceptAllPolicy::RejectOnAnyConflict =>
                {
                    return Err(blocked(h));
                }
                _ => {}
            }
        }
        ids.sort_unstable_by_key(|id| self.hunks[id].anchor_range().start);
        self.submit(store, view_key, ids, timestamp_ms)
    }
    fn submit(
        &mut self,
        store: &mut EditorStore,
        view: ViewKey,
        ids: Vec<AiHunkId>,
        time: u64,
    ) -> Result<TransactionOutcome, AiError> {
        let doc = self.document(store)?;
        if store.view(view).map(View::document) != Some(self.doc_key) {
            return Err(AiError::WrongDocument);
        }
        if ids.is_empty() {
            return Ok(TransactionOutcome::Unchanged);
        }
        let mut end = None;
        let mut edits = Vec::with_capacity(ids.len());
        let mut expected_edits = Vec::with_capacity(ids.len());
        for hunk_id in ids {
            let h = self.hunk(hunk_id).ok_or(AiError::UnknownHunk(hunk_id))?;
            let r = h.anchor_range();
            if h.state() == HunkState::NoOp {
                continue;
            }
            if h.has_pending_cancel() {
                return Err(AiError::InvalidTransition(hunk_id));
            }
            if h.state() != HunkState::Ready {
                return Err(blocked(h));
            }
            if h.replacement() == h.expected_base() {
                continue;
            }
            if end.is_some_and(|p| p >= r.start) {
                return Err(AiError::UnresolvedConflict {
                    hunk_id,
                    reason: Some(ConflictReason::PeerHunkOverlap),
                });
            }
            if h.tracked_revision() != doc.revision()
                || h.tracked_rope().id() != doc.rope().id()
                || !h.matches(doc.rope(), &r)
            {
                return Err(AiError::UnresolvedConflict {
                    hunk_id,
                    reason: Some(ConflictReason::PreconditionMismatch),
                });
            }
            end = Some(r.end);
            expected_edits.push(hunk_id);
            edits.push(TextEdit::replace(r.start, r.end, h.replacement()));
        }
        let changes =
            ChangeSet::from_edits(doc.rope().len_bytes(), edits).map_err(TransactionError::from)?;
        if changes.is_empty() {
            return Ok(TransactionOutcome::Unchanged);
        }
        let plan = Submission {
            expected_changes: changes,
            expected_edits,
        };
        let tx = Transaction::new(
            plan.expected_changes.clone(),
            EditOrigin::Programmatic,
            time,
        )
        .at_revision(doc.revision())
        .with_history(HistoryPolicy::Record(HistoryGroupKind::Isolated));
        let outcome = store.dispatch_transaction(self.doc_key, Some(view), tx)?;
        if let TransactionOutcome::Proposed(p) = &outcome {
            let proposal_id = p.proposal_id();
            for id in &plan.expected_edits {
                let h = self.hunks.get_mut(id).unwrap();
                h.state = HunkState::PendingSettlement { proposal_id };
                self.changes.record(h);
            }
            self.pending_groups.insert(
                proposal_id,
                PendingGroup {
                    receipt: p.clone(),
                    plan,
                },
            );
        } else {
            self.settle_submission(store, &plan, &outcome);
        }
        self.reconcile(store);
        Ok(outcome)
    }
}

fn blocked(h: &AiHunk) -> AiError {
    AiError::UnresolvedConflict {
        hunk_id: h.id(),
        reason: match h.state() {
            HunkState::Conflicted { reason } => Some(reason),
            _ => None,
        },
    }
}
