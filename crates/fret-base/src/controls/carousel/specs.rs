use crate::controls::props::{pixel_property, value_props};
use fret_core::{PseudoState as P, semantics::SemanticsRole as Role};
use fret_data::schema::{PropSpec, PropType};

use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, PartCardinality as Count, PartId,
    PartPlacement, PortKind,
    registry::{project, schema_parts, value_ports},
};

pub(super) const VIEWPORT: PartId = PartId("viewport");
pub(super) const CAROUSEL_TRACK: PartId = PartId("carousel_track");
pub(super) const SLIDE: PartId = PartId("slide");
pub(super) const PREVIOUS: PartId = PartId("previous");
pub(super) const NEXT: PartId = PartId("next");
pub(super) const DOT: PartId = PartId("dot");
pub(super) const CAROUSEL_THUMB: PartId = PartId("carousel_thumb");
pub(super) const STATUS: PartId = PartId("status");
pub(super) const AUTOPLAY_TOGGLE: PartId = PartId("autoplay_toggle");

const TRACK_PART: ControlPartSpec = ControlPartSpec {
    placement: PartPlacement::DescendantOf(VIEWPORT.0),
    ..ControlPartSpec::new(CAROUSEL_TRACK.0, Count::ZeroOrOne)
};
const PARTS: [ControlPartSpec; 9] = [
    ControlPartSpec::new(VIEWPORT.0, Count::ZeroOrOne),
    TRACK_PART,
    ControlPartSpec::new(SLIDE.0, Count::ZeroOrMore),
    ControlPartSpec::new(PREVIOUS.0, Count::ZeroOrOne),
    ControlPartSpec::new(NEXT.0, Count::ZeroOrOne),
    ControlPartSpec::new(DOT.0, Count::ZeroOrMore),
    ControlPartSpec::new(CAROUSEL_THUMB.0, Count::ZeroOrMore),
    ControlPartSpec::new(STATUS.0, Count::ZeroOrOne),
    ControlPartSpec::new(AUTOPLAY_TOGGLE.0, Count::ZeroOrOne),
];
const PAGE: ControlPortSpec = ControlPortSpec::value(PortKind::Value)
    .with_name("page")
    .with_default_prop(Some("default-page"));
const ROOT_ATTRS: &[&str] = &[
    "data-orientation",
    "data-autoplay",
    "data-dragging",
    "data-can-prev",
    "data-can-next",
    "data-loop",
    "data-align",
    "data-settling",
    "aria-roledescription",
];
const SLIDE_ATTRS: &[&str] = &["data-active", "data-in-view", "aria-roledescription"];
const BUTTON_ATTRS: &[&str] = &["data-active", "data-disabled"];

pub(in crate::runtime) const PAGE_COUNT: &str = "page_count";
pub(in crate::runtime) const CAN_PREV: &str = "can_prev";
pub(in crate::runtime) const CAN_NEXT: &str = "can_next";

pub(super) const DEFAULT_SPRING_RESPONSE: f32 = 0.34;
pub(super) const MIN_SPRING_RESPONSE: f32 = 0.08;
pub(super) const MAX_SPRING_RESPONSE: f32 = 1.5;
pub(super) const TRACK_MAX_VELOCITY: f32 = 4000.0;
pub(super) const TRACK_FLICK_SPEED: f32 = 350.0;
pub(super) const DRAG_FREE_COAST_TAU: f32 = 0.28;
pub(super) const SKIP_SNAPS_COAST_TAU: f32 = 0.22;
pub(super) const OVER_DRAG_SLOPE: f32 = 0.55;
pub(super) const PIXEL_SETTLE_POS: f32 = 0.15;
pub(super) const PIXEL_SETTLE_VEL: f32 = 1.0;

pub(super) const META_PAGE_COUNT: u8 = 1 << 0;
pub(super) const META_CAN_PREV: u8 = 1 << 1;
pub(super) const META_CAN_NEXT: u8 = 1 << 2;

pub(crate) const SPEC: ControlSpec = ControlSpec {
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[pixel_property("swipe-threshold")],
        ..crate::spec::TagMetadata::EMPTY
    },
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &value_ports(PAGE),
    properties: &[
        value_props(PAGE)[0],
        value_props(PAGE)[1],
        PropSpec::new(
            "orientation",
            PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
        ),
        PropSpec::new(
            "snap-align",
            PropType::Enum(fret_data::runtime::controller_keywords::ALIGN),
        ),
        PropSpec::new("wrap", PropType::Bool),
        PropSpec::new("loop", PropType::Bool),
        PropSpec::new("slides-per-page", PropType::Scalar),
        PropSpec::new("slides-per-move", PropType::Scalar),
        PropSpec::new("drag-free", PropType::Bool),
        PropSpec::new("drag-free-snap", PropType::Bool),
        PropSpec::new("contain-scroll", PropType::Bool),
        PropSpec::new("skip-snaps", PropType::Bool),
        PropSpec::new("autoplay", PropType::Scalar),
        PropSpec::new("stop-on-interaction", PropType::Bool),
        PropSpec::new("stop-on-last", PropType::Bool),
        PropSpec::new("spring-response", PropType::Scalar),
        PropSpec::new("swipe-threshold", PropType::Scalar),
        PropSpec::new("swipe", PropType::Bool),
        PropSpec::new("page-prefix", PropType::Text),
    ],
    projections: &[
        project(None, Role::Group, P::DRAGGING, ROOT_ATTRS),
        project(Some(SLIDE), Role::Group, P::empty(), SLIDE_ATTRS),
        project(Some(PREVIOUS), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(Some(NEXT), Role::Button, P::DISABLED, BUTTON_ATTRS),
        project(
            Some(DOT),
            Role::Button,
            P::DISABLED.union(P::SELECTED),
            BUTTON_ATTRS,
        ),
        project(
            Some(CAROUSEL_THUMB),
            Role::Button,
            P::DISABLED.union(P::SELECTED),
            BUTTON_ATTRS,
        ),
        project(Some(STATUS), Role::Status, P::empty(), &[]),
        project(
            Some(AUTOPLAY_TOGGLE),
            Role::Button,
            P::DISABLED.union(P::CHECKED),
            &["data-autoplay", "data-disabled"],
        ),
    ],
    visual_outputs: ROOT_ATTRS,
    ..ControlSpec::leaf("carousel", ControlKind::Carousel)
};
