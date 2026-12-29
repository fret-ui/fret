//! Single-writer store. Publication ends before notification starts.
use crate::*;
mod batch;
pub use batch::*;
use std::{collections::BTreeMap, ops::Range};

macro_rules! handle {
    ($name:ident,$doc:literal) => {
        #[doc=$doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name {
            index: usize,
            generation: u64,
        }
    };
}
handle!(DocumentKey, "Generation-checked document handle.");
handle!(ViewKey, "Generation-checked view handle.");
#[derive(Debug)]
struct Slot<T> {
    generation: u64,
    value: Option<T>,
}
fn insert<T>(slots: &mut Vec<Slot<T>>, value: T) -> (usize, u64) {
    if let Some((i, s)) = slots
        .iter_mut()
        .enumerate()
        .find(|(_, s)| s.value.is_none() && s.generation < u64::MAX)
    {
        s.generation += 1;
        s.value = Some(value);
        return (i, s.generation);
    }
    slots.push(Slot {
        generation: 1,
        value: Some(value),
    });
    (slots.len() - 1, 1)
}
type Observer = Box<dyn Fn(&EditorStore, &StoreDelta)>;
/// Process-unique owner of a document key namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StoreId(u64);
impl Default for StoreId {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Relaxed, Relaxed, |n| n.checked_add(1))
                .expect("store identity exhausted"),
        )
    }
}
/// All mutation requires exclusive access. Callbacks receive shared access only.
#[derive(Default)]
pub struct EditorStore {
    id: StoreId,
    docs: Vec<Slot<Document>>,
    views: Vec<Slot<View>>,
    proposal_seq: u64,
    batch_seq: u64,
    selection_scratch: Vec<(SelectionRange, bool)>,
    observers: Vec<Observer>,
    validators: Vec<Box<dyn TransactionValidator>>,
    rewriters: Vec<Box<dyn TransactionRewriter>>,
    amenders: Vec<Box<dyn TransactionAmender>>,
    reactors: Vec<Box<dyn FollowUpReactor>>,
}
impl std::fmt::Debug for EditorStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorStore")
            .field("documents", &self.docs.len())
            .field("views", &self.views.len())
            .finish_non_exhaustive()
    }
}
#[derive(Clone, Copy)]
enum Preparation {
    Proposal,
    Batch(batch::BatchBudget),
    Authority,
    Replay,
}
struct Candidate {
    tx: Transaction,
    rope: Rope,
    inverse: ChangeSet,
    selection: SelectionSet,
}
impl EditorStore {
    /// Identity shared by all documents in this store.
    pub fn id(&self) -> StoreId {
        self.id
    }
    /// Empty store.
    pub fn new() -> Self {
        Self::default()
    }
    /// Creates a document without a view.
    pub fn open_document(&mut self, text: &str, mode: SettlementMode) -> DocumentKey {
        self.open_rope(Rope::from_text(text), mode)
    }
    /// Adopts a persistent snapshot.
    pub fn open_rope(&mut self, rope: Rope, mode: SettlementMode) -> DocumentKey {
        let (index, generation) = insert(&mut self.docs, Document::new(rope, mode));
        DocumentKey { index, generation }
    }
    /// Creates a new independent view.
    pub fn open_view(&mut self, doc: DocumentKey) -> Option<ViewKey> {
        self.document(doc)?;
        let (index, generation) = insert(
            &mut self.views,
            View {
                doc,
                selection: SelectionSet::default(),
                folds: FoldTree::default(),
                composition: None,
                generation: 0,
                selection_generation: 0,
                settled: None,
                channels: BTreeMap::new(),
            },
        );
        Some(ViewKey { index, generation })
    }
    /// Retires a document, pending receipts and all its views.
    pub fn close_document(&mut self, key: DocumentKey) -> bool {
        if self.document(key).is_none() {
            return false;
        }
        self.docs[key.index].value = None;
        for s in &mut self.views {
            if s.value.as_ref().is_some_and(|v| v.doc == key) {
                s.value = None;
            }
        }
        self.trim_selection_scratch();
        true
    }
    /// Retires a view and its pending proposals.
    pub fn close_view(&mut self, key: ViewKey) -> bool {
        if self.view(key).is_none() {
            return false;
        }
        self.cancel_view_proposals(key);
        self.views[key.index].value = None;
        self.trim_selection_scratch();
        true
    }
    fn trim_selection_scratch(&mut self) {
        const SCRATCH_RETAIN_LIMIT: usize = 1024;
        if self.selection_scratch.capacity() > SCRATCH_RETAIN_LIMIT
            && !self.views.iter().any(|s| {
                s.value
                    .as_ref()
                    .is_some_and(|v| v.selection.len() > SCRATCH_RETAIN_LIMIT)
            })
        {
            self.selection_scratch = Vec::new();
        }
    }
    /// Revoke pending host proposals from this view only.
    pub fn cancel_view_proposals(&mut self, key: ViewKey) -> usize {
        let Some(doc) = self.view(key).map(|v| v.doc) else {
            return 0;
        };
        let doc = self.doc_mut(doc).unwrap();
        doc.stale.retain(|_, source| *source != Some(key));
        let pending = &mut doc.pending;
        let before = pending.len();
        pending.retain(|_, p| {
            if p.source == Some(key) {
                p.record_settlement(&TransactionOutcome::Superseded);
                return false;
            }
            true
        });
        before - pending.len()
    }
    /// Drop both local history branches, leaving other batch members tagged.
    pub fn clear_history(&mut self, key: DocumentKey) -> Option<()> {
        self.doc_mut(key)?.history.clear();
        Some(())
    }
    /// Reads a live document.
    pub fn document(&self, k: DocumentKey) -> Option<&Document> {
        self.docs
            .get(k.index)
            .filter(|s| s.generation == k.generation)?
            .value
            .as_ref()
    }
    /// Reads a live view.
    pub fn view(&self, k: ViewKey) -> Option<&View> {
        self.views
            .get(k.index)
            .filter(|s| s.generation == k.generation)?
            .value
            .as_ref()
    }
    fn doc_mut(&mut self, k: DocumentKey) -> Option<&mut Document> {
        self.docs
            .get_mut(k.index)
            .filter(|s| s.generation == k.generation)?
            .value
            .as_mut()
    }
    fn view_mut(&mut self, k: ViewKey) -> Option<&mut View> {
        self.views
            .get_mut(k.index)
            .filter(|s| s.generation == k.generation)?
            .value
            .as_mut()
    }
    /// Captures text and revision in constant time.
    pub fn snapshot(&self, k: DocumentKey) -> Option<DocumentSnapshot> {
        let d = self.document(k)?;
        Some(DocumentSnapshot {
            rope: d.rope.clone(),
            revision: d.revision,
        })
    }
    /// Changes history limits.
    pub fn configure_history(&mut self, k: DocumentKey, c: HistoryConfig) -> Option<()> {
        self.doc_mut(k)?.history.set_config(c);
        Some(())
    }
    /// Changes revision mapping limits.
    pub fn set_revision_limits(
        &mut self,
        k: DocumentKey,
        count: usize,
        bytes: usize,
    ) -> Option<()> {
        self.doc_mut(k)?.log.set_limits(count, bytes);
        Some(())
    }
    /// Mutable access only to local folds.
    pub fn folds_mut(&mut self, k: ViewKey) -> Option<&mut FoldTree> {
        Some(&mut self.view_mut(k)?.folds)
    }
    /// Creates or accesses a shared provider channel.
    pub fn document_channel(
        &mut self,
        k: DocumentKey,
        name: &str,
    ) -> Option<&mut DecorationChannel> {
        Some(self.doc_mut(k)?.channels.entry(name.into()).or_default())
    }
    /// Creates or accesses a local provider channel.
    pub fn view_channel(&mut self, k: ViewKey, name: &str) -> Option<&mut DecorationChannel> {
        Some(self.view_mut(k)?.channels.entry(name.into()).or_default())
    }
    /// Normalizes a view selection. Explicit cursor movement ends any preedit.
    pub fn set_selection(&mut self, k: ViewKey, s: SelectionSet) -> Result<(), TransactionError> {
        self.set_selection_ref(k, &s)
    }
    /// Normalize borrowed cursor ranges into the retained view buffers.
    pub fn set_selection_ref(
        &mut self,
        k: ViewKey,
        selection: &SelectionSet,
    ) -> Result<(), TransactionError> {
        self.map_selection(k, Some(selection), |_, r| *r)
    }
    pub(crate) fn map_selection(
        &mut self,
        k: ViewKey,
        selection: Option<&SelectionSet>,
        map: impl Fn(&Rope, &SelectionRange) -> SelectionRange,
    ) -> Result<(), TransactionError> {
        let v = self.view(k).ok_or(TransactionError::InvalidHandle)?;
        let doc = v.doc;
        let rope = self.document(doc).unwrap().rope.clone();
        let mut scratch = std::mem::take(&mut self.selection_scratch);
        let v = self.view_mut(k).unwrap();
        let source = selection.unwrap_or(&v.selection);
        let source_len = source.len();
        v.selection_generation += 1;
        let moved = if source_len <= 4 {
            let next = SelectionSet::from_ranges(
                source.iter().map(|r| map(&rope, r)),
                source.primary_index(),
                &rope,
            );
            let changed = next != v.selection;
            v.selection.clone_from(&next);
            changed
        } else {
            scratch.clear();
            scratch.extend(
                source
                    .iter()
                    .enumerate()
                    .map(|(i, r)| (map(&rope, r), i == source.primary_index())),
            );
            v.selection
                .replace_from_tagged_in_place(&mut scratch, &rope)
        };
        if moved {
            v.composition = None;
            self.doc_mut(doc).unwrap().history.break_history_group();
        }
        scratch.clear();
        if source_len > 1024 || scratch.capacity() <= 1024 {
            self.selection_scratch = scratch;
        }
        Ok(())
    }
    /// Register a synchronous read-only observer.
    pub fn observe(&mut self, f: impl Fn(&Self, &StoreDelta) + 'static) {
        self.observers.push(Box::new(f));
    }
    /// Append a first-phase check.
    pub fn add_validator(&mut self, v: impl TransactionValidator + 'static) {
        self.validators.push(Box::new(v));
    }
    /// Append a second-phase rewrite.
    pub fn add_rewriter(&mut self, v: impl TransactionRewriter + 'static) {
        self.rewriters.push(Box::new(v));
    }
    /// Append a one-shot candidate reaction.
    pub fn add_amender(&mut self, v: impl TransactionAmender + 'static) {
        self.amenders.push(Box::new(v));
    }
    /// Append a post-commit reaction.
    pub fn add_follow_up(&mut self, v: impl FollowUpReactor + 'static) {
        self.reactors.push(Box::new(v));
    }

    fn validate(&self, view: &TransactionView<'_>) -> Result<(), TransactionError> {
        view.before
            .validate_changes(view.tx.changes(), EditBoundary::Cursor)?;
        for v in &self.validators {
            v.validate(view)?;
        }
        Ok(())
    }
    fn prepare(
        &self,
        doc: DocumentKey,
        source: Option<ViewKey>,
        mut tx: Transaction,
        mode: Preparation,
    ) -> Result<Candidate, TransactionError> {
        let d = self.document(doc).ok_or(TransactionError::InvalidHandle)?;
        if tx.base.is_some_and(|base| base != d.revision) {
            return Err(TransactionError::StaleRevision);
        }
        let before = &d.rope;
        let initial = match source {
            Some(k) => self
                .view(k)
                .filter(|v| v.doc == doc)
                .ok_or(TransactionError::InvalidHandle)?
                .selection
                .clone(),
            None => SelectionSet::default(),
        };
        match mode {
            Preparation::Proposal | Preparation::Batch(_) => self.validate(&TransactionView {
                before,
                doc,
                source,
                tx: &tx,
            })?,
            Preparation::Authority => {
                before.validate_changes(&tx.changes, EditBoundary::Cursor)?;
            }
            Preparation::Replay => {} // Raw rope application validates exact scalar inverses.
        }
        if matches!(mode, Preparation::Proposal | Preparation::Batch(_)) {
            for rewriter in &self.rewriters {
                if let Some(update) = rewriter.rewrite(&TransactionView {
                    before,
                    doc,
                    source,
                    tx: &tx,
                })? {
                    tx.changes = update.changes;
                    tx.selection = update.selection;
                    self.validate(&TransactionView {
                        before,
                        doc,
                        source,
                        tx: &tx,
                    })?;
                }
            }
        }
        // Charge canonical payloads before materializing deleted text, including
        // intermediate inverses needed to compose amendments.
        let mut remaining = match mode {
            Preparation::Batch(n) => Some(n),
            _ => None,
        };
        let mut charge = |changes: &ChangeSet| -> Result<(), TransactionError> {
            if let Some(left) = &mut remaining {
                let inserted = changes.inserted_text().len();
                let deleted = changes.length() - (changes.new_length() - inserted);
                left.charge(inserted, deleted)?;
            }
            Ok(())
        };
        charge(&tx.changes)?;
        let mut rope = before.clone();
        let mut inverse = rope.apply_change_set(&tx.changes)?;
        let mut selection = tx.selection.as_ref().map_or_else(
            || initial.map_owned(tx.changes.desc(), &rope),
            |s| s.normalize(&rope),
        );
        if matches!(mode, Preparation::Proposal | Preparation::Batch(_))
            && !self.amenders.is_empty()
        {
            let mut amendments = Vec::new();
            let mut final_selection = None;
            for amender in &self.amenders {
                if let Some(spec) =
                    amender.amend(before, &rope, &tx.changes, &selection, tx.origin)?
                {
                    rope.validate_changes(&spec.changes, EditBoundary::Cursor)?;
                    if let Some(s) = spec.selection
                        && final_selection.replace(s).is_some()
                    {
                        return Err(TransactionError::ConflictingSelection);
                    }
                    charge(&spec.changes)?;
                    amendments.push(spec.changes);
                }
            }
            if !amendments.is_empty() {
                let extra = ChangeSet::from_edits(
                    rope.len_bytes(),
                    amendments.iter().flat_map(ChangeSet::edits),
                )?;
                let undo_extra = rope.apply_change_set(&extra)?;
                inverse = undo_extra.compose(&inverse)?;
                selection = final_selection.map_or_else(
                    || selection.map_owned(extra.desc(), &rope),
                    |s| s.normalize(&rope),
                );
                tx.changes = tx.changes.compose(&extra)?;
                tx.selection = Some(selection.clone());
                self.validate(&TransactionView {
                    before,
                    doc,
                    source,
                    tx: &tx,
                })?;
            }
        }
        tx.selection = source.map(|_| selection.clone());
        Ok(Candidate {
            tx,
            rope,
            inverse,
            selection,
        })
    }
    /// Validates, rewrites, builds one candidate, amends once and publishes or proposes.
    pub fn dispatch_transaction(
        &mut self,
        doc: DocumentKey,
        source_view: Option<ViewKey>,
        tx: Transaction,
    ) -> Result<TransactionOutcome, TransactionError> {
        self.submit(doc, source_view, tx, 0, None)
    }
    pub(crate) fn submit(
        &mut self,
        doc: DocumentKey,
        source: Option<ViewKey>,
        tx: Transaction,
        depth: usize,
        inverse_out: Option<&mut Option<ChangeSet>>,
    ) -> Result<TransactionOutcome, TransactionError> {
        let candidate = self.prepare(doc, source, tx, Preparation::Proposal)?;
        let d = self.document(doc).unwrap();
        if d.mode == SettlementMode::HostSettled {
            let base_revision = d.revision;
            self.proposal_seq = self
                .proposal_seq
                .checked_add(1)
                .ok_or(TransactionError::StaleRevision)?;
            let proposal_id = ProposalId(self.id, self.proposal_seq);
            let p = ProposedTransaction {
                receipt: Default::default(),
                proposal_id,
                depth,
                doc,
                source,
                base_revision,
                selection_generation: source
                    .and_then(|k| self.view(k))
                    .map_or(0, |v| v.selection_generation),
                composition_generation: source.and_then(|k| {
                    self.view(k)?
                        .composition
                        .as_ref()
                        .map(ActiveComposition::generation)
                }),
                transaction: candidate.tx,
                selection: candidate.selection,
            };
            self.doc_mut(doc)
                .unwrap()
                .pending
                .insert(proposal_id, p.clone());
            return Ok(TransactionOutcome::Proposed(p));
        }
        if candidate.tx.changes.is_empty() {
            if let Some(k) = source {
                self.set_selection(k, candidate.selection)?;
            }
            return Ok(TransactionOutcome::Unchanged);
        }
        let revision = d
            .revision
            .checked_add(1)
            .ok_or(TransactionError::StaleRevision)?;
        if let Some(out) = inverse_out {
            *out = Some(candidate.inverse.clone());
        }
        let delta = self.publish(doc, source, candidate, revision, None);
        self.notify(delta, depth)
    }
    fn publish(
        &mut self,
        doc: DocumentKey,
        source: Option<ViewKey>,
        candidate: Candidate,
        revision: u64,
        traversal: Option<bool>,
    ) -> StoreDelta {
        let Candidate {
            tx,
            rope,
            inverse,
            selection,
        } = candidate;
        let before = source
            .and_then(|k| self.view(k))
            .map(|v| v.selection.clone())
            .unwrap_or_default();
        let mut channels = TrackedChannels::default();
        if traversal.is_some()
            || matches!(
                tx.policy,
                HistoryPolicy::Record(_) | HistoryPolicy::RecordSeparate
            )
        {
            channels.capture(None, &self.document(doc).unwrap().channels);
            for (index, slot) in self.views.iter().enumerate() {
                if let Some(view) = slot.value.as_ref().filter(|v| v.doc == doc) {
                    channels.capture(
                        Some(ViewKey {
                            index,
                            generation: slot.generation,
                        }),
                        &view.channels,
                    );
                }
            }
        }
        let mut restore = TrackedChannels::default();
        let d = self.doc_mut(doc).unwrap();
        let desc = tx.changes.desc();
        let mut barrier = ConflictBarrier::default();
        if d.last_writer != source {
            d.history.break_history_group();
        }
        d.last_writer = source;
        if let Some(redo) = traversal {
            restore = d.history.advance(redo, inverse, channels);
        } else if d.mode == SettlementMode::Standalone {
            match tx.policy {
                HistoryPolicy::Clear => d.history.clear(),
                HistoryPolicy::RebaseRemote | HistoryPolicy::Skip => {
                    barrier = d.history.rebase_remote(desc)
                }
                HistoryPolicy::RecordSeparate | HistoryPolicy::Record(_) => {
                    let group = if let HistoryPolicy::Record(g) = tx.policy {
                        g
                    } else {
                        HistoryGroupKind::Isolated
                    };
                    d.history.record_channels(
                        &tx.changes,
                        inverse,
                        (before, selection.clone()),
                        tx.timestamp_ms,
                        group,
                        channels,
                    );
                }
            }
        }
        let old = std::mem::replace(&mut d.rope, rope.clone());
        d.revision = revision;
        assert!(d.log.push_from(revision, desc.clone(), Some((&old, &rope))));
        for c in d.channels.values_mut() {
            c.map(desc);
        }
        d.syntax.remap(&rope, desc);
        for (index, slot) in self.views.iter_mut().enumerate() {
            let Some(v) = slot.value.as_mut().filter(|v| v.doc == doc) else {
                continue;
            };
            let local = source.is_some_and(|k| k.index == index)
                && !matches!(tx.origin, EditOrigin::RemoteSync | EditOrigin::Programmatic);
            v.folds.apply_edits(&old, &rope, desc, local);
            for c in v.channels.values_mut() {
                c.map(desc);
            }
            if let Some(c) = &mut v.composition
                && !c.rebase(desc, &rope, v.selection.primary())
            {
                v.composition = None;
            }
            v.selection = if source.is_some_and(|k| k.index == index) {
                selection.clone()
            } else {
                v.selection.map_owned(desc, &rope)
            };
            v.selection_generation += 1;
        }
        restore.restore(self, doc);
        StoreDelta {
            store_id: self.id(),
            before_rope_id: old.id(),
            after_rope_id: rope.id(),
            doc,
            source,
            revision,
            tx,
            barrier,
        }
    }
    fn notify(
        &mut self,
        delta: StoreDelta,
        depth: usize,
    ) -> Result<TransactionOutcome, TransactionError> {
        let queue = self.collect_follow_ups(&delta);
        Ok(self.run_follow_ups(delta, depth, queue))
    }
    fn collect_follow_ups(&self, delta: &StoreDelta) -> Vec<Transaction> {
        for f in &self.observers {
            f(self, delta);
        }
        self.reactors
            .iter()
            .filter_map(|r| r.follow_up(self, delta))
            .collect()
    }
    fn run_follow_ups(
        &mut self,
        delta: StoreDelta,
        depth: usize,
        queue: Vec<Transaction>,
    ) -> TransactionOutcome {
        for tx in queue {
            let result = if depth >= MAX_FOLLOW_UP_DEPTH {
                Err(TransactionError::FollowUpDepthExceeded)
            } else if tx.base.is_some_and(|b| b != delta.revision) {
                Err(TransactionError::StaleRevision)
            } else {
                self.submit(
                    delta.doc,
                    delta.source,
                    tx.at_revision(delta.revision),
                    depth + 1,
                    None,
                )
            };
            let (depth, error) = match result {
                Err(e) => (depth + 1, e),
                Ok(TransactionOutcome::CommittedWithFollowUpError { depth, error, .. }) => {
                    (depth, error)
                }
                Ok(_) => continue,
            };
            return TransactionOutcome::CommittedWithFollowUpError {
                delta,
                depth,
                error,
            };
        }
        TransactionOutcome::Committed(delta)
    }
    /// Failed checks leave a live proposal available for correction. The last 64
    /// invalidated receipts still report `StaleRevision` on late approval.
    pub fn settle_host_proposal(
        &mut self,
        id: ProposalId,
        decision: HostSettlementDecision,
    ) -> Result<TransactionOutcome, TransactionError> {
        if id.store_id() != self.id {
            return Err(TransactionError::InvalidHandle);
        }
        let (index, d) = self
            .docs
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| Some((i, slot.value.as_ref()?)))
            .find(|(_, d)| d.pending.contains_key(&id) || d.stale.contains_key(&id))
            .ok_or(TransactionError::InvalidHandle)?;
        let p = d.pending.get(&id).ok_or(TransactionError::StaleRevision)?;
        let HostSettlementDecision::Applied {
            canonical,
            revision,
        } = decision
        else {
            let d = self.docs[index].value.as_mut().unwrap();
            let outcome = match decision {
                HostSettlementDecision::Rejected => TransactionOutcome::Rejected,
                HostSettlementDecision::Superseded => TransactionOutcome::Superseded,
                _ => TransactionOutcome::Unchanged,
            };
            d.pending
                .remove(&id)
                .expect("validated proposal")
                .record_settlement(&outcome);
            return Ok(outcome);
        };
        let (doc, source, depth) = (p.doc, p.source, p.depth);
        if revision <= p.base_revision {
            return Err(TransactionError::StaleRevision);
        }
        let current = source.and_then(|k| self.view(k)).is_some_and(|v| {
            v.selection_generation == p.selection_generation
                && (v.composition.as_ref().map(ActiveComposition::generation)
                    == p.composition_generation
                    || (p.origin() == EditOrigin::ImeCommit && v.composition.is_none()))
        });
        let mut tx = Transaction::new(canonical, p.origin(), p.transaction.timestamp_ms)
            .at_revision(p.base_revision)
            .with_history(HistoryPolicy::Skip);
        let exact = current && tx.changes == p.transaction.changes;
        if exact {
            tx.selection = Some(p.selection.clone());
        }
        let candidate = self.prepare(doc, source, tx, Preparation::Authority)?;
        // Every other candidate shares the old base. Keep only bounded
        // receipt identities, releasing edits and selections before notification.
        let d = self.doc_mut(doc).unwrap();
        let proposal = d.pending.remove(&id).expect("validated proposal");
        const STALE_RECEIPTS: usize = 64;
        for (&id, p) in d.pending.iter().rev().take(STALE_RECEIPTS) {
            d.stale.insert(id, p.source);
        }
        d.supersede_pending();
        while d.stale.len() > STALE_RECEIPTS {
            d.stale.pop_first();
        }
        let delta = self.publish(doc, source, candidate, revision, None);
        if let Some(view) = source.and_then(|v| self.view_mut(v)) {
            view.settled = Some((id, revision, exact.then_some(view.selection_generation)));
        }
        let outcome = self.notify(delta, depth)?;
        proposal.record_settlement(&outcome);
        Ok(outcome)
    }
    /// Installs a host change against the current snapshot, superseding all pending proposals.
    /// A full replacement is valid for recovery when incremental changes are unavailable.
    pub fn sync_host_authoritative(
        &mut self,
        doc: DocumentKey,
        changes: ChangeSet,
        revision: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let d = self.document(doc).ok_or(TransactionError::InvalidHandle)?;
        if d.mode != SettlementMode::HostSettled {
            return Err(TransactionError::InvalidHandle);
        }
        if revision <= d.revision {
            return Err(TransactionError::StaleRevision);
        }
        let tx =
            Transaction::new(changes, EditOrigin::RemoteSync, 0).with_history(HistoryPolicy::Skip);
        let candidate = self.prepare(doc, None, tx, Preparation::Authority)?;
        let d = self.doc_mut(doc).unwrap();
        d.supersede_pending();
        d.stale.clear();
        let delta = self.publish(doc, None, candidate, revision, None);
        self.notify(delta, 0)
    }
    pub(crate) fn traverse(
        &mut self,
        key: ViewKey,
        redo: bool,
        time: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        let doc = self.view(key).ok_or(TransactionError::InvalidHandle)?.doc;
        let d = self.document(doc).unwrap();
        let origin = if redo {
            EditOrigin::Redo
        } else {
            EditOrigin::Undo
        };
        if d.mode == SettlementMode::HostSettled {
            let tx = Transaction::new(ChangeSet::empty(d.rope.len_bytes()), origin, time)
                .with_history(HistoryPolicy::Skip);
            return self.dispatch_transaction(doc, Some(key), tx);
        }
        if let Some(id) = d.history.top_batch(redo) {
            return Err(TransactionError::BatchRequired(id));
        }
        let Some((changes, selection)) = d.history.peek(redo) else {
            return Ok(TransactionOutcome::Unchanged);
        };
        let revision = d
            .revision
            .checked_add(1)
            .ok_or(TransactionError::StaleRevision)?;
        let tx = Transaction::new(changes.clone(), origin, time)
            .with_selection(selection.clone())
            .with_history(HistoryPolicy::Skip);
        // History payloads are already canonical. Replaying auto-pairing would corrupt the inverse.
        let candidate = self.prepare(doc, Some(key), tx, Preparation::Replay)?;
        let delta = self.publish(doc, Some(key), candidate, revision, Some(redo));
        self.notify(delta, 0)
    }
    /// Starts a primary-only preedit with optional explicit snippet mirrors.
    pub fn start_composition(
        &mut self,
        key: ViewKey,
        replacement: Option<Range<DocByte>>,
        mut linked: Vec<Range<DocByte>>,
    ) -> Result<CompositionGeneration, TransactionError> {
        let view = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let rope = &self.document(view.doc).unwrap().rope;
        let primary = view.selection.primary();
        let target = replacement
            .clone()
            .unwrap_or(DocByte(primary.from())..DocByte(primary.to()));
        linked.sort_by_key(|r| r.start);
        let collides = |a: &Range<DocByte>, b: &Range<DocByte>| {
            a.start == b.start || a.start < b.end && b.start < a.end
        };
        if std::iter::once(&target).chain(&linked).any(|r| {
            r.start > r.end
                || [r.start, r.end]
                    .iter()
                    .any(|b| selection::snap_grapheme_floor_rope(rope, b.0) != b.0)
        }) || linked.iter().any(|r| collides(&target, r))
            || linked.windows(2).any(|w| collides(&w[0], &w[1]))
        {
            return Err(TransactionError::InvalidComposition);
        }
        let v = self.view_mut(key).unwrap();
        v.generation = v
            .generation
            .checked_add(1)
            .ok_or(TransactionError::InvalidComposition)?;
        let generation = CompositionGeneration(v.generation);
        v.selection_generation += 1;
        v.composition = Some(ActiveComposition {
            generation,
            replacement,
            text: String::new(),
            relative_selection: None,
            reversed: false,
            linked,
        });
        Ok(generation)
    }
    /// Accepts only UTF-8 boundaries within the active preedit.
    pub fn update_composition(
        &mut self,
        key: ViewKey,
        g: CompositionGeneration,
        text: &str,
        relative: Option<Range<DocByte>>,
    ) -> Result<(), TransactionError> {
        self.update_directed_composition(key, g, text, relative, false)
    }
    /// Update preedit text and retain the direction of the relative selection.
    pub fn update_directed_composition(
        &mut self,
        key: ViewKey,
        g: CompositionGeneration,
        text: &str,
        relative: Option<Range<DocByte>>,
        reversed: bool,
    ) -> Result<(), TransactionError> {
        let v = self
            .view_mut(key)
            .ok_or(TransactionError::InvalidComposition)?;
        let c = v
            .composition
            .as_mut()
            .filter(|c| c.generation == g)
            .ok_or(TransactionError::InvalidComposition)?;
        if relative.as_ref().is_some_and(|r| {
            r.start > r.end || !text.is_char_boundary(r.start.0) || !text.is_char_boundary(r.end.0)
        }) {
            return Err(TransactionError::InvalidComposition);
        }
        v.selection_generation += 1;
        c.text.clear();
        c.text.push_str(text);
        c.reversed = reversed;
        c.relative_selection = relative;
        Ok(())
    }
    /// Cancels a matching session. No selection restoration copying is needed.
    pub fn cancel_composition(&mut self, key: ViewKey, g: CompositionGeneration) -> bool {
        let Some(v) = self.view_mut(key) else {
            return false;
        };
        if v.composition.take_if(|c| c.generation == g).is_none() {
            return false;
        }
        v.selection_generation += 1;
        true
    }
    /// Commits once at the primary and any explicitly linked targets.
    pub fn commit_composition(
        &mut self,
        key: ViewKey,
        g: CompositionGeneration,
        text: &str,
        time: u64,
    ) -> Result<TransactionOutcome, TransactionError> {
        self.commit_composition_with_sites(key, g, text, time, &[])
            .map(|(outcome, _)| outcome)
    }
    /// Commit the active composition and return its original normalized plan for
    /// verification. Optional logical sites may repeat an empty physical target,
    /// but cannot introduce, omit or reorder any of the generation's targets.
    pub fn commit_composition_with_sites(
        &mut self,
        key: ViewKey,
        g: CompositionGeneration,
        text: &str,
        time: u64,
        sites: &[Range<usize>],
    ) -> Result<(TransactionOutcome, MultiCursorEdit), TransactionError> {
        let v = self.view(key).ok_or(TransactionError::InvalidHandle)?;
        let c = v
            .composition
            .as_ref()
            .filter(|c| c.generation == g)
            .ok_or(TransactionError::InvalidComposition)?;
        let rope = &self.document(v.doc).unwrap().rope;
        let primary = v.selection.primary();
        let target = c
            .replacement
            .clone()
            .unwrap_or(DocByte(primary.from())..DocByte(primary.to()));
        let split = c.linked.partition_point(|r| r.start < target.start);
        let (left, right) = c.linked.split_at(split);
        let ranges = left.iter().chain(std::iter::once(&target)).chain(right);
        // Preserve the raw caret boundaries before adjacent edits are coalesced.
        let (changes, selection) = if !sites.is_empty() {
            let mut physical = ranges;
            let mut carets = Vec::with_capacity(sites.len());
            let mut shift = 0isize;
            for (i, r) in sites.iter().enumerate() {
                if !(i > 0 && r.is_empty() && sites[i - 1] == *r)
                    && physical.next().map(|p| p.start.0..p.end.0).as_ref() != Some(r)
                {
                    return Err(TransactionError::InvalidComposition);
                }
                let end = r.start.saturating_add_signed(shift) + text.len();
                carets.push(end);
                shift = end as isize - r.end as isize;
            }
            if physical.next().is_some() {
                return Err(TransactionError::InvalidComposition);
            }
            let changes = ChangeSet::from_edits(
                rope.len_bytes(),
                sites
                    .iter()
                    .map(|r| TextEdit::replace(r.start, r.end, text)),
            )?;
            let selection = selection::finalize_post_edit_carets(
                rope,
                &changes,
                &carets,
                sites.partition_point(|r| r.start < target.start.0),
            )?;
            (changes, selection)
        } else if !c.linked.is_empty()
            && ranges
                .clone()
                .map(|r| r.start.0..r.end.0)
                .eq(v.selection.iter().map(|r| r.range()))
        {
            v.selection.build_insert_text(rope, text)?.into_parts()
        } else {
            let mut caret = target.start.0 + text.len();
            for r in left {
                caret = caret - (r.end.0 - r.start.0) + text.len();
            }
            let edits = ranges.map(|r| TextEdit::replace(r.start.0, r.end.0, text));
            let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
            let mut selection = v.selection.clone();
            selection.map_owned_in_place(changes.desc());
            selection.set_primary_caret(caret);
            let mut candidate = rope.clone();
            candidate.apply_change_set(&changes)?;
            (changes, selection.normalize(&candidate))
        };
        let tx = Transaction::new(changes.clone(), EditOrigin::ImeCommit, time)
            .with_selection(selection.clone());
        let outcome = self.dispatch_transaction(v.doc, Some(key), tx)?;
        // Retire this session as part of submission. A later preedit always
        // advances the view epoch, even if cancelled before settlement.
        self.view_mut(key).unwrap().composition = None;
        Ok((outcome, MultiCursorEdit { changes, selection }))
    }
}
impl EditorStore {
    /// Publishes a checked background result, retaining visible output on overflow.
    pub fn apply_syntax_result(
        &mut self,
        doc: DocumentKey,
        result_rev: u64,
        mut result: SyntaxPassResult,
    ) -> AsyncApplyOutcome {
        let Some(d) = self.doc_mut(doc) else {
            return AsyncApplyOutcome::InvalidRevision;
        };
        let outcome = match d.log.rebase_since(result_rev) {
            RebaseResult::Current if result.snapshot.ptr_eq(&d.rope) => AsyncApplyOutcome::Applied,
            RebaseResult::Composed(desc)
                if d.log.matches_snapshot(result_rev, result.snapshot.id()) =>
            {
                if result_rev < d.syntax.source_revision {
                    return AsyncApplyOutcome::Superseded;
                }
                result.map(&d.rope, &desc);
                AsyncApplyOutcome::Rebased
            }
            RebaseResult::Evicted { latest_rev, .. } => {
                d.syntax.needs_reschedule = true;
                return AsyncApplyOutcome::EvictedNeedsReschedule { latest_rev };
            }
            _ => return AsyncApplyOutcome::InvalidRevision,
        };
        d.syntax.needs_reschedule = outcome == AsyncApplyOutcome::Rebased;
        d.syntax.source_revision = result_rev;
        d.syntax.result = Some(result);
        outcome
    }
}

#[cfg(test)]
mod retention_tests {
    use super::*;

    #[test]
    fn active_large_selection_reuses_scratch_until_it_shrinks() {
        let mut store = EditorStore::new();
        let d = store.open_document(&"x".repeat(1025), SettlementMode::Standalone);
        let k = store.open_view(d).unwrap();
        let cursors = SelectionSet::from_ranges(
            (0..1025).map(SelectionRange::caret),
            0,
            store.document(d).unwrap().rope(),
        );
        store.set_selection_ref(k, &cursors).unwrap();
        let measured = allocation_counter::measure(|| {
            for _ in 0..8 {
                store.set_selection_ref(k, &cursors).unwrap();
            }
        });
        assert_eq!(measured.bytes_total, 0);
        assert_eq!(store.view(k).unwrap().selection().len(), 1025);
        assert!(store.selection_scratch.capacity() >= 1025);
        store.set_selection(k, SelectionSet::caret(5)).unwrap();
        assert!(store.selection_scratch.capacity() <= 1024);
    }

    #[test]
    fn large_normalization_scratch_does_not_outlive_transient_cursors() {
        let mut store = EditorStore::new();
        let d = store.open_document(&"x".repeat(10000), SettlementMode::Standalone);
        let k = store.open_view(d).unwrap();
        let cursors = SelectionSet::from_ranges(
            (0..10000).map(SelectionRange::caret),
            0,
            store.document(d).unwrap().rope(),
        );
        store.set_selection(k, cursors).unwrap();
        assert_eq!(store.view(k).unwrap().selection().len(), 10000);
        store.set_selection(k, SelectionSet::caret(0)).unwrap();
        assert!(store.selection_scratch.capacity() <= 1024);
    }

    #[test]
    fn closing_large_selection_view_or_document_releases_excess_scratch() {
        let mut store = EditorStore::new();
        let d1 = store.open_document(&"x".repeat(1025), SettlementMode::Standalone);
        let d2 = store.open_document(&"x".repeat(1025), SettlementMode::Standalone);
        let k1 = store.open_view(d1).unwrap();
        let k2 = store.open_view(d2).unwrap();
        let cursors = SelectionSet::from_ranges(
            (0..1025).map(SelectionRange::caret),
            0,
            store.document(d1).unwrap().rope(),
        );
        store.set_selection_ref(k1, &cursors).unwrap();
        store.set_selection_ref(k2, &cursors).unwrap();
        assert!(store.selection_scratch.capacity() >= 1025);
        // Closing one view keeps scratch warm while another live view still needs it.
        assert!(store.close_view(k1));
        assert!(store.selection_scratch.capacity() >= 1025);
        // Closing the last large-selection view releases excess scratch.
        assert!(store.close_view(k2));
        assert!(store.selection_scratch.capacity() <= 1024);

        let k3 = store.open_view(d1).unwrap();
        store.set_selection_ref(k3, &cursors).unwrap();
        assert!(store.selection_scratch.capacity() >= 1025);
        assert!(store.close_document(d1));
        assert!(store.selection_scratch.capacity() <= 1024);
    }
}
