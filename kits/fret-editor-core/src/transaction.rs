//! Transaction requests, extension slots and owned delivery records.
use crate::{
    ChangeError, ChangeSet, ConflictBarrier, DocumentKey, EditorStore, HistoryGroupKind, Rope,
    SelectionSet, ViewKey,
};

/// Maximum number of post-commit reaction generations.
pub const MAX_FOLLOW_UP_DEPTH: usize = 4;
/// Source of a change, independent of history grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditOrigin {
    /// Ordinary keyboard input.
    UserInput,
    /// Final text from a composition session.
    ImeCommit,
    /// Clipboard replacement.
    Paste,
    /// Reverse history traversal.
    Undo,
    /// Forward history traversal.
    Redo,
    /// Formatting pass.
    Format,
    /// Language server workspace edit.
    LspApply,
    /// Foreign document change.
    RemoteSync,
    /// Authoritative receipt.
    HostSettle,
    /// Application edit.
    #[default]
    Programmatic,
}
/// What a standalone commit does to local history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryPolicy {
    /// Allow merging into an adjacent compatible step.
    Record(HistoryGroupKind),
    /// Force a new group.
    #[default]
    RecordSeparate,
    /// Keep compatible entries without recording this edit.
    Skip,
    /// Invalidate both branches.
    Clear,
    /// Commute existing entries past this edit, reporting conflicts.
    RebaseRemote,
}
/// Document authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettlementMode {
    /// Local authority and undo.
    #[default]
    Standalone,
    /// Host authority and undo.
    HostSettled,
}
/// One request in pre-change byte coordinates. Selection is in post-change bytes.
#[derive(Debug, Clone)]
pub struct Transaction {
    pub(crate) changes: ChangeSet,
    pub(crate) selection: Option<SelectionSet>,
    pub(crate) origin: EditOrigin,
    pub(crate) policy: HistoryPolicy,
    pub(crate) timestamp_ms: u64,
    pub(crate) base: Option<u64>,
}
impl Transaction {
    /// Records one isolated step by default. Remote edits default to rebasing.
    pub fn new(changes: ChangeSet, origin: EditOrigin, timestamp_ms: u64) -> Self {
        let policy = if origin == EditOrigin::RemoteSync {
            HistoryPolicy::RebaseRemote
        } else {
            HistoryPolicy::RecordSeparate
        };
        Self {
            changes,
            origin,
            timestamp_ms,
            policy,
            selection: None,
            base: None,
        }
    }
    /// Installs an explicit post-edit selection in the source view.
    pub fn with_selection(mut self, s: SelectionSet) -> Self {
        self.selection = Some(s);
        self
    }
    /// Sets history behavior.
    pub fn with_history(mut self, p: HistoryPolicy) -> Self {
        self.policy = p;
        self
    }
    /// Rejects stale submissions even if document lengths coincide.
    pub fn at_revision(mut self, rev: u64) -> Self {
        self.base = Some(rev);
        self
    }
    /// Requested changes.
    pub fn changes(&self) -> &ChangeSet {
        &self.changes
    }
    /// Requested post-edit selection.
    pub fn selection(&self) -> Option<&SelectionSet> {
        self.selection.as_ref()
    }
    /// Source category.
    pub fn origin(&self) -> EditOrigin {
        self.origin
    }
    /// Injected monotonic time.
    pub fn timestamp_ms(&self) -> u64 {
        self.timestamp_ms
    }
    /// Grouping and undo policy.
    pub fn history_policy(&self) -> HistoryPolicy {
        self.policy
    }
}
/// Read-only access for validators and rewriters.
#[derive(Debug)]
pub struct TransactionView<'a> {
    pub(crate) before: &'a Rope,
    pub(crate) tx: &'a Transaction,
    pub(crate) source: Option<ViewKey>,
    pub(crate) doc: DocumentKey,
}
impl TransactionView<'_> {
    /// Immutable pre-change snapshot.
    pub fn before(&self) -> &Rope {
        self.before
    }
    /// Current request, including prior rewrites.
    pub fn transaction(&self) -> &Transaction {
        self.tx
    }
    /// Target document.
    pub fn document(&self) -> DocumentKey {
        self.doc
    }
    /// Source view, absent for document-only updates.
    pub fn source_view(&self) -> Option<ViewKey> {
        self.source
    }
}
/// Reason supplied by an extension.
#[derive(Clone, PartialEq, Eq)]
pub struct TransactionRejection(String);
impl std::fmt::Debug for TransactionRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransactionRejection")
            .field("reason_bytes", &self.0.len())
            .finish()
    }
}
impl TransactionRejection {
    /// Reject with a provider-supplied reason.
    pub fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
    /// Provider-supplied reason.
    pub fn reason(&self) -> &str {
        &self.0
    }
}
/// Dispatch failures. After publication these appear inside the committed outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransactionError {
    /// Invalid text change.
    Change(ChangeError),
    /// Stale or mismatched document, view or receipt.
    InvalidHandle,
    /// Base no longer current or revision exhausted.
    StaleRevision,
    /// A filter vetoed the proposal.
    Rejected(TransactionRejection),
    /// Several amenders supplied conflicting selections.
    ConflictingSelection,
    /// Wrong composition generation or invalid composition range.
    InvalidComposition,
    /// A reaction would exceed the depth cap.
    FollowUpDepthExceeded,
    /// Cumulative candidate and inverse payloads exceeded the atomic batch limit.
    BatchBudgetExceeded,
    /// This step requires store-wide grouped traversal.
    BatchRequired(crate::BatchGroupId),
}
impl From<ChangeError> for TransactionError {
    fn from(e: ChangeError) -> Self {
        Self::Change(e)
    }
}
impl From<TransactionRejection> for TransactionError {
    fn from(e: TransactionRejection) -> Self {
        Self::Rejected(e)
    }
}
impl std::fmt::Display for TransactionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TransactionError {}
/// Full replacement of a request's edits, preserving metadata.
#[derive(Debug, Clone)]
pub struct TransactionRewrite {
    pub(crate) changes: ChangeSet,
    pub(crate) selection: Option<SelectionSet>,
}
impl TransactionRewrite {
    /// Replace edits, mapping the old selection by default.
    pub fn new(changes: ChangeSet) -> Self {
        Self {
            changes,
            selection: None,
        }
    }
    /// Explicit selection after changes.
    pub fn with_selection(mut self, s: SelectionSet) -> Self {
        self.selection = Some(s);
        self
    }
}
/// Additional changes in candidate coordinates. A selection refers to the final combined result.
pub type AmendSpec = TransactionRewrite;
/// Read-only first phase, repeated after each rewrite and after combined amendments.
pub trait TransactionValidator {
    /// Return a rejection to abort without publishing anything.
    fn validate(&self, view: &TransactionView<'_>) -> Result<(), TransactionRejection>;
}
/// Second phase. Each rewriter sees previous rewrites in registration order.
pub trait TransactionRewriter {
    /// Return a replacement or pass through unchanged.
    fn rewrite(
        &self,
        view: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection>;
}
/// Each amender sees the same candidate exactly once. Overlapping edits fail atomically.
pub trait TransactionAmender {
    /// Supply additional edits against the candidate.
    fn amend(
        &self,
        before: &Rope,
        candidate: &Rope,
        changes: &ChangeSet,
        selection: &SelectionSet,
        origin: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection>;
}
/// Post-publication transaction source. Siblings read the same snapshot, then
/// run in registration order, depth first. A changed base rejects the next
/// sibling as stale. The first failure stops the queue without rolling back.
pub trait FollowUpReactor {
    /// Returns an optional same-document request against the published revision.
    fn follow_up(&self, store: &EditorStore, delta: &StoreDelta) -> Option<Transaction>;
}
/// Identity of one pending proposal.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProposalId(pub(crate) crate::StoreId, pub(crate) u64);
impl ProposalId {
    /// Authority that minted this proposal.
    pub fn store_id(self) -> crate::StoreId {
        self.0
    }
}
/// Validated candidate awaiting a host receipt.
#[derive(Debug, Clone)]
pub struct ProposedTransaction {
    // Shared only by clones of this proposal. No store-wide history of outcomes.
    pub(crate) receipt: std::sync::Arc<std::sync::OnceLock<TransactionOutcome>>,
    pub(crate) proposal_id: ProposalId,
    pub(crate) depth: usize,
    pub(crate) doc: DocumentKey,
    pub(crate) source: Option<ViewKey>,
    pub(crate) base_revision: u64,
    pub(crate) selection_generation: u64,
    pub(crate) composition_generation: Option<crate::CompositionGeneration>,
    pub(crate) transaction: Transaction,
    pub(crate) selection: SelectionSet,
}
impl ProposedTransaction {
    /// The host decision, including rejections that do not advance the revision.
    pub fn settlement(&self) -> Option<&TransactionOutcome> {
        self.receipt.get()
    }
    pub(crate) fn record_settlement(&self, outcome: &TransactionOutcome) {
        if std::sync::Arc::strong_count(&self.receipt) > 1 {
            self.receipt
                .set(outcome.clone())
                .expect("single host settlement");
        }
    }
    /// Receipt correlation key.
    pub fn proposal_id(&self) -> ProposalId {
        self.proposal_id
    }
    /// Target document.
    pub fn doc(&self) -> DocumentKey {
        self.doc
    }
    /// Originating view, if any.
    pub fn source_view(&self) -> Option<ViewKey> {
        self.source
    }
    /// Revision used to build the proposal.
    pub fn base_revision(&self) -> u64 {
        self.base_revision
    }
    /// Source view epoch, including explicit cursor movement and preedit updates.
    pub fn selection_generation(&self) -> u64 {
        self.selection_generation
    }
    /// Active session at submission, if any.
    pub fn composition_generation(&self) -> Option<crate::CompositionGeneration> {
        self.composition_generation
    }
    /// Fully amended edit.
    pub fn changes(&self) -> &ChangeSet {
        self.transaction.changes()
    }
    /// Candidate selection.
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }
    /// Original action.
    pub fn origin(&self) -> EditOrigin {
        self.transaction.origin()
    }
}
/// Final host decision for exactly one proposal.
#[derive(Debug, Clone)]
pub enum HostSettlementDecision {
    /// Install the canonical edit at a strictly newer revision.
    Applied {
        /// Host-approved edit against the proposal base.
        canonical: ChangeSet,
        /// New host revision.
        revision: u64,
    },
    /// Vetoed by host rules.
    Rejected,
    /// A newer intent won.
    Superseded,
    /// Aborted by caller.
    Cancelled,
}
/// Owned commit notification, safe to inspect while querying the store.
#[derive(Debug, Clone)]
pub struct StoreDelta {
    pub(crate) store_id: crate::StoreId,
    pub(crate) before_rope_id: crate::RopeId,
    pub(crate) after_rope_id: crate::RopeId,
    pub(crate) doc: DocumentKey,
    pub(crate) source: Option<ViewKey>,
    pub(crate) revision: u64,
    pub(crate) tx: Transaction,
    pub(crate) barrier: ConflictBarrier,
}
impl StoreDelta {
    /// Owner of this transition's document key.
    pub fn store_id(&self) -> crate::StoreId {
        self.store_id
    }
    /// Source snapshot of the committed edit.
    pub fn before_rope_id(&self) -> crate::RopeId {
        self.before_rope_id
    }
    /// Published snapshot of the committed edit.
    pub fn after_rope_id(&self) -> crate::RopeId {
        self.after_rope_id
    }
    /// Target handle.
    pub fn doc(&self) -> DocumentKey {
        self.doc
    }
    /// Originating view.
    pub fn source_view(&self) -> Option<ViewKey> {
        self.source
    }
    /// Published revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Final committed transaction.
    pub fn transaction(&self) -> &Transaction {
        &self.tx
    }
    /// Actual published edits after rewriting, amendment or host settlement.
    pub fn canonical_changes(&self) -> &ChangeSet {
        self.tx.changes()
    }
    /// Entries removed during rebasing.
    pub fn conflict_barrier(&self) -> ConflictBarrier {
        self.barrier
    }
}
/// Result of a command or transaction.
#[derive(Debug, Clone)]
pub enum TransactionOutcome {
    /// Text published.
    Committed(StoreDelta),
    /// The primary edit is durable. Do not resubmit it when handling this error.
    CommittedWithFollowUpError {
        /// Original commit, even for a nested failure.
        delta: StoreDelta,
        /// Generation of the failed request (primary is zero).
        depth: usize,
        /// First follow-up failure.
        error: TransactionError,
    },
    /// Pending approval.
    Proposed(ProposedTransaction),
    /// Host veto or view-side policy rejection.
    Rejected,
    /// A newer host intent won.
    Superseded,
    /// No document change, including selection-only commands and cancellation.
    Unchanged,
}
