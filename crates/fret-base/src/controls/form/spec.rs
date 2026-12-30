//! Part, port and projection contracts for Field, Fieldset, Form and PinInput.

use crate::controls::props::value_props;
use crate::registry::{INPUT, TRIGGER, action_port, project, schema_parts, value_ports};
use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, PartCardinality as Count, PartId,
    PortKind,
};
use fret_core::PseudoState as P;
use fret_core::semantics::SemanticsRole as Role;
use fret_data::SandboxTags;
use fret_data::schema::{PropSpec, PropType};

pub(super) const RESET: PartId = PartId("reset");
pub(super) const SUBMIT: &str = "submit";
pub(super) const COMPLETE: &str = "complete";
pub(super) const LABEL: PartId = PartId("label");
pub(super) const ERROR: PartId = PartId("error");
pub(super) const ERROR_TEXT: PartId = PartId("error_text");
pub(super) const CARET: PartId = PartId("caret");
pub(super) const SLOT: PartId = PartId("slot");
const STATUS: &[&str] = &[
    "data-dirty",
    "data-touched",
    "data-filled",
    "data-valid",
    "data-invalid",
    "data-validating",
    "data-focused",
    "data-disabled",
    "data-error",
    "data-error-code",
];
const FIELD_PARTS: [ControlPartSpec; 4] = [
    ControlPartSpec::new(INPUT.0, Count::OneOrMore),
    ControlPartSpec::new(LABEL.0, Count::ZeroOrOne),
    ControlPartSpec::new(ERROR.0, Count::ZeroOrOne),
    ControlPartSpec::new(ERROR_TEXT.0, Count::ZeroOrOne),
];
const FIELDSET_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(LABEL.0, Count::ZeroOrOne)];
const FORM_PARTS: [ControlPartSpec; 3] = [
    ControlPartSpec::new(RESET.0, Count::ZeroOrOne),
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(LABEL.0, Count::ZeroOrOne),
];
const TEXT_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::String);
const PIN_PARTS: [ControlPartSpec; 3] = [
    ControlPartSpec::new(CARET.0, Count::ZeroOrMore),
    ControlPartSpec::new(INPUT.0, Count::One),
    ControlPartSpec::new(SLOT.0, Count::ZeroOrMore),
];
const PIN_SLOT_ATTRS: &[&str] = &["data-filled", "data-active", "data-caret"];
pub(super) const DEFAULT_PIN_LENGTH: i64 = 6;
pub(super) const MAX_PIN_LENGTH: usize = 64;
pub(super) const PIN_BULLET: &str = "•";

pub(crate) const FIELD: ControlSpec = ControlSpec {
    tag: "field",
    kind: ControlKind::Field,
    sandbox_tag: SandboxTags::BOX,
    parts: &FIELD_PARTS,
    ports: &value_ports(TEXT_VALUE),
    schema_parts: &schema_parts(FIELD_PARTS),
    properties: &[
        value_props(TEXT_VALUE)[0],
        value_props(TEXT_VALUE)[1],
        PropSpec::new("required", PropType::Bool),
        PropSpec::new("required-message", PropType::Text),
        PropSpec::new("valid", PropType::Bool),
        PropSpec::new("error", PropType::Text),
        PropSpec::new("error-code", PropType::Text),
    ],
    projections: &[
        project(None, Role::Group, P::INVALID, STATUS),
        project(Some(INPUT), Role::Auto, P::INVALID, STATUS),
        project(Some(ERROR), Role::Alert, P::empty(), STATUS),
    ],
    focus_owner: Some(INPUT),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: STATUS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::EMPTY,
};

pub(crate) const FIELDSET: ControlSpec = ControlSpec {
    tag: "fieldset",
    kind: ControlKind::Fieldset,
    parts: &FIELDSET_PARTS,
    ports: &[],
    schema_parts: &schema_parts(FIELDSET_PARTS),
    properties: &[],
    projections: &[project(None, Role::Group, P::INVALID, STATUS)],
    focus_owner: None,
    ..FIELD
};

pub(crate) const FORM: ControlSpec = ControlSpec {
    tag: "form",
    properties: &[
        PropSpec::new("cue-asset", PropType::Asset),
        PropSpec::new(
            "cue-haptic",
            PropType::Enum(fret_data::runtime::controller_keywords::CUE_HAPTIC),
        ),
    ],
    kind: ControlKind::Form,
    parts: &FORM_PARTS,
    ports: &[action_port(SUBMIT), action_port(RESET.0)],
    schema_parts: &schema_parts(FORM_PARTS),
    projections: &[
        project(None, Role::Form, P::INVALID, STATUS),
        project(Some(RESET), Role::Button, P::empty(), &["data-disabled"]),
        project(Some(TRIGGER), Role::Button, P::empty(), &["data-disabled"]),
    ],
    focus_owner: Some(TRIGGER),
    ..FIELDSET
};

pub(crate) const PIN_INPUT: ControlSpec = ControlSpec {
    tag: "pin_input",
    kind: ControlKind::PinInput,
    sandbox_tag: SandboxTags::BOX,
    parts: &PIN_PARTS,
    ports: &[
        value_ports(TEXT_VALUE)[0],
        value_ports(TEXT_VALUE)[1],
        action_port(COMPLETE),
    ],
    schema_parts: &schema_parts(PIN_PARTS),
    properties: &[
        value_props(TEXT_VALUE)[0],
        value_props(TEXT_VALUE)[1],
        PropSpec::new("length", PropType::Value(fret_data::ValueKind::I64)),
        PropSpec::new(
            "pattern",
            PropType::Enum(fret_data::runtime::controller_keywords::PATTERN),
        ),
        PropSpec::new("mask", PropType::Bool),
    ],
    projections: &[
        project(None, Role::Group, P::empty(), &[]),
        project(
            Some(INPUT),
            Role::TextInput,
            P::READ_ONLY.union(P::INVALID).union(P::SELECTED),
            &["data-pin-pattern", "data-pin-length"],
        ),
        project(Some(CARET), Role::Auto, P::empty(), &["data-active"]),
        project(
            Some(SLOT),
            Role::Auto,
            P::SELECTED.union(P::INVALID),
            PIN_SLOT_ATTRS,
        ),
    ],
    focus_owner: Some(INPUT),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: &[],
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::EMPTY,
};
