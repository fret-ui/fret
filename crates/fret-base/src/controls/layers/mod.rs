mod dismissal;
mod hover;
mod input;
mod presentation;
mod projection;
mod swipe;

use crate::controls::props::{
    AnchorProps, LayoutOverride, OPEN, OverrideStatus, TypedProps, pixel_property, value_props,
};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, EventKind, InputEvent, NodeId, OccupantId, PointerButton,
    PointerId, PseudoState as P, SeatId, TransactionId, UiTree, ValueSmoother,
    behaviors::{
        DragSpring, Interaction, LayerKind, Placement, PlacementAlign, PlacementSide,
        tooltip::{DEFAULT_SKIP_DELAY, TooltipLock},
    },
    layout::{AxisSizing, EdgeInsets, Length},
    semantics::{SemanticsFlags as Flags, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue, ValueKind, WriterAuthority,
    schema::{PartRole, PropSpec, PropType, PropertyCoercion, PropertyCoercionSpec},
};
use fret_render::Color;
use smallvec::SmallVec;

use super::{BaseRuntime, RoutedInput, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, ControlState,
    DismissReason, EditOrigin, PartCardinality as Count, PartId,
    controls::{Behavior, props::scalar},
    pending_intent::PendingIntentSlot,
    port::{ValuePort, WriteRoute},
    registry::{CONTENT, HANDLE, TRIGGER, action_port, project, schema_parts, value_ports},
};

pub(super) use dismissal::{
    DismissIntent, delegate_dismiss, dismiss_allowed, has_deliverable_dismiss,
    interactive_modal_close,
};
use dismissal::{LayerDismiss, LayerWrite, PendingClosePayload};
use hover::{Hover, PATIENT_CLICK, Truncation, hover_focus, opposite};
use presentation::layer_live;
pub(in crate::runtime) use presentation::live_exit_event;
pub(in crate::runtime) use projection::visit_subtree_mut;
pub(super) use swipe::{Swipe, SwipeDirection, SwipeRelease, cancel_swipe, route_swipe};

const SAFE_ACTION: PartId = PartId("safe_action");
const CLOSE: PartId = PartId("close");
const AUTHORED_CLOSE: PartId = PartId("authored_close");
const POPOVER_ANCHOR: PartId = PartId("popover_anchor");

pub(in crate::runtime) const LOCKED: &str = "locked";
pub(in crate::runtime) const LOCK_PROGRESS: &str = "lock_progress";
pub(in crate::runtime) const STACK_DEPTH: &str = "stack_depth";
const HOVER_OUT_LOCKED: u8 = 1 << 0;
const HOVER_OUT_LOCK_PROGRESS: u8 = 1 << 1;
const HOVER_OUT_STACK_DEPTH: u8 = 1 << 2;

pub(in crate::runtime) fn is_layer_close_part(part: PartId) -> bool {
    matches!(part, CLOSE | SAFE_ACTION | AUTHORED_CLOSE)
}
const TITLE: PartId = PartId("overlay_title");
const DESCRIPTION: PartId = PartId("overlay_description");
const SCROLL_VIEWPORT: PartId = PartId("drawer_viewport");
const CONTENT_TITLE: ControlPartSpec = ControlPartSpec {
    placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
    ..ControlPartSpec::new(TITLE.0, Count::ZeroOrOne)
};
const CONTENT_DESCRIPTION: ControlPartSpec = ControlPartSpec {
    placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
    ..ControlPartSpec::new(DESCRIPTION.0, Count::ZeroOrOne)
};
const CONTENT_SCROLL_VIEWPORT: ControlPartSpec = ControlPartSpec {
    placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
    ..ControlPartSpec::new(SCROLL_VIEWPORT.0, Count::ZeroOrOne)
};
pub(crate) const ACTIVE_SNAP_POINT: ControlPortSpec = ControlPortSpec::new(
    fret_data::schema::PortPhase::Value,
    "active-snap-point",
    crate::PortKind::Number,
)
.with_default_prop(Some("default-snap-point"))
.with_request_action(Some("active_snap_point_change"));
const OPEN_VALUE_PORTS: [ControlPortSpec; 2] = value_ports(OPEN);
const SNAP_VALUE_PORTS: [ControlPortSpec; 2] = value_ports(ACTIVE_SNAP_POINT);
const OPEN_PORTS: &[ControlPortSpec] = &[
    OPEN_VALUE_PORTS[0],
    OPEN_VALUE_PORTS[1],
    action_port("dismiss"),
];
const EDGE_PORTS: &[ControlPortSpec] = &[
    OPEN_VALUE_PORTS[0],
    OPEN_VALUE_PORTS[1],
    SNAP_VALUE_PORTS[0],
    SNAP_VALUE_PORTS[1],
    action_port("dismiss"),
];
const ATTRS: &[&str] = &[
    "data-state",
    "data-presented",
    "data-invalid",
    "data-disabled",
    "data-edge",
    "data-swiping",
    "data-swipe-offset",
    "data-swipe-recovering",
    "data-snap-point",
    "data-anchor-hidden",
    "data-instant",
    "data-handle-only",
    "data-nested-depth",
    "data-nested-swiping",
];
const HOVER_ATTRS: &[&str] = &{
    let mut attrs = [""; ATTRS.len() + 3];
    let mut i = 0;
    while i < ATTRS.len() {
        attrs[i] = ATTRS[i];
        i += 1;
    }
    attrs[i] = "data-locked";
    attrs[i + 1] = "data-lock-progress";
    attrs[i + 2] = "data-stack-depth";
    attrs
};
const PROPERTIES: &[PropSpec] = &[
    value_props(OPEN)[0],
    value_props(OPEN)[1],
    PropSpec::new(
        "side",
        PropType::Enum(fret_data::runtime::controller_keywords::SIDE),
    ),
    PropSpec::new(
        "align",
        PropType::Enum(fret_data::runtime::controller_keywords::ALIGN),
    ),
    PropSpec::new("placement-gap", PropType::Scalar),
    PropSpec::new("placement-margin", PropType::Scalar),
    PropSpec::new(
        "placement",
        PropType::Enum(fret_data::runtime::controller_keywords::PLACEMENT),
    ),
    PropSpec::new("dismiss-on-escape", PropType::Bool),
    PropSpec::new("dismiss-on-backdrop", PropType::Bool),
    PropSpec::new("allow-alert-backdrop", PropType::Bool),
    PropSpec::new("dismiss-on-wheel", PropType::Bool),
    PropSpec::new("sloppy-outside-press", PropType::Bool),
    PropSpec::new("dismiss-on-blur", PropType::Bool),
    PropSpec::new("delay-ms", PropType::Scalar),
    PropSpec::new("close-delay", PropType::Scalar),
    PropSpec::new("skip-delay-ms", PropType::Scalar),
    PropSpec::new("spring-load-delay", PropType::Scalar),
    PropSpec::new("warm-group", PropType::Text),
    PropSpec::new("interactive", PropType::Bool),
    PropSpec::new("follow-cursor", PropType::Bool),
    PropSpec::new("only-when-truncated", PropType::Bool),
    PropSpec::new("delegate-open", PropType::Bool),
    PropSpec::new("delegate-close", PropType::Bool),
    PropSpec::new("delegate-dismiss", PropType::Bool),
    PropSpec::new("trigger-wrapper", PropType::Bool),
    PropSpec::new("scrim-blur", PropType::Scalar),
    PropSpec::new("scrim-color", PropType::Color),
    PropSpec::new("modal", PropType::Bool),
    PropSpec::new("auto-focus", PropType::Bool),
];
const EDGE_PROPERTIES: &[PropSpec] = &[
    value_props(OPEN)[0],
    value_props(OPEN)[1],
    PropSpec::new(
        "side",
        PropType::Enum(fret_data::runtime::controller_keywords::SIDE),
    ),
    PropSpec::new(
        "align",
        PropType::Enum(fret_data::runtime::controller_keywords::ALIGN),
    ),
    PropSpec::new("placement-gap", PropType::Scalar),
    PropSpec::new("placement-margin", PropType::Scalar),
    PropSpec::new(
        "placement",
        PropType::Enum(fret_data::runtime::controller_keywords::PLACEMENT),
    ),
    PropSpec::new("dismiss-on-escape", PropType::Bool),
    PropSpec::new("dismiss-on-backdrop", PropType::Bool),
    PropSpec::new("allow-alert-backdrop", PropType::Bool),
    PropSpec::new("dismiss-on-wheel", PropType::Bool),
    PropSpec::new("sloppy-outside-press", PropType::Bool),
    PropSpec::new("dismiss-on-blur", PropType::Bool),
    PropSpec::new("delay-ms", PropType::Scalar),
    PropSpec::new("close-delay", PropType::Scalar),
    PropSpec::new("skip-delay-ms", PropType::Scalar),
    PropSpec::new("spring-load-delay", PropType::Scalar),
    PropSpec::new("warm-group", PropType::Text),
    PropSpec::new("interactive", PropType::Bool),
    PropSpec::new("follow-cursor", PropType::Bool),
    PropSpec::new("only-when-truncated", PropType::Bool),
    PropSpec::new("swipe-threshold", PropType::Scalar),
    PropSpec::new("swipe", PropType::Bool),
    PropSpec::new("snap-points", PropType::Value(ValueKind::List)),
    value_props(ACTIVE_SNAP_POINT)[0],
    value_props(ACTIVE_SNAP_POINT)[1],
    PropSpec::new("handle-only", PropType::Bool),
    PropSpec::new("should-scale-background", PropType::Bool),
    PropSpec::new("delegate-open", PropType::Bool),
    PropSpec::new("delegate-close", PropType::Bool),
    PropSpec::new("delegate-dismiss", PropType::Bool),
    PropSpec::new("trigger-wrapper", PropType::Bool),
    PropSpec::new("scrim-blur", PropType::Scalar),
    PropSpec::new("scrim-color", PropType::Color),
    PropSpec::new("modal", PropType::Bool),
    PropSpec::new("auto-focus", PropType::Bool),
];

const MODAL_PARTS: [ControlPartSpec; 3] = [
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(CONTENT.0, Count::One),
    ControlPartSpec::new(CLOSE.0, Count::ZeroOrMore),
];
const ARROW: PartId = PartId("arrow");
const ANCHORED_PARTS: [ControlPartSpec; 4] = [
    ControlPartSpec::new(TRIGGER.0, Count::One).with_role(PartRole::Decorator),
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec {
        placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
        ..ControlPartSpec::new(ARROW.0, Count::ZeroOrOne)
    },
];
const TOOLTIP_PARTS: [ControlPartSpec; 4] = [
    ANCHORED_PARTS[0],
    ControlPartSpec::new(CONTENT.0, Count::ZeroOrOne),
    ANCHORED_PARTS[2],
    ANCHORED_PARTS[3],
];
const POPOVER_PARTS: [ControlPartSpec; 7] = [
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne)
        .with_role(PartRole::Decorator)
        .with_routes(&["context"]),
    ControlPartSpec::new(POPOVER_ANCHOR.0, Count::ZeroOrOne),
    ANCHORED_PARTS[1],
    ANCHORED_PARTS[2],
    ANCHORED_PARTS[3],
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
];
const HOVER_CARD_PARTS: [ControlPartSpec; 6] = [
    ANCHORED_PARTS[0],
    ANCHORED_PARTS[1],
    ANCHORED_PARTS[2],
    ANCHORED_PARTS[3],
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
];
const ALERT_PARTS: [ControlPartSpec; 6] = [
    MODAL_PARTS[0],
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec {
        placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
        ..ControlPartSpec::new(SAFE_ACTION.0, Count::ZeroOrOne)
    },
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
];
const DIALOG_PARTS: [ControlPartSpec; 7] = [
    ALERT_PARTS[0],
    ALERT_PARTS[1],
    ALERT_PARTS[2],
    ALERT_PARTS[3],
    ControlPartSpec::new(AUTHORED_CLOSE.0, Count::ZeroOrMore),
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
];
const DRAWER_PARTS: [ControlPartSpec; 7] = [
    MODAL_PARTS[0],
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec::new(HANDLE.0, Count::ZeroOrOne),
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
    CONTENT_SCROLL_VIEWPORT,
];

const fn overlay_spec(
    tag: &'static str,
    kind: ControlKind,
    parts: &'static [ControlPartSpec],
    schema_parts: &'static [fret_data::schema::PartSpec],
    projections: &'static [crate::ProjectionSpec],
) -> ControlSpec {
    ControlSpec {
        tag,
        kind,
        sandbox_tag: SandboxTags::BOX,
        parts,
        schema_parts,
        ports: OPEN_PORTS,
        properties: PROPERTIES,
        projections,
        focus_owner: match kind {
            ControlKind::AlertDialog => Some(SAFE_ACTION),
            ControlKind::Dialog | ControlKind::Sheet | ControlKind::Drawer => Some(CONTENT),
            _ => Some(TRIGGER),
        },
        active_descendant_target: None,
        keyed_parts: &[],
        visual_outputs: ATTRS,
        parked_input_keepalive: false,
        metadata: OVERLAY_METADATA,
    }
}

const OVERLAY_METADATA: crate::spec::TagMetadata = crate::spec::TagMetadata {
    coercions: &[PropertyCoercionSpec::new(
        "delay",
        "delay-ms",
        PropertyCoercion::DurationToMs,
    )],
    scalar_coercions: &[
        pixel_property("scrim-blur"),
        pixel_property("placement-gap"),
        pixel_property("placement-margin"),
    ],
    ..crate::spec::TagMetadata::EMPTY
};

const EDGE_METADATA: crate::spec::TagMetadata = crate::spec::TagMetadata {
    coercions: OVERLAY_METADATA.coercions,
    scalar_coercions: &[
        pixel_property("scrim-blur"),
        pixel_property("placement-gap"),
        pixel_property("placement-margin"),
        pixel_property("swipe-threshold"),
    ],
    ..crate::spec::TagMetadata::EMPTY
};

const ROOT: crate::ProjectionSpec = project(None, Role::Box, P::OPEN.union(P::INVALID), ATTRS);
const BUTTON: crate::ProjectionSpec = project(Some(TRIGGER), Role::Button, P::OPEN, ATTRS);
const TRIGGER_WRAPPER: &[crate::ProjectionSpec] =
    &[project(Some(TRIGGER), Role::Box, P::OPEN, ATTRS)];
const CLOSE_WRAPPER: &[crate::ProjectionSpec] =
    &[project(Some(CLOSE), Role::Box, P::empty(), ATTRS)];
const DISMISS: crate::ProjectionSpec = project(Some(CLOSE), Role::Button, P::empty(), ATTRS);
const DIALOG_CONTENT: crate::ProjectionSpec = project(
    Some(CONTENT),
    Role::Dialog,
    P::OPEN.union(P::INVALID),
    ATTRS,
);
const DIALOG_PROJECTIONS: &[crate::ProjectionSpec] = &[ROOT, BUTTON, DISMISS, DIALOG_CONTENT];
pub(crate) const DIALOG: ControlSpec = overlay_spec(
    "dialog",
    ControlKind::Dialog,
    &DIALOG_PARTS,
    &schema_parts(DIALOG_PARTS),
    &[
        ROOT,
        BUTTON,
        DISMISS,
        DIALOG_CONTENT,
        project(Some(SAFE_ACTION), Role::Button, P::empty(), ATTRS),
        project(Some(AUTHORED_CLOSE), Role::Button, P::empty(), ATTRS),
    ],
);
pub(crate) const ALERT_DIALOG: ControlSpec = overlay_spec(
    "alert_dialog",
    ControlKind::AlertDialog,
    &ALERT_PARTS,
    &schema_parts(ALERT_PARTS),
    &[
        ROOT,
        BUTTON,
        DISMISS,
        project(
            Some(CONTENT),
            Role::AlertDialog,
            P::OPEN.union(P::INVALID),
            ATTRS,
        ),
        project(Some(SAFE_ACTION), Role::Button, P::empty(), ATTRS),
    ],
);
pub(crate) const SHEET: ControlSpec = ControlSpec {
    ports: EDGE_PORTS,
    properties: EDGE_PROPERTIES,
    metadata: EDGE_METADATA,
    ..overlay_spec(
        "sheet",
        ControlKind::Sheet,
        &DRAWER_PARTS,
        &schema_parts(DRAWER_PARTS),
        &[
            ROOT,
            BUTTON,
            DISMISS,
            DIALOG_CONTENT,
            project(Some(HANDLE), Role::Box, P::DRAGGING, ATTRS),
        ],
    )
};
pub(crate) const DRAWER: ControlSpec = ControlSpec {
    tag: "drawer",
    kind: ControlKind::Drawer,
    ..SHEET
};
pub(crate) const POPOVER: ControlSpec = ControlSpec {
    metadata: crate::spec::TagMetadata {
        reset: crate::spec::TagMetadata::RESETTABLE.reset,
        ..OVERLAY_METADATA
    },
    ..overlay_spec(
        "popover",
        ControlKind::Popover,
        &POPOVER_PARTS,
        &schema_parts(POPOVER_PARTS),
        DIALOG_PROJECTIONS,
    )
};
const HOVER_PROPERTIES: &[PropSpec] = &{
    let mut props = [PropSpec::new("lock-delay-ms", PropType::Scalar); PROPERTIES.len() + 1];
    let mut i = 0;
    while i < PROPERTIES.len() {
        props[i] = PROPERTIES[i];
        i += 1;
    }
    props
};
const HOVER_METADATA: crate::spec::TagMetadata = crate::spec::TagMetadata {
    reset: crate::spec::TagMetadata::RESETTABLE.reset,
    coercions: &[
        OVERLAY_METADATA.coercions[0],
        PropertyCoercionSpec::new(
            "lock-delay",
            "lock-delay-ms",
            PropertyCoercion::DurationToMs,
        ),
    ],
    ..OVERLAY_METADATA
};
pub(crate) const TOOLTIP: ControlSpec = ControlSpec {
    metadata: HOVER_METADATA,
    visual_outputs: HOVER_ATTRS,
    properties: HOVER_PROPERTIES,
    ..overlay_spec(
        "tooltip",
        ControlKind::Tooltip,
        &TOOLTIP_PARTS,
        &schema_parts(TOOLTIP_PARTS),
        &[
            project(None, Role::Box, P::OPEN.union(P::INVALID), HOVER_ATTRS),
            project(Some(CLOSE), Role::Button, P::empty(), HOVER_ATTRS),
            project(Some(TRIGGER), Role::Auto, P::empty(), HOVER_ATTRS),
            project(Some(CONTENT), Role::Tooltip, P::OPEN, HOVER_ATTRS),
        ],
    )
};
pub(crate) const HOVER_CARD: ControlSpec = ControlSpec {
    metadata: HOVER_METADATA,
    visual_outputs: HOVER_ATTRS,
    properties: HOVER_PROPERTIES,
    ..overlay_spec(
        "hover_card",
        ControlKind::HoverCard,
        &HOVER_CARD_PARTS,
        &schema_parts(HOVER_CARD_PARTS),
        &[
            project(None, Role::Box, P::OPEN.union(P::INVALID), HOVER_ATTRS),
            project(Some(TRIGGER), Role::Button, P::OPEN, HOVER_ATTRS),
            project(Some(CLOSE), Role::Button, P::empty(), HOVER_ATTRS),
            project(
                Some(CONTENT),
                Role::Dialog,
                P::OPEN.union(P::INVALID),
                HOVER_ATTRS,
            ),
        ],
    )
};

const MAX_SNAP_POINTS: usize = 32;
const BACKDROP_RESPONSE: f32 = 0.32;

#[derive(Debug, Clone, Copy)]
struct NestedRetreat {
    smoother: ValueSmoother,
    applied: bool,
    depth: u16,
    child_swiping: bool,
}

impl Default for NestedRetreat {
    fn default() -> Self {
        Self {
            smoother: ValueSmoother::new(0.0, BACKDROP_RESPONSE),
            applied: false,
            depth: 0,
            child_swiping: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::runtime) struct DrawerStackEntry {
    pub(super) id: ControlId,
    pub(super) content: NodeId,
    pub(super) side: PlacementSide,
    pub(super) progress: f32,
    pub(super) swiping: bool,
    pub(super) modal: bool,
    pub(super) local_scope: Option<NodeId>,
    pub(super) portal_panel: Option<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapRequestState {
    AwaitingReceipt,
    AppliedAwaitingReadback { applied_revision: u64 },
}

#[derive(Debug, Clone, Copy)]
struct PendingSnapRequest {
    tx: TransactionId,
    root: OccupantId,
    content: OccupantId,
    opening: u64,
    port_generation: u32,
    baseline_revision: Option<u64>,
    baseline_authored: Option<f32>,
    target: f32,
    state: SnapRequestState,
}

#[derive(Debug, Clone, Copy)]
struct SnapScrollRestore {
    viewport_occ: OccupantId,
    user_scroll_revision: u64,
    offset: [f64; 2],
    cap_applied_layout_revision: Option<u64>,
}

#[derive(Debug)]
struct SnapClip {
    side: PlacementSide,
    viewport_occ: OccupantId,
    full_extent: f32,
    vp_start: f32,
    vp_end: f32,
    content_pad_top: f32,
    content_pad_bottom: f32,
    content_pad_left: f32,
    content_pad_right: f32,
    base_margin: EdgeInsets,
    content_size_lock: Option<LayoutOverride<Option<AxisSizing>>>,
    viewport_size_cap: Option<LayoutOverride<Option<AxisSizing>>>,
    viewport_margin_cap: Option<LayoutOverride<EdgeInsets>>,
    applied_snap: Option<f32>,
}

impl SnapClip {
    fn axis_field(side: PlacementSide) -> fn(&mut fret_core::NodeStyle) -> &mut Option<AxisSizing> {
        match side {
            PlacementSide::Above | PlacementSide::Below => |style| &mut style.h,
            PlacementSide::Left | PlacementSide::Right => |style| &mut style.w,
        }
    }

    fn content_lock_current(&self, tree: &UiTree) -> bool {
        let field = Self::axis_field(self.side);
        self.content_size_lock
            .as_ref()
            .is_none_or(|lock| lock.is_current(tree, field))
    }

    fn status(&self, tree: &UiTree) -> OverrideStatus {
        if !self.viewport_occ.is_live_in(tree) {
            return OverrideStatus::Invalidated;
        }
        let field = Self::axis_field(self.side);
        let statuses = [
            self.content_size_lock
                .as_ref()
                .map_or(OverrideStatus::Applied, |lock| lock.status(tree, field)),
            self.viewport_size_cap
                .as_ref()
                .map_or(OverrideStatus::Applied, |cap| cap.status(tree, field)),
            self.viewport_margin_cap
                .as_ref()
                .map_or(OverrideStatus::Applied, |cap| {
                    cap.status(tree, |style| &mut style.margin)
                }),
        ];
        if statuses.contains(&OverrideStatus::Invalidated) {
            OverrideStatus::Invalidated
        } else if statuses.contains(&OverrideStatus::AuthoredUnchanged) {
            OverrideStatus::AuthoredUnchanged
        } else {
            OverrideStatus::Applied
        }
    }

    fn is_current(&self, tree: &UiTree) -> bool {
        self.status(tree) == OverrideStatus::Applied
    }

    fn reapply_overrides(&self, tree: &mut UiTree) {
        let field = Self::axis_field(self.side);
        if let Some(lock) = &self.content_size_lock
            && lock.status(tree, field) == OverrideStatus::AuthoredUnchanged
        {
            lock.reapply(tree, field);
        }
        if let Some(cap) = &self.viewport_size_cap
            && cap.status(tree, field) == OverrideStatus::AuthoredUnchanged
        {
            cap.reapply(tree, field);
        }
        if let Some(cap) = &self.viewport_margin_cap
            && cap.status(tree, |style| &mut style.margin) == OverrideStatus::AuthoredUnchanged
        {
            cap.reapply(tree, |style| &mut style.margin);
        }
    }

    fn clear_viewport_cap(&mut self, tree: &mut UiTree) {
        let field = Self::axis_field(self.side);
        LayoutOverride::clear(&mut self.viewport_size_cap, tree, field);
        LayoutOverride::clear(&mut self.viewport_margin_cap, tree, |style| {
            &mut style.margin
        });
        self.applied_snap = None;
    }

    fn clear_all(&mut self, tree: &mut UiTree) -> bool {
        let had_lock = self.content_size_lock.is_some();
        self.clear_viewport_cap(tree);
        let field = Self::axis_field(self.side);
        LayoutOverride::clear(&mut self.content_size_lock, tree, field);
        had_lock
    }
}

#[derive(Debug)]
struct SnapPoints {
    fractions: SmallVec<[f32; 4]>,
    active: f32,
    default_active: f32,
    authored_snap: Option<f32>,
    observed_revision: Option<u64>,
    port: Option<ValuePort>,
    port_generation: u32,
    writer: WriterAuthority,
    pending: Option<PendingSnapRequest>,
    retarget_from: Option<f32>,
    extent: Option<f32>,
}

impl SnapPoints {
    fn empty() -> Self {
        Self {
            fractions: SmallVec::new(),
            active: 1.0,
            default_active: 1.0,
            authored_snap: None,
            observed_revision: None,
            port: None,
            port_generation: 0,
            writer: WriterAuthority::LocalSlot,
            pending: None,
            retarget_from: None,
            extent: None,
        }
    }

    fn reconfigure(previous: Option<Box<Self>>, prop: &TypedProps<'_>) -> Option<Box<Self>> {
        let value = prop.raw("snap-points");
        let list = value.as_list()?;
        let mut points = previous.unwrap_or_else(|| Box::new(Self::empty()));
        let prev_active = (!points.fractions.is_empty()).then_some(points.active);
        points.fractions.clear();
        points
            .fractions
            .extend(list.iter().take(MAX_SNAP_POINTS).filter_map(|value| {
                let fraction = scalar(value)?;
                let narrowed = fraction as f32;
                (narrowed > 0.0 && fraction <= 1.0).then_some(narrowed)
            }));
        points.fractions.sort_unstable_by(f32::total_cmp);
        points.fractions.dedup();
        if points.fractions.is_empty() {
            return None;
        }
        let default_requested = prop
            .f32("default-snap-point")
            .filter(|fraction| *fraction > 0.0 && *fraction <= 1.0)
            .or_else(|| points.fractions.last().copied())?;
        points.default_active = Self::nearest(&points.fractions, default_requested)?;
        let authored_snap = prop
            .f32("active-snap-point")
            .filter(|fraction| *fraction > 0.0 && *fraction <= 1.0)
            .and_then(|fraction| Self::nearest(&points.fractions, fraction));
        points.authored_snap = authored_snap;
        let next_active = if let Some(authored) = authored_snap {
            authored
        } else if let Some(prev) = prev_active {
            Self::nearest(&points.fractions, prev)?
        } else {
            points.default_active
        };
        // Revoke any pending request whose target is no longer in the valid snap set.
        if let Some(pending) = points.pending
            && !points
                .fractions
                .iter()
                .any(|&fraction| (fraction - pending.target).abs() <= f32::EPSILON)
        {
            points.pending = None;
            if (pending.target - next_active).abs() > f32::EPSILON {
                points.retarget_from.get_or_insert(pending.target);
            }
        }
        if points.pending.is_none()
            && let Some(prev) = prev_active
            && (prev - next_active).abs() > f32::EPSILON
        {
            points.retarget_from.get_or_insert(prev);
        }
        points.active = next_active;
        Some(points)
    }

    fn is_controlled(&self) -> bool {
        self.port
            .as_ref()
            .map_or(self.authored_snap.is_some(), |port| {
                port.mode() != crate::PortMode::Local
            })
    }

    fn presented_fraction(&self) -> f32 {
        self.pending.map_or(self.active, |pending| pending.target)
    }

    fn pending_is_valid(&self, tree: &UiTree, content: Option<NodeId>) -> bool {
        let Some(pending) = self.pending else {
            return false;
        };
        self.is_controlled()
            && pending.port_generation == self.port_generation
            && pending.root.is_live_in(tree)
            && pending.content.is_live_in(tree)
            && Some(pending.content.node()) == content
            && tree.layer_open_generation(pending.content.node()) == Some(pending.opening)
            && self
                .fractions
                .iter()
                .any(|&fraction| (fraction - pending.target).abs() <= f32::EPSILON)
    }

    fn readback_observed(&self, pending: PendingSnapRequest, applied_revision: u64) -> bool {
        match (self.observed_revision, pending.baseline_revision) {
            (Some(obs), Some(base)) => obs > base && obs >= applied_revision,
            (Some(obs), None) => obs >= applied_revision,
            (None, _) => self.authored_snap != pending.baseline_authored,
        }
    }

    fn snap_route(&self) -> Option<WriteRoute> {
        self.port
            .as_ref()?
            .route_for(self.writer)
            .filter(|route| !matches!(route, WriteRoute::Local))
    }

    fn nearest(fractions: &[f32], opening: f32) -> Option<f32> {
        fractions
            .iter()
            .copied()
            .min_by(|a, b| (opening - a).abs().total_cmp(&(opening - b).abs()))
    }

    fn limits(&self) -> (f32, f32) {
        let min = self.fractions.first().copied().unwrap_or(1.0);
        let max = self.fractions.last().copied().unwrap_or(1.0);
        (min, max)
    }

    fn resting_offset_for(&self, fraction: f32, side: PlacementSide) -> f32 {
        (1.0 - fraction) * self.extent.unwrap_or(0.0) * SwipeDirection::from(side).sign()
    }

    fn resting_offset(&self, side: PlacementSide) -> f32 {
        self.resting_offset_for(self.active, side)
    }

    fn presented_offset(&self, side: PlacementSide) -> f32 {
        self.resting_offset_for(self.presented_fraction(), side)
    }
}

#[derive(Debug)]
pub(crate) struct Layers {
    scrim: Color,
    scrim_blur: f32,
    kind: ControlKind,
    requested_open: bool,
    content: Option<NodeId>,
    trigger: Option<OccupantId>,
    anchor: Option<OccupantId>,
    opener: Option<OccupantId>,
    spring_target: Option<NodeId>,
    spring_dwell: Option<Duration>,
    retired: bool,
    opening_seat: Option<fret_core::behaviors::PresentationSeat>,
    has_exit: bool,
    projected_title: Option<NodeId>,
    projected_description: Option<NodeId>,
    pending_close: PendingIntentSlot<PendingClosePayload>,
    close_readback: Option<crate::overlay::PendingDismiss>,
    exit_handlers: SmallVec<[(NodeId, u64); 4]>,
    guarded_revision: Option<u64>,
    anchor_hidden: bool,
    safe_focus: Option<(NodeId, bool)>,
    anchor_props: AnchorProps,
    placement: Placement,
    dismiss_escape: bool,
    dismiss_backdrop: bool,
    allow_alert_backdrop: bool,
    dismiss_blur: bool,
    dismiss_wheel: bool,
    sloppy_outside_press: bool,
    follow_cursor: bool,
    interactive: bool,
    authored_interactive: Option<bool>,
    truncation: Option<Truncation>,
    delegate_open: bool,
    delegate_close: bool,
    delegate_dismiss: bool,
    trigger_wrapper: bool,
    wrapped_trigger: Option<OccupantId>,
    delay: Duration,
    lock_delay: Option<Duration>,
    close_delay: Duration,
    modal: bool,
    auto_focus: bool,
    pub(in crate::runtime) warm_group: crate::overlay::HoverGroup,
    skip_delay: Duration,
    hover: Hover,
    swipe_threshold: f32,
    swipe_enabled: bool,
    handle_only: bool,
    should_scale_background: bool,
    env_high_contrast: bool,
    depth_effects_suppressed: bool,
    backdrop_presence: ValueSmoother,
    retreat: NestedRetreat,
    edge_viewport: Option<[f32; 2]>,
    edge_font_size: Option<f32>,
    snap_clip_remeasure_after: Option<u64>,
    snap_clip_scroll_restore: Option<SnapScrollRestore>,
    snap_points: Option<Box<SnapPoints>>,
    snap_clip: Option<Box<SnapClip>>,
    release: Option<SwipeRelease>,
    swipe: Option<Swipe>,
    touch_target: Option<NodeId>,
    recovery: Option<DragSpring>,
    hover_output_mask: u8,
    pub(in crate::runtime) hover_outputs_pending: bool,
    cached_hover_outputs: Option<(bool, f64, i64)>,
}

impl Layers {
    pub fn new(kind: ControlKind) -> Self {
        let mut layers = Self {
            scrim: Color::TRANSPARENT,
            scrim_blur: 0.0,
            kind,
            requested_open: false,
            content: None,
            trigger: None,
            anchor: None,
            opener: None,
            spring_target: None,
            spring_dwell: None,
            retired: false,
            opening_seat: None,
            has_exit: false,
            projected_title: None,
            projected_description: None,
            pending_close: PendingIntentSlot::default(),
            close_readback: None,
            exit_handlers: SmallVec::new(),
            guarded_revision: None,
            anchor_hidden: false,
            safe_focus: None,
            anchor_props: Default::default(),
            placement: Placement::default(),
            dismiss_escape: true,
            dismiss_backdrop: false,
            allow_alert_backdrop: false,
            dismiss_blur: false,
            dismiss_wheel: false,
            sloppy_outside_press: false,
            follow_cursor: false,
            interactive: false,
            authored_interactive: None,
            truncation: None,
            delegate_open: false,
            delegate_close: false,
            delegate_dismiss: false,
            trigger_wrapper: false,
            wrapped_trigger: None,
            delay: PATIENT_CLICK,
            lock_delay: None,
            close_delay: Duration::ZERO,
            modal: true,
            auto_focus: true,
            warm_group: crate::overlay::HoverGroup::default(),
            skip_delay: DEFAULT_SKIP_DELAY,
            hover: Hover::default(),
            swipe_threshold: 48.0,
            swipe_enabled: false,
            handle_only: false,
            should_scale_background: false,
            env_high_contrast: false,
            depth_effects_suppressed: false,
            backdrop_presence: ValueSmoother::new(0.0, BACKDROP_RESPONSE),
            retreat: NestedRetreat::default(),
            edge_viewport: None,
            edge_font_size: None,
            snap_clip_remeasure_after: None,
            snap_clip_scroll_restore: None,
            snap_points: None,
            snap_clip: None,
            release: None,
            swipe: None,
            touch_target: None,
            recovery: None,
            hover_output_mask: 0,
            hover_outputs_pending: false,
            cached_hover_outputs: None,
        };
        layers.configure(TypedProps::new(&|_: &str| UiValue::Null));
        layers
    }

    fn set_lock_delay(&mut self, delay: Option<Duration>) {
        self.interactive = self.kind != ControlKind::Tooltip
            || self.authored_interactive.unwrap_or(delay.is_some());
        if self.lock_delay != delay {
            self.lock_delay = delay;
            self.hover.lock = TooltipLock::default();
        }
    }

    pub(in crate::runtime) fn set_hover_output_mask(
        &mut self,
        locked: bool,
        lock_progress: bool,
        stack_depth: bool,
    ) {
        let next = (u8::from(locked) * HOVER_OUT_LOCKED)
            | (u8::from(lock_progress) * HOVER_OUT_LOCK_PROGRESS)
            | (u8::from(stack_depth) * HOVER_OUT_STACK_DEPTH);
        let added = (next & !self.hover_output_mask) != 0;
        self.hover_output_mask = next;
        if added {
            self.hover_outputs_pending = true;
            self.cached_hover_outputs = None;
        }
        if next == 0 {
            self.hover_outputs_pending = false;
            self.cached_hover_outputs = None;
        }
    }

    pub(in crate::runtime) fn has_hover_outputs(&self) -> bool {
        self.hover_kind() && self.hover_output_mask != 0
    }

    pub(in crate::runtime) fn content_node(&self) -> Option<NodeId> {
        self.content
    }

    pub(in crate::runtime) fn lock_delay_is_zero(&self) -> bool {
        self.lock_delay.is_some_and(|delay| delay.is_zero())
    }

    pub(in crate::runtime) fn hover_outputs(&self, tree: &UiTree) -> (bool, f64, i64) {
        if !self.hover_kind() || !self.presented(tree) {
            return (false, 0.0, 0);
        }
        let locked = self.hover.lock.locked();
        let raw_progress = if locked {
            1.0
        } else {
            f64::from(self.hover.progress)
        };
        let progress = if raw_progress.is_finite() {
            raw_progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let depth = self
            .content
            .map_or(0, |root| tree.tooltip_layer_depth(root));
        (locked, progress, i64::try_from(depth).unwrap_or(i64::MAX))
    }

    pub(in crate::runtime) fn mark_hover_outputs_if_changed(&mut self, tree: &UiTree) -> bool {
        if !self.has_hover_outputs() {
            return false;
        }
        let next = self.hover_outputs(tree);
        let prev = self.cached_hover_outputs.replace(next);
        let changed = match prev {
            None => true,
            Some((prev_locked, prev_progress, prev_depth)) => {
                ((self.hover_output_mask & HOVER_OUT_LOCKED) != 0 && prev_locked != next.0)
                    || ((self.hover_output_mask & HOVER_OUT_LOCK_PROGRESS) != 0
                        && prev_progress.to_bits() != next.1.to_bits())
                    || ((self.hover_output_mask & HOVER_OUT_STACK_DEPTH) != 0
                        && prev_depth != next.2)
            }
        };
        if changed {
            self.hover_outputs_pending = true;
        }
        changed
    }

    pub(in crate::runtime) fn retained_hover_output(&self, name: &str) -> Option<UiValue> {
        if !self.hover_kind() {
            return None;
        }
        let (locked, progress, depth) = self.cached_hover_outputs.unwrap_or((false, 0.0, 0));
        match name {
            LOCKED if (self.hover_output_mask & HOVER_OUT_LOCKED) != 0 => {
                Some(UiValue::Bool(locked))
            }
            LOCK_PROGRESS if (self.hover_output_mask & HOVER_OUT_LOCK_PROGRESS) != 0 => {
                Some(UiValue::F64(progress))
            }
            STACK_DEPTH if (self.hover_output_mask & HOVER_OUT_STACK_DEPTH) != 0 => {
                Some(UiValue::I64(depth))
            }
            _ => None,
        }
    }

    pub fn configure(&mut self, prop: TypedProps<'_>) {
        self.anchor_props = AnchorProps::read(&prop);
        self.modal = !matches!(
            self.kind,
            ControlKind::Dialog | ControlKind::Drawer | ControlKind::Sheet
        ) || prop.bool("modal", true);
        self.auto_focus = prop.bool("auto-focus", true);
        self.scrim = prop.color("scrim-color").unwrap_or(Color::TRANSPARENT);
        self.scrim_blur = prop.nonnegative_pixels("scrim-blur", 0.0);
        self.dismiss_escape = prop.bool("dismiss-on-escape", true);
        self.allow_alert_backdrop = prop.bool("allow-alert-backdrop", false);
        let non_modal_edge = self.at_edge() && !self.modal();
        self.dismiss_backdrop =
            prop.bool("dismiss-on-backdrop", !self.hover_kind() && !non_modal_edge);
        self.dismiss_blur = !self.modal() && prop.bool("dismiss-on-blur", !non_modal_edge);
        self.dismiss_wheel = prop.bool("dismiss-on-wheel", false);
        self.sloppy_outside_press = prop.bool("sloppy-outside-press", false);
        self.authored_interactive = prop.opt_bool("interactive");
        self.set_lock_delay(prop.duration_ms("lock-delay-ms"));
        if self.kind == ControlKind::Tooltip && prop.bool("only-when-truncated", false) {
            self.truncation.get_or_insert_with(Truncation::default);
        } else if self.truncation.take().is_some() && self.hover.focus.is_some() {
            self.hover.pending_drive = true;
        }
        self.delegate_open = prop.bool("delegate-open", false);
        self.delegate_close = prop.bool("delegate-close", false);
        self.delegate_dismiss = prop.bool("delegate-dismiss", false);
        self.trigger_wrapper = prop.bool("trigger-wrapper", false);
        self.follow_cursor = self.hover_kind() && prop.bool("follow-cursor", false);
        self.delay =
            prop.clamped_duration_ms("delay-ms", PATIENT_CLICK.as_millis() as u64, Duration::MAX);
        let close_delay = prop.clamped_duration_ms("close-delay", 0, Duration::MAX);
        if self.close_delay != close_delay {
            self.close_delay = close_delay;
            self.hover.close_deadline = None;
        }
        self.warm_group.name = prop.smol_str("warm-group").unwrap_or_default();
        self.skip_delay = prop.clamped_duration_ms(
            "skip-delay-ms",
            DEFAULT_SKIP_DELAY.as_millis() as u64,
            Duration::MAX,
        );
        self.swipe_threshold = prop.nonnegative_pixels("swipe-threshold", 48.0).max(1.0);
        self.swipe_enabled = self.at_edge() && prop.bool("swipe", self.kind == ControlKind::Drawer);
        self.handle_only = self.at_edge() && prop.bool("handle-only", false);
        self.should_scale_background =
            self.at_edge() && prop.bool("should-scale-background", false);
        self.snap_points = if self.swipe_enabled {
            SnapPoints::reconfigure(self.snap_points.take(), &prop)
        } else {
            None
        };
    }

    pub(super) fn resolved_placement(&self, rtl: bool) -> Placement {
        self.anchor_props.resolve(
            Placement::default().with(|placement| {
                placement.side = if self.kind == ControlKind::Sheet {
                    PlacementSide::Right
                } else {
                    PlacementSide::Below
                };
                placement.gap = if self.modal() || self.at_edge() {
                    0.0
                } else {
                    8.0
                };
                placement.margin = if self.modal() || self.at_edge() {
                    0.0
                } else {
                    4.0
                };
            }),
            rtl,
        )
    }

    fn resolve_placement(&mut self, rtl: bool) {
        let placement = self.resolved_placement(rtl);
        if placement.side != self.placement.side {
            self.recovery = None;
        }
        self.placement = placement;
    }

    pub fn default_value(&self) -> UiValue {
        UiValue::Bool(false)
    }

    pub fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null | UiValue::Bool(_))
    }

    pub(in crate::runtime) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        crate::controls::subtree::is_display_contents(tree, node)
    }

    pub(super) fn is_trigger_wrapper(&self, tree: &UiTree, wrapper: Option<NodeId>) -> bool {
        self.trigger_wrapper || wrapper.is_some_and(|node| Self::is_display_contents(tree, node))
    }
}

impl BaseRuntime {
    pub(super) fn advance_layers(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
    ) {
        let control = &mut self.controls[id];
        let trigger = control.part(TRIGGER);
        let content = control.part(CONTENT);
        let root = control.root;
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let surface = self.floating.surface(tree, root, layers.content);
        let suppressed = layers
            .content
            .is_some_and(|c| layers.depth_effects_suppressed(tree, root, c));
        let recovery_changed = if let Some(spring) = &mut layers.recovery {
            if tree.reduced_motion()
                || spring.advance(elapsed.as_secs_f32())
                || (spring.position() - spring.target()).abs() < 0.1
                    && spring.velocity().abs() < 0.5
            {
                layers.recovery = None;
            }
            true
        } else {
            false
        };
        if layers.backdrop_presence.is_active() {
            if suppressed {
                layers.backdrop_presence = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
            } else {
                layers.backdrop_presence.advance(elapsed.as_secs_f32());
            }
        }
        if layers.retreat.smoother.is_active() {
            if suppressed {
                layers.retreat.smoother = ValueSmoother::new(0.0, BACKDROP_RESPONSE);
            } else {
                layers.retreat.smoother.advance(elapsed.as_secs_f32());
            }
        }
        if layers.hover_kind() {
            if layers.kind == ControlKind::Tooltip {
                tree.reconcile_active_pointer_hover();
            }
            let presented = layers.presented(tree);
            let hover = &mut layers.hover;
            hover.sample(tree, surface);
            if let (Some(trigger), Some(content)) = (trigger, content) {
                hover.reconcile_interest(tree, surface, trigger, content, !layers.interactive);
                hover.focus = hover_focus(
                    tree,
                    surface,
                    trigger,
                    content,
                    layers.interactive && presented,
                    hover.suppressed_focus,
                );
            }
            self.drive_hover(tree, store, id, surface);
        } else if recovery_changed {
            self.project(tree, id);
        } else {
            self.sync_layers(tree, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_lock_duration_is_optional_for_both_controllers() {
        for spec in [TOOLTIP, HOVER_CARD] {
            assert!(
                spec.metadata
                    .coercions
                    .iter()
                    .any(|c| c.property() == "lock-delay"
                        && c.runtime() == "lock-delay-ms"
                        && c.conversion() == PropertyCoercion::DurationToMs)
            );
            let mut layers = Layers::new(spec.kind);
            for (value, delay) in [
                (UiValue::F64(125.), Some(Duration::from_millis(125))),
                (UiValue::F64(0.), Some(Duration::ZERO)),
                (UiValue::Null, None),
            ] {
                layers.configure(TypedProps::new(&|name| {
                    if name == "lock-delay-ms" {
                        value.clone()
                    } else {
                        UiValue::Null
                    }
                }));
                assert_eq!(layers.lock_delay, delay);
            }
        }
    }

    #[test]
    fn hover_delay_uses_the_default_for_invalid_milliseconds() {
        let mut tooltip = Layers::new(ControlKind::Tooltip);
        for (value, expected) in [
            (-1.0, PATIENT_CLICK),
            (f64::NAN, PATIENT_CLICK),
            (f64::INFINITY, PATIENT_CLICK),
            (1e25, PATIENT_CLICK),
            (0.0, Duration::ZERO),
            (1.5, Duration::from_micros(1500)),
        ] {
            tooltip.configure(TypedProps::new(&|name: &str| match name {
                "delay-ms" => UiValue::F64(value),
                _ => UiValue::Null,
            }));
            assert_eq!(tooltip.delay, expected, "delay-ms: {value}");
        }
    }
}
