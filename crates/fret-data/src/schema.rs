//! Canonical descriptors shared by the compiler, authored widgets, and schema consumers.

use fret_core::{
    PseudoState,
    behaviors::MaterialParam,
    semantics::{SemanticsNode, SemanticsRole},
};

pub(crate) mod canonical_json;
pub(crate) mod descriptor;
pub(crate) mod effective;
mod manifest;
pub(crate) mod material;
pub(crate) mod sha256;
pub use crate::lowering::types::{Members, Type, TypeGraph, TypeId};
pub use canonical_json::{DescriptorNumber, WireValue};
pub use descriptor::*;
pub use effective::*;
pub use manifest::*;

use crate::ValueKind;
pub use crate::patch::TagSpec;
use crate::sandbox::SandboxTags;

/// Returns the canonical `.fret` type spelling for a runtime value kind.
/// Specialized types such as `Angle` and nominal enums keep their own spelling.
pub const fn author_type_name(kind: ValueKind) -> &'static str {
    kind.author_type_name()
}

/// Canonical pseudo-state names available to `@visual_from`, `&handle.<state>`, and
/// `state_scope` reads, indexed in exact `PseudoState` / ROM `PseudoStateMask` bit order.
pub const VISUAL_PROJECTION_STATES: [(&str, PseudoState); 24] = [
    ("hover", PseudoState::HOVERED),
    ("pressed", PseudoState::ACTIVE),
    ("focused", PseudoState::FOCUSED),
    ("focus_visible", PseudoState::FOCUS_VISIBLE),
    ("disabled", PseudoState::DISABLED),
    ("drop_target", PseudoState::DRAG_OVER),
    ("checked", PseudoState::CHECKED),
    ("selected", PseudoState::SELECTED),
    ("focus_within", PseudoState::FOCUS_WITHIN),
    ("invalid", PseudoState::INVALID),
    ("readonly", PseudoState::READ_ONLY),
    ("indeterminate", PseudoState::INDETERMINATE),
    ("open", PseudoState::OPEN),
    ("exiting", PseudoState::EXITING),
    ("active", PseudoState::ENGAGED),
    ("focus_visible_within", PseudoState::FOCUS_VISIBLE_WITHIN),
    ("starting", PseudoState::STARTING),
    ("ending", PseudoState::ENDING),
    ("empty", PseudoState::EMPTY),
    ("placeholder_shown", PseudoState::PLACEHOLDER_SHOWN),
    ("dragging", PseudoState::DRAGGING),
    ("resizing", PseudoState::RESIZING),
    ("first_item", PseudoState::FIRST_ITEM),
    ("last_item", PseudoState::LAST_ITEM),
];

const _: () = {
    let mut covered = 0u32;
    let mut i = 0usize;
    while i < VISUAL_PROJECTION_STATES.len() {
        let bits = VISUAL_PROJECTION_STATES[i].1.bits();
        assert!(bits == (1u32 << i));
        covered |= bits;
        i += 1;
    }
    assert!(covered == PseudoState::all().bits());
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The runtime value domain expected by an authored property.
pub enum PropType {
    /// Accepts any admitted runtime value.
    Any,
    /// Accepts a boolean.
    Bool,
    /// Accepts literal or bound text.
    Text,
    /// Accepts a color, including a supported authored color literal.
    Color,
    /// Accepts a logical layout length.
    Length,
    /// Accepts a numeric scalar or a supported scalar literal.
    Scalar,
    /// Accepts an asset reference.
    Asset,
    /// Accepts one of a closed set of string spellings.
    Enum(&'static [&'static str]),
    /// Accepts the specified runtime value kind.
    Value(ValueKind),
}

impl PropType {
    pub(crate) fn value_kind(self) -> Option<ValueKind> {
        match self {
            Self::Bool => Some(ValueKind::Bool),
            Self::Color => Some(ValueKind::Color),
            Self::Length => Some(ValueKind::Length),
            Self::Value(kind) => Some(kind),
            _ => None,
        }
    }
}

/// An authored property and the kind of value consumed by its implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropSpec {
    name: &'static str,
    kind: PropType,
    required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
/// Stable name of a part in a control contract.
pub struct PartId(pub &'static str);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Value domain of a control's read or write port.
pub enum PortKind {
    /// A scalar control value.
    Scalar,
    /// A boolean control value.
    Bool,
    /// A UTF-8 text value.
    String,
    /// A numeric value.
    Number,
    /// A dynamically typed value.
    Value,
    /// A named action route.
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
/// Stage in which a port participates in the control protocol.
pub enum PortPhase {
    #[serde(rename = "payload")]
    /// The payload write phase.
    Value,
    /// The presence or visibility phase.
    Presence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Declared input, default, and request route of a control port.
pub struct ControlPortSpec {
    phase: PortPhase,
    name: &'static str,
    kind: PortKind,
    default_prop: Option<&'static str>,
    request_action: Option<&'static str>,
}

impl ControlPortSpec {
    /// Declares a port without a default property or request action.
    pub const fn new(phase: PortPhase, name: &'static str, kind: PortKind) -> Self {
        Self {
            phase,
            name,
            kind,
            default_prop: None,
            request_action: None,
        }
    }

    /// Creates the conventional value port with default and change request names.
    pub const fn value(kind: PortKind) -> Self {
        Self::new(PortPhase::Value, "value", kind)
            .with_default_prop(Some("default-value"))
            .with_request_action(Some("change"))
    }

    /// Returns the live value property and any configured default property.
    pub fn value_properties(self) -> impl Iterator<Item = PropSpec> {
        let value = self.value_property();
        std::iter::once(value).chain(
            self.default_prop
                .map(|name| PropSpec::new(name, value.kind)),
        )
    }

    /// Returns both properties when the port declares a default property.
    pub const fn value_and_default_properties(self) -> Option<[PropSpec; 2]> {
        let value = self.value_property();
        match self.default_prop {
            Some(name) => Some([value, PropSpec::new(name, value.kind)]),
            None => None,
        }
    }

    const fn value_property(self) -> PropSpec {
        let kind = match self.kind {
            PortKind::Bool => PropType::Bool,
            PortKind::Scalar | PortKind::Number => PropType::Scalar,
            PortKind::String | PortKind::Action => PropType::Text,
            PortKind::Value => PropType::Any,
        };
        PropSpec::new(self.name, kind)
    }

    /// Stage of the write protocol that owns the port.
    pub const fn phase(&self) -> PortPhase {
        self.phase
    }

    /// Property supplying the port's live input.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Changes the port's live input property.
    #[must_use]
    pub const fn with_name(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// Accepted runtime value domain.
    pub const fn kind(&self) -> PortKind {
        self.kind
    }

    /// Optional property supplying the initial uncontrolled value.
    pub const fn default_prop(&self) -> Option<&'static str> {
        self.default_prop
    }

    /// Selects the initial uncontrolled value property, or clears it with `None`.
    #[must_use]
    pub const fn with_default_prop(mut self, default_prop: Option<&'static str>) -> Self {
        self.default_prop = default_prop;
        self
    }

    /// Optional action raised when the host must settle a request.
    pub const fn request_action(&self) -> Option<&'static str> {
        self.request_action
    }

    /// Sets the request action.
    #[must_use]
    pub const fn with_request_action(mut self, request_action: Option<&'static str>) -> Self {
        self.request_action = request_action;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Visual state and semantic role projected onto a controller endpoint.
pub struct ProjectionSpec {
    part: Option<PartId>,
    role: SemanticsRole,
    pseudo_states: PseudoState,
    state_attrs: &'static [&'static str],
}

impl ProjectionSpec {
    /// Declares visual and semantic state for a root or named part.
    pub const fn new(
        part: Option<PartId>,
        role: SemanticsRole,
        pseudo_states: PseudoState,
        state_attrs: &'static [&'static str],
    ) -> Self {
        Self {
            part,
            role,
            pseudo_states,
            state_attrs,
        }
    }

    /// Sets the projected state attributes.
    #[must_use]
    pub const fn with_state_attrs(mut self, state_attrs: &'static [&'static str]) -> Self {
        self.state_attrs = state_attrs;
        self
    }

    /// Changes the semantic role while preserving projected visual state.
    #[must_use]
    pub const fn with_role(mut self, role: SemanticsRole) -> Self {
        self.role = role;
        self
    }

    /// Target part, or the control root when omitted.
    pub const fn part(&self) -> Option<PartId> {
        self.part
    }

    /// Accessibility role of the projection target.
    pub const fn role(&self) -> SemanticsRole {
        self.role
    }

    /// Pseudo-state bits owned by the projection.
    pub const fn pseudo_states(&self) -> PseudoState {
        self.pseudo_states
    }

    /// State attributes owned by the projection.
    pub const fn state_attrs(&self) -> &'static [&'static str] {
        self.state_attrs
    }
}

/// Behavioral declarations for a control's root and named parts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ControlMetadata {
    /// Primary focus owner. `None` means the control root.
    pub focus_owner: Option<PartId>,
    /// Part whose instances can be exposed as the active descendant.
    pub active_descendant_target: Option<PartId>,
    /// Parts addressed by logical keys, including recycled row parts.
    pub keyed_parts: &'static [PartId],
    /// Control-wide or shared state attributes, in addition to per-part outputs.
    pub visual_outputs: &'static [&'static str],
    /// Whether the control retains a resident editor while its surrounding UI is parked.
    pub parked_input_keepalive: bool,
}

impl ControlMetadata {
    /// Empty metadata for a control without special attachments or projections.
    pub const EMPTY: Self = Self {
        focus_owner: None,
        active_descendant_target: None,
        keyed_parts: &[],
        visual_outputs: &[],
        parked_input_keepalive: false,
    };

    /// Creates empty metadata for a control without special attachments.
    pub const fn new() -> Self {
        Self::EMPTY
    }

    /// Primary focus owner. `None` means the control root.
    pub const fn focus_owner(&self) -> Option<PartId> {
        self.focus_owner
    }

    /// Sets the focus owner.
    #[must_use]
    pub const fn with_focus_owner(mut self, focus_owner: Option<PartId>) -> Self {
        self.focus_owner = focus_owner;
        self
    }

    /// Part whose instances can be exposed as the active descendant.
    pub const fn active_descendant_target(&self) -> Option<PartId> {
        self.active_descendant_target
    }

    /// Sets the active descendant target.
    #[must_use]
    pub const fn with_active_descendant_target(
        mut self,
        active_descendant_target: Option<PartId>,
    ) -> Self {
        self.active_descendant_target = active_descendant_target;
        self
    }

    /// Parts addressed by logical keys, including recycled row parts.
    pub const fn keyed_parts(&self) -> &'static [PartId] {
        self.keyed_parts
    }

    /// Sets the keyed parts.
    #[must_use]
    pub const fn with_keyed_parts(mut self, keyed_parts: &'static [PartId]) -> Self {
        self.keyed_parts = keyed_parts;
        self
    }

    /// Control-wide or shared state attributes, in addition to per-part outputs.
    pub const fn visual_outputs(&self) -> &'static [&'static str] {
        self.visual_outputs
    }

    /// Sets the visual outputs.
    #[must_use]
    pub const fn with_visual_outputs(mut self, visual_outputs: &'static [&'static str]) -> Self {
        self.visual_outputs = visual_outputs;
        self
    }

    /// Whether the control retains a resident editor while its surrounding UI is parked.
    pub const fn parked_input_keepalive(&self) -> bool {
        self.parked_input_keepalive
    }

    /// Controls whether a parked control keeps its editor resident.
    #[must_use]
    pub const fn with_parked_input_keepalive(mut self, parked_input_keepalive: bool) -> Self {
        self.parked_input_keepalive = parked_input_keepalive;
        self
    }
}

pub(crate) fn is_identity_property(name: &str) -> bool {
    name == "item-key"
}

impl PropSpec {
    /// Creates an optional property with the supplied value domain.
    pub const fn new(name: &'static str, kind: PropType) -> Self {
        Self {
            name,
            kind,
            required: false,
        }
    }

    /// Changes the canonical property spelling.
    #[must_use]
    pub const fn with_name(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// Canonical property spelling.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Value domain consumed by the property.
    pub const fn kind(&self) -> PropType {
        self.kind
    }

    /// Whether the author must supply a value.
    pub const fn required(&self) -> bool {
        self.required
    }

    /// Specifies whether authors must supply this property.
    #[must_use]
    pub const fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }
}

/// Conversion at a tag's authored property boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PropertyCoercion {
    /// Converts an authored duration to runtime milliseconds.
    DurationToMs,
    /// Converts an authored pixel length to a numeric runtime value.
    LengthPxToF64,
}

impl PropertyCoercion {
    pub(crate) const fn source_kind(self) -> PropType {
        match self {
            Self::DurationToMs => PropType::Scalar,
            Self::LengthPxToF64 => PropType::Length,
        }
    }

    pub(crate) const fn source_type(self) -> &'static str {
        match self {
            Self::DurationToMs => "Duration",
            Self::LengthPxToF64 => "Length",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Schema entry for a conversion at an authored property boundary.
pub struct PropertyCoercionSpec {
    property: &'static str,
    runtime: &'static str,
    conversion: PropertyCoercion,
}

impl PropertyCoercionSpec {
    /// Creates a conversion from the authored property to its runtime property.
    pub const fn new(
        property: &'static str,
        runtime: &'static str,
        conversion: PropertyCoercion,
    ) -> Self {
        Self {
            property,
            runtime,
            conversion,
        }
    }

    /// Property spelling used in source.
    pub const fn property(&self) -> &'static str {
        self.property
    }

    /// Property spelling consumed by the runtime implementation.
    pub const fn runtime(&self) -> &'static str {
        self.runtime
    }

    /// Conversion from the authored domain to the runtime domain.
    pub const fn conversion(&self) -> PropertyCoercion {
        self.conversion
    }

    /// Targets a different runtime property.
    #[must_use]
    pub const fn with_runtime(mut self, runtime: &'static str) -> Self {
        self.runtime = runtime;
        self
    }
}

/// Optional refinements to a registered payload port's write domain.
/// A RowKey port uses `PortKind::Value` for its runtime representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortDomainSpec {
    port: &'static str,
    row_key: bool,
    integer_prop: Option<&'static str>,
    nullable_prop: Option<&'static str>,
}

impl PortDomainSpec {
    /// Creates a domain refinement for a port with no optional overrides.
    pub const fn new(port: &'static str) -> Self {
        Self {
            port,
            row_key: false,
            integer_prop: None,
            nullable_prop: None,
        }
    }

    /// Allows stable row-key values on this port.
    #[must_use]
    pub const fn with_row_key(mut self) -> Self {
        self.row_key = true;
        self
    }

    /// Uses the named property to choose the integer domain.
    #[must_use]
    pub const fn with_integer_prop(mut self, property: &'static str) -> Self {
        self.integer_prop = Some(property);
        self
    }

    /// Uses the named property to choose whether the port accepts null.
    #[must_use]
    pub const fn with_nullable_prop(mut self, property: &'static str) -> Self {
        self.nullable_prop = Some(property);
        self
    }

    /// Port whose accepted domain this entry refines.
    pub const fn port(&self) -> &'static str {
        self.port
    }

    /// Whether the port accepts stable collection keys.
    pub const fn row_key(&self) -> bool {
        self.row_key
    }

    /// Property that switches the port to an integer domain.
    pub const fn integer_prop(&self) -> Option<&'static str> {
        self.integer_prop
    }

    /// Property that permits null values on the port.
    pub const fn nullable_prop(&self) -> Option<&'static str> {
        self.nullable_prop
    }
}

/// Selects the owner of a virtual viewport before acquiring its adapter.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum VirtualSourcePolicy {
    #[default]
    /// The source must come from a registered virtual adapter.
    Adapter,
    /// An explicitly supplied slot (including an empty one) wins over a non-null
    /// list in the lexical scope. The adapter is used only when both are absent.
    SlotThenRows {
        /// Slot that holds the inline row values.
        slot: &'static str,
        /// Property defining the rows of the inline source.
        rows: &'static str,
    },
}

/// A static reset proof published by a controller registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetSpec {
    id: &'static str,
    revoke: &'static [&'static str],
    restore: &'static [&'static str],
}

impl ResetSpec {
    /// Declares the capabilities revoked and restored on replacement.
    pub const fn new(
        id: &'static str,
        revoke: &'static [&'static str],
        restore: &'static [&'static str],
    ) -> Self {
        Self {
            id,
            revoke,
            restore,
        }
    }

    /// Identifier of the reset contract in the descriptor.
    pub const fn id(&self) -> &'static str {
        self.id
    }

    /// Transient capabilities revoked when an occupant retires.
    pub const fn revoke(&self) -> &'static [&'static str] {
        self.revoke
    }

    /// State restored when a new occupant enters.
    pub const fn restore(&self) -> &'static [&'static str] {
        self.restore
    }

    /// Sets the capabilities to invalidate on retirement.
    #[must_use]
    pub const fn with_revoke(mut self, revoke: &'static [&'static str]) -> Self {
        self.revoke = revoke;
        self
    }

    /// Sets the state to restore on reuse.
    #[must_use]
    pub const fn with_restore(mut self, restore: &'static [&'static str]) -> Self {
        self.restore = restore;
        self
    }
}

/// The allowed parent of a part within its owning controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartPlacement {
    /// The part may appear anywhere under the control root.
    Descendant,
    /// Any descendant of the named part within the same controller.
    DescendantOf(&'static str),
    /// The part must be an immediate child of the control root.
    DirectChild,
    /// The controller itself or a direct child carrying the supplied part name.
    DirectChildOrChildOf(&'static str),
}

/// A named part's cardinality and placement within its owning controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartSpec {
    name: &'static str,
    min_count: usize,
    max_count: Option<usize>,
    required_when: Option<&'static str>,
    placement: PartPlacement,
    live_bindings: bool,
    paired_key: Option<&'static str>,
    role: PartRole,
    routes: &'static [&'static str],
}

impl PartSpec {
    /// Creates an optional descendant part.
    pub const fn new(name: &'static str) -> Self {
        Self::optional(name)
    }

    /// Creates an optional descendant part.
    pub const fn optional(name: &'static str) -> Self {
        Self::at_least(name, 0)
    }

    /// Creates a required descendant part.
    pub const fn required(name: &'static str) -> Self {
        Self::at_least(name, 1)
    }

    /// Creates a descendant part with the supplied minimum occurrence count.
    pub const fn at_least(name: &'static str, min_count: usize) -> Self {
        Self {
            name,
            min_count,
            max_count: None,
            required_when: None,
            placement: PartPlacement::Descendant,
            live_bindings: false,
            paired_key: None,
            role: PartRole::Primary,
            routes: &[],
        }
    }

    /// Requires the part when the named companion part is present.
    pub const fn required_with(name: &'static str, companion: &'static str) -> Self {
        Self::required(name).with_required_when(Some(companion))
    }

    /// Restricts where the part may be authored.
    #[must_use]
    pub const fn with_placement(mut self, placement: PartPlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Sets the greatest allowed number of matching parts.
    #[must_use]
    pub const fn with_max_count(mut self, max_count: usize) -> Self {
        self.max_count = Some(max_count);
        self
    }

    /// Maintains bindings for a hidden part whose values are read by its controller.
    #[must_use]
    pub const fn with_live_bindings(mut self) -> Self {
        self.live_bindings = true;
        self
    }

    /// Requires a matching logical key on the named counterpart part.
    #[must_use]
    pub const fn with_paired_key(mut self, counterpart: &'static str) -> Self {
        self.paired_key = Some(counterpart);
        self
    }

    /// Sets the controller attachment role of the part.
    #[must_use]
    pub const fn with_role(mut self, role: PartRole) -> Self {
        self.role = role;
        self
    }

    /// Defines the secondary routes the part may own.
    #[must_use]
    pub const fn with_routes(mut self, routes: &'static [&'static str]) -> Self {
        self.routes = routes;
        self
    }

    /// Stable authored part name.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Minimum number of live parts.
    pub const fn min_count(&self) -> usize {
        self.min_count
    }

    /// Sets the minimum number of matching parts.
    #[must_use]
    pub const fn with_min_count(mut self, min_count: usize) -> Self {
        self.min_count = min_count;
        self
    }

    /// Maximum number of live parts, if bounded.
    pub const fn max_count(&self) -> Option<usize> {
        self.max_count
    }

    /// Property enabling the minimum cardinality requirement.
    pub const fn required_when(&self) -> Option<&'static str> {
        self.required_when
    }

    /// Enables the minimum count only when the named companion part is present.
    #[must_use]
    pub const fn with_required_when(mut self, required_when: Option<&'static str>) -> Self {
        self.required_when = required_when;
        self
    }

    /// Required containment relative to the owning control.
    pub const fn placement(&self) -> PartPlacement {
        self.placement
    }

    /// Whether the part can carry live bindings.
    pub const fn live_bindings(&self) -> bool {
        self.live_bindings
    }

    /// Other part whose occurrence must share the same logical key.
    pub const fn paired_key(&self) -> Option<&'static str> {
        self.paired_key
    }

    /// Interaction attachment role of this part.
    pub const fn role(&self) -> PartRole {
        self.role
    }

    /// Secondary routes this part may claim.
    pub const fn routes(&self) -> &'static [&'static str] {
        self.routes
    }
}

/// A rejected control anatomy, reported before the candidate reaches the retained tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlAttachError {
    tag: &'static str,
    part: &'static str,
    span: crate::SourceSpan,
    kind: ControlAttachErrorKind,
}

impl ControlAttachError {
    /// Records an attachment failure at the supplied source span.
    pub const fn new(
        tag: &'static str,
        part: &'static str,
        span: crate::SourceSpan,
        kind: ControlAttachErrorKind,
    ) -> Self {
        Self {
            tag,
            part,
            span,
            kind,
        }
    }

    /// Tag of the controller that could not attach.
    pub const fn tag(&self) -> &'static str {
        self.tag
    }

    /// Name of the part involved in the failure.
    pub const fn part(&self) -> &'static str {
        self.part
    }

    /// Source location associated with the invalid attachment.
    pub const fn span(&self) -> crate::SourceSpan {
        self.span
    }

    /// Structured explanation of the failed attachment.
    pub const fn kind(&self) -> ControlAttachErrorKind {
        self.kind
    }

    /// Reports this failure at a different source location.
    #[must_use]
    pub const fn with_span(mut self, span: crate::SourceSpan) -> Self {
        self.span = span;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// A tagged controller attachment requirement was not met.
pub enum ControlAttachErrorKind {
    /// Too few live parts satisfy the contract.
    Missing {
        /// Minimum required count.
        minimum: usize,
        /// Number of matching parts.
        actual: usize,
    },
    /// Too many live parts satisfy the contract.
    Duplicate {
        /// Maximum permitted count.
        maximum: usize,
        /// Number of matching parts.
        actual: usize,
    },
    /// The part is outside its required containment boundary.
    Misplaced(PartPlacement),
    /// A keyed part has no counterpart with the same logical key.
    UnmatchedKey {
        /// Part that requires a matching counterpart.
        part: &'static str,
    },
    /// The same logical key was assigned to multiple instances of a part.
    DuplicateKey,
    /// Two controllers claim the same projection or primary authority.
    ProjectionConflict {
        /// Tag of the other controller claiming the target.
        controller: &'static str,
    },
}

impl std::fmt::Display for ControlAttachError {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            tag, part, kind, ..
        } = *self;
        match kind {
            ControlAttachErrorKind::DuplicateKey => {
                write!(output, "`{tag}` has a duplicate key on part `{part}`")
            }
            ControlAttachErrorKind::UnmatchedKey { part: source } => write!(
                output,
                "`{tag}` part `{source}` has an unmatched key (expected part `{part}`)",
            ),
            ControlAttachErrorKind::ProjectionConflict { controller } => {
                write!(
                    output,
                    "controller `{controller}` cannot also project as part `{part}` of `{tag}`"
                )
            }
            ControlAttachErrorKind::Missing { minimum: 1, .. } => {
                write!(output, "`{tag}` requires part `{part}`")
            }
            ControlAttachErrorKind::Missing { minimum, .. } => {
                write!(output, "`{tag}` requires at least {minimum} `{part}` parts")
            }
            ControlAttachErrorKind::Duplicate { maximum, actual } => write!(
                output,
                "`{tag}` allows at most {maximum} `{part}` parts, found {actual}"
            ),
            ControlAttachErrorKind::Misplaced(PartPlacement::DescendantOf(parent)) => {
                write!(
                    output,
                    "part `{part}` must be inside the `{parent}` part of `{tag}`"
                )
            }
            ControlAttachErrorKind::Misplaced(placement) => {
                write!(output, "part `{part}` must be a direct child of `{tag}`")?;
                if let PartPlacement::DirectChildOrChildOf(parent) = placement {
                    write!(output, " or its `{parent}` part")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ControlAttachError {}

use PropType::*;

// The host also exposes low-level properties (including physical overrides)
// that have no authored counterpart. Only those need a local kind.
const fn intrinsic_kind(prop: fret_loader::schema::BuiltinProp) -> PropType {
    use fret_loader::schema::PropertyDomain as D;
    match prop.domain() {
        D::Length | D::NonPercentLength | D::Insets | D::Size => Length,
        D::Color | D::Paint => Color,
        D::Int | D::Number | D::Opacity => Scalar,
        D::String => Text,
        D::Bool => Bool,
        D::AssetIcon | D::AssetImage => Asset,
        D::Radius | D::Ratio | D::RatioScale | D::Angle | D::Duration | D::U64 => Scalar,
        D::Tolerance | D::UpperBound => Length,
        D::Keyword | D::Cursor | D::Key | D::RichText | D::References => Text,
        D::Toggle => Bool,
        D::Gradient
        | D::Record
        | D::Tracks
        | D::Shadows
        | D::TextStyle
        | D::Skin
        | D::Contextual => Any,
    }
}
macro_rules! general_properties {
    (@kind $kind:expr, $id:ident) => { intrinsic_kind(fret_loader::schema::BuiltinProp::$id) };
    (@kind $kind:expr) => { $kind };
    ($($kind:expr => [$($name:literal $(=> $id:ident)?),+ $(,)?]),+ $(,)?) => {
        /// Properties that may be used with any authored tag.
        pub const GENERAL_PROPS: &[PropSpec] = &[$($(PropSpec::new($name, general_properties!(@kind $kind $(,$id)?))),+),+];

        fn general_kind(name: &str) -> Option<PropType> {
            match name {
                $($($name => Some(general_properties!(@kind $kind $(,$id)?)),)+)+
                _ => None,
            }
        }
    };
}

general_properties! {
    Any => ["arg", "focus-scope", "nav-trap", "aspect-ratio", "drag-handle", "drop-kinds",
        "grid-column", "grid-row", "grid-auto-columns", "grid-auto-rows", "transform-origin"],
    Bool => [
        "aria-busy" => AriaBusy,
        "aria-expanded" => AriaExpanded,
        "aria-hidden" => AriaHidden,
        "aria-invalid" => AriaInvalid,
        "aria-pressed" => AriaPressed,
        "aria-required" => AriaRequired,
        "autofocus" => Autofocus,
        "block-shortcuts",
        "checked" => Checked,
        "click-through-dismiss",
        "clip-children",
        "disabled" => Disabled,
        "dismiss-on-backdrop" => DismissOnBackdrop,
        "dismiss-on-blur" => DismissOnBlur,
        "dismiss-on-escape" => DismissOnEscape,
        "dismiss-on-wheel" => DismissOnWheel,
        "draggable" => Draggable,
        "drop-allow-ui-descendant" => DropAllowUiDescendant,
        "focusable",
        "hide-when-detached",
        "interactive-tooltip",
        "isolate-layer",
        "mirror-rtl" => MirrorRtl,
        "open" => Open,
        "read-only" => ReadOnly,
        "safe-corridor" => SafeCorridor,
        "secret",
        "selected" => Selected,
        "sloppy-outside-press",
        "stop-propagation" => StopPropagation,
        "stop-scroll",
        "trap-pointer",
        "wrap",
        "when",
        "closable" => Closable,
        "dirty" => Dirty,
        "expanded" => Expanded,
    ],
    Text => [
        "anchor",
        "aria-errormessage",
        "aria-keyshortcuts" => AriaKeyshortcuts,
        "aria-label" => AriaLabel,
        "aria-valuetext" => AriaValuetext,
        "box-shadow",
        "class",
        "clear-text",
        "clip-path",
        "described-by",
        "drag-preview",
        "fallback",
        "filter" => Filter,
        "font-family" => FontFamily,
        "font-features",
        "font-style",
        "font-variations",
        "forward-focus",
        "gradient",
        "grid-template-columns",
        "grid-template-rows",
        "id",
        "item-key",
        "key",
        "key-context",
        "label" => Label,
        "labelled-by",
        "locale" => Lang,
        "nav-down",
        "nav-left",
        "nav-right",
        "nav-up",
        "nav-up-left",
        "nav-up-right",
        "nav-down-left",
        "nav-down-right",
        "on-drag-start",
        "on-drag-end",
        "on-drag-cancel",
        "on-drop",
        "part",
        "placement",
        "placement-size",
        "placeholder" => Placeholder,
        "return-focus",
        "test-id" => TestId,
        "text-decoration",
        "text-effect" => TextEffect,
        "theme",
        "tooltip",
        "value",
        "visual-from",
    ],
    Color => [
        "background" => Bg,
        "border-color" => BorderColor,
        "caret-color" => CaretColor,
        "gradient-end",
        "gradient-start",
        "inset-shadow-color",
        "placeholder-color" => PlaceholderColor,
        "ring-color",
        "scrim-color",
        "selection-color" => SelectionColor,
        "shadow-color",
        "text-color" => Color,
        "text-decoration-color",
        "text-shadow-color",
        "text-stroke-color",
        "tint" => Tint,
    ],
    Length => [
        "column-gap" => ColumnGap,
        "flex-basis",
        "font-size" => FontSize,
        "gap" => Gap,
        "height" => H,
        "hit-slop" => HitSlop,
        "inset" => Inset,
        "inset-bottom" => InsetBottom,
        "inset-end" => InsetEnd,
        "inset-left",
        "inset-right",
        "inset-start" => InsetStart,
        "inset-top" => InsetTop,
        "inset-x",
        "inset-y",
        "letter-spacing" => LetterSpacing,
        "line-height",
        "margin" => Margin,
        "margin-bottom" => MarginBottom,
        "margin-end" => MarginEnd,
        "margin-left",
        "margin-right",
        "margin-start" => MarginStart,
        "margin-top" => MarginTop,
        "margin-x" => MarginX,
        "margin-y" => MarginY,
        "max-height",
        "max-width",
        "min-height",
        "min-width",
        "backdrop-blur" => BackdropBlur,
        "placement-inset",
        "padding" => Pad,
        "padding-bottom" => PadBottom,
        "padding-end" => PadEnd,
        "padding-left",
        "padding-right",
        "padding-start" => PadStart,
        "padding-top" => PadTop,
        "padding-x" => PadX,
        "padding-y" => PadY,
        "row-gap" => RowGap,
        "width" => W,
        "word-spacing",
    ],
    Scalar => [
        "animation-delay",
        "aria-valuenow" => AriaValuenow,
        "backdrop-saturation" => BackdropSaturation,
        "border-bottom-width",
        "border-end-width",
        "border-left-width",
        "border-right-width",
        "border-start-width",
        "border-top-width",
        "border-width",
        "flex-grow",
        "flex-shrink",
        "font-weight" => FontWeight,
        "font-width",
        "gradient-angle",
        "hud-scale" => HudScale,
        "inset-shadow-blur",
        "inset-shadow-offset-x",
        "inset-shadow-offset-y",
        "inset-shadow-spread",
        "layout-transition",
        "max-lines" => MaxLines,
        "opacity" => Opacity,
        "origin-x" => OriginX,
        "origin-y" => OriginY,
        "perspective",
        "radius",
        "radius-bottom-end",
        "radius-bottom-left",
        "radius-bottom-right",
        "radius-bottom-start",
        "radius-end",
        "radius-start",
        "radius-top-end",
        "radius-top-left",
        "radius-top-right",
        "radius-top-start",
        "reveal-height",
        "reveal-width",
        "ring-offset",
        "ring-width",
        "rotate-x",
        "rotate-y",
        "rotation",
        "scale-x" => ScaleX,
        "scale-y" => ScaleY,
        "shadow-blur",
        "shadow-offset-x",
        "shadow-offset-y",
        "shadow-spread",
        "skew-x",
        "skew-y",
        "tab-index" => TabIndex,
        "text-decoration-thickness",
        "text-shadow-offset-x",
        "text-shadow-offset-y",
        "text-stroke-width",
        "text-underline-offset",
        "translate-x",
        "translate-y",
        "translate-z",
        "visible-ratio" => VisibleRatio,
        "z-index" => ZIndex,
    ],
    Value(ValueKind::Vec2) => ["placement-point", "shadow-offset"],
    Value(ValueKind::I64) => ["vertex-count", "drag-kind", "visible-chars"],
    Asset => [
        "font",
        "font-src",
        "image" => Image,
        "material",
        "src" => Src,
    ],
    Enum(&["start", "center", "end", "stretch", "baseline"]) => ["align-items"],
    Enum(&["auto", "start", "center", "end", "stretch", "baseline"]) => ["align-self", "justify-self", "justify-items"],
    Enum(&["auto", "start", "center", "end", "stretch", "space-between", "space-around", "space-evenly"]) => ["align-content"],
    Enum(&["off", "polite", "assertive"]) => ["aria-live"],
    Enum(&["horizontal", "vertical"]) => ["aria-orientation"],
    Enum(&["none", "ascending", "descending", "other"]) => ["aria-sort"],
    Enum(&["false", "true", "page", "step", "location", "date", "time"]) => ["aria-current"],
    Enum(&["border-box", "padding-box"]) => ["background-clip"],
    Enum(&["src-over", "multiply", "screen", "additive", "darken", "lighten", "subtract", "dst-in"]) => ["blend-mode"],
    Enum(&["solid", "dashed"]) => ["border-style"],
    Enum(&["change", "blur", "enter"]) => ["commit"],
    Enum(fret_core::input::CursorIcon::AUTHORED_NAMES) => ["cursor"],
    Enum(&["inherit", "ltr", "rtl"]) => ["direction"],
    Enum(&["none", "flex", "grid", "grid-lanes", "contents"]) => ["display"],
    Enum(&["none", "click", "all", "accessibility"]) => ["focus-mode"],
    Enum(&["row", "row-reverse", "column", "column-reverse"]) => ["flex-direction"],
    Enum(&["wrap", "nowrap", "wrap-reverse", "balance", "balance-reverse"]) => ["flex-wrap"],
    Enum(&["row", "column", "row dense", "column dense"]) => ["grid-auto-flow"],
    Enum(&["normal", "tabular"]) => ["font-variant-numeric"],
    Enum(&["start", "center", "end", "stretch", "space-between", "space-around", "space-evenly"]) => ["justify-content"],
    Enum(&["persistent", "popover", "hover-card", "menu", "modal", "tooltip"]) => ["layer"],
    Enum(&["normal", "anywhere", "break-word"]) => ["overflow-wrap"],
    Enum(&["auto", "contain"]) => ["overscroll-behavior"],
    Enum(fret_core::input::TouchAction::AUTHORED_NAMES) => ["touch-action"],
    Enum(&["pass", "stop", "stop-scroll", "ignore-self", "ignore-tree"]) => ["pointer-filter"],
    Enum(&["relative", "absolute", "sticky"]) => ["position"],
    Enum(fret_core::semantics::SemanticsRole::AUTHORED_NAMES) => ["role"],
    Enum(&["auto", "none"]) => ["overflow-anchor"],
    Enum(&["auto", "always", "never", "reserve"]) => ["scroll-mode"],
    Enum(&["move", "copy", "link"]) => ["drag-effect"],
    Enum(&["inside", "horizontal", "vertical", "vertical-split", "vertical-inset"]) => ["drop-zones"],
    Enum(&["vertical", "horizontal", "both"]) => ["scroll-axis"],
    Enum(&["start", "end", "left", "right", "center", "justify"]) => ["text-align"],
    Enum(&["auto", "none", "cap-alphabetic", "cap-baseline"]) => ["text-box-trim"],
    Enum(&["solid", "wavy", "dotted", "dashed"]) => ["text-decoration-style"],
    Enum(&["ltr", "rtl", "auto", "inherit"]) => ["text-direction"],
    Enum(&["clip", "ellipsis", "middle-ellipsis"]) => ["text-overflow"],
    Enum(&["top", "center", "bottom"]) => ["vertical-align"],
    Enum(&["after-shaping", "before-shaping"]) => ["visible-chars-mode"],
    Enum(&["normal", "nowrap", "pre", "pre-wrap", "pre-line"]) => ["white-space"],
    Enum(&["normal", "break-all", "keep-all"]) => ["word-break"],
}

pub(crate) const TEXT_INPUT_PROPS: &[PropSpec] = &[
    PropSpec::new("multiline", Bool),
    PropSpec::new("primary-enter-submit", Bool),
    PropSpec::new("clear-on-escape", Bool),
    PropSpec::new("select-all-on-focus", Bool),
    PropSpec::new("deselect-on-focus-loss", Bool),
    PropSpec::new("middle-mouse-paste", Bool),
    PropSpec::new("max-length", Value(ValueKind::I64)),
    PropSpec::new("caret-blink-ms", Value(ValueKind::I64)),
    PropSpec::new(
        "input-mode",
        Enum(fret_core::text::InputMode::AUTHORED_NAMES),
    ),
    PropSpec::new(
        "enter-key-hint",
        Enum(fret_core::text::EnterKeyHint::AUTHORED_NAMES),
    ),
    PropSpec::new(
        "ime-purpose",
        Enum(&[
            "normal", "password", "number", "decimal", "email", "url", "phone", "search",
        ]),
    ),
];
const TEXTURE_FIT: PropSpec = PropSpec::new("fit", Enum(&["fill", "contain", "cover"]));
const RENDER_SLOT_ID: PropSpec = PropSpec {
    name: "id",
    kind: Value(ValueKind::I64),
    required: true,
};
const AXIS_STRETCH: PropType = Enum(&["stretch", "tile", "tile-fit"]);
const FALLBACK_TEXTURE: PropSpec = PropSpec::new("fallback-texture", Asset);
const FALLBACK_COLOR: PropSpec = PropSpec::new("fallback-color", Color);
const SPRITE_PROPS: &[PropSpec] = &[
    PropSpec::new("texture", Asset),
    PropSpec::new("uv", Value(ValueKind::Vec4)),
    TEXTURE_FIT,
    FALLBACK_TEXTURE,
    FALLBACK_COLOR,
    PropSpec::new("nine-slice", Value(ValueKind::Vec4)),
    PropSpec::new("inset-scale", Scalar),
    PropSpec::new("nine-slice-x", AXIS_STRETCH),
    PropSpec::new("nine-slice-y", AXIS_STRETCH),
    PropSpec::new("omit-center", Bool),
    PropSpec::new("radial-fill", Scalar),
    PropSpec::new("radial-start-angle", Scalar),
    PropSpec::new("radial-clockwise", Bool),
];

/// Tags implemented by `fret-data` and `fret-core` without a widget registry.
pub const BUILTIN_TAGS: &[TagSpec] = &[
    TagSpec::new("box", &[]).with_root_part(PartRole::Primary, &["context"]),
    TagSpec::new("row", &[]),
    TagSpec::new("col", &[]),
    TagSpec::new("grid", &[]),
    TagSpec::new("grid_lanes", &[]),
    TagSpec::new("spacer", &[]),
    TagSpec::new("scroll_view", &[]).with_sandbox_tag(SandboxTags::BOX),
    TagSpec::new("scroll-view", &[]).with_sandbox_tag(SandboxTags::BOX),
    TagSpec::new("host_slot", &[])
        .with_sandbox_tag(SandboxTags::NONE)
        .with_properties(&[PropSpec {
            name: "key",
            kind: Text,
            required: true,
        }]),
    TagSpec::new("button", &[])
        .with_root_part(PartRole::Primary, &["context"])
        .with_default_semantics(|| SemanticsNode::new(SemanticsRole::Button))
        .with_sandbox_tag(SandboxTags::TEXT),
    TagSpec::new("text", &[])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(&[PropSpec::new("selectable", Bool)]),
    TagSpec::new("rich_text", &[])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(&[PropSpec::new("value", Any)]),
    TagSpec::new("text_input", &[])
        .with_root_part(PartRole::Primary, &["context"])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(TEXT_INPUT_PROPS)
        .with_value_events(&[("change", "String")]),
    TagSpec::new("text-input", &[])
        .with_root_part(PartRole::Primary, &["context"])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(TEXT_INPUT_PROPS)
        .with_value_events(&[("change", "String")]),
    TagSpec::new("text_area", &[])
        .with_root_part(PartRole::Primary, &["context"])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(TEXT_INPUT_PROPS)
        .with_value_events(&[("change", "String")]),
    TagSpec::new("text-area", &[])
        .with_root_part(PartRole::Primary, &["context"])
        .with_sandbox_tag(SandboxTags::TEXT)
        .with_properties(TEXT_INPUT_PROPS)
        .with_value_events(&[("change", "String")]),
    TagSpec::new("sprite", &[])
        .with_sandbox_tag(SandboxTags::SPRITE)
        .with_properties(SPRITE_PROPS),
    TagSpec::new("nine_slice", &[])
        .with_sandbox_tag(SandboxTags::SPRITE)
        .with_properties(SPRITE_PROPS),
    TagSpec::new("viewport", &[])
        .with_sandbox_tag(SandboxTags::VIEWPORT)
        .with_properties(&[
            PropSpec::new("texture", Asset),
            PropSpec::new("uv", Value(ValueKind::Vec4)),
            PropSpec::new("interactive", Bool),
            PropSpec::new("stretch-shrink", Scalar),
            TEXTURE_FIT,
            FALLBACK_TEXTURE,
            FALLBACK_COLOR,
        ]),
    TagSpec::new("render-slot", &[])
        .with_sandbox_tag(SandboxTags::NONE)
        .with_properties(&[RENDER_SLOT_ID]),
    TagSpec::new("icon", &[])
        .with_sandbox_tag(SandboxTags::SPRITE)
        .with_properties(&[
            PropSpec::new("icon-path", Text),
            PropSpec::new("view-box", Text),
            PropSpec::new("stroke-width", Scalar),
            PropSpec::new("fill-rule", Enum(&["evenodd", "nonzero"])),
            PropSpec::new("stroke-linecap", Enum(&["butt", "round", "square"])),
            PropSpec::new("stroke-linejoin", Enum(&["miter", "round", "bevel"])),
        ]),
    TagSpec::new("custom", &[]).with_sandbox_tag(SandboxTags::CUSTOM),
];

pub(crate) fn builtin_tag(tag: &str) -> Option<&'static TagSpec> {
    BUILTIN_TAGS.iter().find(|spec| spec.tag == tag)
}

/// Properties with a variable suffix. Material parameters require aligned byte offsets.
pub const PATTERNED_PROPS: &[PropSpec] = &[
    PropSpec::new("class:*", Bool),
    PropSpec::new("context-slot:*", Any),
    PropSpec::new("on-*", Text),
    PropSpec::new("cue-*", Asset),
    PropSpec::new("material-param.float.*", Scalar),
    PropSpec::new("material-param.vec4.*", Value(ValueKind::Vec4)),
];

pub(crate) fn context_slot_key(name: &str) -> Option<&str> {
    name.strip_prefix("context-slot:")
        .filter(|key| !key.is_empty() && !key.chars().any(char::is_whitespace))
}

/// Returns the kind of an authored property, including registered extension properties.
/// An empty tag looks up properties shared by possible matches of a class or part selector.
pub fn property_kind(tag: &str, name: &str, registered: &[TagSpec]) -> Option<PropType> {
    let name = canonical_property(tag, name);
    if tag == "host_slot" && name == "id" {
        return None;
    }
    if material::UniformField::from_key(name).is_some() {
        return Some(Any);
    }
    if tag.is_empty() {
        return general_kind(name)
            .or_else(|| tag_property_kind(BUILTIN_TAGS, tag, name))
            .or_else(|| tag_property_kind(registered, tag, name))
            .or_else(|| (name == "text").then_some(Text))
            .or_else(|| patterned_kind(name));
    }
    tag_property_kind(registered, tag, name)
        .or_else(|| {
            (tag == "render-slot" && name == RENDER_SLOT_ID.name).then_some(RENDER_SLOT_ID.kind)
        })
        .or_else(|| general_kind(name))
        .or_else(|| tag_property_kind(BUILTIN_TAGS, tag, name))
        .or_else(|| patterned_kind(name))
}

fn tag_property_kind(tags: &[TagSpec], tag: &str, name: &str) -> Option<PropType> {
    if tag.is_empty() {
        return tags
            .iter()
            .find_map(|spec| spec.authored_property_kind(name));
    }
    registered_tag(tags, tag)?.authored_property_kind(name)
}

pub(crate) fn registered_tag<'a>(tags: &'a [TagSpec], name: &str) -> Option<&'a TagSpec> {
    let mut matches = tags.iter().filter(|spec| spec.matches_name(name));
    let first = matches.next()?;
    matches.all(|spec| spec.same_id(first)).then_some(first)
}

fn patterned_kind(name: &str) -> Option<PropType> {
    let spec = PATTERNED_PROPS.iter().find(|spec| {
        name.strip_prefix(spec.name.trim_end_matches('*'))
            .is_some_and(|suffix| !suffix.is_empty())
    })?;
    (!name.starts_with("material-param.") || MaterialParam::from_name(name).is_some())
        .then_some(())?;
    (!name.starts_with("context-slot:") || context_slot_key(name).is_some()).then_some(spec.kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The resolved domain and optional edge expansion of one property.
pub struct PropSchema<'a> {
    name: &'a str,
    kind: PropType,
    edge: Option<(&'a str, &'static [&'static str; 6])>,
}

impl<'a> PropSchema<'a> {
    /// Creates a resolved property without an edge expansion.
    pub const fn new(name: &'a str, kind: PropType) -> Self {
        Self {
            name,
            kind,
            edge: None,
        }
    }

    /// Looks up the canonical domain and edge expansion for a property on a tag.
    pub fn lookup(tag: &str, name: &'a str) -> Self {
        let name = canonical_property(tag, name);
        let edge = edges(name);
        let kind = match name {
            "duration" | "delay" => Scalar,
            "text" | "item" | "haptic" => Text,
            _ => property_kind(tag, name, &[])
                .or_else(|| tag_property_kind(BUILTIN_TAGS, "", name))
                .unwrap_or(Any),
        };
        Self::new(name, kind).with_edge(edge)
    }

    /// Canonical name used after resolving aliases.
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// Domain admitted by this property.
    pub const fn kind(&self) -> PropType {
        self.kind
    }

    /// Physical edge and logical alternatives for an edge shorthand.
    pub const fn edge(&self) -> Option<(&'a str, &'static [&'static str; 6])> {
        self.edge
    }

    /// Associates the physical edge with its logical alternatives.
    #[must_use]
    pub const fn with_edge(mut self, edge: Option<(&'a str, &'static [&'static str; 6])>) -> Self {
        self.edge = edge;
        self
    }
}

pub(crate) const READ_ONLY_PROPERTY: &str = "read-only";

/// Returns the property name used by the cascade and write bindings.
pub fn canonical_property<'a>(tag: &str, name: &'a str) -> &'a str {
    match name.strip_prefix("bind:").unwrap_or(name) {
        "bg" => "background",
        "color" => "text-color",
        "align" => "align-items",
        "text" | "label" if is_text_tag(tag) => "value",
        "value" | "path" if tag == "icon" => "icon-path",
        "atlas" => "texture",
        "color-matrix" => "filter",
        "focusable" => "focus-mode",
        "read_only" | "readonly" => READ_ONLY_PROPERTY,
        name => name,
    }
}

/// Authored aliases that resolve to a property on the supplied tag.
pub fn property_aliases<'a>(
    tag: &'a str,
    canonical: &'a str,
) -> impl Iterator<Item = &'static str> + 'a {
    [
        "bg",
        "color",
        "align",
        "text",
        "label",
        "value",
        "path",
        "atlas",
        "focusable",
        "color-matrix",
        "readonly",
    ]
    .into_iter()
    .filter(move |&alias| alias != canonical && canonical_property(tag, alias) == canonical)
}

pub(crate) fn is_text_tag(tag: &str) -> bool {
    matches!(
        tag,
        "text" | "rich_text" | "button" | "text_input" | "text-input" | "text_area" | "text-area"
    )
}

macro_rules! edge_groups {
    ($group:expr; $($part:literal),+) => {
        match $group {
            "padding" => &[$(concat!("padding-", $part)),+],
            "margin" => &[$(concat!("margin-", $part)),+],
            "inset" => &[$(concat!("inset-", $part)),+],
            _ => return None,
        }
    };
}

pub(crate) fn edge_group(name: &str) -> Option<(&str, &'static [&'static str; 6])> {
    let group = name.split_once('-').map_or(name, |(group, _)| group);
    Some((
        group,
        edge_groups!(group; "start", "end", "top", "bottom", "left", "right"),
    ))
}

pub(crate) fn edges(name: &str) -> Option<(&str, &'static [&'static str; 6])> {
    edge_group(name).filter(|(group, sides)| {
        name == *group || sides.contains(&name) || edge_axis(name).is_some()
    })
}

fn edge_axis(name: &str) -> Option<bool> {
    match name {
        "padding-x" | "margin-x" | "inset-x" => Some(true),
        "padding-y" | "margin-y" | "inset-y" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod plan85_schema_tests {
    use super::descriptor::PropertyEffect;
    use super::*;
    use fret_core::{
        DirtyFlags, NodeKind, NodeStyle, UiTree, UiValue,
        text::{TextDecorationLine, TextDecorationStyle},
    };
    use fret_render::Color;

    #[test]
    fn text_decoration_style_is_registered_in_schema_effective_paint_and_applies_to_tree() {
        let kind = property_kind("text", "text-decoration-style", &[])
            .expect("text-decoration-style must be registered in schema");
        assert_eq!(kind, PropType::Enum(&["solid", "wavy", "dotted", "dashed"]));
        let (effects, groups) = effective::property_effects("text", "text-decoration-style");
        assert!(effects.contains(&PropertyEffect::Paint));
        assert!(!effects.contains(&PropertyEffect::Layout));
        assert!(!groups.is_empty());

        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("decorated via property".into()),
            NodeStyle::default().with(|s| s.text_color = Color::WHITE),
        );
        tree.clear_dirty();
        assert!(
            tree.node_mut(node)
                .unwrap()
                .apply_property("text-decoration", &UiValue::from("underline"))
        );
        assert!(
            tree.node_mut(node)
                .unwrap()
                .apply_property("text-decoration-style", &UiValue::from("wavy"))
        );
        let ts = tree.text_style(node).expect("text style applied");
        assert_eq!(ts.decoration.line, TextDecorationLine::UNDERLINE);
        assert_eq!(ts.decoration.style, TextDecorationStyle::Wavy);
        assert!(tree.dirty_flags(node).contains(DirtyFlags::PAINT));
    }
}
