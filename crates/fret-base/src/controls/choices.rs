use crate::controls::props::{TypedProps, value_props};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, EditPhase, EventKind, FocusMode, InputEvent, InputRoutePolicy,
    KeyCode, KeyStroke, NodeId, OccupantId, PointerButton, PointerId, PseudoState as P, SeatId,
    SeatStamp, SelectionCore, SelectionDelta, UiTree,
    behaviors::{FocusScope, Interaction, SelectionMode},
    input::{
        ArenaCandidateId, CandidateState, ControlKeys, CueTrigger, DragAxis, GamepadAxis,
        GestureCollector, GestureId, GestureRegistration, GestureSpec, InputDeviceId, NavDirection,
        OwnerStamp, PhysicalKey, SequencePhase,
    },
    semantics::{Orientation, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue,
    frame::SettlementOutcome,
    schema::{PartId, PartPlacement, PropSpec, PropType},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{
    BaseRuntime, PointerContact, collection::sync_selection_readback, input::RoutedInput,
    next_roving, roving_keys, within,
};
use crate::{
    ControlEvent, ControlId, ControlInput, ControlKind, ControlPartSpec, ControlPortSpec,
    ControlProjector, ControlSpec, ControlState, DraftPhase, EditKey, EditOrigin, EditProposal,
    PartCardinality as Count, PortDelta, PortKind, RowKey,
    controls::{Behavior, pointer_lease::KeyPressLease},
    logical_axis::{drag_sign, is_rtl},
    pending_intent::DeferredActivations,
    projector::{Projection, activatable, activation},
    registry::{INDICATOR, ITEM, TRIGGER, action_port, project, schema_parts, value_ports},
};

const PRESS: &str = "press";
const TRIGGER_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(TRIGGER.0, Count::One)];
const BUTTON_PARTS: [ControlPartSpec; 1] =
    [ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne).with_routes(&["context"])];
const HOLD_FILL: PartId = PartId("hold_fill");
const HOLD_READY: PartId = PartId("hold_ready");
const HOLD_PARTS: [ControlPartSpec; 3] = [
    TRIGGER_PARTS[0].with_routes(&["context"]),
    ControlPartSpec::new(HOLD_FILL.0, Count::ZeroOrOne),
    ControlPartSpec::new(HOLD_READY.0, Count::ZeroOrOne),
];
const ITEM_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(ITEM.0, Count::OneOrMore)];
const TRACK: PartId = PartId("track");
const THUMB: PartId = PartId("thumb");
const GLYPH: PartId = PartId("glyph");
const DOT: PartId = PartId("dot");
const SWITCH_PARTS: [ControlPartSpec; 3] = [
    TRIGGER_PARTS[0],
    ControlPartSpec::new(TRACK.0, Count::ZeroOrOne),
    ControlPartSpec::new(THUMB.0, Count::ZeroOrOne),
];
const CHECK_PARTS: [ControlPartSpec; 3] = [
    TRIGGER_PARTS[0],
    ControlPartSpec::new(INDICATOR.0, Count::ZeroOrOne),
    ControlPartSpec::new(GLYPH.0, Count::ZeroOrMore),
];
const RADIO_PARTS: [ControlPartSpec; 3] = [
    ITEM_PARTS[0],
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(INDICATOR.0, Count::ZeroOrMore)
    },
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(DOT.0, Count::ZeroOrMore)
    },
];
const CHECK_GROUP_PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(ITEM.0, Count::OneOrMore),
];
const STATUS: &[&str] = &["data-state", "data-invalid", "data-disabled"];
const PRESSED_STATUS: &[&str] = &[
    "data-state",
    "data-invalid",
    "data-disabled",
    "data-pressed",
];
const MARK_STATE: &[&str] = &["data-state"];
const GROUP_STATUS: &[&str] = &[
    "data-orientation",
    "data-invalid",
    "data-disabled",
    "data-duplicate-item-key",
];
const HOLD_STATUS: &[&str] = &[
    "data-state",
    "data-progress",
    "data-active",
    "data-disabled",
    "data-loading",
];
const ORIENTATION: PropSpec = PropSpec::new(
    "orientation",
    PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
);
const ENTER: PropSpec = PropSpec::new("enter-activates", PropType::Bool);
const LOADING: PropSpec = PropSpec::new("loading", PropType::Bool);
const BUTTON_STATUS: &[&str] = &[
    "data-state",
    "data-invalid",
    "data-disabled",
    "data-loading",
];
const CHECKED: P = P::CHECKED.union(P::INDETERMINATE).union(P::INVALID);
const ON_OFF: P = P::CHECKED.union(P::INVALID);
const BOOL: ControlPortSpec = ControlPortSpec::value(PortKind::Bool);
const VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Value);

pub(crate) const BUTTON: ControlSpec = ControlSpec {
    tag: "base_button",
    kind: ControlKind::Button,
    sandbox_tag: SandboxTags::BOX,
    parts: &BUTTON_PARTS,
    ports: &[action_port(PRESS)],
    schema_parts: &schema_parts(BUTTON_PARTS),
    properties: &[
        LOADING,
        PropSpec::new("arg", PropType::Any),
        PropSpec::new("cue-asset", PropType::Asset),
        PropSpec::new(
            "cue-haptic",
            PropType::Enum(fret_data::runtime::controller_keywords::CUE_HAPTIC),
        ),
    ],
    projections: &[
        project(None, Role::Button, P::empty(), BUTTON_STATUS),
        project(Some(TRIGGER), Role::Button, P::empty(), BUTTON_STATUS),
    ],
    focus_owner: Some(TRIGGER),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: BUTTON_STATUS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::RESETTABLE,
};

pub(crate) const HOLD_BUTTON: ControlSpec = ControlSpec {
    tag: "hold_button",
    kind: ControlKind::HoldButton,
    parts: &HOLD_PARTS,
    schema_parts: &schema_parts(HOLD_PARTS),
    properties: &[
        LOADING,
        PropSpec::new("arg", PropType::Any),
        PropSpec::new("cue-asset", PropType::Asset),
        PropSpec::new(
            "cue-haptic",
            PropType::Enum(fret_data::runtime::controller_keywords::CUE_HAPTIC),
        ),
        PropSpec::new("hold-ms", PropType::Scalar),
        PropSpec::new("cancel-threshold", PropType::Scalar),
        PropSpec::new("decay-rate", PropType::Scalar),
        PropSpec::new("hold-key", PropType::Text),
    ],
    projections: &[
        project(None, Role::Box, P::empty(), HOLD_STATUS),
        project(Some(TRIGGER), Role::Button, P::CHECKED, HOLD_STATUS),
    ],
    visual_outputs: HOLD_STATUS,
    metadata: crate::spec::TagMetadata {
        coercions: &[
            fret_data::schema::PropertyCoercionSpec::new(
                "hold-duration",
                "hold-ms",
                fret_data::schema::PropertyCoercion::DurationToMs,
            ),
            fret_data::schema::PropertyCoercionSpec::new(
                "cancel-threshold",
                "cancel-threshold",
                fret_data::schema::PropertyCoercion::LengthPxToF64,
            ),
        ],
        ..crate::spec::TagMetadata::RESETTABLE
    },
    ..BUTTON
};

pub(crate) const SWITCH: ControlSpec = ControlSpec {
    tag: "switch",
    kind: ControlKind::Switch,
    ports: &value_ports(BOOL),
    parts: &SWITCH_PARTS,
    schema_parts: &schema_parts(SWITCH_PARTS),
    properties: &[value_props(BOOL)[0], value_props(BOOL)[1], ENTER],
    projections: &[
        project(None, Role::Box, ON_OFF, STATUS),
        project(Some(TRIGGER), Role::Switch, ON_OFF, STATUS),
        project(Some(TRACK), Role::Box, P::empty(), MARK_STATE),
        project(Some(THUMB), Role::Box, P::empty(), MARK_STATE),
    ],
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..BUTTON
};

pub(crate) const CHECKBOX: ControlSpec = ControlSpec {
    tag: "checkbox",
    kind: ControlKind::Checkbox,
    ports: &value_ports(VALUE),
    parts: &CHECK_PARTS,
    schema_parts: &schema_parts(CHECK_PARTS),
    properties: &value_props(VALUE),
    projections: &[
        project(None, Role::Box, CHECKED, STATUS),
        project(Some(TRIGGER), Role::CheckBox, CHECKED, STATUS),
        project(Some(INDICATOR), Role::Box, P::empty(), MARK_STATE),
        project(Some(GLYPH), Role::Box, P::empty(), MARK_STATE),
    ],
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..BUTTON
};

pub(crate) const CHECKBOX_GROUP: ControlSpec = ControlSpec {
    tag: "checkbox_group",
    kind: ControlKind::CheckboxGroup,
    parts: &CHECK_GROUP_PARTS,
    schema_parts: &schema_parts(CHECK_GROUP_PARTS),
    projections: &[
        project(None, Role::Group, P::INVALID, GROUP_STATUS),
        project(Some(TRIGGER), Role::CheckBox, CHECKED, STATUS),
        project(Some(ITEM), Role::CheckBox, CHECKED, STATUS),
    ],
    focus_owner: Some(ITEM),
    keyed_parts: &[ITEM],
    visual_outputs: GROUP_STATUS,
    metadata: crate::spec::TagMetadata::EMPTY,
    ..CHECKBOX
};

pub(crate) const RADIO_GROUP: ControlSpec = ControlSpec {
    tag: "radio_group",
    kind: ControlKind::RadioGroup,
    parts: &RADIO_PARTS,
    ports: &value_ports(VALUE),
    schema_parts: &schema_parts(RADIO_PARTS),
    properties: &[
        value_props(VALUE)[0],
        value_props(VALUE)[1],
        ORIENTATION,
        PropSpec::new(
            "activation",
            PropType::Enum(fret_data::runtime::controller_keywords::ACTIVATION),
        ),
        ENTER,
    ],
    projections: &[
        project(None, Role::RadioGroup, P::INVALID, GROUP_STATUS),
        project(Some(ITEM), Role::RadioButton, ON_OFF, STATUS),
        project(Some(INDICATOR), Role::Box, P::empty(), MARK_STATE),
        project(Some(DOT), Role::Box, P::empty(), MARK_STATE),
    ],
    focus_owner: Some(ITEM),
    keyed_parts: &[ITEM],
    visual_outputs: GROUP_STATUS,
    metadata: crate::spec::TagMetadata {
        port_domains: &[fret_data::schema::PortDomainSpec::new("value").with_row_key()],
        ..crate::spec::TagMetadata::EMPTY
    },
    ..CHECKBOX
};

pub(crate) const TOGGLE_GROUP: ControlSpec = ControlSpec {
    tag: "toggle_group",
    kind: ControlKind::ToggleGroup,
    parts: &ITEM_PARTS,
    schema_parts: &schema_parts(ITEM_PARTS),
    ports: &value_ports(VALUE),
    properties: &[
        value_props(VALUE)[0],
        value_props(VALUE)[1],
        ORIENTATION,
        PropSpec::new("multiple", PropType::Bool),
        PropSpec::new("allow-empty", PropType::Bool),
    ],
    projections: &[
        project(None, Role::Group, P::INVALID, GROUP_STATUS),
        project(Some(ITEM), Role::Button, ON_OFF, PRESSED_STATUS),
    ],
    metadata: crate::spec::TagMetadata::EMPTY,
    ..RADIO_GROUP
};

const TOOLBAR_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(ITEM.0, Count::ZeroOrMore)];

pub(crate) const TOOLBAR: ControlSpec = ControlSpec {
    tag: "toolbar",
    kind: ControlKind::Toolbar,
    parts: &TOOLBAR_PARTS,
    schema_parts: &schema_parts(TOOLBAR_PARTS),
    ports: &[],
    properties: &[ORIENTATION],
    projections: &[project(None, Role::Toolbar, P::empty(), GROUP_STATUS)],
    metadata: crate::spec::TagMetadata::EMPTY,
    ..RADIO_GROUP
};

#[derive(Debug)]
pub(crate) struct Choices {
    kind: ControlKind,
    orientation: Orientation,
    multiple: bool,
    allow_empty: bool,
    manual: bool,
    enter_activates: bool,
    focus_order: Vec<NodeId>,
    queued_activations: DeferredActivations,
    duplicates: FxHashSet<NodeId>,
    pub(crate) keys: FxHashMap<NodeId, RowKey>,
    item_keys: Vec<RowKey>,
    last_switch: bool,
    loading: bool,
    press_binding: PressBinding,
    hold_duration: Duration,
    cancel_threshold: f32,
    decay_rate: f64,
    hold_binding: Option<HoldBinding>,
    hold: Option<Hold>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldBinding {
    Char(char),
    Trigger(GamepadAxis),
}

impl HoldBinding {
    fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("l2") {
            return Some(Self::Trigger(GamepadAxis::L2));
        }
        if trimmed.eq_ignore_ascii_case("r2") {
            return Some(Self::Trigger(GamepadAxis::R2));
        }
        let mut chars = trimmed.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Some(Self::Char(ch.to_ascii_lowercase()))
    }
}

#[derive(Debug, Default)]
struct PressBinding {
    root_arg: Option<UiValue>,
    trigger_arg: Option<UiValue>,
    version: u64,
}

#[derive(Debug, Clone, Copy)]
struct Hold {
    surface: NodeId,
    target: NodeId,
    seat_stamp: SeatStamp,
    source: ChangeSource,
    generation: u32,
    identity: u64,
    action: Option<(NodeId, fret_data::patch::EventRoute)>,
    binding_version: u64,
    focused: bool,
    input: HoldInput,
    duration: Duration,
    elapsed: Duration,
    fractional_decay_ns: f64,
    decaying: bool,
}

#[derive(Debug, Clone, Copy)]
enum HoldInput {
    Pointer {
        contact: PointerContact,
        pressed: OccupantId,
        gesture: GestureId,
        candidate: ArenaCandidateId,
        started_ns: u64,
        resumed: Duration,
    },
    Key {
        logical: HoldKey,
        physical: Option<PhysicalKey>,
        device: InputDeviceId,
    },
    GamepadSouth,
    GamepadTrigger(GamepadAxis),
    Confirm,
}

#[derive(Debug, Default)]
pub(in crate::runtime) struct SpacePressTable(SmallVec<[SpacePress; 2]>);

#[derive(Debug)]
struct SpacePress {
    control: ControlId,
    lease: KeyPressLease,
    generation: u32,
    binding: SpaceBinding,
}

#[derive(Debug)]
enum SpaceBinding {
    Button {
        action: Option<(NodeId, fret_data::patch::EventRoute)>,
        version: u64,
    },
    Disclosure,
}

impl SpacePress {
    fn is_for(&self, surface: NodeId, seat: SeatId) -> bool {
        self.lease.surface() == surface && self.lease.seat() == seat
    }

    fn held(&self, tree: &UiTree, control: &ControlState) -> bool {
        tree.control_space_pressed_for_seat(self.lease.seat(), self.lease.owner().node)
            && self.live(tree, control)
    }

    fn live(&self, tree: &UiTree, control: &ControlState) -> bool {
        let target = self.lease.owner().node;
        let bound = match (&self.binding, &control.behavior) {
            (SpaceBinding::Button { action, version }, Behavior::Choices(choices)) => {
                !choices.loading
                    && *version == choices.press_binding.version
                    && button_trigger(control) == target
                    && press_target(control, target) == *action
            }
            (SpaceBinding::Disclosure, Behavior::Disclosure(_)) => control.writable(),
            _ => false,
        };
        bound
            && self.generation == control.generation
            && self.lease.is_live(tree)
            && tree.input_route_policy_for_seat(self.lease.surface(), self.lease.seat(), target)
                != InputRoutePolicy::EngineOnly
    }

    fn cancel(&self, tree: &mut UiTree) {
        if tree.is_seat_stamp_live(self.lease.seat_stamp()) && self.lease.owner().is_live_in(tree) {
            tree.cancel_control_space_press_for_seat(self.lease.seat(), self.lease.owner().node);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldKey {
    Enter,
    NumpadEnter,
    Space,
    GamepadSouth,
    Char(char),
}

impl HoldKey {
    fn from_key(key: &KeyCode) -> Option<Self> {
        Some(match key {
            KeyCode::Enter => Self::Enter,
            KeyCode::NumpadEnter => Self::NumpadEnter,
            KeyCode::Space => Self::Space,
            KeyCode::GamepadSouth => Self::GamepadSouth,
            _ => return None,
        })
    }

    fn from_key_with_binding(key: &KeyCode, binding: Option<HoldBinding>) -> Option<Self> {
        let logical = Self::from_logical_key(key)?;
        match logical {
            Self::Char(ch) => (binding == Some(HoldBinding::Char(ch))).then_some(logical),
            _ => Some(logical),
        }
    }

    fn from_logical_key(key: &KeyCode) -> Option<Self> {
        Self::from_key(key).or_else(|| {
            let KeyCode::Character(text) = key else {
                return None;
            };
            let mut chars = text.chars();
            let ch = chars.next()?.to_ascii_lowercase();
            chars.next().is_none().then_some(Self::Char(ch))
        })
    }
}

impl Hold {
    fn decay(&mut self, step: Duration, rate: f64) {
        let nanos = step.as_nanos() as f64 * rate + self.fractional_decay_ns;
        let whole_nanos = nanos as u128;
        if whole_nanos >= self.elapsed.as_nanos() {
            self.elapsed = Duration::ZERO;
            self.fractional_decay_ns = 0.0;
        } else {
            self.elapsed -= Duration::new(
                (whole_nanos / 1_000_000_000) as u64,
                (whole_nanos % 1_000_000_000) as u32,
            );
            self.fractional_decay_ns = nanos.fract();
        }
    }

    fn seat(self) -> SeatId {
        self.seat_stamp.seat
    }

    fn can_resume(self, tree: &UiTree, surface: NodeId, seat: SeatId, target: NodeId) -> bool {
        self.decaying
            && self.surface == surface
            && self.target == target
            && self.seat_stamp == tree.seat_stamp(seat)
    }

    fn has_pointer_capture(self, tree: &UiTree) -> bool {
        let HoldInput::Pointer {
            contact: (device, pointer),
            pressed,
            gesture,
            ..
        } = self.input
        else {
            return false;
        };
        let button = PointerButton::Primary;
        pressed.is_live_in(tree)
            && tree.pointer_gesture_for_device(self.surface, device, pointer, button)
                == Some(gesture)
            && tree
                .gesture_arena()
                .sequence(gesture)
                .is_some_and(|sequence| sequence.seat == self.seat())
            && tree
                .controller_capture_token_for_device(device, pointer)
                .is_none()
            && tree
                .pointer_capture_for_device(device, pointer)
                .is_some_and(|capture| capture.target == pressed.node && capture.button == button)
    }

    fn live(self, tree: &UiTree, control: &ControlState) -> bool {
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        !choices.loading
            && tree.is_seat_stamp_live(self.seat_stamp)
            && self.generation == control.generation
            && self.binding_version == choices.press_binding.version
            && self.duration == choices.hold_duration
            && self.identity == tree.semantics_id(self.target)
            && control.part(TRIGGER) == Some(self.target)
            && press_target(control, self.target) == self.action
            && tree.window_has_focus(self.surface)
            && tree.input_route_policy_for_seat(self.surface, self.seat(), self.target)
                != InputRoutePolicy::EngineOnly
            && tree.can_interact_for_seat(self.surface, self.seat(), self.target, Interaction::Edit)
            && (!self.focused
                || self.decaying
                || tree.focused_for_seat(self.seat()) == Some(self.target))
            && match self.input {
                HoldInput::Pointer { .. } if self.decaying => true,
                HoldInput::Pointer {
                    contact,
                    gesture,
                    candidate,
                    ..
                } => {
                    tree.pointer_device_seat(contact.0) == self.seat()
                        && self.has_pointer_capture(tree)
                        && matches!(
                            tree.gesture_arena().candidate_state(gesture, candidate),
                            Some(CandidateState::Pending | CandidateState::Claimed)
                        )
                }
                HoldInput::Key { .. }
                | HoldInput::GamepadSouth
                | HoldInput::GamepadTrigger(_)
                | HoldInput::Confirm => true,
            }
    }

    fn released_early_by(self, event: &InputEvent, seat: SeatId, device: InputDeviceId) -> bool {
        if seat != self.seat() || self.decaying {
            return false;
        }
        self.released_key(event, device)
            || matches!((event, self.input), (
                InputEvent::PointerUp { id, button: PointerButton::Primary, .. },
                HoldInput::Pointer { contact, .. },
            ) if contact == (device, *id))
    }

    fn matches_key_release(self, stroke: &KeyStroke, released_device: InputDeviceId) -> bool {
        let HoldInput::Key {
            logical,
            physical,
            device,
        } = self.input
        else {
            return false;
        };
        device == released_device
            && match (physical, stroke.physical_key) {
                (Some(pressed), Some(released)) => pressed == released,
                _ => HoldKey::from_logical_key(&stroke.key) == Some(logical),
            }
    }

    fn released_key(self, event: &InputEvent, device: InputDeviceId) -> bool {
        match (event, self.input) {
            (InputEvent::KeyUp { stroke }, _) => self.matches_key_release(stroke, device),
            (
                InputEvent::GamepadButton {
                    button: KeyCode::GamepadSouth,
                    pressed: false,
                    ..
                },
                HoldInput::GamepadSouth,
            ) => true,
            (InputEvent::GamepadAxis { axis, value, .. }, HoldInput::GamepadTrigger(held_axis)) => {
                *axis == held_axis && *value < 0.25
            }
            _ => false,
        }
    }

    fn cancelled_by(
        self,
        tree: &UiTree,
        event: &InputEvent,
        context: fret_core::input::InputContext<'_>,
    ) -> bool {
        let fret_core::input::InputContext { seat, device, .. } = context;
        if seat != self.seat() {
            return false;
        }
        match (event, self.input) {
            (InputEvent::KeyDown { stroke, .. }, _)
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut() =>
            {
                true
            }
            (InputEvent::Cancel { seat, .. }, _) => *seat == self.seat(),
            (
                InputEvent::PointerLeave { id } | InputEvent::PointerCancel { id },
                HoldInput::Pointer { contact, .. },
            ) if contact == (device, *id) && !self.decaying => true,
            (InputEvent::PointerMove { id, point, .. }, HoldInput::Pointer { contact, .. })
                if contact == (device, *id) && !self.decaying =>
            {
                context
                    .hit_at(tree, *point)
                    .is_none_or(|hit| !within(tree, hit, self.target))
            }
            _ => self.released_key(event, device),
        }
    }
}

impl Choices {
    pub(in crate::runtime) fn is_loading(&self) -> bool {
        self.loading
    }

    pub(in crate::runtime) fn is_activatable_button(&self) -> bool {
        self.kind == ControlKind::Button && !self.loading
    }

    pub(crate) fn new(kind: ControlKind) -> Self {
        Self {
            kind,
            orientation: Orientation::Horizontal,
            multiple: kind == ControlKind::CheckboxGroup,
            allow_empty: true,
            manual: false,
            enter_activates: kind == ControlKind::Switch,
            focus_order: Vec::new(),
            queued_activations: DeferredActivations::default(),
            duplicates: FxHashSet::default(),
            keys: FxHashMap::default(),
            item_keys: Vec::new(),
            last_switch: false,
            loading: false,
            press_binding: PressBinding::default(),
            hold_duration: Duration::from_millis(600),
            cancel_threshold: 12.0,
            decay_rate: 0.0,
            hold_binding: None,
            hold: None,
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.orientation = prop.orientation("orientation", Orientation::Horizontal);
        self.multiple = self.kind == ControlKind::CheckboxGroup
            || self.kind == ControlKind::ToggleGroup && prop.bool("multiple", false);
        self.allow_empty = prop.bool("allow-empty", true);
        self.manual = prop.smol_str("activation").as_deref() == Some("manual");
        self.enter_activates = prop.bool("enter-activates", self.kind == ControlKind::Switch);
        self.loading = matches!(self.kind, ControlKind::Button | ControlKind::HoldButton)
            && prop.bool("loading", false);
        if self.kind == ControlKind::HoldButton {
            self.hold_duration = prop
                .duration_ms("hold-ms")
                .filter(|duration| !duration.is_zero())
                .unwrap_or(Duration::from_millis(600));
            self.cancel_threshold = prop
                .pixels("cancel-threshold")
                .filter(|value| *value >= 0.0)
                .unwrap_or(12.0);
            self.decay_rate = prop
                .finite_f64("decay-rate")
                .filter(|value| !value.is_sign_negative())
                .unwrap_or(0.0);
            self.hold_binding = prop.str("hold-key", HoldBinding::parse).flatten();
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        match self.kind {
            ControlKind::Switch | ControlKind::Checkbox => UiValue::Bool(false),
            _ if self.multiple => UiValue::from(Vec::<UiValue>::new()),
            _ => UiValue::Null,
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        match self.kind {
            ControlKind::Switch => matches!(value, UiValue::Bool(_)),
            ControlKind::Checkbox => matches!(value, UiValue::Bool(_) | UiValue::Null),
            ControlKind::ToggleGroup if self.multiple => {
                let items = crate::controls::props::list_or_single(value);
                let mut previous = None;
                (self.allow_empty || !items.is_empty() || self.item_keys.is_empty())
                    && items.iter().all(|item| {
                        let Some(index) = RowKey::from_value(item)
                            .and_then(|key| self.item_keys.iter().position(|known| known == &key))
                        else {
                            return false;
                        };
                        let ordered = previous.is_none_or(|prior| prior < index);
                        previous = Some(index);
                        ordered
                    })
            }
            _ if self.multiple => value
                .as_list()
                .is_some_and(|items| items.iter().all(|item| RowKey::from_value(item).is_some())),
            ControlKind::ToggleGroup => {
                RowKey::from_value(value)
                    .is_some_and(|key| self.item_keys.iter().any(|known| known == &key))
                    || (self.allow_empty || self.item_keys.is_empty()) && *value == UiValue::Null
            }
            ControlKind::RadioGroup => {
                RowKey::from_value(value).is_some() || *value == UiValue::Null
            }
            _ => false,
        }
    }

    pub(crate) fn sync_press_binding(
        &mut self,
        root_arg: Option<UiValue>,
        trigger_arg: Option<UiValue>,
    ) {
        if self.press_binding.root_arg != root_arg || self.press_binding.trigger_arg != trigger_arg
        {
            self.press_binding.root_arg = root_arg;
            self.press_binding.trigger_arg = trigger_arg;
            self.press_binding.version = self.press_binding.version.wrapping_add(1);
        }
    }

    fn roves(&self) -> bool {
        matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup | ControlKind::Toolbar
        )
    }

    fn control_keys(&self) -> ControlKeys {
        if self.kind == ControlKind::RadioGroup {
            roving_keys(Orientation::Horizontal) | roving_keys(Orientation::Vertical)
        } else {
            roving_keys(self.orientation)
        }
    }

    fn activation_keys(&self) -> ControlKeys {
        ControlKeys::SPACE
            | match self.kind {
                ControlKind::Button if self.loading => ControlKeys::ENTER,
                ControlKind::HoldButton => ControlKeys::SPACE | ControlKeys::ENTER,
                ControlKind::Checkbox | ControlKind::CheckboxGroup => ControlKeys::ENTER,
                ControlKind::Switch | ControlKind::RadioGroup
                    if !self.enter_activates
                        || self.kind == ControlKind::RadioGroup && !self.manual =>
                {
                    ControlKeys::ENTER
                }
                _ => ControlKeys::empty(),
            }
    }

    fn items<'a>(
        &'a self,
        control: &'a ControlState,
    ) -> impl Iterator<Item = (NodeId, &'a RowKey)> {
        items(self, control).filter(|(node, _)| !self.duplicates.contains(node))
    }

    fn normalize(&self, tree: &UiTree, control: &ControlState) -> Option<UiValue> {
        let value = control.controlled_value().accepted;
        match self.kind {
            ControlKind::Switch if value.as_bool().is_none() => {
                Some(UiValue::Bool(self.last_switch))
            }
            ControlKind::ToggleGroup => {
                let keys = selection_keys(value);
                let mut selected: Vec<_> = self
                    .items(control)
                    .filter(|(_, key)| keys.contains(*key))
                    .map(|(_, key)| key.to_value())
                    .collect();
                if selected.is_empty() && !self.allow_empty {
                    let first = self
                        .items(control)
                        .find(|(node, _)| tree.is_available(*node));
                    if let Some((_, key)) = first.or_else(|| self.items(control).next()) {
                        selected.push(key.to_value());
                    }
                }
                let next = if self.multiple {
                    UiValue::from(selected)
                } else {
                    selected.into_iter().next().unwrap_or(UiValue::Null)
                };
                Some(next)
            }
            _ => None,
        }
    }

    fn selection(
        &self,
        tree: &UiTree,
        control: &ControlState,
        surface: NodeId,
        seat: SeatId,
        target: NodeId,
    ) -> Option<UiValue> {
        let current = control.controlled_value().accepted;
        if matches!(self.kind, ControlKind::Switch | ControlKind::Checkbox) {
            let checked = current
                .as_bool()
                .unwrap_or(self.kind == ControlKind::Switch && self.last_switch);
            return (control.part(TRIGGER) == Some(target)).then_some(UiValue::Bool(!checked));
        }
        if !matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup | ControlKind::CheckboxGroup
        ) || self.duplicates.contains(&target)
        {
            return None;
        }
        if self.kind == ControlKind::ToggleGroup && self.multiple {
            let key = item_key(self, control, target)?;
            let keys = crate::controls::props::list_or_single(current)
                .iter()
                .filter_map(RowKey::from_value);
            let remove = keys.clone().any(|selected| selected == *key);
            let mut selection = SelectionCore::new(SelectionMode::Multiple);
            let mut delta = SelectionDelta::default();
            sync_selection_readback(
                &mut selection,
                &mut delta,
                keys.filter(|selected| selected != key)
                    .chain((!remove).then(|| key.clone())),
            );
            let ordered: Vec<_> = self
                .item_keys
                .iter()
                .filter(|key| selection.contains(*key))
                .map(RowKey::to_value)
                .collect();
            return (self.allow_empty || !ordered.is_empty()).then(|| UiValue::from(ordered));
        }
        if self.multiple {
            let values = current.as_list().unwrap_or_default();
            let mut selected: Vec<_> = values.to_vec();
            if self.kind == ControlKind::CheckboxGroup && control.part(TRIGGER) == Some(target) {
                let keys: Vec<_> = self
                    .items(control)
                    .filter(|(node, _)| {
                        tree.can_interact_for_seat(surface, seat, *node, Interaction::Edit)
                    })
                    .map(|(_, key)| key)
                    .collect();
                if keys.is_empty() {
                    return None;
                }
                let current = selection_keys(current);
                if keys.iter().all(|key| current.contains(*key)) {
                    let keys: FxHashSet<_> = keys.into_iter().collect();
                    selected.retain(|value| {
                        RowKey::from_value(value).is_none_or(|key| !keys.contains(&key))
                    });
                } else {
                    let mut current = current;
                    selected.extend(
                        keys.into_iter()
                            .filter(|key| current.insert((*key).clone()))
                            .map(RowKey::to_value),
                    );
                }
            } else {
                let key = item_key(self, control, target)?;
                if values
                    .iter()
                    .any(|value| RowKey::from_value(value).as_ref() == Some(key))
                {
                    selected.retain(|value| RowKey::from_value(value).as_ref() != Some(key));
                } else {
                    selected.push(key.to_value());
                }
            }
            return Some(UiValue::from(selected));
        }
        let key = item_key(self, control, target)?;
        if RowKey::from_value(current).as_ref() != Some(key) {
            return Some(key.to_value());
        }
        (self.kind == ControlKind::ToggleGroup && self.allow_empty).then_some(UiValue::Null)
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let mut root = Projection {
            pseudo: control.projected_state(),
            ..Default::default()
        };
        if self.roves() {
            root.semantics.orientation = Some(self.orientation);
            tree.set_control_keys(control.root, self.control_keys());
        }
        let value = control.controlled_value().accepted;
        let selected = selection_keys(value);
        let trigger = control.part(TRIGGER);
        let mut can_select_all = false;
        let check = match self.kind {
            ControlKind::Switch => Some(
                value
                    .as_bool()
                    .unwrap_or(self.last_switch && !control.secret),
            ),
            ControlKind::Checkbox => value.as_bool(),
            ControlKind::CheckboxGroup => {
                let surface = tree.interaction_root(control.root);
                let mut members = 0;
                let mut checked = 0;
                let mut available = 0;
                let mut checked_available = 0;
                for (node, key) in self.items(control) {
                    let editable =
                        crate::controls::semantic_available(tree, surface, node, Interaction::Edit);
                    if editable {
                        members += 1;
                        checked += usize::from(selected.contains(key));
                    }
                    if editable || tree.is_available(node) {
                        available += 1;
                        checked_available += usize::from(selected.contains(key));
                    }
                }
                can_select_all = members != 0
                    && trigger.is_some_and(|target| {
                        crate::controls::semantic_available(
                            tree,
                            surface,
                            target,
                            Interaction::Edit,
                        )
                    });
                let (checked, members) = if members == 0 {
                    (checked_available, available)
                } else {
                    (checked, members)
                };
                if checked == 0 {
                    Some(false)
                } else if checked == members {
                    Some(true)
                } else {
                    None
                }
            }
            _ => Some(false),
        };
        if self.kind != ControlKind::CheckboxGroup {
            self.project_state(&mut root, check);
        }
        if let Some(key) = items(self, control)
            .find_map(|(node, key)| self.duplicates.contains(&node).then_some(key))
        {
            root.pseudo.insert(P::INVALID);
            let label = match key {
                RowKey::String(value) => value.clone(),
                RowKey::Int(value) => smol_str::format_smolstr!("{value}"),
                RowKey::Uint(value) => smol_str::format_smolstr!("{value}"),
            };
            root.attr("data-duplicate-item-key", label);
        }
        let standalone = self.kind == ControlKind::Button && trigger.is_none();
        if self.kind != ControlKind::Button && trigger != Some(control.root) {
            projector.project(tree, control.spec, control.root, None, root);
        }
        if let Some(trigger) = trigger.or(standalone.then_some(control.root)) {
            activation(tree, trigger, FocusMode::All, self.activation_keys());
            if matches!(
                self.kind,
                ControlKind::Switch | ControlKind::Checkbox | ControlKind::CheckboxGroup
            ) {
                tree.set_strict_pointer_tap(trigger, true);
            }
            let mut projection = Projection {
                pseudo: control.projected_state(),
                ..Default::default()
            };
            self.project_state(&mut projection, check);
            if self.kind == ControlKind::HoldButton {
                let ready = projection.state == Some("ready");
                projection.pseudo.set(P::CHECKED, ready);
                if ready
                    && let Some(prompt) = control
                        .part(HOLD_READY)
                        .and_then(|node| tree.text_content(node))
                    && let Some(label) = tree
                        .authored_semantics(trigger)
                        .and_then(|s| s.label.as_deref())
                {
                    projection.semantics.label =
                        Some(smol_str::format_smolstr!("{}. {label}", prompt.as_str()));
                }
                if let Some(fill) = control.part(HOLD_FILL) {
                    BaseRuntime::project_hold_fill(tree, fill, self.hold_sample().0 as f32);
                }
            }
            let surface = tree.interaction_root(trigger);
            projection.semantics.actions = activatable(
                !self.loading
                    && match self.kind {
                        ControlKind::HoldButton | ControlKind::Button => {
                            (standalone || press_target(control, trigger).is_some())
                                && crate::controls::semantic_available(
                                    tree,
                                    surface,
                                    trigger,
                                    Interaction::Edit,
                                )
                        }
                        ControlKind::CheckboxGroup => {
                            can_select_all && control.writable() && !control.waiting_for_receipt()
                        }
                        _ => control.writable(),
                    },
            );
            if self.kind == ControlKind::CheckboxGroup {
                projection
                    .semantics
                    .controls
                    .extend(self.items(control).map(|(node, _)| node));
            }
            projector.project(
                tree,
                control.spec,
                trigger,
                (!standalone).then_some(TRIGGER),
                projection,
            );
        }
        if self.kind == ControlKind::Toolbar {
            return;
        }
        let ordered_set = matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup
        );
        let set_size = if ordered_set {
            self.items(control).count()
        } else {
            0
        };
        let mut position = 0;
        for binding in &control.parts {
            let node = binding.node;
            let part = binding.owner.part;
            if part != ITEM {
                let state = match (self.kind, part) {
                    (ControlKind::Checkbox, INDICATOR | GLYPH) => match check {
                        Some(true) => "checked",
                        Some(false) => "unchecked",
                        None => "mixed",
                    },
                    (ControlKind::Switch, TRACK | THUMB) => {
                        if check == Some(true) {
                            "on"
                        } else {
                            "off"
                        }
                    }
                    (ControlKind::RadioGroup, INDICATOR | DOT) => {
                        let active =
                            std::iter::successors(tree.parent(node), |&node| tree.parent(node))
                                .take_while(|&node| node != control.root)
                                .find_map(|node| {
                                    item_key(self, control, node).map(|key| (node, key))
                                })
                                .is_some_and(|(node, key)| {
                                    !self.duplicates.contains(&node) && selected.contains(key)
                                });
                        if active { "checked" } else { "unchecked" }
                    }
                    _ => continue,
                };
                if part == THUMB {
                    match tree.state_attr(node, "data-state") {
                        None => tree.set_transitions_suspended(node, true),
                        Some(previous) if previous != state => {
                            tree.set_transitions_suspended(node, false);
                        }
                        Some(_) => {}
                    }
                }
                projector.project(
                    tree,
                    control.spec,
                    node,
                    Some(part),
                    Projection {
                        state: Some(state),
                        ..Default::default()
                    },
                );
                continue;
            }
            let key = self
                .keys
                .get(&node)
                .filter(|_| !self.duplicates.contains(&node));
            let checked = key.is_some_and(|key| selected.contains(key));
            let mut projection = Projection {
                pseudo: control.projected_state(),
                ..Default::default()
            };
            projection.pseudo.set(P::CHECKED, checked);
            projection.state = Some(if checked { "checked" } else { "unchecked" });
            if ordered_set && key.is_some() {
                position += 1;
                projection.semantics.position_in_set = Some(position);
                projection.semantics.size_of_set = Some(set_size);
            }
            if self.kind == ControlKind::ToggleGroup {
                projection.semantics.pressed = Some(checked);
                projection.attr("data-pressed", if checked { "true" } else { "false" });
            }
            let surface = tree.interaction_root(control.root);
            projection.semantics.actions = activatable(
                key.is_some()
                    && control.writable()
                    && !control.waiting_for_receipt()
                    && crate::controls::semantic_available(tree, surface, node, Interaction::Edit),
            );
            projection.semantics.aria_disabled = self.duplicates.contains(&node);
            activation(
                tree,
                node,
                if key.is_some() {
                    FocusMode::All
                } else {
                    FocusMode::None
                },
                self.activation_keys(),
            );
            tree.set_strict_pointer_tap(node, key.is_some());
            projector.project(tree, control.spec, node, Some(ITEM), projection);
        }
    }

    fn hold_sample(&self) -> (f64, &'static str) {
        self.hold.map_or((0.0, "idle"), |hold| {
            if hold.elapsed == hold.duration {
                (
                    1.0,
                    if matches!(hold.input, HoldInput::Confirm) {
                        "ready"
                    } else {
                        "complete"
                    },
                )
            } else {
                let fraction = (hold.elapsed.as_nanos() as f64 - hold.fractional_decay_ns)
                    / hold.duration.as_nanos() as f64;
                (fraction.min(1.0_f64.next_down()), "holding")
            }
        })
    }

    fn project_state(&self, projection: &mut Projection, check: Option<bool>) {
        if self.loading {
            projection.attr("data-loading", "true");
            projection.semantics.properties_mut().busy = Some(true);
            projection.semantics.aria_disabled = true;
        }
        match self.kind {
            ControlKind::Switch | ControlKind::Checkbox | ControlKind::CheckboxGroup => {
                projection.pseudo.set(P::CHECKED, check == Some(true));
                projection.pseudo.set(P::INDETERMINATE, check.is_none());
                projection.state = Some(match (self.kind, check) {
                    (ControlKind::Switch, Some(true)) => "on",
                    (ControlKind::Switch, _) => "off",
                    (_, Some(true)) => "checked",
                    (_, Some(false)) => "unchecked",
                    (_, None) => "mixed",
                });
            }
            ControlKind::HoldButton => {
                let (progress, state) = self.hold_sample();
                projection.active = self.hold.is_some();
                projection.state = Some(state);
                projection.attr("data-progress", smol_str::format_smolstr!("{progress}"));
            }
            _ => {}
        }
    }
}

fn item_key<'a>(
    choices: &'a Choices,
    control: &ControlState,
    target: NodeId,
) -> Option<&'a RowKey> {
    control
        .parts
        .iter()
        .any(|binding| binding.node == target && binding.owner.part == ITEM)
        .then(|| choices.keys.get(&target))
        .flatten()
}

fn items<'a>(
    choices: &'a Choices,
    control: &'a ControlState,
) -> impl Iterator<Item = (NodeId, &'a RowKey)> {
    control
        .parts
        .iter()
        .filter(|binding| binding.owner.part == ITEM)
        .filter_map(|binding| Some((binding.node, choices.keys.get(&binding.node)?)))
}

fn selection_keys(value: &UiValue) -> FxHashSet<RowKey> {
    crate::controls::props::list_or_single(value)
        .iter()
        .filter_map(RowKey::from_value)
        .collect()
}

fn keyboard_click(tree: &mut UiTree, surface: NodeId, seat: SeatId, target: NodeId) {
    let source = ChangeSource::Keyboard;
    let point = tree.bounds(target).map_or([0.0; 2], |rect| {
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    });
    let _ = tree.emit_cue(target, CueTrigger::Click, source, seat, point);
    let _ = tree.with_input_origin(surface, seat, |tree| {
        tree.trigger_for_seat(target, &EventKind::Click, source, seat)
    });
}

fn button_trigger(control: &ControlState) -> NodeId {
    control.part(TRIGGER).unwrap_or(control.root)
}

fn press_target(
    control: &ControlState,
    trigger: NodeId,
) -> Option<(NodeId, fret_data::patch::EventRoute)> {
    [trigger, control.root]
        .into_iter()
        .find_map(|node| Some((node, *control.actions.get(&(PRESS, node))?)))
}

fn emit_press(
    tree: &mut UiTree,
    control: &ControlState,
    id: ControlId,
    target: NodeId,
    surface: NodeId,
    seat: SeatId,
    source: ChangeSource,
) -> Option<EditKey> {
    let (owner, route) = press_target(control, target)?;
    let event = EventKind::named(PRESS);
    let tx = fret_core::TransactionId::allocate();
    if !route.dispatch(
        tree,
        owner,
        target,
        &event,
        fret_core::input::AuthoredEventInput {
            payload: None,
            source_kind: source,
            seat,
            surface: tree.surface_origin(surface),
            tx,
            point: None,
            command_context: None,
        },
    ) {
        return None;
    }

    Some(EditKey {
        control: id,
        generation: control.generation,
        seat,
        tx: tx.0,
    })
}

impl BaseRuntime {
    #[expect(
        clippy::too_many_arguments,
        reason = "Controller activation signature shared with the runtime input router"
    )]
    pub(super) fn activate_choices(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        if choices.loading
            || !tree.can_interact_for_seat(surface, seat, target, Interaction::Activate)
        {
            return None;
        }
        if choices.kind == ControlKind::Button && button_trigger(control) == target {
            if !tree.can_interact_for_seat(surface, seat, target, Interaction::Edit) {
                return None;
            }
            return emit_press(tree, control, id, target, surface, seat, source);
        }
        if choices.kind == ControlKind::HoldButton
            && matches!(source, ChangeSource::Programmatic | ChangeSource::Agent)
        {
            return self
                .confirm_hold(tree, store, id, surface, target, seat, source)
                .1;
        }
        self.commit_choice(
            tree,
            store,
            id,
            EditOrigin {
                target,
                surface,
                source,
                seat,
            },
            ChangeReason::TriggerToggle,
        )
    }

    fn commit_choice(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        if !self.value_edit_allowed(tree, store, id, origin, None) {
            return None;
        }
        let value = choices.selection(tree, control, origin.surface, origin.seat, origin.target)?;
        if !control.accepts_edit(&value) {
            return None;
        }
        let proposal = EditProposal::absolute(value, EditPhase::Commit, reason);
        self.commit_atomic_edit_with(tree, store, id, origin, proposal, |_, _, _, _| {})
    }

    fn activate_focused_choice(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) {
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        if !self.value_edit_allowed(tree, store, id, origin, None)
            || choices.duplicates.contains(&origin.target)
        {
            return;
        }
        if let Some(pending) = control.edit_key().filter(|_| control.waiting_for_receipt()) {
            if let Some(key) = item_key(choices, control, origin.target).cloned()
                && let Behavior::Choices(choices) = &mut self.controls[id].behavior
            {
                choices.queued_activations.queue(tree, pending, origin, key);
            }
        } else {
            self.commit_choice(tree, store, id, origin, ChangeReason::StepKey);
        }
    }

    pub(in crate::runtime) fn settle_choice_activation(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        settled: EditKey,
        outcome: SettlementOutcome,
    ) {
        let Some(control) = self.controls.get_mut(settled.control) else {
            return;
        };
        let Behavior::Choices(choices) = &mut control.behavior else {
            return;
        };
        let may_resume = choices.kind == ControlKind::RadioGroup
            && !choices.manual
            && matches!(
                outcome,
                SettlementOutcome::Applied { .. } | SettlementOutcome::Rejected
            );
        let next = choices
            .queued_activations
            .settle(tree, settled, |target, key| {
                may_resume
                    && !choices.duplicates.contains(&target)
                    && choices.keys.get(&target) == Some(key)
                    && control
                        .parts
                        .iter()
                        .any(|part| part.node == target && part.owner.part == ITEM)
            });
        if let Some(origin) = next {
            if control.draft_phase() == Some(DraftPhase::Editing)
                && outcome == SettlementOutcome::Rejected
            {
                self.cancel_edit(tree, settled.control, false, ChangeReason::StepKey);
            }
            self.commit_choice(tree, store, settled.control, origin, ChangeReason::StepKey);
        }
    }

    pub(in crate::runtime) fn clear_choice_activation(&mut self, id: ControlId) {
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Choices(choices) = &mut control.behavior
        {
            choices.queued_activations.clear();
        }
    }

    pub(super) fn sync_choices(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        if let Behavior::Choices(choices) = &mut control.behavior {
            if matches!(choices.kind, ControlKind::Button | ControlKind::HoldButton) {
                self.tabs.tabs_lifecycle.insert(id);
            }
            if matches!(
                choices.kind,
                ControlKind::CheckboxGroup | ControlKind::ToggleGroup | ControlKind::RadioGroup
            ) {
                choices.duplicates.clear();
                choices.item_keys.clear();
                let mut keys = FxHashSet::default();
                for binding in control
                    .parts
                    .iter()
                    .filter(|binding| binding.owner.part == ITEM)
                {
                    if let Some(key) = choices.keys.get(&binding.node) {
                        if !keys.insert(key) {
                            choices.duplicates.insert(binding.node);
                        } else if choices.kind == ControlKind::ToggleGroup {
                            choices.item_keys.push(key.clone());
                        }
                    }
                }
            }
            if let Some(checked) = control.value_state.accepted.as_bool() {
                choices.last_switch = checked;
            }
        }
        let control = &self.controls[id];
        if control.self_backed()
            && let Behavior::Choices(choices) = &control.behavior
            && let Some(next) = choices.normalize(tree, control)
        {
            let control = &mut self.controls[id];
            if let Some(previous) =
                self.delta
                    .normalize_value(id, &mut control.accepted, &next, false)
            {
                self.delta.ports.push(PortDelta::ValueChanged {
                    control: id,
                    port: "value",
                    previous,
                    current: next,
                    revision: control.revision(),
                    source: ChangeSource::Programmatic,
                    reason: fret_core::ChangeReason::Programmatic,
                });
            }
        }
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        if choices.loading {
            let trigger = button_trigger(control);
            let presses: SmallVec<[_; 2]> = tree
                .pointer_captures_with_devices()
                .filter(|(_, _, capture)| {
                    capture.button == PointerButton::Primary
                        && within(tree, capture.target, trigger)
                })
                .collect();
            for (device, _, capture) in presses {
                let _ = tree.release_pointer_capture_for_device(device, capture.id, capture.target);
            }
        }
        self.space_presses.0.retain(|press| {
            let keep = press.control != id || press.held(tree, control);
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        if choices.hold.is_some_and(|hold| !hold.live(tree, control)) {
            self.end_hold(tree, id);
            return;
        }
        if !choices.roves() {
            return;
        }
        let root = control.root;
        let toolbar = choices.kind == ControlKind::Toolbar;
        let items = control
            .parts
            .iter()
            .filter(|part| part.owner.part == ITEM)
            .map(|part| part.node);
        let mut order = Vec::new();
        if toolbar {
            if items.clone().next().is_some() {
                for node in items {
                    let owner = self.toolbar_item_owner(tree, node);
                    match tree.focus_mode(owner) {
                        FocusMode::None if owner == node && self.control(node).is_none() => {
                            tree.set_control_focus_mode(node, Some(FocusMode::All));
                            order.push(node);
                        }
                        FocusMode::All => order.push(owner),
                        _ => {}
                    }
                }
            } else {
                self.discover_toolbar_items(tree, root, &mut order);
            }
        } else {
            order.extend(items.filter(|node| {
                choices.keys.contains_key(node) && !choices.duplicates.contains(node)
            }));
        }
        if order == choices.focus_order {
            return;
        }
        tree.set_focus_scope(
            root,
            Some(FocusScope {
                roving: true,
                remember_last: choices.kind != ControlKind::RadioGroup,
                tab_order: order.clone(),
                ..Default::default()
            }),
        );
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.focus_order = order;
        }
    }

    fn toolbar_control_owner(&self, tree: &UiTree, node: NodeId) -> Option<NodeId> {
        let nested = self.controls.get(self.control(node)?)?;
        // Attached hints decorate an existing tab stop. Rove the same live
        // descendant that the layer controller uses for its focus trigger.
        if let Behavior::Layers(layer) = &nested.behavior
            && let Some(target) = layer.wrapped_focus_owner(tree, nested.part(TRIGGER), false)
        {
            return Some(target.node);
        }
        super::form::control_focus_owner(tree, nested)
            .or_else(|| nested.part(TRIGGER))
            .or_else(|| (nested.spec.kind == ControlKind::Button).then_some(node))
    }

    fn toolbar_item_owner(&self, tree: &UiTree, node: NodeId) -> NodeId {
        if self.control(node).is_some() {
            return self.toolbar_control_owner(tree, node).unwrap_or(node);
        }
        if tree.focus_mode(node) != FocusMode::None || tree.has_node_event(node, &EventKind::Click)
        {
            return node;
        }
        let mut owner = None;
        let mut pending: SmallVec<[_; 8]> = tree.children(node).iter().copied().collect();
        while let Some(child) = pending.pop() {
            if let Some(target) = self.toolbar_control_owner(tree, child) {
                if owner.replace(target).is_some() {
                    return node;
                }
            } else {
                pending.extend(tree.children(child).iter().copied());
            }
        }
        owner.unwrap_or(node)
    }

    fn discover_toolbar_items(&self, tree: &UiTree, root: NodeId, order: &mut Vec<NodeId>) {
        let mut pending: SmallVec<[_; 8]> = tree.children(root).iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            if let Some(owner) = self.toolbar_control_owner(tree, node) {
                if tree.focus_mode(owner) == FocusMode::All {
                    order.push(owner);
                }
            } else if tree.focus_mode(node) == FocusMode::All {
                order.push(node);
            } else if self.control(node).is_none() {
                pending.extend(tree.children(node).iter().rev().copied());
            }
        }
    }

    pub(in crate::runtime) fn sync_choice_credentials(&mut self, tree: &mut UiTree) {
        self.space_presses.0.retain(|press| {
            let keep = self
                .controls
                .get(press.control)
                .is_some_and(|control| press.held(tree, control));
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        let cancelled: SmallVec<[_; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let control = &self.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return false;
                };
                choices.hold.is_some_and(|hold| !hold.live(tree, control))
            })
            .collect();
        for id in cancelled {
            self.end_hold(tree, id);
            if let (Some(projector), Some(control)) = (&self.projector, self.controls.get(id)) {
                control.behavior.project(projector, tree, control);
            }
        }
    }

    pub(super) fn retire_space_presses(&mut self, tree: &mut UiTree, id: ControlId) {
        self.space_presses.0.retain(|press| {
            if press.control == id {
                press.cancel(tree);
                return false;
            }
            true
        });
    }

    /// Settles an intercepted primary-seat key release without running its activation route.
    pub fn cancel_intercepted_key_release(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        stroke: &KeyStroke,
    ) {
        self.cancel_intercepted_key_release_for_seat(tree, surface, SeatId::PRIMARY, stroke);
    }

    /// Settles an intercepted key release for the given seat without running its activation route.
    pub fn cancel_intercepted_key_release_for_seat(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        stroke: &KeyStroke,
    ) {
        let stamp = tree.seat_stamp(seat);
        self.cancel_intercepted_key_release_for_device(
            tree,
            surface,
            stamp,
            InputDeviceId::DEFAULT,
            stroke,
        );
    }

    /// Retires an intercepted keyboard release with its original seat and device.
    pub fn cancel_intercepted_key_release_for_device(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatStamp,
        device: InputDeviceId,
        stroke: &KeyStroke,
    ) {
        if !tree.is_seat_stamp_live(seat) {
            return;
        }
        if tree.cancel_control_space_on_key_up_for_seat(surface, seat.seat, stroke) {
            self.space_presses
                .0
                .retain(|press| !press.is_for(surface, seat.seat));
        }
        self.cancel_captured_key_release_for_cleanup(surface, seat, device, stroke);
        self.retire_holds(tree, |hold| {
            hold.surface == surface
                && hold.seat_stamp == seat
                && hold.matches_key_release(stroke, device)
        });
    }

    /// Retires keyboard state when a host moves keyboard focus away while pointer input remains live.
    pub fn retire_keyboard_interactions(&mut self, tree: &mut UiTree, surface: NodeId) {
        tree.retire_surface_keyboard_input(surface);
        self.space_presses
            .0
            .retain(|press| press.lease.surface() != surface);
        self.retire_keyboard_captures(surface);
        self.retire_holds(tree, |hold| {
            hold.surface == surface && matches!(hold.input, HoldInput::Key { .. })
        });
    }

    fn retire_holds(&mut self, tree: &mut UiTree, matches: impl Fn(Hold) -> bool) {
        let released: SmallVec<[ControlId; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let Behavior::Choices(choices) = &self.controls[id].behavior else {
                    return false;
                };
                choices.hold.is_some_and(&matches)
            })
            .collect();
        for id in released {
            self.end_hold(tree, id);
            self.project(tree, id);
        }
    }

    pub(super) fn route_choices(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let event = input.event;
        let seat = input.seat;
        let tree = &mut *input.tree;
        let surface = input.surface;
        let source = tree.active_input_device_for_seat(seat).source();
        if let InputEvent::PointerDown {
            id: pointer,
            button: PointerButton::Primary,
            ..
        } = *event
            && let Some((id, target)) = input.target.and_then(|node| self.target(tree, node))
            && let control = &self.controls[id]
            && matches!(&control.behavior, Behavior::Choices(choices) if choices.loading)
            && button_trigger(control) == target
        {
            if let Some(capture) = tree.pointer_capture_for_device(input.pointer_device, pointer)
                && within(tree, capture.target, target)
            {
                let _ = tree.release_pointer_capture_for_device(
                    input.pointer_device,
                    pointer,
                    capture.target,
                );
            }
            return true;
        }
        let consumed_cancel = self.cleanup_choices(input);
        if input.composing {
            return consumed_cancel;
        }
        let space = self.route_control_space(input);
        let tree = &mut *input.tree;
        let discrete_hold = if matches!(event, InputEvent::Confirm { .. }) {
            tree.input_activation()
                .and_then(|node| self.target(tree, node))
                .is_some_and(|(id, target)| {
                    self.confirm_hold(tree, input.store, id, surface, target, seat, source)
                        .0
                })
        } else {
            false
        };
        let started = self.start_hold(input, source);
        let navigated = self.navigate_choices(input, source);
        let switched = self.finish_switch_drag(input);
        space || discrete_hold || started || navigated || switched || consumed_cancel
    }

    pub(super) fn cleanup_choices(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let context = input.context();
        let event = input.event;
        let seat = input.seat;
        let device = input.pointer_device;
        let tree = &mut *input.tree;
        let surface = input.surface;
        let escape = matches!(event, InputEvent::Cancel { .. })
            || matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut());
        let mut consumed_cancel = false;
        self.space_presses.0.retain(|press| {
            if press.lease.surface() != surface {
                return true;
            }
            let Some(control) = self.controls.get(press.control) else {
                press.cancel(tree);
                return false;
            };
            let same_seat = press.lease.seat() == seat;
            let pointer_takeover = same_seat
                && matches!(press.binding, SpaceBinding::Disclosure)
                && matches!(
                    event,
                    InputEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    }
                );
            let explicit = escape
                && same_seat
                && input
                    .before
                    .is_none_or(|focus| tree.same_interaction_mount(focus, control.root));
            let releasing = !input.cleanup_only
                && same_seat
                && matches!(event, InputEvent::KeyUp { .. })
                && tree.input_control_key() == Some(press.lease.owner().node);
            if explicit
                || pointer_takeover
                || same_seat && input.composing
                || !(press.held(tree, control) || releasing && press.live(tree, control))
            {
                consumed_cancel |= explicit;
                press.cancel(tree);
                return false;
            }
            true
        });
        let mut decaying: SmallVec<[ControlId; 2]> = SmallVec::new();
        let cancelled: SmallVec<[_; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let Some(control) = self.controls.get(id) else {
                    return false;
                };
                let Behavior::Choices(choices) = &control.behavior else {
                    return false;
                };
                let hold = choices.hold.filter(|hold| hold.surface == surface);
                if hold.is_some_and(|hold| !tree.is_seat_stamp_live(hold.seat_stamp)) {
                    return true;
                }
                let outside_mount = escape
                    && input
                        .before
                        .is_some_and(|focus| !tree.same_interaction_mount(focus, control.root));
                if !outside_mount
                    && choices.decay_rate > 0.0
                    && let Some(hold) = hold
                    && hold.elapsed < hold.duration
                    && hold.released_early_by(event, seat, device)
                {
                    consumed_cancel = true;
                    decaying.push(id);
                    return false;
                }
                let explicit = !outside_mount
                    && hold.is_some_and(|hold| hold.cancelled_by(tree, event, context));
                consumed_cancel |= explicit;
                explicit || hold.is_some_and(|hold| !hold.live(tree, control))
            })
            .collect();
        for &id in &decaying {
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior
                && let Some(hold) = &mut choices.hold
            {
                hold.decaying = true;
            }
            self.project(tree, id);
        }
        for &id in &cancelled {
            self.end_hold(tree, id);
            self.project(tree, id);
        }
        consumed_cancel
    }

    fn route_control_space(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let tree = &mut *input.tree;
        let surface = input.surface;
        let seat = input.seat;
        let (stroke, down, repeat) = match input.event {
            InputEvent::KeyDown { stroke, repeat } if stroke.key == KeyCode::Space => {
                (stroke, true, *repeat)
            }
            InputEvent::KeyUp { stroke } => (stroke, false, false),
            _ => return false,
        };
        let Some(target) = tree.input_control_key() else {
            return false;
        };
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
        else {
            return false;
        };
        let control = &self.controls[id];
        let button = match &control.behavior {
            Behavior::Choices(choices) if choices.kind == ControlKind::Button => {
                if button_trigger(control) != target
                    || tree
                        .control_semantics(target)
                        .is_some_and(|node| node.role == Role::Link)
                {
                    return false;
                }
                if choices.loading {
                    return true;
                }
                Some(choices)
            }
            Behavior::Disclosure(_)
                if self
                    .part_owner(target)
                    .is_some_and(|owner| owner.part == TRIGGER) =>
            {
                None
            }
            Behavior::Choices(choices)
                if matches!(choices.kind, ControlKind::HoldButton | ControlKind::Toolbar) =>
            {
                return false;
            }
            Behavior::Choices(_) | Behavior::Toggle(_) => None,
            _ => return false,
        };
        if repeat || button.is_none() && !control.writable() {
            return true;
        }
        let track_binding = button.is_some() || matches!(control.behavior, Behavior::Disclosure(_));
        if down {
            if tree.begin_control_space_press_for_seat(surface, seat, target, stroke)
                && track_binding
                && let Some(lease) = KeyPressLease::new(tree, surface, seat, target)
            {
                let binding = match button {
                    Some(choices) => SpaceBinding::Button {
                        action: press_target(control, target),
                        version: choices.press_binding.version,
                    },
                    None => SpaceBinding::Disclosure,
                };
                self.space_presses
                    .0
                    .retain(|press| !press.is_for(surface, seat));
                self.space_presses.0.push(SpacePress {
                    control: id,
                    lease,
                    generation: control.generation,
                    binding,
                });
            }
            return true;
        }
        if track_binding {
            let Some(index) = self.space_presses.0.iter().position(|press| {
                press.control == id
                    && press.lease.owner().node == target
                    && press.is_for(surface, seat)
            }) else {
                return true;
            };
            if !self.space_presses.0.remove(index).live(tree, control) {
                return true;
            }
        }
        let source = ChangeSource::Keyboard;
        keyboard_click(tree, surface, seat, target);
        self.handle_with_reason(
            tree,
            input.store,
            surface,
            ControlInput {
                target,
                source,
                seat,
                event: ControlEvent::Activate,
            },
            ChangeReason::TriggerToggle,
        );
        true
    }

    fn navigate_choices(&mut self, input: &mut RoutedInput<'_>, source: ChangeSource) -> bool {
        let tree = &mut *input.tree;
        let surface = input.surface;
        let seat = input.seat;
        let Some(id) = tree
            .input_control_key()
            .and_then(|owner| self.control(owner))
        else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        let key = match input.event {
            InputEvent::KeyDown { stroke, .. } => &stroke.key,
            InputEvent::Navigate { direction, .. } => &KeyCode::Arrow(*direction),
            _ => return false,
        };
        let radio = choices.kind == ControlKind::RadioGroup;
        let automatic = radio && !choices.manual;
        let orientation = match (radio, key) {
            (true, KeyCode::Arrow(NavDirection::Left | NavDirection::Right)) => {
                Orientation::Horizontal
            }
            (true, KeyCode::Arrow(NavDirection::Up | NavDirection::Down)) => Orientation::Vertical,
            _ => choices.orientation,
        };
        let focused = tree.focused_for_seat(seat);
        let next = next_roving(
            tree,
            surface,
            seat,
            choices.focus_order.iter().copied(),
            focused,
            key,
            orientation,
        );
        if let Some(next) = next.filter(|node| Some(*node) != focused)
            && tree.navigate_focus_for_seat(surface, seat, next)
            && automatic
        {
            self.activate_focused_choice(
                tree,
                input.store,
                id,
                EditOrigin {
                    target: next,
                    surface,
                    source,
                    seat,
                },
            );
        }
        true
    }

    pub(super) fn collect_choice_gesture(
        &mut self,
        collect: &mut GestureCollector<'_>,
        store: &DataStore,
    ) {
        let tree = collect.tree();
        let Some((id, target)) = self.target(tree, collect.target()) else {
            return;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let gesture = collect.gesture();
        let Some(sequence) = tree.gesture_arena().sequence(gesture).copied() else {
            return;
        };
        let surface = sequence.surface;
        let seat = sequence.seat;
        let pointer = sequence.key.pointer;
        if control.part(TRIGGER) != Some(target)
            || choices.loading
            || !tree.window_has_focus(surface)
            || !tree.can_interact_for_seat(surface, seat, target, Interaction::Edit)
        {
            return;
        }
        let Some(occupant) = tree.occupant_epoch(target) else {
            return;
        };
        let owner = OwnerStamp {
            node: target,
            occupant,
            registration_gen: control.generation,
        };
        let depth = std::iter::successors(Some(target), |&node| tree.parent(node))
            .take_while(|&node| node != surface)
            .count()
            + 1;
        match choices.kind {
            ControlKind::Switch if control.can_write(store) => {
                let spec = GestureSpec::AxisDrag {
                    axis: DragAxis::Horizontal,
                    slop: tree.gesture_slop(pointer),
                };
                let _ = collect.register(GestureRegistration {
                    owner,
                    spec,
                    depth,
                    immediate: false,
                    strict_tap: false,
                });
            }
            ControlKind::HoldButton
                if choices
                    .hold
                    .is_none_or(|hold| hold.can_resume(tree, surface, seat, target)) =>
            {
                let action = press_target(control, target);
                if action.is_none() && !self.has_wrapped_layer_action(tree, target) {
                    return;
                }
                let Some(pressed) = tree.occupant_id(collect.target()) else {
                    return;
                };
                let resumed = choices
                    .hold
                    .filter(|hold| hold.can_resume(tree, surface, seat, target))
                    .map_or(Duration::ZERO, |hold| hold.elapsed);
                let seat_stamp = tree.seat_stamp(seat);
                let identity = tree.semantics_id(target);
                let focused = tree.focused_for_seat(seat) == Some(target);
                let duration = choices.hold_duration;
                let remaining = duration.saturating_sub(resumed);
                let millis =
                    u64::try_from(remaining.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX);
                let Ok(candidate) = collect.register_controller_hold(
                    owner,
                    depth,
                    millis,
                    choices.cancel_threshold,
                    true,
                ) else {
                    return;
                };
                let hold = Hold {
                    surface,
                    target,
                    seat_stamp,
                    source: pointer.source(),
                    generation: control.generation,
                    identity,
                    action,
                    binding_version: choices.press_binding.version,
                    focused,
                    input: HoldInput::Pointer {
                        contact: (sequence.key.device, pointer),
                        pressed,
                        gesture,
                        candidate,
                        started_ns: sequence.time_ns,
                        resumed,
                    },
                    duration,
                    elapsed: resumed,
                    fractional_decay_ns: 0.0,
                    decaying: false,
                };
                if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                    choices.hold = Some(hold);
                }
            }
            _ => {}
        }
    }

    fn finish_switch_drag(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let InputEvent::PointerUp {
            button: PointerButton::Primary,
            ..
        } = input.event
        else {
            return false;
        };
        let Some(gesture) = input.gesture_before else {
            return false;
        };
        let tree = &mut *input.tree;
        let arena = tree.gesture_arena();
        let Some(sequence) = arena.sequence(gesture) else {
            return false;
        };
        let Some(winner) = arena.winner_registration(gesture) else {
            return false;
        };
        let target = winner.owner.node;
        let Some((id, _)) = self.target(tree, target) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        if sequence.phase != SequencePhase::Ended
            || sequence.surface != input.surface
            || !matches!(
                winner.spec,
                GestureSpec::AxisDrag {
                    axis: DragAxis::Horizontal,
                    ..
                }
            )
            || choices.kind != ControlKind::Switch
            || control.part(TRIGGER) != Some(target)
            || winner.owner.registration_gen != control.generation
            || tree.occupant_epoch(target) != Some(winner.owner.occupant)
            || input.target.is_none_or(|hit| !within(tree, hit, target))
        {
            return false;
        }
        let Some(([start, _], [end, _])) = tree
            .layout_point(target, sequence.down)
            .zip(tree.layout_point(target, sequence.last))
        else {
            return true;
        };
        let checked =
            (end - start) * drag_sign(Orientation::Horizontal, is_rtl(tree, target)) > 0.0;
        if start != end && checked != control.accepted.as_bool().unwrap_or(choices.last_switch) {
            self.handle_with_reason(
                tree,
                input.store,
                input.surface,
                ControlInput {
                    target,
                    source: sequence.key.pointer.source(),
                    seat: sequence.seat,
                    event: ControlEvent::Commit(UiValue::Bool(checked)),
                },
                ChangeReason::Drag,
            );
        }
        true
    }

    fn start_hold(&mut self, input: &mut RoutedInput<'_>, source: ChangeSource) -> bool {
        let tree = &mut *input.tree;
        let event = input.event;
        let surface = input.surface;
        let seat = input.seat;
        let (node, key) = match event {
            InputEvent::PointerDown {
                id: pointer,
                button: PointerButton::Primary,
                ..
            }
            | InputEvent::PointerMove { id: pointer, .. } => {
                let Some((id, _)) = input.target.and_then(|node| self.target(tree, node)) else {
                    return false;
                };
                let Behavior::Choices(choices) = &self.controls[id].behavior else {
                    return false;
                };
                let Some(mut hold) = choices.hold.filter(|hold| {
                    hold.seat() == seat
                        && matches!(hold.input, HoldInput::Pointer { contact, .. }
                            if contact == (input.pointer_device, *pointer))
                }) else {
                    return false;
                };
                if matches!(event, InputEvent::PointerDown { .. }) {
                    hold.focused = tree.focused_for_seat(seat) == Some(hold.target);
                    self.begin_hold(tree, id, hold);
                } else {
                    self.advance_pointer_hold(tree, input.store, id, hold, Duration::ZERO);
                }
                return true;
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if !stroke.modifiers.shortcut() => {
                let target = tree
                    .input_control_key()
                    .or_else(|| tree.input_activation())
                    .or_else(|| tree.focused_for_seat(seat));
                let Some(target) = target else {
                    return false;
                };
                let Some((id, _)) = self.target(tree, target) else {
                    return false;
                };
                let binding = match &self.controls[id].behavior {
                    Behavior::Choices(choices) => choices.hold_binding,
                    _ => None,
                };
                let Some(key) = HoldKey::from_key_with_binding(&stroke.key, binding) else {
                    return false;
                };
                (
                    target,
                    HoldInput::Key {
                        logical: key,
                        physical: stroke.physical_key,
                        device: input.pointer_device,
                    },
                )
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            } => {
                let Some(target) = tree.input_activation() else {
                    return false;
                };
                (target, HoldInput::GamepadSouth)
            }
            InputEvent::GamepadAxis {
                seat,
                axis: axis @ (GamepadAxis::L2 | GamepadAxis::R2),
                value,
            } if *value >= 0.5 => {
                let Some(target) = tree.focused_for_seat(*seat) else {
                    return false;
                };
                let Some((id, _)) = self.target(tree, target) else {
                    return false;
                };
                let matches_binding = matches!(
                    &self.controls[id].behavior,
                    Behavior::Choices(choices)
                        if choices.kind == ControlKind::HoldButton
                            && choices.hold_binding == Some(HoldBinding::Trigger(*axis))
                );
                if !matches_binding {
                    return false;
                }
                (target, HoldInput::GamepadTrigger(*axis))
            }
            _ => return false,
        };
        let Some((id, target)) = self.target(tree, node) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        let resumed_elapsed = choices
            .hold
            .filter(|hold| hold.can_resume(tree, surface, seat, target))
            .map(|hold| hold.elapsed);
        if choices.kind != ControlKind::HoldButton
            || choices.loading
            || (choices.hold.is_some() && resumed_elapsed.is_none())
            || control.part(TRIGGER) != Some(target)
            || !tree.window_has_focus(surface)
            || !tree.can_interact_for_seat(surface, seat, target, Interaction::Edit)
            || tree.focused_for_seat(seat) != Some(target)
        {
            return false;
        }
        let action = press_target(control, target);
        if action.is_none() && !self.has_wrapped_layer_action(tree, target) {
            return false;
        }
        let hold = Hold {
            surface,
            target,
            seat_stamp: tree.seat_stamp(seat),
            source: if matches!(key, HoldInput::GamepadSouth) {
                ChangeSource::Gamepad
            } else {
                source
            },
            generation: control.generation,
            identity: tree.semantics_id(target),
            action,
            binding_version: choices.press_binding.version,
            focused: tree.focused_for_seat(seat) == Some(target),
            input: key,
            duration: choices.hold_duration,
            elapsed: resumed_elapsed.unwrap_or(Duration::ZERO),
            fractional_decay_ns: 0.0,
            decaying: false,
        };
        self.begin_hold(tree, id, hold);
        true
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Hold confirmation shares target, surface, seat, and source routing credentials"
    )]
    pub(crate) fn confirm_hold(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        surface: NodeId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> (bool, Option<EditKey>) {
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return (false, None);
        };
        if choices.kind != ControlKind::HoldButton || control.part(TRIGGER) != Some(target) {
            return (false, None);
        }
        if choices.loading {
            return (true, None);
        }
        let action = press_target(control, target);
        if action.is_none() && !self.has_wrapped_layer_action(tree, target) {
            return (true, None);
        }
        if !tree.window_has_focus(surface)
            || !tree.can_interact_for_seat(surface, seat, target, Interaction::Edit)
        {
            return (true, None);
        }
        let mut resumed_elapsed = Duration::ZERO;
        if let Some(hold) = choices.hold {
            if hold.can_resume(tree, surface, seat, target) {
                resumed_elapsed = hold.elapsed;
            } else if hold.live(tree, control) {
                if !matches!(hold.input, HoldInput::Confirm)
                    || hold.seat() != seat
                    || hold.source != source
                    || hold.surface != surface
                    || hold.elapsed < hold.duration
                {
                    return (true, None);
                }
                let emitted = emit_press(tree, control, id, target, surface, seat, source);
                self.end_hold(tree, id);
                self.project(tree, id);
                let (_, activated) = self.activate_wrapped_layer_part_detailed(
                    tree,
                    store,
                    EditOrigin {
                        target,
                        surface,
                        seat,
                        source,
                    },
                );
                return (true, activated.or(emitted));
            } else {
                self.end_hold(tree, id);
            }
        }
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return (true, None);
        };
        if tree.focused_for_seat(seat) != Some(target)
            && (!tree.set_focus_for_seat(surface, seat, target)
                || tree.focused_for_seat(seat) != Some(target))
        {
            return (true, None);
        }
        let hold = Hold {
            surface,
            target,
            seat_stamp: tree.seat_stamp(seat),
            source,
            generation: control.generation,
            identity: tree.semantics_id(target),
            action,
            binding_version: choices.press_binding.version,
            focused: true,
            input: HoldInput::Confirm,
            duration: choices.hold_duration,
            elapsed: resumed_elapsed,
            fractional_decay_ns: 0.0,
            decaying: false,
        };
        self.begin_hold(tree, id, hold);
        (true, None)
    }

    fn begin_hold(&mut self, tree: &mut UiTree, id: ControlId, hold: Hold) {
        // The timed controller's wake lease drives progress and decay on the host clock.
        if !self.timed.insert(tree, id, self.controls[id].root) {
            self.end_hold(tree, id);
            return;
        }
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.hold = Some(hold);
        }
        self.project(tree, id);
    }

    fn end_hold(&mut self, tree: &mut UiTree, id: ControlId) {
        self.timed.remove(&id);
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior
            && let Some(
                hold @ Hold {
                    input:
                        HoldInput::Pointer {
                            contact: (device, pointer),
                            pressed,
                            gesture,
                            candidate,
                            ..
                        },
                    ..
                },
            ) = choices.hold.take()
        {
            if hold.has_pointer_capture(tree)
                && tree
                    .gesture_arena()
                    .sequence(gesture)
                    .is_some_and(|sequence| {
                        sequence.winner == Some(candidate)
                            || sequence.winner.is_none() && !matches!(pointer, PointerId::Touch(_))
                    })
            {
                let _ = tree.release_pointer_capture_for_device(device, pointer, pressed.node);
            }
            tree.cancel_gesture_candidate(gesture, candidate);
        }
    }

    fn advance_pointer_hold(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mut hold: Hold,
        elapsed: Duration,
    ) {
        let HoldInput::Pointer {
            gesture,
            candidate,
            started_ns,
            resumed,
            ..
        } = hold.input
        else {
            return;
        };
        if hold.elapsed == hold.duration {
            return;
        }
        let elapsed = hold
            .elapsed
            .saturating_add(elapsed.min(Duration::from_millis(50)));
        let since_start = elapsed.saturating_sub(resumed);
        let since_start_ns = u64::try_from(since_start.as_nanos()).unwrap_or(u64::MAX);
        let now = started_ns
            .saturating_add(since_start_ns)
            .max((tree.input_time() * 1e9) as u64);
        if tree
            .next_gesture_deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            let _ = tree.advance_gestures(now);
        }
        if !hold.live(tree, &self.controls[id]) {
            self.end_hold(tree, id);
        } else {
            let claimed = tree.gesture_arena().candidate_state(gesture, candidate)
                == Some(CandidateState::Claimed);
            hold.elapsed = if claimed {
                hold.duration
            } else {
                let sampled =
                    resumed.saturating_add(Duration::from_nanos(now.saturating_sub(started_ns)));
                sampled.min(hold.duration.saturating_sub(Duration::from_nanos(1)))
            };
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                choices.hold = Some(hold);
            }
            if claimed {
                emit_press(
                    tree,
                    &self.controls[id],
                    id,
                    hold.target,
                    hold.surface,
                    hold.seat(),
                    hold.source,
                );
                let _ = self.activate_wrapped_layer_part_detailed(
                    tree,
                    store,
                    EditOrigin {
                        target: hold.target,
                        surface: hold.surface,
                        seat: hold.seat(),
                        source: hold.source,
                    },
                );
            }
        }
        self.project(tree, id);
    }

    pub(super) fn advance_choices(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
    ) {
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let Some(mut hold) = choices.hold else {
            self.end_hold(tree, id);
            return;
        };
        let decay_rate = choices.decay_rate;
        if hold.decaying {
            if !hold.live(tree, control) || decay_rate <= 0.0 {
                self.end_hold(tree, id);
                self.project(tree, id);
                return;
            }
            hold.decay(elapsed.min(Duration::from_millis(50)), decay_rate);
            if hold.elapsed.is_zero() {
                self.end_hold(tree, id);
            } else if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                choices.hold = Some(hold);
            }
            self.project(tree, id);
            return;
        }
        if matches!(hold.input, HoldInput::Pointer { .. }) && hold.live(tree, control) {
            self.advance_pointer_hold(tree, store, id, hold, elapsed);
            return;
        }
        if !hold.live(tree, control) {
            self.end_hold(tree, id);
        } else if hold.elapsed < hold.duration {
            hold.elapsed = hold
                .elapsed
                .saturating_add(elapsed.min(Duration::from_millis(50)))
                .min(hold.duration);
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                choices.hold = Some(hold);
            }
            if hold.elapsed == hold.duration && !matches!(hold.input, HoldInput::Confirm) {
                emit_press(
                    tree,
                    &self.controls[id],
                    id,
                    hold.target,
                    hold.surface,
                    hold.seat(),
                    hold.source,
                );
                let _ = self.activate_wrapped_layer_part_detailed(
                    tree,
                    store,
                    EditOrigin {
                        target: hold.target,
                        surface: hold.surface,
                        seat: hold.seat(),
                        source: hold.source,
                    },
                );
            }
        } else {
            return;
        }
        self.project(tree, id);
    }
}

impl BaseRuntime {
    /// Projects a normalized hold sample onto a physical fill, preserving its authored transform.
    pub fn project_hold_fill(tree: &mut UiTree, fill: NodeId, progress: f32) -> bool {
        let progress = if tree.reduced_motion() && progress > 0.0 {
            1.0
        } else {
            progress.clamp(0.0, 1.0)
        };
        let rtl = tree.resolved_layout_direction(fill) == fret_core::Direction::Rtl;
        let mut transform = tree.transform(fill).unwrap_or_default();
        let origin = if rtl { 1.0 } else { 0.0 };
        if transform.scale[0] == progress && transform.origin[0] == origin {
            return true;
        }
        transform.scale[0] = progress;
        transform.origin[0] = origin;
        tree.node_mut(fill)
            .and_then(|mut node| node.set_transform(transform))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::BaseRuntime;
    use fret_core::{
        ActiveInputDevice, InputEvent, PseudoState, SeatId, UiTree,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{DataStore, parse_blueprint};
    use std::time::Duration;

    #[test]
    fn hold_button_projects_ready_state_and_label_without_hold_fill() {
        let source = r#"@fret(1)
action seal() = "seal"
export component Main() {
    hold_button(hold_ms: 100) {
        on press => emit seal()
        stack &trigger(key: "trigger", w: 120px, h: 36px, a11y_label: "Seal") as export part trigger {
            text("Confirm again", key: "ready", a11y: .decorative) as export part hold_ready
        }
    }
}"#;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(source).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 120.0])));
        let trigger = mount.named_node("trigger").unwrap();
        assert!(tree.set_focus_in(root, trigger));
        assert!(
            !tree.pseudo_state(trigger).contains(PseudoState::CHECKED),
            "resting hold button must not be checked"
        );
        let confirm = InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        };
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                confirm.clone(),
                Default::default()
            )
            .consumed
        );
        for frame in 1..=4 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        }
        base.flush(&mut tree, &mut store, &mut mount).unwrap();
        assert_eq!(tree.state_attr(trigger, "data-state"), Some("ready"));
        assert!(
            tree.pseudo_state(trigger).contains(PseudoState::CHECKED),
            "ready hold button must set CHECKED even without hold_fill part"
        );
        assert_eq!(
            tree.semantic_node(trigger)
                .and_then(|node| node.label)
                .as_deref(),
            Some("Confirm again. Seal")
        );
    }
}
