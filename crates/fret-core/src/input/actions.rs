use std::{path::PathBuf, sync::Arc};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    ActionId, ChangeReason, ChangeSource, CommandContext, CueId, DragHandles, DragKindId, SeatId,
    SurfaceOrigin, TransactionId, TransferDragIdentity, files,
};
use crate::{
    NodeId, PathId, UiTree, UiValue,
    tree::{accessors, records},
    value::VectorChannel,
};

/// When a two-way property sends its committed value to the store.
///
/// Trigger policies (`Change`, `Blur`, `Enter`) may be combined with bitwise OR
/// (for example `CommitPolicy::Blur | CommitPolicy::Enter`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommitPolicy(u8);

impl CommitPolicy {
    /// Commit on a change.
    #[allow(non_upper_case_globals)]
    pub const Change: Self = Self(1 << 0);
    /// Commit when the editor loses focus.
    #[allow(non_upper_case_globals)]
    pub const Blur: Self = Self(1 << 1);
    /// Commit on explicit Enter submission.
    #[allow(non_upper_case_globals)]
    pub const Enter: Self = Self(1 << 2);
    /// Publishes live updates as one undoable edit until blur, Enter, or cancel.
    #[allow(non_upper_case_globals)]
    pub const Session: Self = Self(1 << 3);

    const TRIGGER_MASK: u8 = Self::Change.0 | Self::Blur.0 | Self::Enter.0;

    /// Decodes a non-empty combination of trigger bits (`change = 1`, `blur = 2`, `enter = 4`).
    pub const fn from_trigger_bits(bits: u8) -> Option<Self> {
        if bits == 0 || (bits & !Self::TRIGGER_MASK) != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    /// Raw trigger bitmask (`change = 1`, `blur = 2`, `enter = 4`, `session = 8`).
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns true if this policy commits on every value change.
    pub const fn commits_on_change(self) -> bool {
        (self.0 & Self::Change.0) != 0
    }

    /// Returns true if this policy commits on focus blur.
    pub const fn commits_on_blur(self) -> bool {
        (self.0 & Self::Blur.0) != 0
    }

    /// Returns true if this policy commits on explicit Enter submission.
    pub const fn commits_on_enter(self) -> bool {
        (self.0 & Self::Enter.0) != 0
    }

    /// Returns true if this policy is a live undoable session.
    pub const fn is_session(self) -> bool {
        (self.0 & Self::Session.0) != 0
    }

    /// Returns true when the policy commits solely on blur (not change, enter, or session).
    pub const fn is_blur_only(self) -> bool {
        self.0 == Self::Blur.0
    }

    /// Returns true when the policy commits solely on Enter (not change, blur, or session).
    pub const fn is_enter_only(self) -> bool {
        self.0 == Self::Enter.0
    }

    /// Returns true when `trigger` satisfies this commit policy.
    pub const fn accepts_trigger(self, trigger: Self) -> bool {
        if self.is_session() || trigger.is_session() {
            self.0 == trigger.0
        } else {
            trigger.0 != 0 && (self.0 & trigger.0) != 0
        }
    }

    /// Returns true when every trigger in `other` is enabled in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl Default for CommitPolicy {
    fn default() -> Self {
        Self::Change
    }
}

impl std::ops::BitOr for CommitPolicy {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for CommitPolicy {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::fmt::Debug for CommitPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0 {
            return f.write_str("CommitPolicy(0)");
        }
        let mut first = true;
        for (bit, name) in [
            (Self::Change, "Change"),
            (Self::Blur, "Blur"),
            (Self::Enter, "Enter"),
            (Self::Session, "Session"),
        ] {
            if (self.0 & bit.0) != 0 {
                if !first {
                    f.write_str(" | ")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        Ok(())
    }
}

pub(super) type DropHit = (NodeId, DropZone);
/// A dispatch-time veto over a proposed drop, given source, target, payload, and zone.
/// The source is absent for an external drag.
pub type DropAllowed<'a> =
    dyn Fn(&UiTree, Option<NodeId>, NodeId, &DragPayload, DropZone) -> bool + 'a;

records! {
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Edit lifecycle enabling Undo/Redo coalescing across continuous drags (`ADR-0011`).
    pub enum EditPhase {
        /// Opens the transaction and captures the accepted baseline.
        Begin,
        /// Proposes an intermediate value within the existing transaction.
        Live,
        /// Settles the final value, either once or as the end of a transaction.
        #[default]
        Commit,
        /// Abandons the transaction and restores its baseline on the host.
        Cancel,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    /// Value or numeric change carried by a path edit.
    pub enum EditMode {
        /// Replaces the target value directly.
        Absolute(UiValue),
        /// Cumulative change from each target's value at `Begin`. `Cancel` restores those values.
        RelativeDelta(f64),
        /// Cumulative multiplier of each target's value at `Begin`.
        ScaleRatio(f64),
    }

    #[derive(Clone, PartialEq, Copy, Eq)]
    /// Route from an editable node property to a host-owned data path.
    pub struct WriteBinding {
        pub(crate) path: PathId,
        pub(crate) commit: CommitPolicy,
    }
    #[derive(Clone, PartialEq)]
    /// A controller's proposed change to a two-way property.
    pub struct ValueEdit {
        pub(crate) mode: EditMode,
        pub(crate) phase: EditPhase,
        pub(crate) trigger: CommitPolicy,
        pub(crate) source_kind: ChangeSource,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    /// Operation requested when the host accepts a drop.
    pub enum DragEffect {
        /// Transfer the objects from the source to the destination.
        #[default]
        Move,
        /// Duplicate the objects at the destination.
        Copy,
        /// Reference the original objects from the destination.
        Link,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Eq)]
    /// Opaque host object handles and optional text carried by a drag.
    pub struct DragPayload {
        pub(super) kind: DragKindId,
        pub(super) handles: DragHandles,
        #[serde(default)]
        pub(super) effect: DragEffect,
        pub(super) text: Option<SmolStr>,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
    /// Target-relative placement requested by a drop.
    pub enum DropZone {
        /// Onto or into the target itself.
        Inside,
        /// Before the target in its ordering.
        Before,
        /// After the target in its ordering.
        After,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Partition of a drop target's bounds into placement zones.
    pub enum DropZones {
        /// Use the entire target as a single inside zone.
        #[default] Inside,
        /// Three equal zones along the x axis.
        Horizontal,
        /// Three equal zones along the y axis.
        Vertical,
        /// Two equal zones, Before and After, along the y axis.
        VerticalSplit,
        /// Outer quarters for Before and After, and the middle half for Inside.
        VerticalInset,
    }
    #[derive(Clone, PartialEq, Eq, Default)]
    /// Admission and placement policy registered on a potential drop target.
    #[non_exhaustive]
    pub struct DropTarget {
        /// Payload kinds the target will consider. An empty list accepts no kinds.
        pub accepts: SmallVec<[DragKindId; 2]>,
        /// Geometry used to select the zone under the pointer.
        pub zones: DropZones,
        /// The host validates the model hierarchy. Core still rejects dropping onto the source itself.
        pub allow_ui_descendant: bool,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    /// Receiving surface, node, and placement of an accepted drop.
    pub struct DropDestination {
        pub(super) surface: SurfaceOrigin,
        pub(super) target: NodeId,
        pub(super) target_identity: u64,
        pub(super) zone: DropZone,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    /// Action emitted by UI interaction for the host engine to consume at a deterministic frame point.
    #[non_exhaustive]
    pub enum UiAction {
        /// Invokes an authored or controller-provided host action.
        Trigger {
            /// Node from which the action was emitted.
            source: NodeId,
            /// Name resolved by the host's action interner.
            action: ActionId,
            /// Optional argument. `None` is distinct from `Some(UiValue::Null)`.
            payload: Option<UiValue>,
            /// Device or application source of the action.
            source_kind: ChangeSource,
            /// Seat on whose behalf the action was routed.
            seat: SeatId,
            /// Presenting surface at emission time.
            surface: SurfaceOrigin,
            /// Serial correlating actions from the same input dispatch.
            tx: TransactionId,
            /// Surface-local opening point for a context menu request.
            point: Option<[f32; 2]>,
            /// Opening route carried by commands and context menu requests.
            #[serde(default)]
            command_context: Option<Arc<CommandContext>>,
        },
        /// Proposes an edit for the host to settle against its own data and undo history.
        SetPath {
            /// Node that proposed the edit.
            source: NodeId,
            /// Destination in the host's path table.
            path: PathId,
            /// Replacement value or change relative to the captured baseline.
            mode: EditMode,
            /// Baseline capture, intermediate update, commit, or rollback.
            phase: EditPhase,
            /// Device or application source of the edit.
            source_kind: ChangeSource,
            /// Cause of the edit phase, required in serialized actions.
            reason: ChangeReason,
            /// Seat that owns the edit interaction.
            seat: SeatId,
            /// Presenting surface at emission time.
            surface: SurfaceOrigin,
            /// Serial shared by the phases of this edit.
            tx: TransactionId,
            /// A scalar edit of one component in the canonical vector path.
            channel: Option<VectorChannel>,
        },
        /// Delivers an accepted application drag to its receiving surface.
        DragDrop {
            /// Local source when present. Foreign transfers carry their identity in the payload.
            source: Option<NodeId>,
            /// Node that accepted the payload.
            target: NodeId,
            /// Dropped objects and requested effect.
            payload: DragPayload,
            /// Placement requested relative to the target.
            zone: DropZone,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Receiving surface.
            surface: SurfaceOrigin,
        },
        /// One terminal action on the source surface after an accepted drop.
        DragEnd {
            /// Node that started the drag.
            source: NodeId,
            /// Objects and final effect delivered to the destination.
            payload: DragPayload,
            /// Credential for the target that accepted the drop.
            destination: DropDestination,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Source surface.
            surface: SurfaceOrigin,
        },
        /// One terminal action on the source surface when no drop was accepted.
        DragCancel {
            /// Node that started the drag.
            source: NodeId,
            /// Objects originally offered for transfer.
            payload: DragPayload,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Source surface.
            surface: SurfaceOrigin,
        },
        /// Delivers file paths from a platform file drag to an accepting target.
        ExternalFileDrop {
            /// Node that accepted the paths.
            target: NodeId,
            /// Paths supplied by the platform. The host handles any file I/O.
            #[serde(with = "files::paths")]
            paths: Vec<PathBuf>,
            /// Receiving surface.
            surface: SurfaceOrigin,
        },
    }
    #[derive(Clone, PartialEq, Copy, Eq)]
    #[non_exhaustive]
    /// Interaction or motion event that can dispatch a sensory cue.
    pub enum CueTrigger {
        /// Pointer entered the cue target.
        Hover,
        /// Focus moved to the cue target.
        Focus,
        /// A click activated the target.
        Click,
        /// Activation reached a disabled target.
        Disabled,
        /// The control's value changed.
        ValueChange,
        /// A control or overlay opened.
        Open,
        /// A control or overlay closed.
        Close,
        /// A drag began.
        DragStart,
        /// A drop was accepted.
        Drop,
        /// An interaction reached its boundary.
        Boundary,
        /// Navigation moved the active item.
        Navigate,
        /// The interaction was confirmed.
        Confirm,
        /// The interaction was cancelled.
        Cancel,
        /// The control reported an invalid operation or value.
        Invalid,
        /// An admitted animation started.
        AnimationStart,
        /// An animation was cancelled.
        AnimationCancel,
        /// Playback crossed a configured timeline marker.
        AnimationMarker,
    }
    #[derive(Clone, PartialEq, Copy, Eq, Default)]
    /// Device-independent haptic request. The host chooses its platform equivalent.
    pub enum HapticKind {
        /// No tactile effect requested.
        #[default]
        None,
        /// Light impact.
        Light,
        /// Medium impact.
        Medium,
        /// Heavy impact.
        Heavy,
        /// Selection moved.
        Selection,
        /// Operation succeeded.
        Success,
        /// Operation requires attention.
        Warning,
        /// Operation failed.
        Error,
    }
    #[derive(Clone, PartialEq)]
    /// Feedback registered for a node and trigger.
    pub struct CueSpec {
        cue: CueId,
        haptic: HapticKind,
        param: Option<f32>,
    }

    #[derive(Clone, PartialEq)]
    /// Feedback notification to drain separately from domain actions.
    pub struct UiCue {
        source: NodeId,
        trigger: CueTrigger,
        cue: CueId,
        haptic: HapticKind,
        source_kind: ChangeSource,
        seat: SeatId,
        screen_pos: [f32; 2],
        param: Option<f32>,
        subframe_offset_s: f32,
    }

    #[derive(Clone, Default)]
    /// Interns action names into stable identifiers.
    pub struct ActionInterner { ids: FxHashMap<SmolStr, ActionId>, names: Vec<SmolStr> }
}

impl CueSpec {
    /// Selects a cue without a haptic effect or numeric parameter.
    pub const fn new(cue: CueId) -> Self {
        Self {
            cue,
            haptic: HapticKind::None,
            param: None,
        }
    }

    /// Selects the tactile feedback to accompany the cue.
    #[must_use]
    pub const fn with_haptic(mut self, haptic: HapticKind) -> Self {
        self.haptic = haptic;
        self
    }

    /// Supplies a numeric parameter to the cue presenter.
    #[must_use]
    pub const fn with_param(mut self, param: Option<f32>) -> Self {
        self.param = param;
        self
    }

    /// Identifier resolved by the host's cue system.
    pub const fn cue(&self) -> &CueId {
        &self.cue
    }

    /// Optional tactile effect expressed as a platform-independent kind.
    pub const fn haptic(&self) -> HapticKind {
        self.haptic
    }

    /// Cue-specific numeric parameter interpreted by the host.
    pub const fn param(&self) -> Option<f32> {
        self.param
    }
}

impl DropDestination {
    /// Records an accepted drop and the receiving tree's occupancy credential.
    pub const fn new(
        surface: SurfaceOrigin,
        target: NodeId,
        target_identity: u64,
        zone: DropZone,
    ) -> Self {
        Self {
            surface,
            target,
            target_identity,
            zone,
        }
    }

    /// Surface that accepted the drop.
    pub const fn surface(&self) -> SurfaceOrigin {
        self.surface
    }

    /// Node in the receiving surface's tree.
    pub const fn target(&self) -> NodeId {
        self.target
    }

    /// Opaque drop credential issued by the receiving tree for the current target occupancy.
    pub const fn target_identity(&self) -> u64 {
        self.target_identity
    }

    /// Placement relative to the target.
    pub const fn zone(&self) -> DropZone {
        self.zone
    }
}

impl ValueEdit {
    /// Proposes a change at the given phase and commit trigger.
    pub const fn new(
        mode: EditMode,
        phase: EditPhase,
        trigger: CommitPolicy,
        source_kind: ChangeSource,
    ) -> Self {
        Self {
            mode,
            phase,
            trigger,
            source_kind,
        }
    }

    /// Proposed replacement, delta, or ratio.
    pub const fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Position within the edit transaction.
    pub const fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Trigger to match against the binding's commit policy. Cancel always bypasses this match.
    pub const fn trigger(&self) -> CommitPolicy {
        self.trigger
    }

    /// Input or application source to attach to the resulting action.
    pub const fn source_kind(&self) -> ChangeSource {
        self.source_kind
    }
}

impl WriteBinding {
    /// Binds a host path to its publication trigger.
    pub const fn new(path: PathId, commit: CommitPolicy) -> Self {
        Self { path, commit }
    }

    /// Destination in the host's path table.
    pub const fn path(&self) -> PathId {
        self.path
    }

    /// Trigger the property accepts for publishing edits.
    pub const fn commit(&self) -> CommitPolicy {
        self.commit
    }
}

impl UiAction {
    /// Physical identity for a live drag delivery or completion.
    pub const fn transfer_identity(&self) -> Option<TransferDragIdentity> {
        match self {
            Self::DragDrop { payload, .. }
            | Self::DragEnd { payload, .. }
            | Self::DragCancel { payload, .. } => payload.transfer_identity(),
            _ => None,
        }
    }

    /// Returns the presenting surface recorded when the action was queued.
    pub const fn surface(&self) -> SurfaceOrigin {
        match self {
            Self::Trigger { surface, .. }
            | Self::SetPath { surface, .. }
            | Self::DragDrop { surface, .. }
            | Self::DragEnd { surface, .. }
            | Self::DragCancel { surface, .. }
            | Self::ExternalFileDrop { surface, .. } => *surface,
        }
    }
}

impl UiCue {
    /// Moves the cue identifier out of a drained notification.
    pub fn into_cue(self) -> CueId {
        self.cue
    }

    /// Node that emitted the cue.
    pub const fn source(&self) -> NodeId {
        self.source
    }

    /// Event that selected the cue.
    pub const fn trigger(&self) -> CueTrigger {
        self.trigger
    }

    /// Name to resolve through the host's feedback assets.
    pub const fn cue(&self) -> &CueId {
        &self.cue
    }

    /// Tactile effect requested on the originating seat.
    pub const fn haptic(&self) -> HapticKind {
        self.haptic
    }

    /// Input or application source that produced the feedback.
    pub const fn source_kind(&self) -> ChangeSource {
        self.source_kind
    }

    /// Seat to which the host should direct feedback.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Logical point supplied by the emitter on the presenting surface.
    pub const fn screen_pos(&self) -> [f32; 2] {
        self.screen_pos
    }

    /// Cue-specific parameter forwarded to the host.
    pub const fn param(&self) -> Option<f32> {
        self.param
    }

    /// Real seconds from the start of the host frame. Immediate cues use zero.
    pub const fn subframe_offset_s(&self) -> f32 {
        self.subframe_offset_s
    }

    /// Creates a notification from the registered feedback and clamps invalid offsets to zero.
    pub fn from_spec(
        source: NodeId,
        trigger: CueTrigger,
        source_kind: ChangeSource,
        seat: SeatId,
        screen_pos: [f32; 2],
        spec: &CueSpec,
        subframe_offset_s: f32,
    ) -> Self {
        let subframe_offset_s = if subframe_offset_s.is_finite() {
            subframe_offset_s.max(0.0)
        } else {
            0.0
        };
        Self {
            source,
            trigger,
            cue: spec.cue.clone(),
            haptic: spec.haptic,
            source_kind,
            seat,
            screen_pos,
            param: spec.param,
            subframe_offset_s,
        }
    }
}

impl ActionInterner {
    /// Returns the existing ID for a name, or assigns a new ID in insertion order.
    pub fn intern(&mut self, name: &str) -> ActionId {
        self.ids.get(name).copied().unwrap_or_else(|| {
            let id = ActionId(self.names.len() as u32);
            let name = SmolStr::new(name);
            self.ids.insert(name.clone(), id);
            self.names.push(name);
            id
        })
    }
    accessors! {
        /// Returns the ID of a name already admitted to this interner.
        pub fn lookup(&self, name: &str) -> Option<ActionId> = self.ids.get(name).copied();
        /// Looks up an ID in this interner, returning `None` for an unassigned index.
        pub fn resolve(&self, id: ActionId) -> Option<&str> = self.names.get(id.0 as usize).map(SmolStr::as_str);
        /// Records the current interner length for a prospective batch of additions.
        pub fn checkpoint(&self) -> usize = self.names.len();
        /// Discards names added after the checkpoint. Discarded IDs may be reused.
        pub fn rollback(&mut self, checkpoint: usize) -> () = {
            for name in self.names.drain(checkpoint.min(self.names.len())..) { self.ids.remove(&name); }
        };
    }
}

impl EditMode {
    /// Resolves the value to apply on `Live` or `Commit` using the caller's baseline.
    /// Integer deltas round to the nearest integer and saturate for `I64` and `U64`.
    pub fn apply_to(&self, baseline: &UiValue) -> Option<UiValue> {
        let delta = match self {
            Self::Absolute(value) => return Some(value.clone()),
            Self::RelativeDelta(delta) => *delta,
            Self::ScaleRatio(ratio) => {
                if !ratio.is_finite() {
                    return None;
                }
                return match baseline {
                    UiValue::I64(_) | UiValue::U64(_) if *ratio == 1.0 => Some(baseline.clone()),
                    UiValue::I64(base) => {
                        let value = *base as f64 * ratio;
                        value
                            .is_finite()
                            .then_some(UiValue::I64(value.round() as i64))
                    }
                    UiValue::U64(base) => {
                        let value = *base as f64 * ratio;
                        value
                            .is_finite()
                            .then_some(UiValue::U64(value.round() as u64))
                    }
                    UiValue::F64(base) => {
                        let value = base * ratio;
                        value.is_finite().then_some(UiValue::F64(value))
                    }
                    _ => None,
                };
            }
        };
        if !delta.is_finite() {
            return None;
        }
        match baseline {
            UiValue::I64(base) => {
                let value = i128::from(*base).saturating_add(delta.round() as i128);
                Some(UiValue::I64(
                    value.clamp(i64::MIN.into(), i64::MAX.into()) as i64
                ))
            }
            UiValue::U64(base) => {
                let value = i128::from(*base).saturating_add(delta.round() as i128);
                Some(UiValue::U64(value.clamp(0, u64::MAX.into()) as u64))
            }
            UiValue::F64(base) => {
                let value = base + delta;
                value.is_finite().then_some(UiValue::F64(value))
            }
            _ => None,
        }
    }

    /// Applies a channel edit onto the latest whole value. A cancel should merge the
    /// channel from the captured `Begin` value onto the latest value using `VectorChannel::merge`.
    pub fn apply_channel(
        &self,
        channel: VectorChannel,
        baseline: &UiValue,
        latest: &UiValue,
    ) -> Option<UiValue> {
        let component = self.apply_to(&channel.project(baseline)?)?;
        channel.merge(latest, &component)
    }
}

impl DragPayload {
    /// Moves the handles out without copying any shared storage.
    pub fn into_handles(self) -> DragHandles {
        self.handles
    }

    /// Appends a host object to the offered handles.
    #[must_use]
    pub fn with_handle(mut self, handle: u64) -> Self {
        self.handles.push(handle);
        self
    }

    /// Moves the optional text out of the transfer.
    pub fn into_text(self) -> Option<SmolStr> {
        self.text
    }

    /// Takes ownership of an existing handle list for a move operation.
    pub const fn from_handles(kind: DragKindId, handles: DragHandles) -> Self {
        Self {
            kind,
            handles,
            effect: DragEffect::Move,
            text: None,
        }
    }

    /// Changes the requested drop operation.
    #[must_use]
    pub const fn with_effect(mut self, effect: DragEffect) -> Self {
        self.effect = effect;
        self
    }

    /// Supplies an optional text representation of the payload.
    #[must_use]
    pub fn with_text(mut self, text: Option<SmolStr>) -> Self {
        self.text = text;
        self
    }

    /// Type of objects offered to drop targets.
    pub const fn kind(&self) -> DragKindId {
        self.kind
    }

    /// Object identities interpreted by the host.
    pub const fn handles(&self) -> &DragHandles {
        &self.handles
    }

    /// Requested operation, defaulting to move on the wire.
    pub const fn effect(&self) -> DragEffect {
        self.effect
    }

    /// Optional text representation for a consumer that accepts it.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Identifies the in-process transfer that delivered this payload. The stamp is transient
    /// and independent of payload equality and serialization.
    pub const fn transfer_identity(&self) -> Option<TransferDragIdentity> {
        self.handles.transfer_identity()
    }

    /// Creates a move payload containing one host object handle.
    pub fn new(kind: DragKindId, handle: u64) -> Self {
        Self::with_handles(kind, [handle])
    }

    /// Creates a move payload, retaining the handles in iteration order.
    #[must_use]
    pub fn with_handles(kind: DragKindId, handles: impl IntoIterator<Item = u64>) -> Self {
        Self::from_handles(kind, handles.into_iter().collect())
    }

    /// Returns the first offered handle, when the payload contains one.
    pub fn first_handle(&self) -> Option<u64> {
        self.handles.first().copied()
    }
}

impl DropTarget {
    /// Accepts the supplied kinds over the entire target.
    pub const fn from_kinds(accepts: SmallVec<[DragKindId; 2]>) -> Self {
        Self {
            accepts,
            zones: DropZones::Inside,
            allow_ui_descendant: false,
        }
    }

    /// Selects how pointer positions map to drop zones.
    #[must_use]
    pub const fn with_zones(mut self, zones: DropZones) -> Self {
        self.zones = zones;
        self
    }

    /// Allows a descendant of the source when the host validates the hierarchy.
    #[must_use]
    pub const fn with_allow_ui_descendant(mut self, allow_ui_descendant: bool) -> Self {
        self.allow_ui_descendant = allow_ui_descendant;
        self
    }

    /// Accepts one payload kind anywhere inside the target bounds.
    pub fn new(kind: DragKindId) -> Self {
        Self::from_kinds(smallvec::smallvec![kind])
    }
}
