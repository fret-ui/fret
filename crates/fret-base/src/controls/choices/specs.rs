use crate::controls::props::value_props;
use fret_core::{PseudoState as P, semantics::SemanticsRole as Role};
use fret_data::{
    SandboxTags,
    schema::{PartPlacement, PropSpec, PropType},
};

use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, PartCardinality as Count, PartId,
    PortKind,
    registry::{INDICATOR, ITEM, TRIGGER, action_port, project, schema_parts, value_ports},
};

pub(super) const PRESS: &str = "press";
const TRIGGER_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(TRIGGER.0, Count::One)];
const BUTTON_PARTS: [ControlPartSpec; 1] =
    [ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne).with_routes(&["context"])];
pub(super) const HOLD_FILL: PartId = PartId("hold_fill");
pub(super) const HOLD_READY: PartId = PartId("hold_ready");
const HOLD_PARTS: [ControlPartSpec; 3] = [
    TRIGGER_PARTS[0].with_routes(&["context"]),
    ControlPartSpec::new(HOLD_FILL.0, Count::ZeroOrOne),
    ControlPartSpec::new(HOLD_READY.0, Count::ZeroOrOne),
];
const ITEM_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(ITEM.0, Count::OneOrMore)];
pub(super) const TRACK: PartId = PartId("track");
pub(super) const THUMB: PartId = PartId("thumb");
pub(super) const GLYPH: PartId = PartId("glyph");
pub(super) const DOT: PartId = PartId("dot");
pub(super) const RADIO_INDICATOR: PartId = PartId("radio_indicator");
pub(super) const RADIO_DOT: PartId = PartId("radio_dot");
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
pub(super) const ON_OFF: P = P::CHECKED.union(P::INVALID);
const RADIO_MARK: P = ON_OFF;
pub(super) const BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, P::OPEN, BUTTON_STATUS),
    project(Some(TRIGGER), Role::Button, P::OPEN, BUTTON_STATUS),
];
pub(super) const HOLD_BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Box, P::empty(), HOLD_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::CHECKED.union(P::OPEN),
        HOLD_STATUS,
    ),
];
pub(super) const BUTTON_WRAPPED_TOGGLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, ON_OFF, PRESSED_STATUS),
    project(Some(TRIGGER), Role::Button, ON_OFF, PRESSED_STATUS),
];
pub(super) const HOLD_BUTTON_WRAPPED_TOGGLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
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
pub(super) const BUTTON_WRAPPED_SORTABLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Button, P::DRAGGING, BUTTON_SORTABLE_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::DRAGGING,
        BUTTON_SORTABLE_STATUS,
    ),
];
pub(super) const HOLD_BUTTON_WRAPPED_SORTABLE_PROJECTIONS: &[crate::ProjectionSpec] = &[
    project(None, Role::Box, P::empty(), HOLD_STATUS),
    project(
        Some(TRIGGER),
        Role::Button,
        P::CHECKED.union(P::DRAGGING),
        HOLD_SORTABLE_STATUS,
    ),
];
pub(super) const TOGGLE_ITEM_WRAPPER_PROJECTIONS: &[crate::ProjectionSpec] =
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
