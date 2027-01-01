use crate::controls::ControlAdmission;
use crate::controls::props::{TypedProps, value_props};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, EditPhase, EventKind, FocusMode, InputEvent, InputRoutePolicy,
    KeyCode, KeyStroke, NodeId, OccupantId, PointerButton, PointerId, PseudoState as P, SeatId,
    SeatStamp, SelectionCore, SelectionDelta, UiTree,
    behaviors::{FocusScope, Interaction, SelectionMode},
    input::{
        ArenaCandidateId, CandidateState, ControlKeys, CueTrigger, DragAxis, GamepadAxis,
        GestureCollector, GestureId, GestureSpec, InputDeviceId, NavDirection, OwnerStamp,
        PhysicalKey, SequencePhase,
    },
    layout::Display,
    semantics::{Orientation, SemanticsActions as A, SemanticsFlags, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue,
    frame::SettlementOutcome,
    schema::{PartId, PartPlacement, PropSpec, PropType},
};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use super::{
    BaseRuntime, PointerContact, collection::sync_selection_readback,
    disclosure::WrappedDisclosureState, input::RoutedInput, next_roving, roving_keys, within,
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
const RADIO_INDICATOR: PartId = PartId("radio_indicator");
const RADIO_DOT: PartId = PartId("radio_dot");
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
const RADIO_PARTS: [ControlPartSpec; 5] = [
    ITEM_PARTS[0],
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(INDICATOR.0, Count::ZeroOrMore)
    },
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(DOT.0, Count::ZeroOrMore)
    },
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(RADIO_INDICATOR.0, Count::ZeroOrMore)
    },
    ControlPartSpec {
        placement: PartPlacement::DescendantOf(ITEM.0),
        ..ControlPartSpec::new(RADIO_DOT.0, Count::ZeroOrMore)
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
const HOLD_PRESSED_STATUS: &[&str] = &[
    "data-state",
    "data-progress",
    "data-active",
    "data-disabled",
    "data-loading",
    "data-invalid",
    "data-pressed",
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
const RADIO_MARK: P = ON_OFF;
const BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, P::OPEN, BUTTON_STATUS),
    project(Some(TRIGGER), Role::Button, P::OPEN, BUTTON_STATUS),
];
const HOLD_BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Box, P::empty(), HOLD_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::CHECKED.union(P::OPEN),
        HOLD_STATUS,
    ),
];
const BUTTON_WRAPPED_TOGGLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, ON_OFF, PRESSED_STATUS),
    project(Some(TRIGGER), Role::Button, ON_OFF, PRESSED_STATUS),
];
const HOLD_BUTTON_WRAPPED_TOGGLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Box, P::empty(), HOLD_STATUS),
    project(Some(TRIGGER), Role::Button, ON_OFF, HOLD_PRESSED_STATUS),
];
const BUTTON_SORTABLE_STATUS: &[&str] = &[
    "data-state",
    "data-invalid",
    "data-disabled",
    "data-loading",
    "data-dragging",
];
const HOLD_SORTABLE_STATUS: &[&str] = &[
    "data-state",
    "data-progress",
    "data-active",
    "data-disabled",
    "data-loading",
    "data-dragging",
];
const BUTTON_WRAPPED_SORTABLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, P::DRAGGING, BUTTON_SORTABLE_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::DRAGGING,
        BUTTON_SORTABLE_STATUS,
    ),
];
const HOLD_BUTTON_WRAPPED_SORTABLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Box, P::empty(), HOLD_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::CHECKED.union(P::DRAGGING),
        HOLD_SORTABLE_STATUS,
    ),
];
const TOGGLE_ITEM_WRAPPER_PROJECTIONS: &[crate::ProjectionSpec] =
    &[project(Some(ITEM), Role::Auto, ON_OFF, PRESSED_STATUS)];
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
        project(Some(RADIO_INDICATOR), Role::Box, RADIO_MARK, STATUS),
        project(Some(RADIO_DOT), Role::Box, RADIO_MARK, STATUS),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WrappedToggleItemState {
    checked: bool,
    invalid: bool,
    writable: bool,
    duplicate: bool,
    position: usize,
    set_size: usize,
    orientation: Orientation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrappedDelegateKind {
    Disclosure,
    ToggleItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WrappedDelegateStamp {
    kind: WrappedDelegateKind,
    controller: ControlId,
    generation: u32,
    wrapper: OccupantId,
    key_hash: u64,
}

fn row_key_hash(key: Option<&RowKey>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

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
    item_keys: Vec<RowKey>,
    group_glyphs: Vec<(NodeId, NodeId)>,
    last_switch: bool,
    loading: bool,
    press_binding: PressBinding,
    hold_duration: Duration,
    cancel_threshold: f32,
    decay_rate: f64,
    hold_binding: Option<HoldBinding>,
    hold: Option<Hold>,
    wrapped_disclosure: Option<WrappedDisclosureState>,
    wrapped_toggle_item: Option<WrappedToggleItemState>,
    wrapped_sortable_handle: Option<crate::controls::sortable::WrappedSortableHandleState>,
    wrapped_items: SmallVec<[(NodeId, OccupantId); 4]>,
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
    delegate: Option<WrappedDelegateStamp>,
    delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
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

#[cfg(test)]
impl SpacePressTable {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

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
        delegate: Option<WrappedDelegateStamp>,
    },
    Disclosure {
        wrapper: OccupantId,
        key_hash: u64,
    },
    ToggleItem {
        wrapper: OccupantId,
        key_hash: u64,
    },
}

impl SpacePress {
    fn is_for(&self, surface: NodeId, seat: SeatId) -> bool {
        self.lease.surface() == surface && self.lease.seat() == seat
    }

    fn matches_wrapper(&self, controller: ControlId, wrapper: NodeId) -> bool {
        if self.lease.owner().node() == wrapper {
            return true;
        }
        match &self.binding {
            SpaceBinding::Button { delegate, .. } => delegate.is_some_and(|stamp| {
                stamp.controller == controller && stamp.wrapper.node() == wrapper
            }),
            SpaceBinding::Disclosure { wrapper: w, .. }
            | SpaceBinding::ToggleItem { wrapper: w, .. } => {
                self.control == controller && w.node() == wrapper
            }
        }
    }

    fn held(&self, runtime: &BaseRuntime, tree: &UiTree, control: &ControlState) -> bool {
        tree.control_space_pressed_for_seat(self.lease.seat(), self.lease.owner().node())
            && self.live(runtime, tree, control)
    }

    fn live(&self, runtime: &BaseRuntime, tree: &UiTree, control: &ControlState) -> bool {
        let target = self.lease.owner().node();
        let bound = match (&self.binding, &control.behavior) {
            (
                SpaceBinding::Button {
                    action,
                    version,
                    delegate,
                },
                Behavior::Choices(choices),
            ) => {
                !choices.loading
                    && *version == choices.press_binding.version
                    && button_trigger(control) == target
                    && press_target(control, target) == *action
                    && runtime.wrapped_delegate_stamp(tree, target) == *delegate
            }
            (SpaceBinding::Disclosure { wrapper, key_hash }, Behavior::Disclosure(disclosure)) => {
                control.writable()
                    && wrapper.is_live_in(tree)
                    && row_key_hash(control.keys.get(&wrapper.node())) == *key_hash
                    && if wrapper.node() == target {
                        disclosure.is_owned_trigger(tree, control, target)
                    } else {
                        runtime.wrapped_disclosure_owner(tree, target)
                            == Some((self.control, wrapper.node()))
                    }
            }
            (SpaceBinding::ToggleItem { wrapper, key_hash }, Behavior::Choices(choices)) => {
                choices.kind == ControlKind::ToggleGroup
                    && control.writable()
                    && !control.waiting_for_receipt()
                    && wrapper.is_live_in(tree)
                    && row_key_hash(control.keys.get(&wrapper.node())) == *key_hash
                    && if wrapper.node() == target {
                        choices.is_owned_item(tree, control, target)
                            && !choices.duplicates.contains(&target)
                    } else {
                        runtime.wrapped_toggle_item_owner(tree, target)
                            == Some((self.control, wrapper.node()))
                    }
            }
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
            tree.cancel_control_space_press_for_seat(self.lease.seat(), self.lease.owner().node());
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

    fn can_resume(
        self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        target: NodeId,
        delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
    ) -> bool {
        self.decaying
            && self.surface == surface
            && self.target == target
            && self.seat_stamp == tree.seat_stamp(seat)
            && self.delegated_menu == delegated_menu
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
                .is_some_and(|capture| capture.target == pressed.node() && capture.button == button)
    }

    fn live(
        self,
        tree: &UiTree,
        control: &ControlState,
        delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
        menu_action_ok: bool,
    ) -> bool {
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        !choices.loading
            && tree.is_seat_stamp_live(self.seat_stamp)
            && self.generation == control.generation
            && self.binding_version == choices.press_binding.version
            && self.delegated_menu == delegated_menu
            && (self.delegated_menu.is_none() || menu_action_ok)
            && self.duration == choices.hold_duration
            && self.identity == tree.semantics_id(self.target)
            && control.part(TRIGGER) == Some(self.target)
            && press_target(control, self.target) == self.action
            && tree.window_has_focus(self.surface)
            && tree.input_route_policy_for_seat(self.surface, self.seat(), self.target)
                != InputRoutePolicy::EngineOnly
            && ControlAdmission::Routed(self.surface, self.seat()).allows(
                tree,
                self.target,
                Interaction::Edit,
            )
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

fn check_state(checked: Option<bool>) -> &'static str {
    match checked {
        Some(true) => "checked",
        Some(false) => "unchecked",
        None => "mixed",
    }
}

// Mount and recycled rows must paint their accepted value on the first frame.
// Arm implicit motion only when that projected value actually changes.
fn sync_mark_motion(tree: &mut UiTree, node: NodeId, source: NodeId, state: &str) {
    match tree.state_attr(source, "data-state") {
        None => tree.set_transitions_suspended(node, true),
        Some(previous) if previous != state => tree.set_transitions_suspended(node, false),
        Some(_) => {}
    }
}

impl Choices {
    // Group marks are visual subscribers of Item / Trigger, not independent
    // semantic parts. Resolve exported glyphs only while reconciling parts.
    pub(in crate::runtime) fn sync_group_glyphs(
        &mut self,
        tree: &UiTree,
        mount: &fret_data::runtime::MountedBundle,
        parts: &[crate::PartBinding],
    ) {
        self.group_glyphs.clear();
        for part in parts {
            for &indicator in tree.children(part.node) {
                if mount.part(indicator) == Some(INDICATOR.0) {
                    for &glyph in tree.children(indicator) {
                        if mount.part(glyph) == Some(GLYPH.0) {
                            self.group_glyphs.push((part.node, glyph));
                        }
                    }
                }
            }
        }
    }

    pub(in crate::runtime) fn is_loading(&self) -> bool {
        self.loading
    }

    pub(in crate::runtime) fn is_activatable_button(&self) -> bool {
        self.kind == ControlKind::Button && !self.loading
    }

    pub(super) fn wrapped_disclosure(&self) -> Option<WrappedDisclosureState> {
        self.wrapped_disclosure
    }

    pub(in crate::runtime) fn is_toggle_group(&self) -> bool {
        self.kind == ControlKind::ToggleGroup
    }

    pub(in crate::runtime) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        matches!(tree.effective_layout_display(node), Some(Display::Contents))
    }

    pub(in crate::runtime) fn wrapped_item_for(&self, wrapper: NodeId) -> Option<OccupantId> {
        self.wrapped_items
            .iter()
            .find_map(|&(node, occupant)| (node == wrapper).then_some(occupant))
    }

    pub(in crate::runtime) fn take_wrapped_items(&mut self) -> SmallVec<[(NodeId, OccupantId); 4]> {
        std::mem::take(&mut self.wrapped_items)
    }

    pub(in crate::runtime) fn take_wrapped_item_for(
        &mut self,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        let index = self
            .wrapped_items
            .iter()
            .position(|&(node, _)| node == wrapper)?;
        Some(self.wrapped_items.swap_remove(index).1)
    }

    fn is_owned_item(&self, tree: &UiTree, control: &ControlState, node: NodeId) -> bool {
        !(matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup
        ) && is_inside_choice_item(tree, control.root, node, &control.parts))
    }

    fn effective_item(&self, tree: &UiTree, node: NodeId) -> NodeId {
        self.wrapped_item_for(node)
            .filter(|occupant| occupant.is_live_in(tree))
            .map_or(node, |occupant| occupant.node())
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
            item_keys: Vec::new(),
            group_glyphs: Vec::new(),
            last_switch: false,
            loading: false,
            press_binding: PressBinding::default(),
            hold_duration: Duration::from_millis(600),
            cancel_threshold: 12.0,
            decay_rate: 0.0,
            hold_binding: None,
            hold: None,
            wrapped_disclosure: None,
            wrapped_toggle_item: None,
            wrapped_sortable_handle: None,
            wrapped_items: SmallVec::new(),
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

    pub(in crate::runtime) fn wrapped_sortable_handle(
        &self,
    ) -> Option<crate::controls::sortable::WrappedSortableHandleState> {
        self.wrapped_sortable_handle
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
        tree: &'a UiTree,
        control: &'a ControlState,
    ) -> impl Iterator<Item = (NodeId, &'a RowKey)> {
        items(self, tree, control).filter(|(node, _)| !self.duplicates.contains(node))
    }

    fn normalize(&self, tree: &UiTree, control: &ControlState) -> Option<UiValue> {
        let value = control.controlled_value().accepted;
        match self.kind {
            ControlKind::Switch if value.as_bool().is_none() => {
                Some(UiValue::Bool(self.last_switch))
            }
            ControlKind::ToggleGroup => {
                let mut selected: Vec<_> = self
                    .items(tree, control)
                    .filter(|(_, key)| selection_contains(value, key))
                    .map(|(_, key)| key.to_value())
                    .collect();
                if selected.is_empty() && !self.allow_empty {
                    let first = self
                        .items(tree, control)
                        .find(|(node, _)| tree.is_available(*node));
                    if let Some((_, key)) = first.or_else(|| self.items(tree, control).next()) {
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
            let key = item_key(self, tree, control, target)?;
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
                    .items(tree, control)
                    .filter(|(node, _)| {
                        ControlAdmission::Routed(surface, seat).allows(
                            tree,
                            *node,
                            Interaction::Edit,
                        )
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
                let key = item_key(self, tree, control, target)?;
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
        let key = item_key(self, tree, control, target)?;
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
        let selected_set = (crate::controls::props::list_or_single(value).len() > 8)
            .then(|| selection_keys(value));
        let is_selected = |key: &RowKey| {
            selected_set
                .as_ref()
                .map_or_else(|| selection_contains(value, key), |set| set.contains(key))
        };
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
                let mut total = 0;
                let mut checked_all = 0;
                let mut unblocked = 0;
                let mut checked_unblocked = 0;
                for (node, key) in self.items(tree, control) {
                    let selected = usize::from(is_selected(key));
                    total += 1;
                    checked_all += selected;
                    if unblocked_within_group(tree, node, control.root) {
                        unblocked += 1;
                        checked_unblocked += selected;
                    }
                    let editable =
                        ControlAdmission::Semantic(surface).allows(tree, node, Interaction::Edit);
                    if editable {
                        members += 1;
                        checked += selected;
                    }
                    if editable || tree.is_available(node) {
                        available += 1;
                        checked_available += selected;
                    }
                }
                can_select_all = members != 0
                    && trigger.is_some_and(|target| {
                        ControlAdmission::Semantic(surface).allows(tree, target, Interaction::Edit)
                    });
                let (checked, members) = if members != 0 {
                    (checked, members)
                } else if available != 0 {
                    (checked_available, available)
                } else if unblocked != 0 {
                    (checked_unblocked, unblocked)
                } else {
                    (checked_all, total)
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
        if self.kind == ControlKind::CheckboxGroup {
            for &(source, glyph) in &self.group_glyphs {
                let checked = if Some(source) == trigger {
                    check
                } else {
                    Some(
                        !self.duplicates.contains(&source)
                            && control.keys.get(&source).is_some_and(is_selected),
                    )
                };
                sync_mark_motion(tree, glyph, source, check_state(checked));
            }
        } else {
            self.project_state(&mut root, check);
        }
        if let Some(key) = items(self, tree, control)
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
            let mut activation_keys = self.activation_keys();
            if let Some(wd) = self.wrapped_disclosure
                && wd.accordion
            {
                activation_keys |= roving_keys(wd.orientation);
            }
            if let Some(ws) = self.wrapped_sortable_handle
                && ws.enabled
            {
                if !self.loading || ws.keyboard_dragging {
                    activation_keys |= ControlKeys::SPACE | ControlKeys::ENTER;
                }
                if ws.keyboard_dragging {
                    activation_keys |=
                        ControlKeys::HORIZONTAL | ControlKeys::VERTICAL | ControlKeys::EDGES;
                }
            }
            activation(tree, trigger, FocusMode::All, activation_keys);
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
            let editable =
                ControlAdmission::Semantic(surface).allows(tree, trigger, Interaction::Edit);
            projection.semantics.actions = activatable(
                !self.loading
                    && match self.kind {
                        ControlKind::HoldButton | ControlKind::Button => {
                            (standalone || press_target(control, trigger).is_some()) && editable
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
                    .extend(self.items(tree, control).map(|(node, _)| node));
            }
            let mut spec_override: Option<ControlSpec> = None;
            if matches!(self.kind, ControlKind::Button | ControlKind::HoldButton) {
                if let Some(wd) = self.wrapped_disclosure {
                    projection.pseudo.set(P::OPEN, wd.open);
                    if self.kind == ControlKind::Button {
                        projection.state = Some(if wd.open { "open" } else { "closed" });
                    }
                    projection.semantics.controls.extend(wd.content);
                    let disc_disabled = wd.duplicate || wd.locked;
                    projection.semantics.aria_disabled |= disc_disabled;
                    if wd.locked
                        && !tree
                            .authored_semantics(trigger)
                            .is_some_and(|s| s.flags.contains(SemanticsFlags::DISABLED))
                    {
                        projection.semantics.focus_when_disabled = true;
                    }
                    if !self.loading && editable && wd.writable && !disc_disabled {
                        projection.semantics.actions |=
                            A::ACTIVATE | if wd.open { A::COLLAPSE } else { A::EXPAND };
                    }
                    spec_override = Some(ControlSpec {
                        projections: if self.kind == ControlKind::HoldButton {
                            HOLD_BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS
                        } else {
                            BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS
                        },
                        ..*control.spec
                    });
                } else if let Some(wt) = self.wrapped_toggle_item {
                    projection.pseudo.set(P::INVALID, wt.invalid);
                    if self.kind == ControlKind::Button {
                        projection.pseudo.set(P::CHECKED, wt.checked);
                        projection.state = Some(if wt.checked { "checked" } else { "unchecked" });
                    }
                    projection.attr("data-pressed", if wt.checked { "true" } else { "false" });
                    projection.semantics.pressed = Some(wt.checked);
                    projection.semantics.position_in_set = Some(wt.position);
                    projection.semantics.size_of_set = Some(wt.set_size);
                    projection.semantics.aria_disabled |= wt.duplicate;
                    if !self.loading && editable && wt.writable && !wt.duplicate {
                        projection.semantics.actions |= A::ACTIVATE;
                    }
                    spec_override = Some(ControlSpec {
                        projections: if self.kind == ControlKind::HoldButton {
                            HOLD_BUTTON_WRAPPED_TOGGLE_PROJECTIONS
                        } else {
                            BUTTON_WRAPPED_TOGGLE_PROJECTIONS
                        },
                        ..*control.spec
                    });
                } else if let Some(ws) = self.wrapped_sortable_handle {
                    projection.pseudo.set(P::DRAGGING, ws.dragging);
                    tree.set_pseudo_state(trigger, P::DRAGGING, ws.dragging);
                    projection.semantics.pressed = Some(ws.dragging);
                    if ws.dragging {
                        projection.attr("data-dragging", "true");
                    }
                    if !self.loading && editable && ws.enabled {
                        projection.semantics.actions |= A::ACTIVATE;
                    }
                    spec_override = Some(ControlSpec {
                        projections: if self.kind == ControlKind::HoldButton {
                            HOLD_BUTTON_WRAPPED_SORTABLE_PROJECTIONS
                        } else {
                            BUTTON_WRAPPED_SORTABLE_PROJECTIONS
                        },
                        ..*control.spec
                    });
                }
            }
            let effective_spec = spec_override.as_ref().unwrap_or(control.spec);
            projector.project(
                tree,
                effective_spec,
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
            self.items(tree, control).count()
        } else {
            0
        };
        let mut position = 0;
        for binding in &control.parts {
            let node = binding.node;
            let part = binding.owner.part;
            if part != ITEM {
                if self.kind == ControlKind::RadioGroup
                    && matches!(part, RADIO_INDICATOR | RADIO_DOT)
                {
                    let enclosing_item =
                        std::iter::successors(tree.parent(node), |&node| tree.parent(node))
                            .take_while(|&node| node != control.root)
                            .find_map(|node| {
                                item_key(self, tree, control, node).map(|key| (node, key))
                            });
                    let duplicate =
                        enclosing_item.is_some_and(|(item, _)| self.duplicates.contains(&item));
                    let checked = enclosing_item.is_some_and(|(item, key)| {
                        !self.duplicates.contains(&item) && is_selected(key)
                    });
                    let authored_invalid = |n: NodeId| {
                        tree.authored_semantics(n)
                            .is_some_and(|s| s.flags.contains(SemanticsFlags::INVALID))
                    };
                    let invalid = control.projected_state().contains(P::INVALID)
                        || !self.duplicates.is_empty()
                        || authored_invalid(control.root)
                        || enclosing_item.is_some_and(|(item, _)| authored_invalid(item));
                    let state = if checked { "checked" } else { "unchecked" };
                    // The indicator border and dot must agree on the first frame.
                    sync_mark_motion(tree, node, node, state);
                    let mut projection = Projection {
                        state: Some(state),
                        ..Default::default()
                    };
                    projection.pseudo.set(P::CHECKED, checked);
                    projection.pseudo.set(P::INVALID, invalid);
                    projection.pseudo.set(P::DISABLED, duplicate);
                    projector.project(tree, control.spec, node, Some(part), projection);
                    continue;
                }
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
                                    item_key(self, tree, control, node).map(|key| (node, key))
                                })
                                .is_some_and(|(node, key)| {
                                    !self.duplicates.contains(&node) && is_selected(key)
                                });
                        if active { "checked" } else { "unchecked" }
                    }
                    _ => continue,
                };
                if matches!(part, THUMB | GLYPH | DOT) {
                    sync_mark_motion(tree, node, node, state);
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
            if !self.is_owned_item(tree, control, node) {
                continue;
            }
            let key = control
                .keys
                .get(&node)
                .filter(|_| !self.duplicates.contains(&node));
            let checked = key.is_some_and(is_selected);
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
                let wrapper = Self::is_display_contents(tree, node);
                tree.set_control_suppress_default_click(node, wrapper);
                if wrapper {
                    tree.set_control_focus_mode(node, None);
                    tree.set_control_activation(node, false);
                    tree.set_control_keys(node, ControlKeys::empty());
                    tree.set_strict_pointer_tap(node, false);
                    let spec = ControlSpec {
                        projections: TOGGLE_ITEM_WRAPPER_PROJECTIONS,
                        ..*control.spec
                    };
                    projector.project(tree, &spec, node, Some(ITEM), projection);
                    continue;
                }
            }
            let surface = tree.interaction_root(control.root);
            projection.semantics.actions = activatable(
                key.is_some()
                    && control.writable()
                    && !control.waiting_for_receipt()
                    && ControlAdmission::Semantic(surface).allows(tree, node, Interaction::Edit),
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
                    (_, checked) => check_state(checked),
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

fn unblocked_within_group(tree: &UiTree, node: NodeId, group_root: NodeId) -> bool {
    if tree.kind(node).is_none() || tree.is_exiting_subtree(node) {
        return false;
    }
    std::iter::successors(Some(node), |&current| tree.parent(current))
        .take_while(|&current| current != group_root)
        .all(|current| {
            !tree.authored_pseudo_state(current).contains(P::DISABLED)
                && !tree.pseudo_state(current).contains(P::EXITING)
                && !tree
                    .authored_semantics(current)
                    .is_some_and(|s| s.flags.contains(SemanticsFlags::DISABLED))
                && !tree
                    .semantic_flags(current)
                    .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::AGENT_HIDDEN)
                && tree.effective_layout_display(current) != Some(Display::None)
        })
}

fn item_key<'a>(
    choices: &Choices,
    tree: &UiTree,
    control: &'a ControlState,
    target: NodeId,
) -> Option<&'a RowKey> {
    (choices.is_owned_item(tree, control, target)
        && control
            .parts
            .iter()
            .any(|binding| binding.node == target && binding.owner.part == ITEM))
    .then(|| control.keys.get(&target))
    .flatten()
}

fn items<'a>(
    choices: &'a Choices,
    tree: &'a UiTree,
    control: &'a ControlState,
) -> impl Iterator<Item = (NodeId, &'a RowKey)> {
    control
        .parts
        .iter()
        .filter(|binding| {
            binding.owner.part == ITEM && choices.is_owned_item(tree, control, binding.node)
        })
        .filter_map(|binding| Some((binding.node, control.keys.get(&binding.node)?)))
}

fn value_matches_key(value: &UiValue, key: &RowKey) -> bool {
    match (value, key) {
        (UiValue::Str(value), RowKey::String(key)) => value.as_ref() == key.as_str(),
        (UiValue::I64(value), RowKey::Int(key)) => value == key,
        (UiValue::U64(value), RowKey::Uint(key)) => value == key,
        _ => false,
    }
}

fn selection_contains(accepted: &UiValue, key: &RowKey) -> bool {
    crate::controls::props::list_or_single(accepted)
        .iter()
        .any(|item| value_matches_key(item, key))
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

    Some(EditKey::new(id, control.generation, seat, tx.0))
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
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate)
        {
            return None;
        }
        if choices.kind == ControlKind::Button && button_trigger(control) == target {
            if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit) {
                return None;
            }
            let pressed = emit_press(tree, control, id, target, surface, seat, source);
            let origin = EditOrigin {
                target,
                surface,
                seat,
                source,
            };
            let wrapped = self
                .activate_wrapped_disclosure_trigger(tree, store, origin)
                .or_else(|| self.activate_wrapped_toggle_item(tree, store, origin));
            return wrapped.or(pressed);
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

    pub(super) fn wrapped_button_trigger_eligible(
        &self,
        tree: &UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        choices.kind == ControlKind::Button
            && !choices.loading
            && button_trigger(control) == target
            && ControlAdmission::Routed(surface, seat).allows_wrapped_activation(tree, target)
    }

    pub(super) fn activate_wrapped_button_press(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        if !self.wrapped_button_trigger_eligible(tree, surface, id, target, seat) {
            return None;
        }
        let control = self.controls.get(id)?;
        emit_press(tree, control, id, target, surface, seat, source)
    }

    fn hold_is_live(&self, tree: &UiTree, id: ControlId, hold: Hold) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let delegated_menu = self.wrapped_menu_credential(tree, hold.target);
        let menu_action_ok =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, hold.target);
        hold.live(tree, control, delegated_menu, menu_action_ok)
            && self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate
            && (hold.action.is_some()
                || self.has_wrapped_layer_action(tree, hold.target)
                || self.has_wrapped_disclosure_action(tree, hold.target)
                || self.has_wrapped_toggle_item_action(tree, hold.target)
                || menu_action_ok)
    }

    pub(in crate::runtime) fn cancel_space_press_on_node(
        &mut self,
        tree: &mut UiTree,
        target: NodeId,
    ) {
        self.active.space_presses.0.retain(|press| {
            if press.lease.owner().node() == target {
                press.cancel(tree);
                false
            } else {
                true
            }
        });
    }

    pub(in crate::runtime) fn cancel_hold_on_node(&mut self, tree: &mut UiTree, target: NodeId) {
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
            .filter(|&id| {
                matches!(
                    &self.controls[id].behavior,
                    Behavior::Choices(choices)
                        if choices.kind == ControlKind::HoldButton && choices.hold.is_some()
                )
            })
        else {
            return;
        };
        self.end_hold(tree, id);
        self.project_synced_control(tree, id);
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
        let effective_origin = if choices.kind == ControlKind::ToggleGroup
            && Choices::is_display_contents(tree, origin.target)
        {
            if tree
                .semantic_flags(control.root)
                .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED)
                || tree
                    .semantic_flags(origin.target)
                    .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED)
                || tree.pseudo_state(origin.target).contains(P::DISABLED)
            {
                return None;
            }
            EditOrigin {
                target: choices.effective_item(tree, origin.target),
                ..origin
            }
        } else {
            origin
        };
        if !self.value_edit_allowed(tree, store, id, effective_origin, None) {
            return None;
        }
        let value = choices.selection(tree, control, origin.surface, origin.seat, origin.target)?;
        if !control.accepts_edit(&value) {
            return None;
        }
        let proposal = EditProposal::absolute(value, EditPhase::Commit, reason);
        self.commit_atomic_edit_with(tree, store, id, effective_origin, proposal, |_, _, _, _| {})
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
            if let Some(key) = item_key(choices, tree, control, origin.target).cloned()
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
        let Some(control) = self.controls.get_mut(settled.control()) else {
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
        let root = control.root;
        let parts = &control.parts;
        let kind = choices.kind;
        let next = choices
            .queued_activations
            .settle(tree, settled, |target, key| {
                may_resume
                    && !choices.duplicates.contains(&target)
                    && control.keys.get(&target) == Some(key)
                    && !(matches!(kind, ControlKind::RadioGroup | ControlKind::ToggleGroup)
                        && is_inside_choice_item(tree, root, target, parts))
                    && parts
                        .iter()
                        .any(|part| part.node == target && part.owner.part == ITEM)
            });
        if let Some(origin) = next {
            if control.draft_phase() == Some(DraftPhase::Editing)
                && outcome == SettlementOutcome::Rejected
            {
                self.cancel_edit(tree, settled.control(), false, ChangeReason::StepKey);
            }
            self.commit_choice(
                tree,
                store,
                settled.control(),
                origin,
                ChangeReason::StepKey,
            );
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
        let wrapped_button_target = self.controls.get(id).and_then(|control| {
            let Behavior::Choices(choices) = &control.behavior else {
                return None;
            };
            matches!(choices.kind, ControlKind::Button | ControlKind::HoldButton)
                .then(|| button_trigger(control))
        });
        let wrapped_states = wrapped_button_target.map(|trigger| {
            (
                self.wrapped_disclosure_state(tree, trigger),
                self.wrapped_toggle_item_state(tree, trigger),
                self.wrapped_sortable_handle_state(tree, trigger),
            )
        });
        let control = &mut self.controls[id];
        if let Behavior::Choices(choices) = &mut control.behavior {
            if let Some((wd, wt, ws)) = wrapped_states {
                choices.wrapped_disclosure = wd;
                choices.wrapped_toggle_item = wt;
                choices.wrapped_sortable_handle = ws;
            }
            if matches!(choices.kind, ControlKind::Button | ControlKind::HoldButton) {
                self.active.pending_bindings.insert(id);
            }
            if matches!(
                choices.kind,
                ControlKind::CheckboxGroup | ControlKind::ToggleGroup | ControlKind::RadioGroup
            ) {
                choices.duplicates.clear();
                choices.item_keys.clear();
                let mut keys = FxHashSet::default();
                let root = control.root;
                let parts = &control.parts;
                for binding in parts.iter().filter(|binding| {
                    binding.owner.part == ITEM
                        && !(matches!(
                            choices.kind,
                            ControlKind::RadioGroup | ControlKind::ToggleGroup
                        ) && is_inside_choice_item(tree, root, binding.node, parts))
                }) {
                    if let Some(key) = control.keys.get(&binding.node) {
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
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            let keep = press.control != id
                || self
                    .controls
                    .get(id)
                    .is_some_and(|control| press.held(self, tree, control));
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        self.active.space_presses.0 = space_presses;
        let hold_expired = self.controls.get(id).is_some_and(|control| {
            let Behavior::Choices(choices) = &control.behavior else {
                return false;
            };
            choices
                .hold
                .is_some_and(|hold| !self.hold_is_live(tree, id, hold))
        });
        if hold_expired {
            self.end_hold(tree, id);
            return;
        }
        let is_toggle_group = matches!(
            &self.controls[id].behavior,
            Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup
        );
        if is_toggle_group {
            self.sync_wrapped_toggle_items(tree, id);
        }
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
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
            order.extend(
                items
                    .filter(|node| {
                        choices.is_owned_item(tree, control, *node)
                            && control.keys.contains_key(node)
                            && !choices.duplicates.contains(node)
                    })
                    .map(|node| {
                        if choices.kind == ControlKind::ToggleGroup {
                            choices.effective_item(tree, node)
                        } else {
                            node
                        }
                    }),
            );
        }
        if order == choices.focus_order {
            return;
        }
        tree.set_focus_scope(
            root,
            Some(FocusScope::default().with(|scope| {
                scope.roving = true;
                scope.remember_last = choices.kind != ControlKind::RadioGroup;
                scope.tab_order = order.clone();
            })),
        );
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.focus_order = order;
        }
    }

    pub(super) fn is_wrappable_button_trigger(&self, node: NodeId) -> bool {
        let Some(id) = self
            .part_owner(node)
            .filter(|owner| owner.part == TRIGGER)
            .map(|owner| owner.control)
            .or_else(|| self.control(node))
        else {
            return false;
        };
        let control = &self.controls[id];
        matches!(
            control.spec.kind,
            ControlKind::Button | ControlKind::HoldButton
        ) && button_trigger(control) == node
    }

    pub(in crate::runtime) fn find_wrapped_choice_item(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        if !Choices::is_display_contents(tree, wrapper) {
            return None;
        }
        let mut current = *tree.children(wrapper).first()?;
        loop {
            let descend = if tree.layers().is_layer_root(current) || !tree.is_available(current) {
                false
            } else if (self.is_wrappable_button_trigger(current)
                || (self.control(current).is_none()
                    && self.part_owner(current).is_none()
                    && tree
                        .style(current)
                        .is_some_and(|style| style.focus_mode != FocusMode::None)
                    && tree.eligibility(current).is_focus_eligible()))
                && let Some(occupant) = tree.occupant_id(current)
            {
                return Some(occupant);
            } else {
                true
            };
            current = next_choice_subtree_node(tree, wrapper, current, descend)?;
        }
    }

    fn sync_wrapped_toggle_items(&mut self, tree: &mut UiTree, id: ControlId) {
        let same = {
            let control = &self.controls[id];
            let Behavior::Choices(choices) = &control.behavior else {
                return;
            };
            let mut iter = control.parts.iter().filter_map(|part| {
                (part.owner.part == ITEM
                    && choices.is_owned_item(tree, control, part.node)
                    && control.keys.contains_key(&part.node))
                .then(|| {
                    self.find_wrapped_choice_item(tree, part.node)
                        .map(|occupant| (part.node, occupant))
                })
                .flatten()
            });
            choices
                .wrapped_items
                .iter()
                .all(|expected| iter.next().as_ref() == Some(expected))
                && iter.next().is_none()
        };
        if !same {
            let mut next: SmallVec<[(NodeId, OccupantId); 4]> = SmallVec::new();
            {
                let control = &self.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return;
                };
                for part in &control.parts {
                    if part.owner.part == ITEM
                        && choices.is_owned_item(tree, control, part.node)
                        && control.keys.contains_key(&part.node)
                        && let Some(occupant) = self.find_wrapped_choice_item(tree, part.node)
                    {
                        next.push((part.node, occupant));
                    }
                }
            }
            let previous = {
                let Behavior::Choices(choices) = &mut self.controls[id].behavior else {
                    return;
                };
                std::mem::replace(&mut choices.wrapped_items, next)
            };
            for &(old_wrapper, old) in &previous {
                let still_wrapped = match &self.controls[id].behavior {
                    Behavior::Choices(choices) => choices
                        .wrapped_items
                        .iter()
                        .any(|&(_, current)| current == old),
                    _ => false,
                };
                if !still_wrapped {
                    self.cancel_delegated_gestures_for_target(
                        tree,
                        id,
                        old_wrapper,
                        Some(old.node()),
                    );
                    self.reproject_wrapped_toggle_item(tree, old, id, None);
                }
            }
        }
        let len = match &self.controls[id].behavior {
            Behavior::Choices(choices) => choices.wrapped_items.len(),
            _ => return,
        };
        for index in 0..len {
            let (wrapper, occupant) = match &self.controls[id].behavior {
                Behavior::Choices(choices) => choices.wrapped_items[index],
                _ => return,
            };
            let expected = self.wrapped_toggle_item_state_for(tree, id, wrapper);
            self.reproject_wrapped_toggle_item(tree, occupant, id, expected);
        }
    }

    pub(in crate::runtime) fn reproject_wrapped_toggle_item(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
        owner_id: ControlId,
        expected: Option<WrappedToggleItemState>,
    ) {
        if !target.is_live_in(tree) {
            return;
        }
        let child_control = self
            .part_owner(target.node())
            .map(|owner| owner.control)
            .or_else(|| self.control(target.node()))
            .filter(|&child| child != owner_id);
        if let Some(child_id) = child_control {
            if let Some(control) = self.controls.get(child_id)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.wrapped_toggle_item == expected
            {
                return;
            }
            self.project(tree, child_id);
            return;
        }
        let Some(state) = expected else {
            tree.set_control_semantics(target.node(), None);
            tree.set_control_activation(target.node(), false);
            tree.set_control_keys(target.node(), ControlKeys::empty());
            tree.set_control_focus_mode(target.node(), None);
            tree.set_strict_pointer_tap(target.node(), false);
            return;
        };
        activation(tree, target.node(), FocusMode::All, ControlKeys::SPACE);
        tree.set_strict_pointer_tap(target.node(), true);
        let mut semantics = tree
            .control_semantics(target.node())
            .cloned()
            .unwrap_or_default();
        if semantics.role == Role::Auto {
            semantics.role = Role::Button;
        }
        semantics.owned |= ON_OFF;
        semantics.state.set(P::CHECKED, state.checked);
        semantics.state.set(P::INVALID, state.invalid);
        semantics.pressed = Some(state.checked);
        semantics.position_in_set = Some(state.position);
        semantics.size_of_set = Some(state.set_size);
        semantics.aria_disabled = state.duplicate;
        semantics.actions = activatable(state.writable && !state.duplicate);
        tree.set_control_semantics(target.node(), Some(semantics));
    }

    fn wrapped_toggle_item_owner(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        let mut cursor = tree.parent(target);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && owner.part == ITEM
                && let Some(control) = self.controls.get(owner.control)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.kind == ControlKind::ToggleGroup
                && choices.is_owned_item(tree, control, node)
                && control.keys.contains_key(&node)
                && self
                    .find_wrapped_choice_item(tree, node)
                    .is_some_and(|wrapped| wrapped.node() == target && wrapped.is_live_in(tree))
            {
                return Some((owner.control, node));
            }
            if tree.layers().is_layer_root(node) {
                break;
            }
            cursor = tree.parent(node);
        }
        None
    }

    fn wrapped_toggle_item_state_for(
        &self,
        tree: &UiTree,
        id: ControlId,
        wrapper: NodeId,
    ) -> Option<WrappedToggleItemState> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        if tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::HIDDEN)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::HIDDEN)
        {
            return None;
        }
        let duplicate = choices.duplicates.contains(&wrapper);
        let key = control.keys.get(&wrapper).filter(|_| !duplicate);
        let checked =
            key.is_some_and(|key| selection_contains(control.controlled_value().accepted, key));
        let authored_invalid = |node: NodeId| {
            tree.authored_semantics(node)
                .is_some_and(|s| s.flags.contains(SemanticsFlags::INVALID))
        };
        let invalid = control.projected_state().contains(P::INVALID)
            || !choices.duplicates.is_empty()
            || authored_invalid(control.root)
            || authored_invalid(wrapper);
        let disabled = tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::DISABLED)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::DISABLED)
            || tree.pseudo_state(wrapper).contains(P::DISABLED);
        let mut set_size = 0;
        let mut position = 0;
        for (node, _) in choices.items(tree, control) {
            set_size += 1;
            if node == wrapper {
                position = set_size;
            }
        }
        Some(WrappedToggleItemState {
            checked,
            invalid,
            writable: key.is_some()
                && control.writable()
                && !control.waiting_for_receipt()
                && !disabled,
            duplicate,
            position,
            set_size,
            orientation: choices.orientation,
        })
    }

    fn wrapped_toggle_item_state(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedToggleItemState> {
        let (id, wrapper) = self.wrapped_toggle_item_owner(tree, target)?;
        self.wrapped_toggle_item_state_for(tree, id, wrapper)
    }

    fn wrapped_delegate_stamp(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedDelegateStamp> {
        if let Some((controller, wrapper)) = self.wrapped_disclosure_owner(tree, target) {
            let control = self.controls.get(controller)?;
            return Some(WrappedDelegateStamp {
                kind: WrappedDelegateKind::Disclosure,
                controller,
                generation: control.generation,
                wrapper: tree.occupant_id(wrapper)?,
                key_hash: row_key_hash(control.keys.get(&wrapper)),
            });
        }
        if let Some((controller, wrapper)) = self.wrapped_toggle_item_owner(tree, target) {
            let control = self.controls.get(controller)?;
            return Some(WrappedDelegateStamp {
                kind: WrappedDelegateKind::ToggleItem,
                controller,
                generation: control.generation,
                wrapper: tree.occupant_id(wrapper)?,
                key_hash: row_key_hash(control.keys.get(&wrapper)),
            });
        }
        None
    }

    pub(in crate::runtime) fn cancel_delegated_gestures_for_target(
        &mut self,
        tree: &mut UiTree,
        controller: ControlId,
        wrapper: NodeId,
        target: Option<NodeId>,
    ) {
        tree.cancel_control_space_press(wrapper);
        if let Some(child) = target {
            tree.cancel_control_space_press(child);
        }
        self.active.space_presses.0.retain(|press| {
            let cancel = press.matches_wrapper(controller, wrapper)
                || target.is_some_and(|child| press.lease.owner().node() == child);
            if cancel {
                press.cancel(tree);
            }
            !cancel
        });
        let child_hold = target.and_then(|child| {
            let child_id = self
                .part_owner(child)
                .map(|owner| owner.control)
                .or_else(|| self.control(child))?;
            matches!(
                &self.controls.get(child_id)?.behavior,
                Behavior::Choices(choices)
                    if choices.kind == ControlKind::HoldButton && choices.hold.is_some()
            )
            .then_some(child_id)
        });
        if let Some(child_id) = child_hold {
            self.end_hold(tree, child_id);
            self.project(tree, child_id);
        }
    }

    pub(in crate::runtime) fn cancel_delegated_gestures_for_wrapper(
        &mut self,
        tree: &mut UiTree,
        controller: ControlId,
        wrapper: NodeId,
    ) {
        let (previous, current) = match self
            .controls
            .get(controller)
            .map(|control| &control.behavior)
        {
            Some(Behavior::Disclosure(disclosure)) => (
                disclosure.wrapped_trigger_for(wrapper),
                self.find_wrapped_disclosure_trigger(tree, wrapper),
            ),
            Some(Behavior::Choices(choices)) if choices.is_toggle_group() => (
                choices.wrapped_item_for(wrapper),
                self.find_wrapped_choice_item(tree, wrapper),
            ),
            _ => (None, None),
        };
        let previous = previous.map(|target| target.node());
        let current = current.map(|target| target.node());
        self.cancel_delegated_gestures_for_target(tree, controller, wrapper, previous.or(current));
        if previous.is_some() && current.is_some() && previous != current {
            self.cancel_delegated_gestures_for_target(tree, controller, wrapper, current);
        }
    }

    fn has_wrapped_toggle_item_action(&self, tree: &UiTree, target: NodeId) -> bool {
        self.wrapped_toggle_item_state(tree, target)
            .is_some_and(|state| state.writable && !state.duplicate)
    }

    fn activate_wrapped_toggle_item(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let (id, wrapper) = self.wrapped_toggle_item_owner(tree, origin.target)?;
        self.commit_choice(
            tree,
            store,
            id,
            EditOrigin {
                target: wrapper,
                ..origin
            },
            ChangeReason::TriggerToggle,
        )
    }

    fn toolbar_control_owner(&self, tree: &UiTree, node: NodeId) -> Option<NodeId> {
        let nested = self.controls.get(self.control(node)?)?;
        // Attached hints decorate an existing tab stop. Rove the same live
        // descendant that the layer controller uses for its focus trigger.
        if let Behavior::Layers(layer) = &nested.behavior
            && let Some(target) = layer.wrapped_focus_owner(tree, nested.part(TRIGGER), false)
        {
            return Some(target.node());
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
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            let keep = self
                .controls
                .get(press.control)
                .is_some_and(|control| press.held(self, tree, control));
            if !keep {
                press.cancel(tree);
            }
            keep
        });
        self.active.space_presses.0 = space_presses;
        let cancelled: SmallVec<[_; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let control = &self.controls[id];
                let Behavior::Choices(choices) = &control.behavior else {
                    return false;
                };
                choices
                    .hold
                    .is_some_and(|hold| !self.hold_is_live(tree, id, hold))
            })
            .collect();
        for id in cancelled {
            self.end_hold(tree, id);
            self.project_synced_control(tree, id);
        }
    }

    pub(super) fn retire_space_presses(&mut self, tree: &mut UiTree, id: ControlId) {
        self.active.space_presses.0.retain(|press| {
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
            self.active
                .space_presses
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
        self.active
            .space_presses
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
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            if press.lease.surface() != surface {
                return true;
            }
            let Some(control) = self.controls.get(press.control) else {
                press.cancel(tree);
                return false;
            };
            let same_seat = press.lease.seat() == seat;
            let pointer_takeover = same_seat
                && matches!(press.binding, SpaceBinding::Disclosure { .. })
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
                && tree.input_control_key() == Some(press.lease.owner().node());
            if explicit
                || pointer_takeover
                || same_seat && input.composing
                || !(press.held(self, tree, control)
                    || releasing && press.live(self, tree, control))
            {
                consumed_cancel |= explicit;
                press.cancel(tree);
                return false;
            }
            true
        });
        self.active.space_presses.0 = space_presses;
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
                explicit || hold.is_some_and(|hold| !self.hold_is_live(tree, id, hold))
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
        let wrapped_disclosure = self.wrapped_disclosure_owner(tree, target);
        let wrapped_toggle = self.wrapped_toggle_item_owner(tree, target);
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
            .or_else(|| wrapped_disclosure.map(|(id, _)| id))
            .or_else(|| wrapped_toggle.map(|(id, _)| id))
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
                    .is_some_and(|owner| owner.part == TRIGGER)
                    || wrapped_disclosure.is_some() =>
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
        let is_toggle_group = matches!(
            &control.behavior,
            Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup
        );
        let track_binding = button.is_some()
            || matches!(control.behavior, Behavior::Disclosure(_))
            || is_toggle_group;
        if down {
            if tree.begin_control_space_press_for_seat(surface, seat, target, stroke)
                && track_binding
                && let Some(lease) = KeyPressLease::new(tree, surface, seat, target)
            {
                let binding = match button {
                    Some(choices) => Some(SpaceBinding::Button {
                        action: press_target(control, target),
                        version: choices.press_binding.version,
                        delegate: self.wrapped_delegate_stamp(tree, target),
                    }),
                    None => match &control.behavior {
                        Behavior::Disclosure(_) => {
                            let wrapper_node =
                                wrapped_disclosure.map(|(_, node)| node).unwrap_or(target);
                            tree.occupant_id(wrapper_node)
                                .map(|wrapper| SpaceBinding::Disclosure {
                                    wrapper,
                                    key_hash: row_key_hash(control.keys.get(&wrapper_node)),
                                })
                        }
                        Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup => {
                            let wrapper_node =
                                wrapped_toggle.map(|(_, node)| node).unwrap_or(target);
                            tree.occupant_id(wrapper_node)
                                .map(|wrapper| SpaceBinding::ToggleItem {
                                    wrapper,
                                    key_hash: row_key_hash(control.keys.get(&wrapper_node)),
                                })
                        }
                        _ => None,
                    },
                };
                if let Some(binding) = binding {
                    let generation = control.generation;
                    self.active
                        .space_presses
                        .0
                        .retain(|press| !press.is_for(surface, seat));
                    self.active.space_presses.0.push(SpacePress {
                        control: id,
                        lease,
                        generation,
                        binding,
                    });
                }
            }
            return true;
        }
        if track_binding {
            let Some(index) = self.active.space_presses.0.iter().position(|press| {
                press.control == id
                    && press.lease.owner().node() == target
                    && press.is_for(surface, seat)
            }) else {
                return true;
            };
            let press = self.active.space_presses.0.remove(index);
            if !press.live(self, tree, &self.controls[id]) {
                return true;
            }
        }
        let source = ChangeSource::Keyboard;
        keyboard_click(tree, surface, seat, target);
        self.handle_with_reason(
            tree,
            input.store,
            surface,
            ControlInput::new(target, source, seat, ControlEvent::Activate),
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
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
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
        match choices.kind {
            ControlKind::Switch if control.can_write(store) => {
                let spec = GestureSpec::AxisDrag {
                    axis: DragAxis::Horizontal,
                    slop: tree.gesture_slop(pointer),
                };
                let _ = collect.register_controller(owner, spec, false);
            }
            ControlKind::HoldButton
                if choices.hold.is_none_or(|hold| {
                    hold.can_resume(
                        tree,
                        surface,
                        seat,
                        target,
                        self.wrapped_menu_credential(tree, target),
                    ) && self.wrapped_delegate_stamp(tree, target) == hold.delegate
                }) =>
            {
                let action = press_target(control, target);
                let delegated_menu = self.wrapped_menu_credential(tree, target);
                let has_menu_action =
                    delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
                if action.is_none()
                    && !self.has_wrapped_layer_action(tree, target)
                    && !self.has_wrapped_disclosure_action(tree, target)
                    && !self.has_wrapped_toggle_item_action(tree, target)
                    && !has_menu_action
                {
                    return;
                }
                let Some(pressed) = tree.occupant_id(collect.target()) else {
                    return;
                };
                let delegate = self.wrapped_delegate_stamp(tree, target);
                let resumed = choices
                    .hold
                    .filter(|hold| {
                        hold.can_resume(tree, surface, seat, target, delegated_menu)
                            && hold.delegate == delegate
                    })
                    .map_or(Duration::ZERO, |hold| hold.elapsed);
                let seat_stamp = tree.seat_stamp(seat);
                let identity = tree.semantics_id(target);
                let focused = tree.focused_for_seat(seat) == Some(target);
                let duration = choices.hold_duration;
                let remaining = duration.saturating_sub(resumed);
                let millis =
                    u64::try_from(remaining.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX);
                let Ok(candidate) =
                    collect.register_controller_hold(owner, millis, choices.cancel_threshold, true)
                else {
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
                    delegate,
                    delegated_menu,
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
                ControlInput::new(
                    target,
                    sequence.key.pointer.source(),
                    sequence.seat,
                    ControlEvent::Commit(UiValue::Bool(checked)),
                ),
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
        let delegate = self.wrapped_delegate_stamp(tree, target);
        let delegated_menu = self.wrapped_menu_credential(tree, target);
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        let resumed_elapsed = choices
            .hold
            .filter(|hold| {
                hold.can_resume(tree, surface, seat, target, delegated_menu)
                    && hold.delegate == delegate
            })
            .map(|hold| hold.elapsed);
        if choices.kind != ControlKind::HoldButton
            || choices.loading
            || (choices.hold.is_some() && resumed_elapsed.is_none())
            || control.part(TRIGGER) != Some(target)
            || !tree.window_has_focus(surface)
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
            || tree.focused_for_seat(seat) != Some(target)
        {
            return false;
        }
        let action = press_target(control, target);
        let has_menu_action =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
        if action.is_none()
            && !self.has_wrapped_layer_action(tree, target)
            && !self.has_wrapped_disclosure_action(tree, target)
            && !self.has_wrapped_toggle_item_action(tree, target)
            && !has_menu_action
        {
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
            delegate,
            delegated_menu,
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
        let delegate = self.wrapped_delegate_stamp(tree, target);
        let delegated_menu = self.wrapped_menu_credential(tree, target);
        let has_menu_action =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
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
        if action.is_none()
            && !self.has_wrapped_layer_action(tree, target)
            && !self.has_wrapped_disclosure_action(tree, target)
            && !self.has_wrapped_toggle_item_action(tree, target)
            && !has_menu_action
        {
            return (true, None);
        }
        if !tree.window_has_focus(surface)
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
        {
            return (true, None);
        }
        let mut resumed_elapsed = Duration::ZERO;
        if let Some(hold) = choices.hold {
            if hold.can_resume(tree, surface, seat, target, delegated_menu)
                && hold.delegate == delegate
            {
                resumed_elapsed = hold.elapsed;
            } else if self.hold_is_live(tree, id, hold) {
                if !matches!(hold.input, HoldInput::Confirm)
                    || hold.seat() != seat
                    || hold.source != source
                    || hold.surface != surface
                    || hold.elapsed < hold.duration
                {
                    return (true, None);
                }
                let control = &self.controls[id];
                let emitted = emit_press(tree, control, id, target, surface, seat, source);
                self.end_hold(tree, id);
                self.project(tree, id);
                let origin = EditOrigin {
                    target,
                    surface,
                    seat,
                    source,
                };
                let (layer_handled, activated) =
                    self.activate_wrapped_layer_part_detailed(tree, store, origin);
                let wrapped = activated.or_else(|| {
                    if layer_handled {
                        return None;
                    }
                    let menu_edit = hold
                        .delegated_menu
                        .is_some()
                        .then(|| self.activate_wrapped_menu_trigger(tree, store, origin))
                        .flatten();
                    menu_edit.or_else(|| {
                        (self.wrapped_delegate_stamp(tree, target) == hold.delegate).then(|| {
                            self.activate_wrapped_disclosure_trigger(tree, store, origin)
                                .or_else(|| self.activate_wrapped_toggle_item(tree, store, origin))
                        })?
                    })
                });
                return (true, wrapped.or(emitted));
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
            delegate,
            delegated_menu,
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
                let _ = tree.release_pointer_capture_for_device(device, pointer, pressed.node());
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
        let was_holding = self.hold_progress_projected(tree, id);
        if !self.hold_is_live(tree, id, hold) {
            self.end_hold(tree, id);
            self.project(tree, id);
            return;
        }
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
            let origin = EditOrigin {
                target: hold.target,
                surface: hold.surface,
                seat: hold.seat(),
                source: hold.source,
            };
            let (layer_handled, _) = self.activate_wrapped_layer_part_detailed(tree, store, origin);
            if !layer_handled {
                if hold.delegated_menu.is_some() {
                    let _ = self.activate_wrapped_menu_trigger(tree, store, origin);
                }
                if self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate {
                    let _ = self.activate_wrapped_disclosure_trigger(tree, store, origin);
                    let _ = self.activate_wrapped_toggle_item(tree, store, origin);
                }
            }
            self.project(tree, id);
        } else if was_holding {
            self.project_hold_progress(tree, id);
        } else {
            self.project(tree, id);
        }
    }

    fn hold_progress_projected(&self, tree: &UiTree, id: ControlId) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let trigger = control.part(TRIGGER).unwrap_or(control.root);
        tree.state_attr(control.root, "data-state") == Some("holding")
            && tree.state_attr(trigger, "data-state") == Some("holding")
    }

    fn project_hold_progress(&self, tree: &mut UiTree, id: ControlId) {
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let (progress, _) = choices.hold_sample();
        if let Some(projector) = &self.projector {
            let value = smol_str::format_smolstr!("{progress}");
            let channel = projector.channel();
            tree.set_state_attr(control.root, channel, "data-progress", Some(value.as_str()));
            if let Some(trigger) = control.part(TRIGGER)
                && trigger != control.root
            {
                tree.set_state_attr(trigger, channel, "data-progress", Some(value.as_str()));
            }
        }
        if let Some(fill) = control.part(HOLD_FILL) {
            BaseRuntime::project_hold_fill(tree, fill, progress as f32);
        }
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
        let was_holding = self.hold_progress_projected(tree, id);
        if hold.decaying {
            if !self.hold_is_live(tree, id, hold) || decay_rate <= 0.0 {
                self.end_hold(tree, id);
                self.project(tree, id);
                return;
            }
            hold.decay(elapsed.min(Duration::from_millis(50)), decay_rate);
            if hold.elapsed.is_zero() {
                self.end_hold(tree, id);
                self.project(tree, id);
            } else {
                if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                    choices.hold = Some(hold);
                }
                if was_holding {
                    self.project_hold_progress(tree, id);
                } else {
                    self.project(tree, id);
                }
            }
            return;
        }
        if matches!(hold.input, HoldInput::Pointer { .. }) && self.hold_is_live(tree, id, hold) {
            self.advance_pointer_hold(tree, store, id, hold, elapsed);
            return;
        }
        if !self.hold_is_live(tree, id, hold) {
            self.end_hold(tree, id);
            self.project(tree, id);
        } else if hold.elapsed < hold.duration {
            hold.elapsed = hold
                .elapsed
                .saturating_add(elapsed.min(Duration::from_millis(50)))
                .min(hold.duration);
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                choices.hold = Some(hold);
            }
            if hold.elapsed == hold.duration {
                if !matches!(hold.input, HoldInput::Confirm) {
                    emit_press(
                        tree,
                        &self.controls[id],
                        id,
                        hold.target,
                        hold.surface,
                        hold.seat(),
                        hold.source,
                    );
                    let origin = EditOrigin {
                        target: hold.target,
                        surface: hold.surface,
                        seat: hold.seat(),
                        source: hold.source,
                    };
                    let (layer_handled, _) =
                        self.activate_wrapped_layer_part_detailed(tree, store, origin);
                    if !layer_handled {
                        if hold.delegated_menu.is_some() {
                            let _ = self.activate_wrapped_menu_trigger(tree, store, origin);
                        }
                        if self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate {
                            let _ = self.activate_wrapped_disclosure_trigger(tree, store, origin);
                            let _ = self.activate_wrapped_toggle_item(tree, store, origin);
                        }
                    }
                }
                self.project(tree, id);
            } else if was_holding {
                self.project_hold_progress(tree, id);
            } else {
                self.project(tree, id);
            }
        }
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

fn next_choice_subtree_node(
    tree: &UiTree,
    root: NodeId,
    mut current: NodeId,
    descend: bool,
) -> Option<NodeId> {
    if descend && let Some(&first_child) = tree.children(current).first() {
        return Some(first_child);
    }
    loop {
        let parent = tree.parent(current)?;
        let siblings = tree.children(parent);
        if let Some(pos) = siblings.iter().position(|&node| node == current)
            && let Some(&next) = siblings.get(pos + 1)
        {
            return Some(next);
        }
        if parent == root {
            return None;
        }
        current = parent;
    }
}

fn is_inside_choice_item(
    tree: &UiTree,
    root: NodeId,
    node: NodeId,
    parts: &[crate::PartBinding],
) -> bool {
    std::iter::successors(tree.parent(node), |&ancestor| tree.parent(ancestor))
        .take_while(|&ancestor| ancestor != root)
        .any(|ancestor| {
            parts
                .iter()
                .any(|part| part.owner.part == ITEM && part.node == ancestor)
        })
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
        stack &trigger(key: "trigger", w: 120px, h: 36px, a11y_label: "Seal") @wire(headless::HoldButton::Trigger) as export part trigger {
            text("Confirm again", key: "ready", a11y: .decorative) @wire(headless::HoldButton::HoldReady) as export part hold_ready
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
