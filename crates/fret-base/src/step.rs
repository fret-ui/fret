use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, NodeId, SeatId, input::PointerCapture,
};
use fret_data::UiValue;
use smallvec::SmallVec;

/// The routed origin shared by the phases of an edit.
#[derive(Debug, Clone, Copy)]
pub struct EditOrigin {
    pub(crate) target: NodeId,
    pub(crate) surface: NodeId,
    pub(crate) seat: SeatId,
    pub(crate) source: ChangeSource,
}

impl EditOrigin {
    /// Sets the routed edit target.
    #[must_use]
    pub const fn with_target(mut self, target: NodeId) -> Self {
        self.target = target;
        self
    }

    /// Records the target, surface and input source of an edit.
    pub const fn new(target: NodeId, surface: NodeId, seat: SeatId, source: ChangeSource) -> Self {
        Self {
            target,
            surface,
            seat,
            source,
        }
    }

    /// Routed node at which the edit originated, such as a handle or editor part.
    pub const fn target(&self) -> NodeId {
        self.target
    }

    /// Presenting surface that received the input.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// Seat that initiated the edit.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Device or programmatic source attributed to the edit.
    pub const fn source(&self) -> ChangeSource {
        self.source
    }
}

/// A transition's proposed edit, before the driver resolves its write route.
#[derive(Debug, Clone, PartialEq)]
pub struct EditProposal {
    pub(crate) value: UiValue,
    mode: EditMode,
    /// Stage of the transaction that this proposal belongs to.
    pub phase: EditPhase,
    /// Interaction reason to carry through value changes and receipts.
    pub reason: ChangeReason,
}

impl EditProposal {
    /// Proposes a cumulative delta from the value captured at Begin.
    ///
    /// Requires a finite numeric preview and a finite delta.
    pub fn relative(
        value: UiValue,
        delta: f64,
        phase: EditPhase,
        reason: ChangeReason,
    ) -> Option<Self> {
        Self::numeric(value, delta, EditMode::RelativeDelta, phase, reason)
    }

    /// Proposes a cumulative multiplier of the value at Begin.
    pub fn scale_ratio(
        value: UiValue,
        ratio: f64,
        phase: EditPhase,
        reason: ChangeReason,
    ) -> Option<Self> {
        Self::numeric(value, ratio, EditMode::ScaleRatio, phase, reason)
    }

    fn numeric(
        value: UiValue,
        operand: f64,
        mode: fn(f64) -> EditMode,
        phase: EditPhase,
        reason: ChangeReason,
    ) -> Option<Self> {
        (operand.is_finite()
            && (value.as_f64().is_some_and(f64::is_finite)
                || value.as_i64().is_some()
                || value.as_u64().is_some()))
        .then_some(Self {
            value,
            mode: mode(operand),
            phase,
            reason,
        })
    }

    /// Value to display locally for the proposal, including for a relative edit.
    pub fn value(&self) -> &UiValue {
        &self.value
    }

    /// Operation to apply at the writer. Relative operations use the Begin baseline.
    pub fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Proposes replacing the current value with the supplied value.
    pub fn absolute(value: UiValue, phase: EditPhase, reason: ChangeReason) -> Self {
        Self {
            mode: EditMode::Absolute(value.clone()),
            value,
            phase,
            reason,
        }
    }
}

/// Facts a transition can read without borrowing the tree or the data store.
#[derive(Debug, Clone, Copy)]
pub struct ControlReadView<'a> {
    accepted: &'a UiValue,
    displayed: &'a UiValue,
    writable: bool,
}

impl<'a> ControlReadView<'a> {
    /// Borrows the accepted and displayed values with their write permission.
    pub fn new(accepted: &'a UiValue, displayed: &'a UiValue, writable: bool) -> Self {
        Self {
            accepted,
            displayed,
            writable,
        }
    }

    /// The latest accepted value for the port.
    pub fn accepted(&self) -> &'a UiValue {
        self.accepted
    }

    /// Active preview when available, otherwise the accepted value.
    pub fn displayed(&self) -> &'a UiValue {
        self.displayed
    }

    /// Whether the port admits edits. The runtime also checks the input target.
    pub fn writable(&self) -> bool {
        self.writable
    }
}

/// Tree or input effect requested by a controller transition.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum EffectOp {
    /// Capture a pointer sequence for its routed node.
    Capture(PointerCapture),
    /// Release the specified pointer capture.
    Release(PointerCapture),
    /// Move focus to the specified node.
    Focus(NodeId),
}

/// Data produced by a controller and applied by its runtime.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct StepOutput<Changes = ()> {
    /// Controller-specific state changes produced by the transition.
    pub changes: Changes,
    /// Input or tree effects to apply for this transition.
    pub effects: SmallVec<[EffectOp; 2]>,
    /// Optional edit to submit through the controller's value port.
    pub proposal: Option<EditProposal>,
}

impl<Changes> StepOutput<Changes> {
    /// Returns the supplied changes without requesting effects or an edit.
    /// This also works for controller state that has no default value.
    pub fn new(changes: Changes) -> Self {
        Self {
            changes,
            effects: SmallVec::new(),
            proposal: None,
        }
    }
}
