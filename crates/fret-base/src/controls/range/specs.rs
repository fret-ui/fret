use crate::controls::props::{pixel_property, value_props};
use std::time::Duration;

use fret_core::{
    PseudoState as P,
    semantics::{Orientation, SemanticsActions as A, SemanticsRole as Role},
};
use fret_data::{
    SandboxTags,
    schema::{PropSpec, PropType},
};

use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, PartCardinality as Count, PartId,
    PartPlacement, PortKind,
    registry::{project, schema_parts, value_ports},
};

pub(super) const TRACK: PartId = PartId("track");
pub(super) const THUMB: PartId = PartId("thumb");
pub(super) const FILL: PartId = PartId("fill");
pub(super) const VIEWPORT: PartId = PartId("viewport");
pub(super) const AREA_TRACKS: [PartId; 2] = [PartId("horizontal_track"), PartId("vertical_track")];
pub(super) const AREA_THUMBS: [PartId; 2] = [PartId("horizontal_thumb"), PartId("vertical_thumb")];
pub(super) const AXES: [Orientation; 2] = [Orientation::Horizontal, Orientation::Vertical];

const ORIENTATION: PropSpec = PropSpec::new(
    "orientation",
    PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
);
const STEP: PropSpec = PropSpec::new("step", PropType::Scalar);
const MIN_THUMB: PropSpec = PropSpec::new("min-thumb-length", PropType::Scalar);
pub(super) const SCROLL_IDLE: Duration = Duration::from_millis(600);
pub(super) const SCROLL_FADE: Duration = Duration::from_millis(200);
pub(super) const SCROLL_HIDDEN: Duration = Duration::from_millis(800);
pub(super) const EXACT_F64_INTEGER: f64 = (1_u64 << 53) as f64;
pub(super) const MAX_EXACT_DECIMAL_POWER: u32 = 22;
const ATTRS: &[&str] = &[
    "data-orientation",
    "data-invalid",
    "data-disabled",
    "data-active",
];
const SCROLL_ATTRS: &[&str] = &[
    "data-orientation",
    "data-invalid",
    "data-disabled",
    "data-active",
    "data-overflow-start",
    "data-overflow-end",
];
pub(super) const NUMERIC_ACTIONS: A = A::SET_VALUE.union(A::INCREMENT).union(A::DECREMENT);

const fn direct(part: PartId, cardinality: Count) -> ControlPartSpec {
    ControlPartSpec {
        placement: PartPlacement::DirectChild,
        ..ControlPartSpec::new(part.0, cardinality)
    }
}

const fn overlay_thumb(part: PartId, track: PartId) -> ControlPartSpec {
    ControlPartSpec {
        placement: PartPlacement::DirectChildOrChildOf(track.0),
        ..ControlPartSpec::new(part.0, Count::ZeroOrOne)
    }
}

const SLIDER_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Value);
const SLIDER_PARTS: [ControlPartSpec; 3] = [
    ControlPartSpec::new(TRACK.0, Count::One),
    ControlPartSpec::new(THUMB.0, Count::OneOrMore),
    ControlPartSpec::new(FILL.0, Count::ZeroOrOne),
];
pub(crate) const SLIDER: ControlSpec = ControlSpec {
    tag: "slider",
    kind: ControlKind::Slider,
    sandbox_tag: SandboxTags::BOX,
    parts: &SLIDER_PARTS,
    ports: &value_ports(SLIDER_VALUE),
    focus_owner: Some(THUMB),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::RESETTABLE,
    schema_parts: &schema_parts(SLIDER_PARTS),
    properties: &[
        value_props(SLIDER_VALUE)[0],
        value_props(SLIDER_VALUE)[1],
        PropSpec::new("min", PropType::Scalar),
        PropSpec::new("max", PropType::Scalar),
        PropSpec::new("minimum", PropType::Scalar),
        PropSpec::new("maximum", PropType::Scalar),
        STEP,
        PropSpec::new("large-step", PropType::Scalar),
        ORIENTATION,
        PropSpec::new(
            "collision",
            PropType::Enum(fret_data::runtime::controller_keywords::COLLISION),
        ),
        PropSpec::new("min-steps-between-values", PropType::Scalar),
    ],
    projections: &[
        project(None, Role::Box, P::INVALID, ATTRS),
        project(Some(TRACK), Role::Box, P::INVALID, ATTRS),
        project(Some(THUMB), Role::Slider, P::INVALID, ATTRS),
        project(Some(FILL), Role::Box, P::INVALID, ATTRS),
    ],
};

const NUMBER_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
const SCROLL_VISIBILITY: PropSpec = PropSpec::new(
    "visibility",
    PropType::Enum(fret_data::runtime::controller_keywords::VISIBILITY),
);
const SCROLL_PARTS: [ControlPartSpec; 3] = [
    ControlPartSpec::new(TRACK.0, Count::One),
    ControlPartSpec::new(THUMB.0, Count::One),
    direct(VIEWPORT, Count::ZeroOrOne),
];
pub(crate) const SCROLL_BAR: ControlSpec = ControlSpec {
    tag: "scroll_bar",
    kind: ControlKind::ScrollBar,
    sandbox_tag: SandboxTags::BOX,
    parts: &SCROLL_PARTS,
    ports: &value_ports(NUMBER_VALUE),
    focus_owner: Some(THUMB),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: SCROLL_ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("min-thumb-length"),
            pixel_property("content-size"),
            pixel_property("viewport-size"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    schema_parts: &schema_parts(SCROLL_PARTS),
    properties: &[
        value_props(NUMBER_VALUE)[0],
        value_props(NUMBER_VALUE)[1],
        ORIENTATION,
        STEP,
        MIN_THUMB,
        SCROLL_VISIBILITY,
        PropSpec::new("content-size", PropType::Scalar),
        PropSpec::new("viewport-size", PropType::Scalar),
    ],
    projections: &[
        project(None, Role::Box, P::INVALID, SCROLL_ATTRS),
        project(Some(TRACK), Role::Box, P::INVALID, SCROLL_ATTRS),
        project(Some(THUMB), Role::ScrollBar, P::INVALID, SCROLL_ATTRS),
        project(Some(VIEWPORT), Role::ScrollView, P::INVALID, SCROLL_ATTRS),
    ],
};

const AREA_PARTS: [ControlPartSpec; 6] = [
    direct(PartId("empty"), Count::ZeroOrOne),
    direct(VIEWPORT, Count::One),
    direct(AREA_TRACKS[0], Count::ZeroOrOne),
    overlay_thumb(AREA_THUMBS[0], AREA_TRACKS[0]),
    direct(AREA_TRACKS[1], Count::ZeroOrOne),
    overlay_thumb(AREA_THUMBS[1], AREA_TRACKS[1]),
];
pub(crate) const SCROLL_AREA: ControlSpec = ControlSpec {
    tag: "scroll_area",
    kind: ControlKind::ScrollArea,
    sandbox_tag: SandboxTags::BOX,
    parts: &AREA_PARTS,
    ports: &[],
    focus_owner: Some(VIEWPORT),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: SCROLL_ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[pixel_property("min-thumb-length")],
        ..crate::spec::TagMetadata::EMPTY
    },
    schema_parts: &schema_parts(AREA_PARTS),
    properties: &[STEP, MIN_THUMB, SCROLL_VISIBILITY],
    projections: &[
        project(None, Role::Box, P::INVALID, SCROLL_ATTRS),
        project(Some(VIEWPORT), Role::ScrollView, P::INVALID, SCROLL_ATTRS),
        project(Some(AREA_TRACKS[0]), Role::Box, P::INVALID, SCROLL_ATTRS),
        project(
            Some(AREA_THUMBS[0]),
            Role::ScrollBar,
            P::INVALID,
            SCROLL_ATTRS,
        ),
        project(Some(AREA_TRACKS[1]), Role::Box, P::INVALID, SCROLL_ATTRS),
        project(
            Some(AREA_THUMBS[1]),
            Role::ScrollBar,
            P::INVALID,
            SCROLL_ATTRS,
        ),
    ],
};
