//! A batch owns one isolated history entry per document. The roster lives only
//! as long as the corresponding undo/redo entries, even after eviction.
use super::*;
use std::{collections::BTreeSet, sync::Arc};

/// Hard limit on combined forward and inverse payloads in an atomic batch.
pub(crate) const MAX_BATCH_EDIT_BYTES: usize = 2 * DEFAULT_MAX_REPLACE_OUTPUT_BYTES;

#[derive(Clone, Copy)]
pub(super) struct BatchBudget {
    inserted: usize,
    deleted: usize,
    combined: usize,
}
impl BatchBudget {
    pub(super) fn charge(
        &mut self,
        inserted: usize,
        deleted: usize,
    ) -> Result<(), TransactionError> {
        let error = TransactionError::BatchBudgetExceeded;
        self.inserted = self.inserted.checked_sub(inserted).ok_or(error.clone())?;
        self.deleted = self.deleted.checked_sub(deleted).ok_or(error.clone())?;
        self.combined = self
            .combined
            .checked_sub(inserted)
            .and_then(|n| n.checked_sub(deleted))
            .ok_or(error)?;
        Ok(())
    }
}

/// Store-local identifier shared by the participating history entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatchGroupId(u64);
impl BatchGroupId {
    /// Numeric identifier within this store.
    pub fn get(self) -> u64 {
        self.0
    }
}
#[derive(Clone, Debug)]
pub(crate) struct BatchGroup {
    pub id: BatchGroupId,
    pub members: Arc<[(DocumentKey, Option<ViewKey>)]>,
}
/// One revision-guarded transaction. Use `Transaction` builders for history,
/// origin, injected time and optional post-edit selection.
#[derive(Debug, Clone)]
pub struct BatchEdit {
    doc: DocumentKey,
    source: Option<ViewKey>,
    expected_revision: u64,
    tx: Transaction,
}
impl BatchEdit {
    /// Target a document without a source view.
    pub fn new(doc: DocumentKey, expected_revision: u64, tx: Transaction) -> Self {
        Self {
            doc,
            expected_revision,
            tx,
            source: None,
        }
    }
    /// Associate the transaction with a view of this document.
    pub fn with_view(mut self, source: ViewKey) -> Self {
        self.source = Some(source);
        self
    }
    /// Target document.
    pub fn document(&self) -> DocumentKey {
        self.doc
    }
    /// Revision required for publication.
    pub fn expected_revision(&self) -> u64 {
        self.expected_revision
    }
    /// Source view, if supplied.
    pub fn source_view(&self) -> Option<ViewKey> {
        self.source
    }
    /// Requested edit and policies.
    pub fn transaction(&self) -> &Transaction {
        &self.tx
    }
}
/// Failure before publication. Indices follow the original request order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BatchCommitError {
    /// No requests supplied.
    EmptyBatch,
    /// Closed or unknown document.
    InvalidDocument(usize),
    /// Duplicate target at the given index.
    DuplicateDocument(usize),
    /// Unexpected revision.
    RevisionMismatch(usize),
    /// Requires a host batch settlement protocol.
    HostSettledUnsupported(usize),
    /// Invalid source, change, policy or extension veto.
    Rejected(usize, TransactionError),
    /// A participant no longer has this entry at the requested stack top.
    HistoryDiverged(usize),
    /// The group cannot be reached by traversing newer local steps.
    BatchBroken(usize),
    /// Refused destructive retirement of a recoverable branch.
    BatchIntact,
    /// No remaining entry identifies this group.
    UnknownGroup,
}
impl std::fmt::Display for BatchCommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for BatchCommitError {}
/// Durable publication, including any post-publication reaction errors.
#[derive(Debug, Clone)]
pub struct BatchCommitReceipt {
    id: BatchGroupId,
    outcomes: Vec<TransactionOutcome>,
}
impl BatchCommitReceipt {
    /// Shared undo/redo identifier.
    pub fn batch_id(&self) -> BatchGroupId {
        self.id
    }
    /// Primary outcomes in input order.
    pub fn outcomes(&self) -> &[TransactionOutcome] {
        &self.outcomes
    }
}
/// Reachability of a grouped step on one requested history branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    /// All members have the step at the top.
    Ready,
    /// A nearer step must be traversed first.
    Shadowed {
        /// First obstructed member.
        blocked_index: usize,
    },
    /// One or more members have permanently lost the step.
    Broken {
        /// First missing member.
        missing_index: usize,
    },
    /// No member on this branch identifies the group.
    Unknown,
}
struct PreparedEdit {
    doc: DocumentKey,
    source: Option<ViewKey>,
    revision: u64,
    candidate: Candidate,
}
impl EditorStore {
    /// Prepare every candidate under exclusive store access, then publish all
    /// before invoking any observer. Only nonempty recording edits can form a
    /// reversible group. Coalescible edits are isolated at the batch boundary.
    pub fn commit_batch(
        &mut self,
        edits: Vec<BatchEdit>,
    ) -> Result<BatchCommitReceipt, BatchCommitError> {
        self.commit_batch_limited(edits, MAX_BATCH_EDIT_BYTES, MAX_BATCH_EDIT_BYTES)
    }
    pub(crate) fn commit_batch_limited(
        &mut self,
        edits: Vec<BatchEdit>,
        inserted: usize,
        deleted: usize,
    ) -> Result<BatchCommitReceipt, BatchCommitError> {
        use BatchCommitError::*;
        if edits.is_empty() {
            return Err(EmptyBatch);
        }
        let mut remaining = BatchBudget {
            inserted,
            deleted,
            combined: MAX_BATCH_EDIT_BYTES,
        };
        let mut seen = BTreeSet::new();
        let mut prepared = Vec::with_capacity(edits.len());
        for (
            i,
            BatchEdit {
                doc,
                source,
                expected_revision,
                tx,
            },
        ) in edits.into_iter().enumerate()
        {
            let d = self.document(doc).ok_or(InvalidDocument(i))?;
            if !seen.insert(doc) {
                return Err(DuplicateDocument(i));
            }
            if d.mode != SettlementMode::Standalone {
                return Err(HostSettledUnsupported(i));
            }
            if d.revision != expected_revision || tx.base.is_some_and(|r| r != expected_revision) {
                return Err(RevisionMismatch(i));
            }
            if !matches!(
                tx.policy,
                HistoryPolicy::Record(_) | HistoryPolicy::RecordSeparate
            ) {
                return Err(Rejected(
                    i,
                    TransactionRejection::new("batch requires recording history").into(),
                ));
            }
            let revision = d.revision.checked_add(1).ok_or(RevisionMismatch(i))?;
            let candidate = self
                .prepare(
                    doc,
                    source,
                    tx.at_revision(expected_revision)
                        .with_history(HistoryPolicy::RecordSeparate),
                    Preparation::Batch(remaining),
                )
                .map_err(|e| Rejected(i, e))?;
            remaining
                .charge(
                    candidate.tx.changes.inserted_text().len(),
                    candidate.inverse.inserted_text().len(),
                )
                .map_err(|e| Rejected(i, e))?;
            prepared.push(PreparedEdit {
                doc,
                source,
                revision,
                candidate,
            });
        }
        // Later extensions may have changed shared policy state. Recheck
        // final canonical requests without invoking rewrite or amend again.
        for (i, edit) in prepared.iter().enumerate() {
            let d = self.document(edit.doc).ok_or(InvalidDocument(i))?;
            if d.mode != SettlementMode::Standalone {
                return Err(HostSettledUnsupported(i));
            }
            let tx = &edit.candidate.tx;
            if tx.base != Some(d.revision) {
                return Err(RevisionMismatch(i));
            }
            if edit.candidate.inverse.is_empty() || tx.policy != HistoryPolicy::RecordSeparate {
                return Err(Rejected(
                    i,
                    TransactionRejection::new("batch requires a nonempty isolated edit").into(),
                ));
            }
            self.validate(&TransactionView {
                before: &d.rope,
                doc: edit.doc,
                source: edit.source,
                tx,
            })
            .map_err(|e| Rejected(i, e))?;
        }
        self.batch_seq = self
            .batch_seq
            .checked_add(1)
            .ok_or(Rejected(0, TransactionError::StaleRevision))?;
        let group = BatchGroup {
            id: BatchGroupId(self.batch_seq),
            members: prepared.iter().map(|e| (e.doc, e.source)).collect(),
        };
        Ok(self.publish_batch(group, prepared, None))
    }
    /// Undo all members or leave all stacks unchanged.
    pub fn undo_batch(&mut self, id: BatchGroupId) -> Result<BatchCommitReceipt, BatchCommitError> {
        self.traverse_batch(id, false)
    }
    /// Redo all members or leave all stacks unchanged.
    pub fn redo_batch(&mut self, id: BatchGroupId) -> Result<BatchCommitReceipt, BatchCommitError> {
        self.traverse_batch(id, true)
    }
    fn batch_group(&self, id: BatchGroupId) -> Option<&BatchGroup> {
        self.docs
            .iter()
            .find_map(|slot| slot.value.as_ref()?.history.find_batch(id))
    }
    /// Inspect a group without traversing or removing any entry.
    pub fn batch_status(&self, id: BatchGroupId, redo: bool) -> BatchStatus {
        let Some(group) = self.batch_group(id) else {
            return BatchStatus::Unknown;
        };
        let mut blocked = None;
        let mut missing = None;
        let mut found = false;
        for (i, &(key, _)) in group.members.iter().enumerate() {
            if let Some(doc) = self.document(key)
                && doc.history.contains_batch(id, redo)
            {
                found = true;
                if doc.history.top_batch(redo) != Some(id) {
                    blocked.get_or_insert(i);
                }
            } else {
                missing.get_or_insert(i);
            }
        }
        if !found {
            BatchStatus::Unknown
        } else if let Some(missing_index) = missing {
            BatchStatus::Broken { missing_index }
        } else if let Some(blocked_index) = blocked {
            BatchStatus::Shadowed { blocked_index }
        } else {
            BatchStatus::Ready
        }
    }
    /// Explicitly abandon atomic traversal. Returns the number of surviving
    /// entries converted to independent local steps on either branch.
    pub fn break_batch(&mut self, id: BatchGroupId) -> Result<usize, BatchCommitError> {
        let group = self
            .batch_group(id)
            .ok_or(BatchCommitError::UnknownGroup)?
            .clone();
        let mut count = 0;
        for &(key, _) in group.members.iter() {
            if let Some(d) = self.doc_mut(key) {
                count += usize::from(d.history.unlink_batch(id));
            }
        }
        Ok(count)
    }
    /// Discard a permanently broken group and all steps beyond it on this
    /// branch. Returns the total number of history entries removed.
    pub fn retire_broken_batch(
        &mut self,
        id: BatchGroupId,
        redo: bool,
    ) -> Result<usize, BatchCommitError> {
        match self.batch_status(id, redo) {
            BatchStatus::Broken { .. } => {}
            BatchStatus::Unknown => return Err(BatchCommitError::UnknownGroup),
            _ => return Err(BatchCommitError::BatchIntact),
        }
        let group = self.batch_group(id).unwrap().clone();
        let mut count = 0;
        for &(key, _) in group.members.iter() {
            if let Some(d) = self.doc_mut(key) {
                count += d.history.retire_batch(id, redo);
            }
        }
        Ok(count)
    }
    fn traverse_batch(
        &mut self,
        id: BatchGroupId,
        redo: bool,
    ) -> Result<BatchCommitReceipt, BatchCommitError> {
        use BatchCommitError::*;
        let group = self.batch_group(id).ok_or(UnknownGroup)?.clone();
        for (i, &(doc, _)) in group.members.iter().enumerate() {
            if self
                .document(doc)
                .is_some_and(|d| d.mode != SettlementMode::Standalone)
            {
                return Err(HostSettledUnsupported(i));
            }
        }
        match self.batch_status(id, redo) {
            BatchStatus::Ready => {}
            BatchStatus::Unknown => return Err(UnknownGroup),
            BatchStatus::Broken { missing_index } => return Err(BatchBroken(missing_index)),
            BatchStatus::Shadowed { blocked_index } => return Err(HistoryDiverged(blocked_index)),
        }
        let mut prepared = Vec::with_capacity(group.members.len());
        for (i, &(doc, source)) in group.members.iter().enumerate() {
            let d = self.document(doc).ok_or(InvalidDocument(i))?;
            if d.history.top_batch(redo) != Some(id) {
                return Err(HistoryDiverged(i));
            }
            let revision = d.revision.checked_add(1).ok_or(RevisionMismatch(i))?;
            let (changes, selection) = d.history.peek(redo).expect("verified batch entry");
            let source = source.filter(|&v| self.view(v).is_some());
            let tx = Transaction::new(
                changes.clone(),
                if redo {
                    EditOrigin::Redo
                } else {
                    EditOrigin::Undo
                },
                0,
            )
            .with_history(HistoryPolicy::Skip)
            .with_selection(selection.clone());
            let candidate = self
                .prepare(doc, source, tx, Preparation::Replay)
                .map_err(|e| Rejected(i, e))?;
            prepared.push(PreparedEdit {
                doc,
                source,
                revision,
                candidate,
            });
        }
        Ok(self.publish_batch(group, prepared, Some(redo)))
    }
    fn publish_batch(
        &mut self,
        group: BatchGroup,
        prepared: Vec<PreparedEdit>,
        traversal: Option<bool>,
    ) -> BatchCommitReceipt {
        let mut deltas = Vec::with_capacity(prepared.len());
        for PreparedEdit {
            doc,
            source,
            revision,
            candidate,
        } in prepared
        {
            deltas.push(self.publish(doc, source, candidate, revision, traversal));
            if traversal.is_none() {
                self.doc_mut(doc).unwrap().history.tag_batch(group.clone());
            }
        }
        // Collect every reaction against the same published batch before executing any.
        let queues: Vec<_> = deltas.iter().map(|d| self.collect_follow_ups(d)).collect();
        let outcomes = deltas
            .into_iter()
            .zip(queues)
            .map(|(d, q)| self.run_follow_ups(d, 0, q))
            .collect();
        BatchCommitReceipt {
            id: group.id,
            outcomes,
        }
    }
}
