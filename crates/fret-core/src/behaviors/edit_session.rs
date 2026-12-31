//! Hostless values, edit lifecycles, and transaction delivery contracts.

use std::hash::Hash;

use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::{
    ChangeReason, ChangeSource, EditMode, EditPhase, OccupantId, PathId, SeatId, SurfaceOrigin,
    TransactionId, UiValue, value::VectorChannel,
};

/// Authoritative value and the local draft currently shown by a control.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlledValue<V> {
    /// Latest canonical value accepted from the model.
    pub accepted: V,
    /// Monotonic model revision associated with the accepted value.
    pub revision: u64,
    /// Provenance of the accepted value, independent of the draft.
    pub source: ChangeSource,
    /// Local value shown while editing or awaiting settlement.
    pub draft: Option<V>,
    last_commit: Option<ValueCommit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ValueCommit {
    tx: TransactionId,
    pending: bool,
    owns_draft: bool,
}

impl<V> ControlledValue<V> {
    /// Initializes an accepted value at revision zero without an active draft.
    pub fn new(accepted: V, source: ChangeSource) -> Self {
        Self {
            accepted,
            revision: 0,
            source,
            draft: None,
            last_commit: None,
        }
    }

    /// Observes authoritative state without disturbing text or other local drafts.
    /// Observations older than the current accepted revision are ignored.
    pub fn observe_external(&mut self, value: V, revision: u64, source: ChangeSource) -> bool {
        if revision < self.revision {
            return false;
        }
        self.accepted = value;
        self.revision = revision;
        self.source = source;
        true
    }

    /// Stages a local draft and makes it independent of any commit already in flight.
    pub fn stage_draft(&mut self, draft: V) {
        self.draft = Some(draft);
        if let Some(commit) = &mut self.last_commit {
            commit.owns_draft = false;
        }
    }

    /// Borrows the accepted value and draft while preserving their settlement metadata.
    pub fn as_ref(&self) -> ControlledValue<&V> {
        ControlledValue {
            accepted: &self.accepted,
            revision: self.revision,
            source: self.source,
            draft: self.draft.as_ref(),
            last_commit: self.last_commit,
        }
    }

    /// Reports whether the matching transaction still has an unconsumed receipt.
    pub fn awaits_receipt(&self, tx: TransactionId) -> bool {
        self.last_commit
            .is_some_and(|commit| commit.pending && commit.tx == tx)
    }

    /// Starts a commit using a fresh, increasing [`TransactionId::allocate`] ID.
    /// One commit can be in flight. A draft staged afterwards survives its receipt.
    pub fn begin_commit(&mut self, tx: TransactionId, draft: V) -> bool {
        if self
            .last_commit
            .is_some_and(|commit| commit.pending || tx.0 <= commit.tx.0)
        {
            return false;
        }
        self.draft = Some(draft);
        self.last_commit = Some(ValueCommit {
            tx,
            pending: true,
            owns_draft: true,
        });
        true
    }

    /// Consumes the matching receipt once. A more recent external observation wins
    /// over older canonical data, and a newer local draft stays visible.
    pub fn settle_accepted(
        &mut self,
        tx: TransactionId,
        canonical: V,
        revision: u64,
        source: ChangeSource,
    ) -> bool {
        let settled = self.finish_commit(tx);
        if settled {
            self.observe_external(canonical, revision, source);
        }
        settled
    }

    /// Consumes the matching accepted receipt and releases its draft. This lets
    /// controllers publish the accepted value alongside their change notification.
    pub fn finish_commit(&mut self, tx: TransactionId) -> bool {
        let Some(commit) = self.settle(tx) else {
            return false;
        };
        if commit.owns_draft {
            self.draft = None;
        }
        true
    }

    /// Releases the failed commit so the displayed draft can be retried with a fresh ID.
    pub fn settle_rejected(&mut self, tx: TransactionId) -> bool {
        self.settle(tx).is_some()
    }

    fn settle(&mut self, tx: TransactionId) -> Option<ValueCommit> {
        let commit = self
            .last_commit
            .as_mut()
            .filter(|commit| commit.pending && commit.tx == tx)?;
        commit.pending = false;
        Some(*commit)
    }

    /// Discards the local draft and retires its outstanding receipt.
    pub fn cancel_draft(&mut self) {
        self.draft = None;
        if let Some(commit) = &mut self.last_commit {
            commit.pending = false;
        }
    }

    /// Returns the visible draft when present, otherwise the accepted value.
    pub fn displayed(&self) -> &V {
        self.draft.as_ref().unwrap_or(&self.accepted)
    }
}

/// A gesture's immutable Begin baseline and latest cumulative draft.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum EditSession<Baseline, Draft> {
    #[default]
    /// No gesture has started.
    Idle,
    /// A transaction is holding its original baseline and current draft.
    Active {
        /// Serial shared by each phase of the active interaction.
        tx: TransactionId,
        /// Authoritative value captured when the transaction began.
        baseline: Baseline,
        /// Most recent local proposal, cumulative for relative editing.
        draft: Draft,
        /// Most recent active phase, either Begin or Live.
        phase: EditPhase,
    },
    /// Keeps the last retired transaction ID without retaining either value.
    Finished {
        /// Last finalized transaction, used to reject older or duplicate begins.
        tx: TransactionId,
    },
}

impl<Baseline, Draft> EditSession<Baseline, Draft> {
    /// Starts a session using a fresh, increasing [`TransactionId::allocate`] ID.
    pub fn begin(&mut self, tx: TransactionId, baseline: Baseline, initial_draft: Draft) -> bool {
        match self {
            Self::Active { .. } => return false,
            Self::Finished { tx: previous } if tx.0 <= previous.0 => return false,
            _ => {}
        }
        *self = Self::Active {
            tx,
            baseline,
            draft: initial_draft,
            phase: EditPhase::Begin,
        };
        true
    }

    /// Replaces the current draft. A relative draft is cumulative from Begin.
    pub fn update_live(&mut self, tx: TransactionId, draft: Draft) -> bool {
        if let Self::Active {
            tx: active,
            draft: current,
            phase,
            ..
        } = self
            && *active == tx
        {
            *current = draft;
            *phase = EditPhase::Live;
            true
        } else {
            false
        }
    }

    /// Freezes and transfers the Begin baseline and final draft to the caller once.
    pub fn commit(&mut self, tx: TransactionId) -> Option<(Baseline, Draft)> {
        if self.active_tx() != Some(tx) {
            return None;
        }
        match std::mem::replace(self, Self::Finished { tx }) {
            Self::Active {
                baseline, draft, ..
            } => Some((baseline, draft)),
            _ => None,
        }
    }

    /// Ends the session once and transfers its Begin baseline for rollback.
    pub fn cancel(&mut self, tx: TransactionId) -> Option<Baseline> {
        self.commit(tx).map(|(baseline, _)| baseline)
    }

    /// Reports whether a gesture currently owns the draft.
    pub fn is_active(&self) -> bool {
        self.active_tx().is_some()
    }

    /// Returns the active transaction ID, when a gesture is open.
    pub fn active_tx(&self) -> Option<TransactionId> {
        match self {
            Self::Active { tx, .. } => Some(*tx),
            _ => None,
        }
    }

    /// Returns the live phase of the active gesture.
    pub fn phase(&self) -> Option<EditPhase> {
        match self {
            Self::Active { phase, .. } => Some(*phase),
            _ => None,
        }
    }

    /// Borrows the immutable value captured at Begin.
    pub fn baseline(&self) -> Option<&Baseline> {
        match self {
            Self::Active { baseline, .. } => Some(baseline),
            _ => None,
        }
    }

    /// Borrows the current local proposal.
    pub fn draft(&self) -> Option<&Draft> {
        match self {
            Self::Active { draft, .. } => Some(draft),
            _ => None,
        }
    }
}

/// The port or data location addressed by a proposal before host target resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditAddress {
    /// A named control port held by a live occupant.
    Port {
        /// The occupant that owns the control port.
        owner: OccupantId,
        /// Static port name in the controller's descriptor.
        port: &'static str,
    },
    /// A path in the resolving store, optionally addressing one component of its value.
    Path {
        /// Resolved path in the owner's data store.
        path: PathId,
        /// Optional component of a vector-valued path.
        channel: Option<VectorChannel>,
    },
}

/// Phase and origin shared by proposals from headless controllers and editors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriterAuthority {
    /// The controller applies the edit to its own local state.
    LocalSlot,
    /// The mounted runtime owns the authoritative path.
    MountedLocalPath(PathId),
    /// The projection used by the control and the row source arbitrated by the host.
    ProjectedHostPath {
        /// Instance-local path driving the controller's projection.
        local: PathId,
        /// Host-owned path holding the authoritative row value.
        host: PathId,
    },
    /// The host arbitrates edits to this path directly.
    HostPath(PathId),
    /// The control sends a request through an authored port and awaits settlement.
    ControlledRequest,
    /// The edit target has no writable authority.
    ReadOnly,
}

#[derive(Debug, Clone, PartialEq)]
/// Proposed change from a headless controller or editor, before host settlement.
pub struct CoreEditProposal {
    tx: TransactionId,
    phase: EditPhase,
    mode: EditMode,
    reason: ChangeReason,
    seat: SeatId,
    surface: SurfaceOrigin,
    occupant: Option<OccupantId>,
    writer: Option<WriterAuthority>,
    address_revision: Option<u64>,
    readback_prop: Option<&'static str>,
}

impl CoreEditProposal {
    /// Changes only the phase, preserving transaction identity, origin and writer credentials.
    pub fn with_phase(mut self, phase: EditPhase) -> Self {
        self.phase = phase;
        self
    }

    /// Replaces the proposed value or cumulative change.
    pub fn with_mode(mut self, mode: EditMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the cause of the proposed change.
    pub fn with_reason(mut self, reason: ChangeReason) -> Self {
        self.reason = reason;
        self
    }

    /// Sets the authority responsible for resolving the edit.
    pub fn with_writer(mut self, writer: impl Into<Option<WriterAuthority>>) -> Self {
        self.writer = writer.into();
        self
    }

    /// Sets the local address revision captured at Begin.
    pub fn with_address_revision(mut self, address_revision: impl Into<Option<u64>>) -> Self {
        self.address_revision = address_revision.into();
        self
    }

    /// Sets the mounted property used for canonical readback.
    pub fn with_readback_prop(mut self, readback_prop: impl Into<Option<&'static str>>) -> Self {
        self.readback_prop = readback_prop.into();
        self
    }

    /// Serial used to correlate all phases and the eventual receipt.
    pub fn tx(&self) -> TransactionId {
        self.tx
    }

    /// Whether the proposal opens, updates, commits, or cancels the transaction.
    pub fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Replacement value or cumulative change from the Begin baseline.
    pub fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Interaction cause preserved when delivering the resulting `SetPath`.
    pub fn reason(&self) -> ChangeReason {
        self.reason
    }

    /// Seat that owns the editing interaction.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Presenting surface from which the proposal originated.
    pub fn surface(&self) -> SurfaceOrigin {
        self.surface
    }

    /// Captured writer occupancy for validating delayed delivery.
    pub fn occupant(&self) -> Option<OccupantId> {
        self.occupant
    }

    /// Route selected to arbitrate or apply the proposal.
    pub fn writer(&self) -> Option<WriterAuthority> {
        self.writer
    }

    /// Version of the mounted local address captured when the controller began editing.
    pub fn address_revision(&self) -> Option<u64> {
        self.address_revision
    }

    /// Mounted property supplying the canonical readback for an authored request.
    pub fn readback_prop(&self) -> Option<&'static str> {
        self.readback_prop
    }

    /// Creates an unstamped proposal with explicit transaction, edit cause, and input origin.
    pub fn new(
        tx: TransactionId,
        phase: EditPhase,
        mode: EditMode,
        reason: ChangeReason,
        seat: SeatId,
        surface: SurfaceOrigin,
    ) -> Self {
        Self {
            tx,
            phase,
            mode,
            reason,
            seat,
            surface,
            occupant: None,
            writer: None,
            address_revision: None,
            readback_prop: None,
        }
    }

    /// Proposes replacing the value directly for the supplied phase.
    pub fn absolute(
        tx: TransactionId,
        phase: EditPhase,
        value: UiValue,
        reason: ChangeReason,
        seat: SeatId,
        surface: SurfaceOrigin,
    ) -> Self {
        Self::new(tx, phase, EditMode::Absolute(value), reason, seat, surface)
    }

    /// Proposes a cumulative delta from the value captured at Begin.
    pub fn relative(
        tx: TransactionId,
        phase: EditPhase,
        delta: f64,
        reason: ChangeReason,
        seat: SeatId,
        surface: SurfaceOrigin,
    ) -> Self {
        Self::new(
            tx,
            phase,
            EditMode::RelativeDelta(delta),
            reason,
            seat,
            surface,
        )
    }

    /// Attaches a writer credential so queued delivery can validate its occupancy.
    pub fn with_occupant(mut self, occupant: OccupantId) -> Self {
        self.occupant = Some(occupant);
        self
    }

    /// Reports whether this phase commits or cancels the transaction.
    pub fn is_terminal(&self) -> bool {
        matches!(self.phase, EditPhase::Commit | EditPhase::Cancel)
    }

    /// Returns the cumulative numeric delta when the proposal is relative.
    pub fn relative_delta(&self) -> Option<f64> {
        match self.mode {
            EditMode::RelativeDelta(delta) => Some(delta),
            _ => None,
        }
    }

    /// Borrows the replacement value when the proposal is absolute.
    pub fn absolute_value(&self) -> Option<&UiValue> {
        match &self.mode {
            EditMode::Absolute(value) => Some(value),
            _ => None,
        }
    }
}

/// A host-resolved address and its value at Begin. Relative modes use this value
/// as the origin even after any number of Live proposals.
#[derive(Debug, Clone, PartialEq)]
pub struct TransactionEntry<Addr, Val> {
    address: Addr,
    expected_baseline: Val,
    mode: EditMode,
    phase: EditPhase,
}

impl<Addr, Val> TransactionEntry<Addr, Val> {
    /// Pairs a resolved target and its Begin baseline with the proposed edit.
    pub fn new(address: Addr, expected_baseline: Val, mode: EditMode, phase: EditPhase) -> Self {
        Self {
            address,
            expected_baseline,
            mode,
            phase,
        }
    }

    /// Canonical address to resolve within the host transaction.
    pub fn address(&self) -> &Addr {
        &self.address
    }

    /// Value expected in the authoritative model before staging this operation.
    pub fn expected_baseline(&self) -> &Val {
        &self.expected_baseline
    }

    /// Replacement value or relative change to resolve against the baseline.
    pub fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Lifecycle phase the host should apply to this target.
    pub fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Returns the address, expected baseline, mode and phase without cloning.
    pub fn into_parts(self) -> (Addr, Val, EditMode, EditPhase) {
        let Self {
            address,
            expected_baseline,
            mode,
            phase,
        } = self;
        (address, expected_baseline, mode, phase)
    }
}

/// Ordered batch entries with inline capacity for two targets.
pub type TransactionEntries<Addr, Val> = SmallVec<[TransactionEntry<Addr, Val>; 2]>;

#[derive(Debug, Clone, PartialEq)]
/// Collection of resolved edit targets to prepare and publish atomically.
pub struct TransactionBatch<Addr, Val> {
    tx: TransactionId,
    seat: SeatId,
    surface: SurfaceOrigin,
    reason: ChangeReason,
    entries: TransactionEntries<Addr, Val>,
}

impl<Addr, Val> TransactionBatch<Addr, Val> {
    /// Proposal transaction shared by all target entries.
    pub fn tx(&self) -> TransactionId {
        self.tx
    }

    /// Seat that originated the edit.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Presenting surface that originated the edit.
    pub fn surface(&self) -> SurfaceOrigin {
        self.surface
    }

    /// Interaction cause carried from the proposal.
    pub fn reason(&self) -> ChangeReason {
        self.reason
    }

    /// Targets in settlement order. Each canonical address may occur once.
    pub fn entries(&self) -> &[TransactionEntry<Addr, Val>] {
        &self.entries
    }

    /// Returns the transaction, seat, surface, reason and ordered entries without cloning.
    pub fn into_parts(
        self,
    ) -> (
        TransactionId,
        SeatId,
        SurfaceOrigin,
        ChangeReason,
        TransactionEntries<Addr, Val>,
    ) {
        let Self {
            tx,
            seat,
            surface,
            reason,
            entries,
        } = self;
        (tx, seat, surface, reason, entries)
    }

    /// Wraps resolved targets with the originating proposal's transaction metadata.
    pub fn new(
        proposal: &CoreEditProposal,
        entries: impl IntoIterator<Item = TransactionEntry<Addr, Val>>,
    ) -> Self {
        Self {
            tx: proposal.tx,
            seat: proposal.seat,
            surface: proposal.surface,
            reason: proposal.reason,
            entries: entries.into_iter().collect(),
        }
    }
}

impl<Addr: Eq + Hash + Clone, Val: PartialEq> TransactionBatch<Addr, Val> {
    /// Prepares a batch against authoritative values within the host transaction.
    /// `read` returns the current value for each address. `resolve` stages a candidate
    /// using its captured baseline and mode and returns `None` to reject it. Publish
    /// the resulting values together, while the baseline checks are still valid.
    pub fn prepare(
        &self,
        mut read: impl FnMut(&Addr) -> Option<Val>,
        resolve: impl FnMut(&TransactionEntry<Addr, Val>) -> Option<Val>,
    ) -> Result<SmallVec<[Val; 2]>, TransactionReceipt<Addr, Val>> {
        let mut seen = FxHashSet::default();
        let current: SmallVec<[_; 2]> = self
            .entries
            .iter()
            .map(|entry| {
                let duplicate = !seen.insert(&entry.address);
                let value = read(&entry.address);
                let status = if value.as_ref() != Some(&entry.expected_baseline) {
                    TransactionTargetStatus::Conflict
                } else if duplicate {
                    TransactionTargetStatus::Rejected
                } else {
                    TransactionTargetStatus::Accepted
                };
                (value, status)
            })
            .collect();
        if current
            .iter()
            .all(|(_, status)| *status == TransactionTargetStatus::Accepted)
            && let Some(values) = self.entries.iter().map(resolve).collect()
        {
            return Ok(values);
        }
        Err(TransactionReceipt {
            tx: self.tx,
            targets: self
                .entries
                .iter()
                .zip(current)
                .map(|(entry, (canonical, status))| TransactionTargetReceipt {
                    address: entry.address.clone(),
                    canonical,
                    status: match status {
                        TransactionTargetStatus::Conflict => status,
                        _ => TransactionTargetStatus::Rejected,
                    },
                })
                .collect(),
            undo_recorded: false,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Per-address outcome reported during atomic settlement.
pub enum TransactionTargetStatus {
    /// The target edit was accepted.
    Accepted,
    /// The target or another member of its atomic batch was rejected.
    Rejected,
    /// The authoritative value differed from the expected baseline or the target disappeared.
    Conflict,
}

#[derive(Debug, Clone, PartialEq)]
/// Outcome and authoritative value associated with one resolved address.
pub struct TransactionTargetReceipt<Addr, Val> {
    address: Addr,
    canonical: Option<Val>,
    status: TransactionTargetStatus,
}

impl<Addr, Val> TransactionTargetReceipt<Addr, Val> {
    /// Records the outcome and canonical value for one address.
    pub fn new(address: Addr, canonical: Option<Val>, status: TransactionTargetStatus) -> Self {
        Self {
            address,
            canonical,
            status,
        }
    }

    /// Address this receipt refers to.
    pub fn address(&self) -> &Addr {
        &self.address
    }

    /// The authoritative value after settlement, if the address is still live.
    pub fn canonical(&self) -> Option<&Val> {
        self.canonical.as_ref()
    }

    /// Settlement outcome for the target.
    pub fn status(&self) -> TransactionTargetStatus {
        self.status
    }

    /// Returns the address, canonical value and target status without cloning.
    pub fn into_parts(self) -> (Addr, Option<Val>, TransactionTargetStatus) {
        let Self {
            address,
            canonical,
            status,
        } = self;
        (address, canonical, status)
    }
}

#[derive(Debug, Clone, PartialEq)]
/// Canonical receipt for an atomic transaction attempt.
pub struct TransactionReceipt<Addr, Val> {
    tx: TransactionId,
    targets: SmallVec<[TransactionTargetReceipt<Addr, Val>; 2]>,
    undo_recorded: bool,
}

impl<Addr, Val> TransactionReceipt<Addr, Val> {
    /// Records the ordered target outcomes and whether the host recorded undo.
    pub fn new(
        tx: TransactionId,
        targets: SmallVec<[TransactionTargetReceipt<Addr, Val>; 2]>,
        undo_recorded: bool,
    ) -> Self {
        Self {
            tx,
            targets,
            undo_recorded,
        }
    }

    /// Transaction ID used to match the receipt to the originating proposal.
    pub fn tx(&self) -> TransactionId {
        self.tx
    }

    /// Outcomes in the submitted entry order.
    pub fn targets(&self) -> &[TransactionTargetReceipt<Addr, Val>] {
        &self.targets
    }

    /// Whether the host recorded an undo entry for the settled batch.
    pub fn undo_recorded(&self) -> bool {
        self.undo_recorded
    }

    /// Returns the transaction, ordered outcomes and undo flag without cloning.
    pub fn into_parts(
        self,
    ) -> (
        TransactionId,
        SmallVec<[TransactionTargetReceipt<Addr, Val>; 2]>,
        bool,
    ) {
        let Self {
            tx,
            targets,
            undo_recorded,
        } = self;
        (tx, targets, undo_recorded)
    }
}

/// Settles a host-owned batch after the runtime releases its publication guard.
pub trait TransactionSink<Batch> {
    /// Successful settlement returned by the host.
    type Receipt;
    /// Failure or conflict returned by the host.
    type Rejection;

    /// Applies the batch atomically and returns the host's canonical receipt.
    /// Conflicts and rejections leave the document and Undo history intact. Hosts
    /// settle each terminal transaction once, including when delivery is retried.
    fn apply(&mut self, batch: Batch) -> Result<Self::Receipt, Self::Rejection>;
}
