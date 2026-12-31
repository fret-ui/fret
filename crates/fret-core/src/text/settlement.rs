//! Transaction-correlated readback for retained text editors.

use std::{
    collections::BTreeMap,
    fmt,
    hash::{Hash, Hasher},
    ops::Range,
};

use smol_str::SmolStr;

use super::{
    TextEditState,
    buffer::EditBuffer,
    grapheme_floor,
    history::{EditKind, EditSelection},
};
use crate::{
    CommitPolicy, EditPhase, NodeId, NodeKind, OccupantId, PathId, SeatStamp, TransactionId,
    UiTree, UiValue, WriteBinding,
    tree::{accessors, next_identity},
};

/// Emission order within one editor incarnation, including continuous edit phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextEditSeq(pub u64);

/// A writer's terminal decision about a text proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSettlementStatus {
    /// The writer accepted the proposal, possibly with normalization.
    Applied {
        /// Revision after the write, including an unchanged value.
        accepted_rev: u64,
    },
    /// The writer declined the proposal.
    Rejected,
    /// A newer edit took precedence.
    Superseded,
    /// The transaction ended without a commit.
    Cancelled,
}

/// Receipt for a single editor occupant. Only public editors may supply canonical text.
#[derive(Clone, PartialEq, Eq)]
pub struct TextEditReceipt {
    path: PathId,
    binding_generation: Option<u64>,
    occupant: OccupantId,
    seat: Option<SeatStamp>,
    tx: TransactionId,
    seq: Option<TextEditSeq>,
    status: TextSettlementStatus,
    canonical: Option<SmolStr>,
}

impl fmt::Debug for TextEditReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextEditReceipt")
            .field("path", &self.path)
            .field("binding_generation", &self.binding_generation)
            .field("occupant", &self.occupant)
            .field("seat", &self.seat)
            .field("tx", &self.tx)
            .field("seq", &self.seq)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl TextEditReceipt {
    /// Targets the final emitted phase of `tx` unless a sequence is supplied.
    pub fn new(
        path: PathId,
        occupant: OccupantId,
        tx: TransactionId,
        status: TextSettlementStatus,
    ) -> Self {
        Self {
            path,
            binding_generation: None,
            occupant,
            seat: None,
            tx,
            seq: None,
            status,
            canonical: None,
        }
    }
    /// Restricts delivery to a particular binding generation.
    pub fn with_binding_generation(mut self, generation: u64) -> Self {
        self.binding_generation = Some(generation);
        self
    }
    /// Restricts delivery to a particular seat generation.
    pub fn with_seat(mut self, seat: SeatStamp) -> Self {
        self.seat = Some(seat);
        self
    }
    /// Selects one phase of a continuous edit.
    pub fn with_seq(mut self, seq: TextEditSeq) -> Self {
        self.seq = Some(seq);
        self
    }
    /// Supplies normalized public text for an accepted write.
    pub fn with_canonical(mut self, text: impl Into<SmolStr>) -> Self {
        if matches!(self.status, TextSettlementStatus::Applied { .. }) {
            self.canonical = Some(text.into());
        }
        self
    }
    accessors! {
        /// Original editor binding.
        pub fn path(&self) -> PathId = self.path;
        /// Optional binding credential.
        pub fn binding_generation(&self) -> Option<u64> = self.binding_generation;
        /// Intended editor occupant.
        pub fn occupant(&self) -> OccupantId = self.occupant;
        /// Optional seat credential.
        pub fn seat(&self) -> Option<SeatStamp> = self.seat;
        /// Original transaction.
        pub fn tx(&self) -> TransactionId = self.tx;
        /// Optional exact emission sequence.
        pub fn seq(&self) -> Option<TextEditSeq> = self.seq;
        /// Writer's decision.
        pub fn status(&self) -> TextSettlementStatus = self.status;
        /// Public canonical readback, when supplied.
        pub fn canonical(&self) -> Option<&str> = self.canonical.as_deref();
    }
}

/// Independent clocks for direct reads and computed bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextReadSource {
    /// A path, including a projected row leaf.
    Path(PathId),
    /// A generation-sensitive expression slot.
    Expression(u64),
}

/// Provenance of one evaluated text value binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextValueOrigin {
    source: TextReadSource,
    binding_generation: Option<u64>,
    revision: u64,
    settled_tx: Option<TransactionId>,
    is_external: bool,
}

impl TextValueOrigin {
    /// Creates a revisioned readback. Newer uncorrelated revisions are authoritative.
    pub fn new(path: PathId, revision: u64) -> Self {
        Self {
            source: TextReadSource::Path(path),
            binding_generation: None,
            revision,
            settled_tx: None,
            is_external: false,
        }
    }
    /// Creates a readback with an expression-local change counter.
    pub fn expression(id: u64, revision: u64) -> Self {
        Self {
            source: TextReadSource::Expression(id),
            revision,
            binding_generation: None,
            settled_tx: None,
            is_external: true,
        }
    }
    /// Stamps the binding that requested the evaluation.
    pub fn with_binding_generation(mut self, generation: u64) -> Self {
        self.binding_generation = Some(generation);
        self
    }
    /// Identifies the transaction that produced this revision.
    pub fn with_settled_tx(mut self, tx: TransactionId) -> Self {
        self.settled_tx = Some(tx);
        self
    }
    /// Marks an independent authoritative write, including an equal-value replacement.
    pub fn with_external(mut self, external: bool) -> Self {
        self.is_external = external;
        self
    }
    accessors! {
        /// Clock supplying the value.
        pub fn source(&self) -> TextReadSource = self.source;
        /// Optional binding credential.
        pub fn binding_generation(&self) -> Option<u64> = self.binding_generation;
        /// Path revision.
        pub fn revision(&self) -> u64 = self.revision;
        /// Transaction responsible for the revision.
        pub fn settled_tx(&self) -> Option<TransactionId> = self.settled_tx;
        /// Whether the caller explicitly identified a foreign write.
        pub fn is_external(&self) -> bool = self.is_external;
    }
}

/// Payload-free snapshot of an emitted text action awaiting settlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingTextEdit {
    seq: TextEditSeq,
    tx: TransactionId,
    path: PathId,
    binding_generation: u64,
    seat: SeatStamp,
    phase: EditPhase,
    commit_policy: CommitPolicy,
}

impl PendingTextEdit {
    accessors! {
        /// Editor-local emission sequence.
        pub fn seq(&self) -> TextEditSeq = self.seq;
        /// Transaction on the emitted action.
        pub fn tx(&self) -> TransactionId = self.tx;
        /// Original write destination.
        pub fn path(&self) -> PathId = self.path;
        /// Binding at emission.
        pub fn binding_generation(&self) -> u64 = self.binding_generation;
        /// Seat at emission.
        pub fn seat(&self) -> SeatStamp = self.seat;
        /// Phase within the transaction.
        pub fn phase(&self) -> EditPhase = self.phase;
        /// Policy at emission.
        pub fn commit_policy(&self) -> CommitPolicy = self.commit_policy;
    }
    /// Constructs a receipt with all emission credentials.
    pub fn receipt(self, occupant: OccupantId, status: TextSettlementStatus) -> TextEditReceipt {
        TextEditReceipt::new(self.path, occupant, self.tx, status)
            .with_binding_generation(self.binding_generation)
            .with_seat(self.seat)
            .with_seq(self.seq)
    }
}

#[derive(Clone, Copy)]
struct InFlightTextEdit {
    pending: PendingTextEdit,
    fingerprint: Option<(usize, u64)>,
    content_revision: u64,
    session_incarnation: u64,
}

// Used only at the unversioned standalone API. Never retain the emitted string.
fn fingerprint(text: &str) -> (usize, u64) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (text.len(), hasher.finish())
}

struct DeferredAuthoritative {
    canonical: EditBuffer,
    range: Range<usize>,
    mark_before_change: bool,
    old_change: Range<usize>,
    new_end: usize,
}

impl DeferredAuthoritative {
    // Offsets after an insertion include its length, unlike the pre-composition base.
    fn map_selection(
        &self,
        mut selection: EditSelection,
        inserted: Option<usize>,
        draft: &str,
    ) -> EditSelection {
        let shift = inserted.map_or(0, |n| n as isize - self.range.len() as isize);
        let adjust = |i: usize| {
            if self.mark_before_change {
                i.saturating_add_signed(shift)
            } else {
                i
            }
        };
        let start = adjust(self.old_change.start);
        let end = adjust(self.old_change.end);
        let new_end = adjust(self.new_end);
        selection.bytes = selection.bytes.map(|byte| {
            let mapped = if byte <= start {
                byte
            } else if byte >= end {
                new_end + (byte - end)
            } else {
                new_end
            };
            grapheme_floor(draft, mapped.min(draft.len()))
        });
        selection
    }
}

pub(super) struct TextSettlementState {
    binding_generation: u64,
    next_edit_seq: u64,
    in_flight: BTreeMap<TextEditSeq, InFlightTextEdit>,
    phases: rustc_hash::FxHashMap<(TransactionId, EditPhase), TextEditSeq>,
    accepted_rev: Option<u64>,
    last_read_source: Option<TextReadSource>,
    expression_revision: Option<u64>,
    last_applied: Option<InFlightTextEdit>,
    last_settlement: Option<(TextEditSeq, TransactionId, TextSettlementStatus)>,
    settlement_active: bool,
    deferred_authoritative: Option<DeferredAuthoritative>,
}

impl Default for TextSettlementState {
    fn default() -> Self {
        Self {
            binding_generation: next_identity(),
            next_edit_seq: 0,
            in_flight: Default::default(),
            phases: Default::default(),
            accepted_rev: None,
            last_read_source: None,
            expression_revision: None,
            last_applied: None,
            last_settlement: None,
            settlement_active: false,
            deferred_authoritative: None,
        }
    }
}

impl fmt::Debug for TextSettlementState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextSettlementState")
            .field("pending", &self.in_flight.len())
            .field("accepted_rev", &self.accepted_rev)
            .finish_non_exhaustive()
    }
}

impl TextSettlementState {
    pub(super) fn standalone_key(&self, text: &str) -> Option<(usize, u64)> {
        (!self.settlement_active).then(|| fingerprint(text))
    }

    fn remove(&mut self, seq: TextEditSeq) {
        if let Some(entry) = self.in_flight.remove(&seq) {
            self.phases.remove(&(entry.pending.tx, entry.pending.phase));
        }
    }

    fn drain_through(&mut self, seq: TextEditSeq) {
        while let Some((&first, _)) = self.in_flight.first_key_value() {
            if first > seq {
                break;
            }
            self.remove(first);
        }
    }

    pub(super) fn clear_pending(&mut self) {
        self.in_flight.clear();
        self.phases.clear();
        self.deferred_authoritative = None;
        self.last_applied = None;
    }

    fn terminal(&self, tx: TransactionId) -> Option<TextEditSeq> {
        [EditPhase::Commit, EditPhase::Cancel]
            .into_iter()
            .find_map(|phase| self.phases.get(&(tx, phase)).copied())
    }

    fn settle(&mut self, item: InFlightTextEdit, status: TextSettlementStatus) -> bool {
        use TextSettlementStatus::*;
        let p = item.pending;
        if let Applied { accepted_rev } = status {
            if self.accepted_rev.is_some_and(|rev| accepted_rev < rev) {
                self.remove(p.seq);
                return false;
            }
            self.accepted_rev = Some(accepted_rev);
            self.last_applied = Some(item);
            self.drain_through(p.seq);
        } else {
            self.remove(p.seq);
            if p.commit_policy == CommitPolicy::Session
                && (matches!(p.phase, EditPhase::Cancel | EditPhase::Commit)
                    || matches!(status, Cancelled | Superseded))
            {
                for phase in [EditPhase::Begin, EditPhase::Live] {
                    if let Some(&seq) = self.phases.get(&(p.tx, phase))
                        && seq < p.seq
                    {
                        self.remove(seq);
                    }
                }
            }
        }
        self.settlement_active = true;
        if self.last_settlement.is_none_or(|(seq, ..)| p.seq > seq) {
            self.last_settlement = Some((p.seq, p.tx, status));
        }
        true
    }
}

impl TextEditState {
    pub(super) fn record_proposal(
        &mut self,
        binding: WriteBinding,
        seat: SeatStamp,
        tx: TransactionId,
        phase: EditPhase,
        fingerprint: Option<(usize, u64)>,
    ) -> PendingTextEdit {
        let content_revision = self.content_revision();
        let state = &mut self.settlement;
        assert!(state.next_edit_seq < u64::MAX, "text sequence exhausted");
        state.next_edit_seq += 1;
        let seq = TextEditSeq(state.next_edit_seq);
        let pending = PendingTextEdit {
            seq,
            tx,
            path: binding.path,
            binding_generation: state.binding_generation,
            seat,
            phase,
            commit_policy: binding.commit,
        };
        if let Some(previous) = state.phases.insert((tx, phase), seq) {
            state.in_flight.remove(&previous);
        }
        state.in_flight.insert(
            seq,
            InFlightTextEdit {
                pending,
                content_revision,
                session_incarnation: self.session_incarnation,
                fingerprint,
            },
        );
        pending
    }

    fn can_normalize(&self, entry: InFlightTextEdit) -> bool {
        self.session_incarnation == entry.session_incarnation
            && self.settlement.next_edit_seq == entry.pending.seq.0
            && self
                .document
                .composition
                .as_ref()
                .map_or(self.content_revision(), |mark| mark.base_revision)
                == entry.content_revision
    }

    pub(super) fn accepts_readback(&self, binding: Option<WriteBinding>) -> bool {
        !self.is_editing()
            || binding.map_or_else(
                || self.config().is_some() && !self.composing() && self.is_draft_unmodified(),
                |binding| binding.commit == CommitPolicy::Change,
            )
    }

    pub(super) fn consume_standalone_echo(&mut self, text: &str) -> bool {
        if self.settlement.settlement_active {
            return false;
        }
        if !self.settlement.in_flight.is_empty() {
            let key = fingerprint(text);
            if let Some((&seq, _)) = self
                .settlement
                .in_flight
                .iter()
                .find(|(_, entry)| entry.fingerprint == Some(key))
            {
                self.settlement.drain_through(seq);
                return true;
            }
        }
        self.session
            .as_ref()
            .is_some_and(|session| session.baseline.as_str() == text)
    }

    // Compare a correlated readback with the preedit's base without copying that base.
    fn base_matches(&self, text: &str) -> bool {
        let Some(mark) = &self.document.composition else {
            return self.draft() == text;
        };
        let Some(range) = self.marked_range() else {
            return false;
        };
        text.strip_prefix(&self.draft()[..range.start])
            .and_then(|rest| rest.strip_prefix(mark.replaced.as_str()))
            == Some(&self.draft()[range.end..])
    }

    fn apply_authority(&mut self, text: &str, canonical: bool, secret: bool) -> bool {
        if canonical
            && let Some(mark) = &self.document.composition
            && let Some(range) = self.marked_range()
        {
            let mut base = self.document.draft.clone();
            base.replace(range.clone(), &mark.replaced);
            let prefix: usize = base
                .chars()
                .zip(text.chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum();
            let suffix: usize = base[prefix..]
                .chars()
                .rev()
                .zip(text[prefix..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum();
            let old_change = prefix..base.len() - suffix;
            let new_end = text.len() - suffix;
            let original = range.start..range.start + mark.replaced.len();
            let start = if original.end <= prefix {
                Some(original.start)
            } else if original.start >= old_change.end {
                Some(new_end + (original.start - old_change.end))
            } else {
                None
            };
            if let Some(start) = start {
                self.settlement.deferred_authoritative = Some(DeferredAuthoritative {
                    canonical: EditBuffer::from(text),
                    range: start..start + original.len(),
                    mark_before_change: original.end <= prefix,
                    old_change,
                    new_end,
                });
                return false;
            }
        }
        if secret {
            self.sync_external_authoritative_str(text);
        } else {
            self.sync_external_authoritative(text.into());
        }
        true
    }

    pub(super) fn has_deferred(&self) -> bool {
        self.settlement.deferred_authoritative.is_some()
    }

    pub(super) fn replacement_base<'a>(
        &'a self,
        range: &'a Range<usize>,
    ) -> (&'a str, &'a Range<usize>) {
        if let Some(update) = &self.settlement.deferred_authoritative {
            (&update.canonical, &update.range)
        } else {
            (self.draft(), range)
        }
    }

    pub(super) fn flush_deferred(
        &mut self,
        commit: Option<(&str, u64, Option<EditSelection>)>,
    ) -> Option<bool> {
        let update = self.settlement.deferred_authoritative.take()?;
        let before = update.map_selection(self.selection_state(), None, &update.canonical);
        let selection = commit.and_then(|(text, _, selection)| {
            let selection = selection?;
            let mut candidate = update.canonical.clone();
            candidate.replace(update.range.clone(), text);
            Some(update.map_selection(selection, Some(text.len()), &candidate))
        });
        let changed = self.document.draft != update.canonical;
        self.document.draft = update.canonical;
        self.document.selection = before;
        self.reset_document(changed);
        let Some((text, time_ns, _)) = commit else {
            return Some(false);
        };
        Some(self.replace_recorded(update.range, text, EditKind::Isolated, time_ns, selection))
    }
}

#[derive(Debug)]
struct StagedBinding {
    generation: u64,
    bindings: smallvec::SmallVec<[(SmolStr, WriteBinding); 1]>,
}

#[derive(Debug)]
enum EditorProjection {
    Bound(TextValueOrigin),
    Unversioned,
    Authoritative,
}

#[derive(Default, Debug)]
pub(crate) struct EditorReadbacks {
    staging: bool,
    rebinds: rustc_hash::FxHashMap<OccupantId, StagedBinding>,
    receipts: Vec<TextEditReceipt>,
    pending: Vec<(OccupantId, u64, EditBuffer, EditorProjection)>,
}

impl UiTree {
    /// Buffers editor projections until all mounts in this publication succeed.
    #[doc(hidden)]
    pub fn begin_editor_publication(&mut self) {
        assert!(!self.editor_readbacks.staging);
        self.editor_readbacks.staging = true;
    }

    /// Applies admitted editor projections after receipts, or discards the batch.
    #[doc(hidden)]
    pub fn finish_editor_publication(&mut self, commit: bool) {
        self.editor_readbacks.staging = false;
        let mut rebinds = std::mem::take(&mut self.editor_readbacks.rebinds);
        for (owner, staged) in rebinds.drain() {
            if commit && owner.is_live_in(self) {
                self.set_write_bindings(owner.node, &staged.bindings);
                if let Some(edit) = self.text_edit_mut(owner.node) {
                    edit.settlement.binding_generation = staged.generation;
                }
            }
        }
        self.editor_readbacks.rebinds = rebinds;
        let mut receipts = std::mem::take(&mut self.editor_readbacks.receipts);
        for receipt in receipts.drain(..) {
            if commit {
                self.settle_text_edit(receipt);
            }
        }
        self.editor_readbacks.receipts = receipts;
        let mut pending = std::mem::take(&mut self.editor_readbacks.pending);
        for (owner, generation, text, origin) in pending.drain(..) {
            if commit
                && owner.is_live_in(self)
                && self.text_value_binding_generation(owner.node) == Some(generation)
            {
                match origin {
                    EditorProjection::Bound(origin) => {
                        self.apply_bound_editor_text(owner.node, &text, origin);
                    }
                    EditorProjection::Unversioned => {
                        let _ = self.set_secret_editor_text(owner.node, &text);
                    }
                    EditorProjection::Authoritative => {
                        let _ = self.set_text_authoritative_str(owner.node, &text);
                    }
                }
            }
        }
        self.editor_readbacks.pending = pending;
    }

    fn staged_binding(&self, id: NodeId) -> Option<&StagedBinding> {
        if self.editor_readbacks.rebinds.is_empty() {
            return None;
        }
        self.editor_readbacks.rebinds.get(&self.occupant_id(id)?)
    }

    pub(crate) fn staged_editor_bindings(&self, id: NodeId) -> Option<&[(SmolStr, WriteBinding)]> {
        Some(&self.staged_binding(id)?.bindings)
    }

    pub(crate) fn stage_editor_bindings(
        &mut self,
        id: NodeId,
        bindings: &[(SmolStr, WriteBinding)],
    ) -> bool {
        if !self.editor_readbacks.staging {
            return false;
        }
        let Some(current_generation) = self
            .current_text_edit(id)
            .map(|edit| edit.settlement.binding_generation)
        else {
            return false;
        };
        let Some(owner) = self.occupant_id(id) else {
            return false;
        };
        let committed_bindings = self.committed_write_bindings(id);
        if committed_bindings == bindings {
            self.editor_readbacks.rebinds.remove(&owner);
            return true;
        }
        let value_binding = |slice: &[(SmolStr, WriteBinding)]| {
            slice
                .iter()
                .rev()
                .find_map(|(name, binding)| (name == "value").then_some(*binding))
        };
        let committed_value = value_binding(committed_bindings);
        let next_value = value_binding(bindings);
        let generation = if next_value == committed_value {
            current_generation
        } else if let Some(existing) = self
            .editor_readbacks
            .rebinds
            .get(&owner)
            .filter(|staged| value_binding(&staged.bindings) == next_value)
        {
            existing.generation
        } else {
            next_identity()
        };
        self.editor_readbacks.rebinds.insert(
            owner,
            StagedBinding {
                generation,
                bindings: bindings.iter().cloned().collect(),
            },
        );
        true
    }

    pub(crate) fn stage_authoritative_text(&mut self, id: NodeId, text: &str) -> bool {
        self.stage_editor_projection(id, text, EditorProjection::Authoritative)
    }

    pub(super) fn stage_editor_readback(
        &mut self,
        id: NodeId,
        text: &str,
        origin: Option<TextValueOrigin>,
    ) -> bool {
        self.stage_editor_projection(
            id,
            text,
            origin.map_or(EditorProjection::Unversioned, EditorProjection::Bound),
        )
    }

    fn stage_editor_projection(
        &mut self,
        id: NodeId,
        text: &str,
        origin: EditorProjection,
    ) -> bool {
        if self.editor_readbacks.staging
            && let Some(owner) = self.occupant_id(id)
            && let Some(generation) = self.text_value_binding_generation(id)
        {
            self.editor_readbacks
                .pending
                .push((owner, generation, EditBuffer::from(text), origin));
            return true;
        }
        false
    }

    pub(crate) fn transition_text_privacy(&mut self, id: NodeId, secret: bool) {
        if self
            .text_edits
            .get(id)
            .is_some_and(|edit| edit.protected_state != secret)
        {
            if let Some(owner) = self.occupant_id(id)
                && let Some(staged) = self.editor_readbacks.rebinds.get_mut(&owner)
            {
                staged.generation = next_identity();
            }
            self.reset_text_channel(id, Some(secret), None);
        }
    }

    pub(crate) fn rebind_text_value(&mut self, id: NodeId, next: Option<WriteBinding>) {
        self.reset_text_channel(id, None, next);
    }

    fn reset_text_channel(
        &mut self,
        id: NodeId,
        privacy: Option<bool>,
        next: Option<WriteBinding>,
    ) {
        let old = self.write_binding(id, "value");
        if self
            .current_text_edit(id)
            .is_some_and(|edit| edit.published)
            && let Some(binding) = old
        {
            self.cancel_text_path(id, binding.path);
        }
        let Some(edit) = self.text_edit_mut(id) else {
            return;
        };
        let active_ime = edit.composing() || edit.pending_ime_range().is_some();
        edit.advance_ime_epoch(super::ime::ImeCommitState::Retired);
        if !active_ime {
            edit.resume_ime();
        }
        if let Some(secret) = privacy {
            edit.protected_state = secret;
            edit.privacy_epoch = next_identity();
        }
        // A policy-only rebind can reuse the same field's committed baseline.
        let clear = privacy.is_some() || old.is_some_and(|b| next.is_none_or(|n| b.path != n.path));
        let previous = edit.session.take();
        let baseline = if clear {
            EditBuffer::default()
        } else if let Some(session) = &previous {
            session.baseline.clone()
        } else {
            edit.document.draft.clone()
        };
        let changed = baseline != edit.document.draft;
        edit.document.draft = baseline;
        edit.document.share_source = false;
        edit.document.composition = None;
        edit.session = previous.map(|session| super::session::EditorSession {
            owner: session.owner,
            baseline: edit.document.draft.clone(),
        });
        edit.settlement = TextSettlementState {
            next_edit_seq: edit.settlement.next_edit_seq,
            ..Default::default()
        };
        edit.published = false;
        edit.secret_baseline = None;
        edit.session_incarnation = next_identity();
        edit.reset_document(changed);
        if changed || clear {
            self.sync_text_draft(id);
        }
    }

    pub(crate) fn retire_text_proposals(&mut self, seat: crate::SeatId) {
        for (_, edit) in self.text_edits.iter_mut() {
            let state = &mut edit.settlement;
            state
                .in_flight
                .retain(|_, entry| entry.pending.seat.seat != seat);
            state
                .phases
                .retain(|_, seq| state.in_flight.contains_key(seq));
        }
    }

    /// Text editor write destination and commit policy, when bound.
    pub fn text_value_binding(&self, id: NodeId) -> Option<WriteBinding> {
        self.current_text_edit(id)?;
        self.write_binding(id, "value")
    }

    /// Current value channel generation of a live editor.
    pub fn text_value_binding_generation(&self, id: NodeId) -> Option<u64> {
        let current = self.current_text_edit(id)?.settlement.binding_generation;
        Some(
            self.staged_binding(id)
                .map_or(current, |binding| binding.generation),
        )
    }

    /// Emitted actions in sequence order, without draft contents.
    pub fn pending_text_edits(
        &self,
        id: NodeId,
    ) -> impl DoubleEndedIterator<Item = PendingTextEdit> + ExactSizeIterator + '_ {
        static EMPTY: BTreeMap<TextEditSeq, InFlightTextEdit> = BTreeMap::new();
        self.current_text_edit(id)
            .map_or(&EMPTY, |edit| &edit.settlement.in_flight)
            .values()
            .map(|entry| entry.pending)
    }

    /// Latest accepted or independently observed path revision.
    pub fn accepted_text_revision(&self, id: NodeId) -> Option<u64> {
        self.current_text_edit(id)?.settlement.accepted_rev
    }

    /// Latest terminal decision for the current binding.
    pub fn last_text_settlement(
        &self,
        id: NodeId,
    ) -> Option<(TextEditSeq, TransactionId, TextSettlementStatus)> {
        self.current_text_edit(id)?.settlement.last_settlement
    }

    /// Whether the editor is holding an authoritative update until composition ends.
    pub fn has_deferred_text_update(&self, id: NodeId) -> bool {
        self.current_text_edit(id)
            .is_some_and(|edit| edit.settlement.deferred_authoritative.is_some())
    }

    /// Looks up the exact phase, or the terminal proposal when no phase is supplied.
    pub fn pending_text_proposal(
        &self,
        id: NodeId,
        tx: TransactionId,
        phase: Option<EditPhase>,
    ) -> Option<PendingTextEdit> {
        let state = &self.current_text_edit(id)?.settlement;
        let seq = match phase {
            Some(phase) => *state.phases.get(&(tx, phase))?,
            None => state.terminal(tx)?,
        };
        Some(state.in_flight.get(&seq)?.pending)
    }

    /// Settles an emitted text action if its occupant and credentials are current.
    pub fn settle_text_edit(&mut self, receipt: TextEditReceipt) -> bool {
        let id = receipt.occupant.node;
        let Some(edit) = self.current_text_edit(id) else {
            return false;
        };
        let state = &edit.settlement;
        let Some(item) = receipt
            .seq
            .or_else(|| state.terminal(receipt.tx))
            .and_then(|seq| state.in_flight.get(&seq))
            .copied()
        else {
            return false;
        };
        let p = item.pending;
        if !receipt.occupant.is_live_in(self)
            || self.text_value_binding_generation(id) != Some(p.binding_generation)
            || p.tx != receipt.tx
            || p.path != receipt.path
            || !self.is_seat_stamp_live(p.seat)
            || receipt.seat.is_some_and(|s| s != p.seat)
            || receipt
                .binding_generation
                .is_some_and(|g| g != p.binding_generation)
            || self
                .write_binding(id, "value")
                .is_none_or(|b| b.path != p.path)
        {
            return false;
        }
        if self.editor_readbacks.staging {
            self.editor_readbacks.receipts.push(receipt);
            return true;
        }
        let secret = self.secret_text(id);
        let edit = &mut self.text_edits[id];
        if !edit.settlement.settle(item, receipt.status) {
            return false;
        }
        if !secret
            && let Some(text) = receipt.canonical()
            && edit.can_normalize(item)
            && !edit.base_matches(text)
            && edit.apply_authority(text, true, false)
        {
            self.sync_text_draft(id);
        }
        true
    }

    /// Evaluates a revisioned binding without inferring the writer from text equality.
    pub fn apply_bound_text_value(
        &mut self,
        id: NodeId,
        value: &UiValue,
        origin: TextValueOrigin,
    ) -> bool {
        if !matches!(self.kind(id), Some(NodeKind::Text(_))) {
            return false;
        }
        if self.text_edit(id).is_none() {
            return origin.binding_generation.is_none() && self.apply_property(id, "value", value);
        }
        let converted;
        let text: &str = if let UiValue::Str(text) = value {
            text
        } else {
            let mut kind = NodeKind::Text(SmolStr::default());
            let _ = kind.apply_property("value", value);
            let NodeKind::Text(text) = kind else {
                return false;
            };
            converted = text;
            &converted
        };
        self.apply_bound_editor_text(id, text, origin)
    }

    /// Borrowed readback for a mounted editor, including zeroizing secret sources.
    pub fn apply_bound_editor_text(
        &mut self,
        id: NodeId,
        text: &str,
        origin: TextValueOrigin,
    ) -> bool {
        if self.stage_editor_readback(id, text, Some(origin)) {
            return false;
        }
        self.refresh_text_occupant(id);
        let binding = self.write_binding(id, "value");
        if matches!(origin.source, TextReadSource::Path(path) if binding.is_some_and(|b| b.path != path))
            || origin.binding_generation.is_some_and(|generation| {
                self.text_value_binding_generation(id) != Some(generation)
            })
        {
            return false;
        }
        let secret = self.secret_text(id);
        let Some(edit) = self.text_edit_mut(id) else {
            return false;
        };
        let state = &edit.settlement;
        let switched = state
            .last_read_source
            .is_some_and(|source| source != origin.source);
        if !switched
            && !edit.accepts_readback(binding)
            && !(binding.is_some()
                && state.last_read_source.is_none()
                && edit.is_draft_unmodified())
        {
            return false;
        }
        let expression = matches!(origin.source, TextReadSource::Expression(_));
        let clock = if expression {
            state.expression_revision
        } else {
            state.accepted_rev
        };
        let canonical = !switched
            && !origin.is_external
            && clock == Some(origin.revision)
            && state
                .last_applied
                .is_some_and(|item| Some(item.pending.tx) == origin.settled_tx);
        if canonical {
            if !state
                .last_applied
                .is_some_and(|item| edit.can_normalize(item))
                || edit.base_matches(text)
            {
                return false;
            }
        } else {
            if !switched && clock.is_some_and(|rev| origin.revision <= rev) {
                return false;
            }
            if !origin.is_external
                && let Some(tx) = origin.settled_tx
                && state.terminal(tx).is_some()
            {
                return false;
            }
            if switched {
                edit.settlement.accepted_rev = None;
                edit.settlement.expression_revision = None;
            }
            if expression {
                edit.settlement.expression_revision = Some(origin.revision);
            } else {
                edit.settlement.accepted_rev = Some(origin.revision);
            }
            edit.settlement.settlement_active = true;
        }
        let initial_echo = edit.settlement.last_read_source.is_none()
            && !origin.is_external
            && edit.base_matches(text);
        edit.settlement.last_read_source = Some(origin.source);
        if initial_echo {
            return false;
        }
        if !edit.apply_authority(text, canonical, secret) {
            return false;
        }
        self.sync_text_draft(id);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ChangeSource, FocusMode, InputEvent, NodeStyle,
        semantics::{SemanticsFlags, SemanticsNode},
        text::TextEditConfig,
    };

    #[test]
    fn privacy_transitions_revoke_marks_deferred_values_and_history() {
        for ancestor in [false, true] {
            for was_secret in [false, true] {
                for finish in 0..3 {
                    let mut tree = UiTree::new();
                    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
                    let id = tree.spawn(
                        NodeKind::Text(Default::default()),
                        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
                    );
                    tree.append_child(root, id).unwrap();
                    let target = if ancestor { root } else { id };
                    let toggle = |tree: &mut UiTree, on: bool| {
                        tree.node_mut(target)
                            .unwrap()
                            .set_semantics(on.then(|| {
                                SemanticsNode::default().with(|s| s.flags = SemanticsFlags::SECRET)
                            }))
                            .unwrap()
                    };
                    toggle(&mut tree, was_secret);
                    tree.set_text_input(id, Some(TextEditConfig::default()));
                    tree.set_write_bindings(
                        id,
                        &[(
                            "value".into(),
                            WriteBinding {
                                path: PathId(7),
                                commit: CommitPolicy::Change,
                            },
                        )],
                    );
                    assert!(tree.set_focus_in(root, id));
                    assert!(tree.insert_text(root, id, "before", ChangeSource::Keyboard));
                    tree.drain_actions().for_each(drop);
                    assert!(
                        tree.dispatch(
                            root,
                            InputEvent::ImePreedit {
                                text: "文".into(),
                                selection_utf16: None
                            },
                            Default::default()
                        )
                        .consumed
                    );
                    let stamp = tree.capture_ime_commit(id).unwrap();
                    let old = tree.text_value_binding_generation(id);
                    let epoch = tree.text_edits[id].privacy_epoch;
                    // Secret editors have no public write receipt. Exercise the protected buffer directly.
                    assert!(!tree.text_edits[id].apply_authority(
                        "replacement-secret",
                        true,
                        was_secret
                    ));
                    assert!(tree.has_deferred_text_update(id));
                    toggle(&mut tree, !was_secret);
                    assert_ne!(tree.text_value_binding_generation(id), old);
                    assert_ne!(tree.text_edits[id].privacy_epoch, epoch);
                    assert!(!tree.has_deferred_text_update(id));
                    assert!(tree.marked_range_utf16(id).is_none());
                    match finish {
                        0 => {
                            assert!(!tree.commit_ime_text(
                                root,
                                stamp,
                                "late",
                                ChangeSource::Keyboard
                            ));
                            assert!(
                                !tree
                                    .dispatch(
                                        root,
                                        InputEvent::TextCommit("late".into()),
                                        Default::default()
                                    )
                                    .consumed
                            );
                        }
                        1 => assert!(!tree.discard_text_preedit(root, id)),
                        _ => tree.set_text_editing(id, false),
                    }
                    assert_eq!(tree.text_edits[id].draft(), "");
                    assert_eq!(tree.kind(id), Some(&NodeKind::Text(Default::default())));
                    assert!(tree.pending_actions().is_empty());
                    assert_eq!(tree.pending_text_edits(id).len(), 0);
                }
            }
        }
    }
}
