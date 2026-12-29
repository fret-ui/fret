//! Document authority, per-view state and the standalone convenience facade.
use crate::*;
use std::collections::BTreeMap;

/// Immutable snapshot for background work.
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub(crate) rope: Rope,
    pub(crate) revision: u64,
}
impl DocumentSnapshot {
    /// Persistent text at snapshot time.
    pub fn rope(&self) -> &Rope {
        &self.rope
    }
    /// Source revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}
/// State shared by every view of a document.
#[derive(Debug)]
pub struct Document {
    pub(crate) rope: Rope,
    pub(crate) revision: u64,
    pub(crate) history: UndoHistory,
    pub(crate) log: RevisionLog,
    pub(crate) mode: SettlementMode,
    pub(crate) pending: BTreeMap<ProposalId, ProposedTransaction>,
    pub(crate) stale: BTreeMap<ProposalId, Option<ViewKey>>,
    pub(crate) channels: BTreeMap<String, DecorationChannel>,
    pub(crate) syntax: SyntaxDocumentState,
    pub(crate) last_writer: Option<ViewKey>,
}
impl Drop for Document {
    fn drop(&mut self) {
        self.supersede_pending();
    }
}
impl Document {
    pub(crate) fn supersede_pending(&mut self) {
        for proposal in self.pending.values() {
            proposal.record_settlement(&TransactionOutcome::Superseded);
        }
        self.pending.clear();
    }
    pub(crate) fn new(rope: Rope, mode: SettlementMode) -> Self {
        Self {
            rope,
            revision: 0,
            history: UndoHistory::new(),
            log: RevisionLog::new(0, 256, 4 * 1024 * 1024),
            mode,
            pending: BTreeMap::new(),
            stale: BTreeMap::new(),
            channels: BTreeMap::new(),
            syntax: SyntaxDocumentState::default(),
            last_writer: None,
        }
    }
    /// Current authoritative text.
    pub fn rope(&self) -> &Rope {
        &self.rope
    }
    /// Current authoritative revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Local history.
    pub fn history(&self) -> &UndoHistory {
        &self.history
    }
    /// Retained background mappings.
    pub fn revision_log(&self) -> &RevisionLog {
        &self.log
    }
    /// Who owns publication and undo.
    pub fn settlement_mode(&self) -> SettlementMode {
        self.mode
    }
    /// Pending receipts in submission order.
    pub fn proposals(&self) -> impl ExactSizeIterator<Item = &ProposedTransaction> {
        self.pending.values()
    }
    /// Look up a still pending proposal in this document.
    pub fn proposal(&self, id: ProposalId) -> Option<&ProposedTransaction> {
        self.pending.get(&id)
    }

    /// Originating view for a live proposal or a recently invalidated receipt.
    pub fn proposal_source(&self, id: ProposalId) -> Option<ViewKey> {
        self.proposal(id)
            .and_then(ProposedTransaction::source_view)
            .or_else(|| self.stale.get(&id).copied().flatten())
    }

    /// Shared decorations.
    pub fn channel(&self, name: &str) -> Option<&DecorationChannel> {
        self.channels.get(name)
    }
    /// Latest language output.
    pub fn syntax_state(&self) -> &SyntaxDocumentState {
        &self.syntax
    }
}
/// Independent state for one view of a shared document.
#[derive(Debug)]
pub struct View {
    pub(crate) settled: Option<(crate::ProposalId, u64, Option<u64>)>,
    pub(crate) doc: DocumentKey,
    pub(crate) selection: SelectionSet,
    pub(crate) folds: FoldTree,
    pub(crate) composition: Option<ActiveComposition>,
    pub(crate) generation: u64,
    pub(crate) selection_generation: u64,
    pub(crate) channels: BTreeMap<String, DecorationChannel>,
}
impl View {
    /// Exact host approval still current at this revision and selection generation.
    pub fn approved_proposal(&self, revision: u64) -> Option<crate::ProposalId> {
        let (id, rev, Some(generation)) = self.settled? else {
            return None;
        };
        (rev == revision && generation == self.selection_generation).then_some(id)
    }

    /// Source proposal of this host publication, including canonical rewrites.
    pub fn settled_proposal(&self, revision: u64) -> Option<crate::ProposalId> {
        let (id, rev, _) = self.settled?;
        (rev == revision).then_some(id)
    }
    /// Owning document.
    pub fn document(&self) -> DocumentKey {
        self.doc
    }
    /// Monotonic cursor and composition version, including same-value writes.
    pub fn selection_generation(&self) -> u64 {
        self.selection_generation
    }
    /// Local cursors.
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }
    /// Local collapsed intervals.
    pub fn folds(&self) -> &FoldTree {
        &self.folds
    }
    /// Current preedit, if any.
    pub fn composition(&self) -> Option<&ActiveComposition> {
        self.composition.as_ref()
    }
    /// View-only decorations.
    pub fn channel(&self, name: &str) -> Option<&DecorationChannel> {
        self.channels.get(name)
    }
}
/// Single-document, single-view facade over the same store pipeline.
#[derive(Debug)]
pub struct EditorDocument {
    store: EditorStore,
    doc: DocumentKey,
    view: ViewKey,
}
impl Default for EditorDocument {
    fn default() -> Self {
        Self::new()
    }
}
impl EditorDocument {
    /// Empty standalone document.
    pub fn new() -> Self {
        Self::from_text("")
    }
    /// Standalone document with one caret at the start.
    pub fn from_text(text: &str) -> Self {
        let mut store = EditorStore::new();
        let doc = store.open_document(text, SettlementMode::Standalone);
        let view = store.open_view(doc).unwrap();
        Self { store, doc, view }
    }
    /// Current content.
    pub fn rope(&self) -> &Rope {
        self.store.document(self.doc).unwrap().rope()
    }
    /// Current revision.
    pub fn revision(&self) -> u64 {
        self.store.document(self.doc).unwrap().revision()
    }
    /// Current local selection.
    pub fn selection(&self) -> &SelectionSet {
        self.store.view(self.view).unwrap().selection()
    }
    /// Replaces the selection and ends coalescing.
    pub fn set_selection(&mut self, s: SelectionSet) {
        self.store.set_selection(self.view, s).unwrap();
    }
    /// Local history.
    pub fn history(&self) -> &UndoHistory {
        self.store.document(self.doc).unwrap().history()
    }
    /// Applies a batch and returns its inverse.
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        s: SelectionSet,
        time: u64,
        group: HistoryGroupKind,
    ) -> Result<ChangeSet, ChangeError> {
        let tx = Transaction::new(changes.clone(), EditOrigin::UserInput, time)
            .with_selection(s)
            .with_history(HistoryPolicy::Record(group));
        let mut inverse = None;
        self.store
            .submit(self.doc, Some(self.view), tx, 0, Some(&mut inverse))
            .map_err(|e| match e {
                TransactionError::Change(c) => c,
                TransactionError::StaleRevision => ChangeError::LengthOverflow,
                _ => unreachable!("private standalone store without extensions"),
            })?;
        Ok(inverse.unwrap_or_else(|| ChangeSet::empty(self.rope().len_bytes())))
    }
    /// Types at all cursors.
    pub fn insert_text(&mut self, text: &str, time: u64) -> Result<ChangeSet, ChangeError> {
        let (changes, s) = self
            .selection()
            .build_insert_text(self.rope(), text)?
            .into_parts();
        self.apply_change_set(&changes, s, time, HistoryGroupKind::Typing)
    }
    /// Reverses the latest group.
    pub fn undo(&mut self) -> Result<bool, TransactionError> {
        Ok(matches!(
            self.store.execute_command(self.view, CommandId::Undo, 0)?,
            TransactionOutcome::Committed(_)
        ))
    }
    /// Replays the nearest group.
    pub fn redo(&mut self) -> Result<bool, TransactionError> {
        Ok(matches!(
            self.store.execute_command(self.view, CommandId::Redo, 0)?,
            TransactionOutcome::Committed(_)
        ))
    }
}

/// The target side of a history entry. View generations prevent restoration into a reused slot.
#[derive(Debug, Default, Clone)]
pub(crate) struct TrackedChannels {
    entries: BTreeMap<(Option<ViewKey>, String), DecorationChannel>,
    pub bytes: usize,
}
impl TrackedChannels {
    pub fn capture(
        &mut self,
        owner: Option<ViewKey>,
        channels: &BTreeMap<String, DecorationChannel>,
    ) {
        for (name, c) in channels {
            if c.kind() == DecorationChannelKind::UserTracked {
                self.bytes = self
                    .bytes
                    .saturating_add(c.retained_bytes())
                    .saturating_add(name.len())
                    .saturating_add(192);
                self.entries.insert((owner, name.clone()), c.clone());
            }
        }
    }
    pub fn restore(self, store: &mut EditorStore, doc: DocumentKey) {
        for ((owner, name), saved) in self.entries {
            let current = match owner {
                Some(key) => store.view_channel(key, &name),
                None => store.document_channel(doc, &name),
            };
            if let Some(current) = current
                && current.kind() == DecorationChannelKind::UserTracked
                && current.generation() == saved.generation()
            {
                *current = saved;
            }
        }
    }
    pub fn remap(&mut self, desc: &ChangeDesc) {
        for c in self.entries.values_mut() {
            c.map(desc);
        }
    }
    pub fn same_generations(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|((k, a), (l, b))| k == l && a.generation() == b.generation())
    }
}
