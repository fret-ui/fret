use super::*;
use fret_editor_core::*;
use fret_editor_diff::{DiffDocument, DiffOptions, diff};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

/// Lifetime admission limits. Payload bytes include original text, deltas and citation strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AiSessionLimits {
    /// Maximum distinct edit identities.
    pub max_hunks: usize,
    /// Total unique packets, including zero-byte packets and replay records.
    pub max_packets: usize,
    /// Aggregate payload bytes including queued packets.
    pub max_session_bytes: usize,
    /// Payload bytes per edit, including queued packets.
    pub max_hunk_bytes: usize,
    /// Maximum number of packets ahead of a gap.
    pub max_buffered_packets_per_hunk: usize,
    /// Maximum bytes ahead of a gap.
    pub max_buffered_bytes_per_hunk: usize,
    /// Per-comparison work and storage limits.
    pub diff_options: DiffOptions,
}
impl Default for AiSessionLimits {
    fn default() -> Self {
        Self {
            max_hunks: 4096,
            max_packets: 131072,
            max_session_bytes: 16 << 20,
            max_hunk_bytes: 1 << 20,
            max_buffered_packets_per_hunk: 64,
            max_buffered_bytes_per_hunk: 65536,
            diff_options: DiffOptions::default(),
        }
    }
}
impl AiSessionLimits {
    /// Configure a new session.
    pub fn with(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
    /// Intersect every budget, preserving the original comparison strategy.
    pub fn tightened(mut self, cap: Self) -> Self {
        let Self {
            max_hunks,
            max_packets,
            max_session_bytes,
            max_hunk_bytes,
            max_buffered_packets_per_hunk,
            max_buffered_bytes_per_hunk,
            diff_options: d,
        } = cap;
        self.max_hunks = self.max_hunks.min(max_hunks);
        self.max_packets = self.max_packets.min(max_packets);
        self.max_session_bytes = self.max_session_bytes.min(max_session_bytes);
        self.max_hunk_bytes = self.max_hunk_bytes.min(max_hunk_bytes);
        self.max_buffered_packets_per_hunk = self
            .max_buffered_packets_per_hunk
            .min(max_buffered_packets_per_hunk);
        self.max_buffered_bytes_per_hunk = self
            .max_buffered_bytes_per_hunk
            .min(max_buffered_bytes_per_hunk);
        let o = &mut self.diff_options;
        o.max_ops = o.max_ops.min(d.max_ops);
        o.max_bytes = o.max_bytes.min(d.max_bytes);
        o.max_output_bytes = o.max_output_bytes.min(d.max_output_bytes);
        o.max_intraline_bytes = o.max_intraline_bytes.min(d.max_intraline_bytes);
        o.max_intraline_tokens = o.max_intraline_tokens.min(d.max_intraline_tokens);
        self
    }
}
/// Reason a proposal must be reviewed against fresh text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    /// An edit intersects the interior.
    OverlappingUserEdit,
    /// An edit meets an endpoint.
    TouchingUserEdit,
    /// Original bytes or snapshot identity differ.
    PreconditionMismatch,
    /// Two proposals touch or overlap.
    PeerHunkOverlap,
}
/// Why an unresolved proposal expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReason {
    /// Producer withdrew the edit.
    CancelledByStream,
    /// The edit chain no longer reaches the base.
    RevisionLogEvicted,
    /// The owning document was closed.
    DocumentDetached,
    /// A lifetime admission limit was exceeded.
    StreamBudgetExceeded,
}
/// State of one independent streamed replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkState {
    /// Receiving replacement text.
    Streaming,
    /// Finished and eligible for validation.
    Ready,
    /// Submitted to the host.
    PendingSettlement {
        /// Correlation key for the shared receipt.
        proposal_id: ProposalId,
    },
    /// Finished with byte-identical text. No transaction is needed.
    NoOp,
    /// Published by the editor authority.
    Accepted,
    /// Dismissed by the user.
    Rejected,
    /// Requires manual resolution.
    Conflicted {
        /// Cause of the conflict.
        reason: ConflictReason,
    },
    /// No longer applicable.
    Stale {
        /// Cause of expiry.
        reason: StaleReason,
    },
}
/// One transport-independent message. Sequence numbers are local to a hunk.
#[derive(Clone, PartialEq, Eq)]
pub enum AiStreamPacket {
    /// Establish an original byte precondition and the first ordinal.
    BeginHunk {
        /// Fresh edit identity.
        hunk_id: AiHunkId,
        /// Original revision.
        base_revision: u64,
        /// Half-open original bytes.
        range: Range<usize>,
        /// Exact expected contents.
        expected_base: String,
        /// Initial ordinal.
        seq: StreamSeq,
    },
    /// Append text verbatim.
    DeltaChunk {
        /// Target edit.
        hunk_id: AiHunkId,
        /// Packet ordinal.
        seq: StreamSeq,
        /// Next replacement bytes.
        chunk: String,
    },
    /// Seal the replacement and compute its comparison.
    FinishHunk {
        /// Target edit.
        hunk_id: AiHunkId,
        /// Packet ordinal.
        seq: StreamSeq,
    },
    /// Withdraw an unsubmitted edit.
    CancelHunk {
        /// Target edit.
        hunk_id: AiHunkId,
        /// Packet ordinal.
        seq: StreamSeq,
    },
    /// Link supporting evidence in base coordinates.
    AttachCitation {
        /// Target edit.
        hunk_id: AiHunkId,
        /// Source record.
        citation: CitationSpec,
        /// Packet ordinal.
        seq: StreamSeq,
    },
}
impl std::fmt::Debug for AiStreamPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiStreamPacket")
            .field("hunk_id", &self.key().0)
            .field("seq", &self.key().1)
            .field("bytes", &self.bytes())
            .finish()
    }
}
impl AiStreamPacket {
    fn key(&self) -> (AiHunkId, StreamSeq) {
        match self {
            Self::BeginHunk { hunk_id, seq, .. }
            | Self::DeltaChunk { hunk_id, seq, .. }
            | Self::FinishHunk { hunk_id, seq }
            | Self::CancelHunk { hunk_id, seq }
            | Self::AttachCitation { hunk_id, seq, .. } => (*hunk_id, *seq),
        }
    }
    fn bytes(&self) -> usize {
        match self {
            Self::BeginHunk { expected_base, .. } => expected_base.len(),
            Self::DeltaChunk { chunk, .. } => chunk.len(),
            Self::AttachCitation { citation: c, .. } => {
                c.title.len() + c.uri.len() + c.excerpt.len()
            }
            _ => 0,
        }
    }
}
/// Effect of delivering a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketOutcome {
    /// Applied, including any contiguous queued successors.
    Applied,
    /// Held until the missing ordinal arrives.
    Buffered,
    /// Byte-identical replay, including buffered packets.
    DuplicateIgnored,
}
/// A proposal and its bounded, exact replay ledger.
pub struct AiHunk {
    id: AiHunkId,
    doc_key: DocumentKey,
    base_rope: Rope,
    base_revision: u64,
    tracked_revision: u64,
    tracked_rope: Rope,
    anchor_range: Range<usize>,
    expected_base: String,
    replacement: String,
    pub(crate) state: HunkState,
    next_seq: StreamSeq,
    applied: BTreeMap<StreamSeq, AiStreamPacket>,
    reorder_buffer: BTreeMap<StreamSeq, AiStreamPacket>,
    buffered_bytes: usize,
    bytes: usize,
    citations: Vec<CitationId>,
    cached_diff: Option<DiffDocument>,
    version: u64,
    content_version: u64,
    display_anchor: Option<Range<usize>>,
    display_base: (u64, RopeId),
}
impl std::fmt::Debug for AiHunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiHunk")
            .field("id", &self.id)
            .field("base_revision", &self.base_revision)
            .field("tracked_revision", &self.tracked_revision)
            .field("range", &self.anchor_range)
            .field("state", &self.state)
            .field("base_bytes", &self.expected_base.len())
            .field("replacement_bytes", &self.replacement.len())
            .finish()
    }
}
impl AiHunk {
    /// Stable edit identity.
    pub fn id(&self) -> AiHunkId {
        self.id
    }
    /// Owning document.
    pub fn document_key(&self) -> DocumentKey {
        self.doc_key
    }
    /// Original immutable snapshot.
    pub fn base_rope(&self) -> &Rope {
        &self.base_rope
    }
    /// Original revision.
    pub fn base_revision(&self) -> u64 {
        self.base_revision
    }
    /// Revision of the last verified anchor.
    pub fn tracked_revision(&self) -> u64 {
        self.tracked_revision
    }
    /// Last verified snapshot.
    pub fn tracked_rope(&self) -> &Rope {
        &self.tracked_rope
    }
    /// Last verified byte range.
    pub fn anchor_range(&self) -> Range<usize> {
        self.anchor_range.clone()
    }
    /// Current presentation range, including after a conflict. Never used to authorize edits.
    pub fn display_anchor(&self) -> Option<Range<usize>> {
        self.display_anchor.clone()
    }
    #[cfg(feature = "editor-view")]
    pub(crate) fn display_base(&self) -> (u64, RopeId) {
        self.display_base
    }
    /// Last session generation in which this proposal changed.
    pub fn version(&self) -> u64 {
        self.version
    }
    /// Precondition text.
    pub fn expected_base(&self) -> &str {
        &self.expected_base
    }
    /// Accumulated replacement.
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
    /// Current phase.
    pub fn state(&self) -> HunkState {
        self.state
    }
    /// Next missing ordinal.
    pub fn next_seq(&self) -> StreamSeq {
        self.next_seq
    }
    /// Linked sources in delivery order.
    pub fn citations(&self) -> &[CitationId] {
        &self.citations
    }
    /// Cached local comparison once finished.
    pub fn cached_diff(&self) -> Option<&DiffDocument> {
        self.cached_diff.as_ref()
    }
    /// A producer cancellation is waiting for missing earlier packets.
    pub fn has_pending_cancel(&self) -> bool {
        self.reorder_buffer
            .values()
            .any(|p| matches!(p, AiStreamPacket::CancelHunk { .. }))
    }
    pub(crate) fn matches(&self, rope: &Rope, r: &Range<usize>) -> bool {
        valid_range(rope, r)
            && rope
                .slice(r.clone())
                .is_ok_and(|s| s == self.expected_base.as_str())
    }
    fn settle(
        &mut self,
        state: HunkState,
        store: StoreId,
        delta: Option<&StoreDelta>,
        canonical_index: Option<&ChangeMapIndex>,
        bases: &mut Bases<'_>,
    ) {
        self.state = state;
        if !matches!(state, HunkState::Ready | HunkState::Conflicted { .. }) {
            return;
        }
        // Publication observers may already have seen this revision while
        // the receipt was pending. Restore from the verified edit base.
        self.display_base = (self.tracked_revision, self.tracked_rope.id());
        self.display_anchor = Some(self.anchor_range.clone());
        // The receipt proves the first transition even with a zero-length log.
        if state == HunkState::Ready
            && let Some(delta) = delta
        {
            if delta.store_id() != store
                || delta.doc() != self.doc_key
                || delta.before_rope_id() != self.tracked_rope.id()
                || delta.revision() <= self.tracked_revision
                || !self.matches(&self.tracked_rope, &self.anchor_range)
            {
                self.state = HunkState::Conflicted {
                    reason: ConflictReason::PreconditionMismatch,
                };
                return;
            }
            if let Some(index) = canonical_index {
                self.display_anchor = Some(map(index, &self.anchor_range));
            } else {
                let index = delta.canonical_changes().desc().map_index();
                self.display_anchor = Some(map(&index, &self.anchor_range));
            }
            self.display_base = (delta.revision(), delta.after_rope_id());
        }
        self.reconcile(bases);
        // A canonical rewrite survives eviction. Only its display location
        // is approximate, never the intent's base bytes.
        if let Some(doc) = bases.doc
            && matches!(state, HunkState::Conflicted { .. })
            && self.display_anchor.is_none()
        {
            let rope = doc.rope();
            self.display_anchor = Some(
                rope.snap_boundary_floor(self.anchor_range.start)
                    ..rope.snap_boundary_ceil(self.anchor_range.end),
            );
        }
    }
    /// Reconciles this hunk against `bases`. Returns `true` when the hunk only
    /// experienced a clean, conflict-free anchor shift without changing state or byte length.
    fn reconcile(&mut self, bases: &mut Bases<'_>) -> bool {
        use HunkState::*;
        if !matches!(self.state, Streaming | Ready | Conflicted { .. }) {
            return false;
        }
        let Some(d) = bases.doc else {
            self.display_anchor = None;
            self.state = Stale {
                reason: StaleReason::DocumentDetached,
            };
            return false;
        };
        let current = (d.revision(), d.rope().id());
        if self.display_base == current
            && (matches!(self.state, Conflicted { .. }) || self.tracked_revision == current.0)
        {
            return false;
        }
        let Some(mut r) = self.display_anchor.take() else {
            return false;
        };
        let old_len = r.len();
        let old_state = self.state;
        let base = self.display_base;
        self.display_base = current;
        let mut reason = match self.state {
            Conflicted { reason } => Some(reason),
            _ => None,
        };
        let steps: &[ChangeMapIndex] = if base == current {
            &[]
        } else {
            match bases.get(base) {
                RebaseState::Evicted => {
                    if reason.is_none() {
                        self.state = Stale {
                            reason: StaleReason::RevisionLogEvicted,
                        };
                    }
                    return false;
                }
                RebaseState::Mismatch => {
                    self.state = Conflicted {
                        reason: ConflictReason::PreconditionMismatch,
                    };
                    return false;
                }
                RebaseState::Steps(steps) => steps.as_slice(),
            }
        };
        // Keep every intermediate touch, even when an undo cancels its effect.
        for index in steps {
            reason = reason.or_else(|| conflict(index, &r));
            r = map(index, &r);
        }
        self.display_anchor = Some(r.clone());
        if let Some(reason) = reason {
            self.state = Conflicted { reason };
            false
        } else if !self.matches(d.rope(), &r) {
            self.state = Conflicted {
                reason: ConflictReason::PreconditionMismatch,
            };
            false
        } else {
            self.anchor_range = r.clone();
            self.tracked_revision = d.revision();
            self.tracked_rope = d.rope().clone();
            self.state == old_state && r.len() == old_len
        }
    }
    pub(crate) fn discard_reorder_buffer(&mut self) -> (usize, usize) {
        if self.reorder_buffer.is_empty() {
            return (0, 0);
        }
        let packets = self.reorder_buffer.len();
        let bytes = self.buffered_bytes;
        self.reorder_buffer.clear();
        self.buffered_bytes = 0;
        self.bytes -= bytes;
        (packets, bytes)
    }
}

enum RebaseState {
    Evicted,
    Mismatch,
    Steps(Vec<ChangeMapIndex>),
}
struct Bases<'a> {
    doc: Option<&'a Document>,
    states: HashMap<(u64, RopeId), RebaseState>,
}
impl<'a> Bases<'a> {
    fn new(doc: Option<&'a Document>) -> Self {
        Self {
            doc,
            states: HashMap::new(),
        }
    }
    fn get(&mut self, (rev, id): (u64, RopeId)) -> &RebaseState {
        self.states.entry((rev, id)).or_insert_with(|| {
            let log = self.doc.expect("attached document").revision_log();
            match log.transitions_since(rev) {
                None => RebaseState::Evicted,
                Some(_) if !log.matches_snapshot(rev, id) => RebaseState::Mismatch,
                Some(steps) => RebaseState::Steps(steps.map(ChangeDesc::map_index).collect()),
            }
        })
    }
}

// A short history for independent readers. A lagging reader can always recover
// exactly the changed set from the last version stored on each hunk.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    generation: u64,
    recent: VecDeque<AiHunkId>,
    content_generation: u64,
    content_recent: VecDeque<AiHunkId>,
}
impl Changes {
    pub fn record(&mut self, h: &mut AiHunk) {
        self.record_shift_only(h);
        self.content_generation += 1;
        h.content_version = self.content_generation;
        if self.content_recent.len() == 4096 {
            self.content_recent.pop_front();
        }
        self.content_recent.push_back(h.id);
    }
    pub fn record_shift_only(&mut self, h: &mut AiHunk) {
        self.generation += 1;
        h.version = self.generation;
        if self.recent.len() == 4096 {
            self.recent.pop_front();
        }
        self.recent.push_back(h.id);
    }
}
pub(crate) fn valid_range(rope: &Rope, r: &Range<usize>) -> bool {
    r.start <= r.end
        && rope.is_valid_cursor_boundary(r.start)
        && rope.is_valid_cursor_boundary(r.end)
}
fn map(index: &ChangeMapIndex, r: &Range<usize>) -> Range<usize> {
    // Stick to surviving original bytes. When a replacement consumes an
    // endpoint, keep its new text inside the display range.
    let start = index
        .map_pos_opt(r.start, MapAssoc::After)
        .unwrap_or_else(|| index.map_pos(r.start, MapAssoc::Before));
    let end = index
        .map_pos_opt(r.end, MapAssoc::Before)
        .unwrap_or_else(|| index.map_pos(r.end, MapAssoc::After));
    start..end.max(start)
}
fn conflict(index: &ChangeMapIndex, r: &Range<usize>) -> Option<ConflictReason> {
    index.first_touching(r.start, r.end).map(|e| {
        if e.old_from == r.end || e.old_to == r.start {
            ConflictReason::TouchingUserEdit
        } else {
            ConflictReason::OverlappingUserEdit
        }
    })
}

/// One document, one editor authority and a bounded set of streaming proposals.
pub struct AiEditSession {
    instance_id: u64,
    id: AiSessionId,
    store_id: StoreId,
    pub(crate) doc_key: DocumentKey,
    initial: DocumentSnapshot,
    limits: AiSessionLimits,
    pub(crate) hunks: BTreeMap<AiHunkId, AiHunk>,
    citations: BTreeMap<CitationId, Citation>,
    pub(crate) bytes: usize,
    pub(crate) packets: usize,
    pub(crate) changes: Changes,
    pub(crate) pending_groups: BTreeMap<ProposalId, PendingGroup>,
    reconciled: Option<u64>,
    reconciled_rope: Option<RopeId>,
    #[cfg(all(test, feature = "editor-view"))]
    visits: [usize; 3],
}
impl std::fmt::Debug for AiEditSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiEditSession")
            .field("instance_id", &self.instance_id)
            .field("id", &self.id)
            .field("doc_key", &self.doc_key)
            .field("revision", &self.reconciled)
            .field("hunks", &self.hunks.len())
            .field("citations", &self.citations.len())
            .field("bytes", &self.bytes)
            .field("packets", &self.packets)
            .finish()
    }
}
impl AiEditSession {
    /// Capture the request snapshot before sending it to the producer.
    pub fn new(
        id: AiSessionId,
        store: &EditorStore,
        doc_key: DocumentKey,
        limits: AiSessionLimits,
    ) -> Result<Self, AiError> {
        static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            instance_id: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            id,
            store_id: store.id(),
            doc_key,
            initial: store.snapshot(doc_key).ok_or(AiError::WrongDocument)?,
            limits,
            hunks: BTreeMap::new(),
            citations: BTreeMap::new(),
            bytes: 0,
            packets: 0,
            changes: Changes::default(),
            pending_groups: BTreeMap::new(),
            reconciled: store.document(doc_key).map(Document::revision),
            reconciled_rope: store.document(doc_key).map(|d| d.rope().id()),
            #[cfg(all(test, feature = "editor-view"))]
            visits: [0; 3],
        })
    }
    #[cfg(feature = "editor-view")]
    pub(crate) fn instance_id(&self) -> u64 {
        self.instance_id
    }
    /// Host correlation key.
    pub fn id(&self) -> AiSessionId {
        self.id
    }
    /// Parent document.
    pub fn document_key(&self) -> DocumentKey {
        self.doc_key
    }
    /// Identity of the owning store.
    pub fn store_id(&self) -> StoreId {
        self.store_id
    }
    /// Monotonic change stamp for preview invalidation.
    pub fn generation(&self) -> u64 {
        self.changes.generation
    }
    #[cfg(feature = "editor-view")]
    pub(crate) fn content_generation(&self) -> u64 {
        self.changes.content_generation
    }
    #[cfg(feature = "editor-view")]
    pub(crate) fn is_reconciled_to(&self, revision: u64, rope: RopeId) -> bool {
        self.reconciled == Some(revision) && self.reconciled_rope == Some(rope)
    }
    #[cfg(feature = "editor-view")]
    pub(crate) fn content_changed_since(&self, generation: u64) -> impl Iterator<Item = &AiHunk> {
        let distance = self.changes.content_generation.saturating_sub(generation);
        let recent = &self.changes.content_recent;
        let fallback = distance > recent.len() as u64;
        let count = if fallback { 0 } else { distance as usize };
        recent
            .range(recent.len() - count..)
            .enumerate()
            .filter_map(move |(i, id)| {
                let h = &self.hunks[id];
                (h.content_version == generation + i as u64 + 1).then_some(h)
            })
            .chain(
                fallback
                    .then(|| self.hunks())
                    .into_iter()
                    .flatten()
                    .filter(move |h| h.content_version > generation),
            )
    }
    /// Visit each changed proposal once, even when several streams interleave.
    pub fn changed_since(&self, generation: u64) -> impl Iterator<Item = &AiHunk> {
        let distance = self.generation().saturating_sub(generation);
        let recent = &self.changes.recent;
        let fallback = distance > recent.len() as u64;
        let count = if fallback { 0 } else { distance as usize };
        recent
            .range(recent.len() - count..)
            .enumerate()
            .filter_map(move |(i, id)| {
                let h = &self.hunks[id];
                (h.version == generation + i as u64 + 1).then_some(h)
            })
            .chain(
                fallback
                    .then(|| self.hunks())
                    .into_iter()
                    .flatten()
                    .filter(move |h| h.version > generation),
            )
    }
    /// Return the only stream changed since a previous generation, if any.
    pub fn streaming_since(&self, generation: u64) -> Option<&AiHunk> {
        let mut changed = self.changed_since(generation);
        let h = changed.next()?;
        (h.state == HunkState::Streaming && changed.next().is_none()).then_some(h)
    }
    /// Look up a single proposal.
    pub fn hunk(&self, id: AiHunkId) -> Option<&AiHunk> {
        self.hunks.get(&id)
    }
    /// Iterate in stable identity order.
    pub fn hunks(&self) -> impl ExactSizeIterator<Item = &AiHunk> {
        self.hunks.values()
    }
    /// Look up source metadata even after expiry.
    pub fn citation(&self, id: CitationId) -> Option<&Citation> {
        self.citations.get(&id)
    }
    pub(crate) fn document<'a>(&self, store: &'a EditorStore) -> Result<&'a Document, AiError> {
        if store.id() != self.store_id {
            return Err(AiError::WrongDocument);
        }
        store.document(self.doc_key).ok_or(AiError::WrongDocument)
    }
    pub(crate) fn settle_submission(
        &mut self,
        store: &EditorStore,
        plan: &diff_plan::Submission,
        outcome: &TransactionOutcome,
    ) {
        let mut bases = Bases::new(store.document(self.doc_key));
        let mut refund = (0usize, 0usize);
        plan.resolve(outcome, |id, state, delta, index| {
            let h = self.hunks.get_mut(&id).unwrap();
            let before = (h.state, h.display_base);
            h.settle(state, self.store_id, delta, index, &mut bases);
            if !matches!(
                h.state,
                HunkState::Streaming | HunkState::Ready | HunkState::PendingSettlement { .. }
            ) {
                let (p, b) = h.discard_reorder_buffer();
                refund.0 += p;
                refund.1 += b;
            }
            if before != (h.state, h.display_base) {
                self.changes.record(h);
            }
        });
        self.packets -= refund.0;
        self.bytes -= refund.1;
    }
    /// Recheck unresolved intents and all surviving citation anchors after editor changes.
    pub fn reconcile(&mut self, store: &EditorStore) {
        if store.id() != self.store_id {
            return;
        }
        let doc = store.document(self.doc_key);
        let mut bases = Bases::new(doc);
        let mut refund = (0usize, 0usize);
        // A shared receipt outlives its document. Read it once before processing
        // detachment or rebasing the omitted and rewritten members of the batch.
        self.pending_groups.retain(|_, group| {
            #[cfg(all(test, feature = "editor-view"))]
            {
                self.visits[0] += 1;
            }
            let Some(outcome) = group.receipt.settlement() else {
                return true;
            };
            group.plan.resolve(outcome, |id, state, delta, index| {
                let h = self.hunks.get_mut(&id).unwrap();
                h.settle(state, self.store_id, delta, index, &mut bases);
                if !matches!(
                    h.state,
                    HunkState::Streaming | HunkState::Ready | HunkState::PendingSettlement { .. }
                ) {
                    let (p, b) = h.discard_reorder_buffer();
                    refund.0 += p;
                    refund.1 += b;
                }
                self.changes.record(h);
            });
            false
        });
        let revision = doc.map(Document::revision);
        let rope_id = doc.map(|d| d.rope().id());
        if self.reconciled == revision && self.reconciled_rope == rope_id {
            self.packets -= refund.0;
            self.bytes -= refund.1;
            return;
        }
        self.reconciled = revision;
        self.reconciled_rope = rope_id;
        for h in self.hunks.values_mut() {
            #[cfg(all(test, feature = "editor-view"))]
            {
                self.visits[1] += 1;
            }
            let before = (h.state, h.display_base);
            let shifted_only = h.reconcile(&mut bases);
            if !matches!(
                h.state,
                HunkState::Streaming | HunkState::Ready | HunkState::PendingSettlement { .. }
            ) {
                let (p, b) = h.discard_reorder_buffer();
                refund.0 += p;
                refund.1 += b;
            }
            if before != (h.state, h.display_base) {
                if shifted_only {
                    self.changes.record_shift_only(h);
                } else {
                    self.changes.record(h);
                }
            }
        }
        self.packets -= refund.0;
        self.bytes -= refund.1;
        for c in self.citations.values_mut() {
            #[cfg(all(test, feature = "editor-view"))]
            {
                self.visits[2] += 1;
            }
            c.reconcile(doc)
        }
    }
    /// Deliver a packet based on the initial request snapshot or current document.
    pub fn apply_packet(
        &mut self,
        store: &EditorStore,
        packet: AiStreamPacket,
    ) -> Result<PacketOutcome, AiError> {
        self.deliver(store, packet, None)
    }
    /// Deliver against another host-held snapshot. Historical identity must still be verifiable.
    pub fn apply_packet_at(
        &mut self,
        store: &EditorStore,
        packet: AiStreamPacket,
        base: &DocumentSnapshot,
    ) -> Result<PacketOutcome, AiError> {
        self.deliver(store, packet, Some(base))
    }
    fn deliver(
        &mut self,
        store: &EditorStore,
        packet: AiStreamPacket,
        base: Option<&DocumentSnapshot>,
    ) -> Result<PacketOutcome, AiError> {
        use AiStreamPacket::*;
        let (hunk_id, seq) = packet.key();
        let bytes = packet.bytes();
        let l = self.limits;
        if let Some(h) = self.hunk(hunk_id) {
            if let Some(seen) = h.applied.get(&seq).or_else(|| h.reorder_buffer.get(&seq)) {
                return if seen == &packet {
                    Ok(PacketOutcome::DuplicateIgnored)
                } else {
                    Err(AiError::ConflictingDuplicatePacket { hunk_id, seq })
                };
            }
            if seq < h.next_seq
                || matches!(packet, BeginHunk { .. })
                || !matches!(h.state, HunkState::Streaming | HunkState::Ready)
            {
                return Err(AiError::InvalidTransition(hunk_id));
            }
        } else if !matches!(packet, BeginHunk { .. }) {
            return Err(AiError::UnknownHunk(hunk_id));
        }
        if seq.0 == u64::MAX && !matches!(packet, FinishHunk { .. } | CancelHunk { .. }) {
            return Err(AiError::SequenceExhausted);
        }
        let doc = self.document(store)?;
        if let Some(h) = self.hunks.get_mut(&hunk_id) {
            let previous = h.display_base;
            let prev_state = h.state;
            let shift_only = h.reconcile(&mut Bases::new(Some(doc)));
            let reconciled = h.display_base != previous || h.state != prev_state;
            if !matches!(h.state, HunkState::Streaming | HunkState::Ready) {
                let (p, b) = h.discard_reorder_buffer();
                self.packets -= p;
                self.bytes -= b;
                self.changes.record(h);
                return Err(AiError::InvalidTransition(hunk_id));
            }
            if reconciled {
                if shift_only {
                    self.changes.record_shift_only(h);
                } else {
                    self.changes.record(h);
                }
            }
            if h.state == HunkState::Ready
                && matches!(packet, DeltaChunk { .. } | FinishHunk { .. })
            {
                return Err(AiError::InvalidTransition(hunk_id));
            }
            if let AttachCitation { citation, .. } = &packet
                && let Err(error) = Citation::validate(h, citation, &self.citations)
            {
                return Err(error);
            }
            if seq > h.next_seq
                && (h.reorder_buffer.len() >= l.max_buffered_packets_per_hunk
                    || bytes > l.max_buffered_bytes_per_hunk - h.buffered_bytes)
            {
                return Err(AiError::ReorderBufferFull { hunk_id });
            }
        }
        if self.packets >= l.max_packets
            || bytes > l.max_session_bytes - self.bytes
            || bytes > l.max_hunk_bytes - self.hunk(hunk_id).map_or(0, |h| h.bytes)
        {
            // Only an unfinished stream transitions to Stale on budget exhaustion.
            // A Ready hunk keeps its completed state and overlap constraints intact
            // if an extra post-Ready citation/cancel packet exceeds the session cap.
            if let Some(h) = self.hunks.get_mut(&hunk_id)
                && h.state == HunkState::Streaming
            {
                h.state = HunkState::Stale {
                    reason: StaleReason::StreamBudgetExceeded,
                };
                let (p, b) = h.discard_reorder_buffer();
                self.packets -= p;
                self.bytes -= b;
                self.changes.record(h);
            }
            return Err(AiError::StreamBudgetExceeded);
        }
        if let BeginHunk {
            base_revision,
            ref range,
            ref expected_base,
            ..
        } = packet
        {
            if self.hunks.len() >= l.max_hunks {
                return Err(AiError::StreamBudgetExceeded);
            }
            if let Some(snapshot) = base
                && (snapshot.revision() != base_revision
                    || doc.revision() == base_revision && snapshot.rope().id() != doc.rope().id())
            {
                return Err(AiError::UnavailableBase(base_revision));
            }
            let base = base.unwrap_or(&self.initial);
            let rope = if doc.revision() == base_revision {
                doc.rope()
            } else if base.revision() == base_revision
                && doc
                    .revision_log()
                    .matches_snapshot(base_revision, base.rope().id())
            {
                base.rope()
            } else {
                return Err(AiError::UnavailableBase(base_revision));
            };
            if !valid_range(rope, range) {
                return Err(AiError::InvalidRange);
            }
            let mut h = AiHunk {
                id: hunk_id,
                doc_key: self.doc_key,
                base_rope: rope.clone(),
                tracked_rope: rope.clone(),
                base_revision,
                tracked_revision: base_revision,
                anchor_range: range.clone(),
                expected_base: expected_base.clone(),
                replacement: String::new(),
                state: HunkState::Streaming,
                next_seq: StreamSeq(seq.0 + 1),
                applied: BTreeMap::new(),
                reorder_buffer: BTreeMap::new(),
                bytes,
                buffered_bytes: 0,
                citations: Vec::new(),
                cached_diff: None,
                version: 0,
                content_version: 0,
                display_anchor: Some(range.clone()),
                display_base: (base_revision, rope.id()),
            };
            if !h.matches(rope, &h.anchor_range) {
                h.state = HunkState::Conflicted {
                    reason: ConflictReason::PreconditionMismatch,
                }
            }
            h.reconcile(&mut Bases::new(Some(doc)));
            h.applied.insert(seq, packet);
            self.changes.record(&mut h);
            self.hunks.insert(hunk_id, h);
            self.bytes += bytes;
            self.packets += 1;
            return Ok(PacketOutcome::Applied);
        }
        let h = self.hunks.get_mut(&hunk_id).expect("begin validated");
        self.changes.record(h);
        h.bytes += bytes;
        self.bytes += bytes;
        self.packets += 1;
        if seq > h.next_seq {
            h.buffered_bytes += bytes;
            h.reorder_buffer.insert(seq, packet);
            return Ok(PacketOutcome::Buffered);
        }
        let mut next = packet;
        loop {
            // Only the incoming ordinal was validated before budget admission.
            // Buffered citations see the IDs claimed by their predecessors.
            let validation = match &next {
                AttachCitation { citation, .. } if h.next_seq != seq => {
                    Citation::validate(h, citation, &self.citations)
                }
                _ => Ok(()),
            };
            if let Err(error) =
                validation.and_then(|()| h.apply(&next, doc, &mut self.citations, l.diff_options))
            {
                // Do not wedge the stream behind a malformed queued successor.
                h.bytes -= next.bytes();
                self.bytes -= next.bytes();
                self.packets -= 1;
                return Err(error);
            }
            h.applied.insert(h.next_seq, next);
            if h.next_seq.0 == u64::MAX {
                break;
            }
            h.next_seq.0 += 1;
            if matches!(h.state, HunkState::Stale { .. } | HunkState::NoOp) {
                let (p, b) = h.discard_reorder_buffer();
                self.packets -= p;
                self.bytes -= b;
                break;
            }
            let Some(queued) = h.reorder_buffer.remove(&h.next_seq) else {
                break;
            };
            h.buffered_bytes -= queued.bytes();
            next = queued;
        }
        Ok(PacketOutcome::Applied)
    }
}
impl AiHunk {
    fn apply(
        &mut self,
        packet: &AiStreamPacket,
        doc: &Document,
        citations: &mut BTreeMap<CitationId, Citation>,
        options: DiffOptions,
    ) -> Result<(), AiError> {
        use AiStreamPacket::*;
        match packet {
            DeltaChunk { chunk, .. } if self.state == HunkState::Streaming => {
                self.replacement.push_str(chunk)
            }
            FinishHunk { .. } if self.state == HunkState::Streaming => {
                if self.expected_base == self.replacement {
                    self.state = HunkState::NoOp;
                    return Ok(());
                }
                self.cached_diff = Some(diff(
                    &Rope::from(self.expected_base.as_str()),
                    &Rope::from(self.replacement.as_str()),
                    options,
                ));
                self.state = HunkState::Ready;
            }
            CancelHunk { .. } => {
                self.state = HunkState::Stale {
                    reason: StaleReason::CancelledByStream,
                }
            }
            AttachCitation { citation, .. } => {
                let mut c = Citation::from_validated(self, citation);
                c.reconcile(Some(doc));
                citations.insert(citation.id, c);
                self.citations.push(citation.id);
            }
            _ => return Err(AiError::InvalidTransition(self.id)),
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "editor-view"))]
#[test]
fn scrolling_polls_one_receipt_without_visiting_static_hunks_or_citations() {
    use AiStreamPacket::*;
    use fret_editor::{EditorView, SharedEditorStore, TextLayoutCache};
    let shared = SharedEditorStore::default();
    let mut store = shared.borrow_mut();
    let doc = store.open_document(&"old\n".repeat(1000), SettlementMode::HostSettled);
    let key = store.open_view(doc).unwrap();
    let mut session = AiEditSession::new(AiSessionId(1), &store, doc, Default::default()).unwrap();
    for i in 0..1000 {
        let at = i * 4;
        let hunk_id = AiHunkId(i as u64);
        for packet in [
            BeginHunk {
                hunk_id,
                base_revision: 0,
                seq: StreamSeq(0),
                range: at..at + 3,
                expected_base: "old".into(),
            },
            AttachCitation {
                hunk_id,
                seq: StreamSeq(1),
                citation: CitationSpec::new(CitationId(i as u64), at..at + 3),
            },
            FinishHunk {
                hunk_id,
                seq: StreamSeq(2),
            },
        ] {
            session.apply_packet(&store, packet).unwrap();
        }
    }
    let TransactionOutcome::Proposed(_) = session
        .accept_hunk(&mut store, key, AiHunkId(0), 0)
        .unwrap()
    else {
        panic!()
    };
    drop(store);
    let mut view = EditorView::from_store(shared.clone(), key).unwrap();
    let mut ghost = GhostDiffSession::attach(&mut view);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    session.visits = [0; 3];
    for i in 0..64 {
        session.reconcile(&shared.borrow());
        ghost.sync(&session, &mut view, &mut cache).unwrap();
        view.set_scroll(0., f64::from(i * 13));
        view.prepare_frame(fret_render::Rect::new(0., 0., 500., 240.), &mut cache);
    }
    assert_eq!(session.visits, [64, 0, 0]);
}
