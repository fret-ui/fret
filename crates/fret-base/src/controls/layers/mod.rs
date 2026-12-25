mod dismissal;
mod hover;
mod input;
mod presentation;
mod projection;
mod swipe;

use crate::controls::props::{AnchorProps, OPEN, TypedProps, pixel_property, value_props};
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, EventKind, InputEvent, NodeId, OccupantId, PointerButton,
    PointerId, PseudoState as P, SeatId, UiTree,
    behaviors::{
        DragSpring, Interaction, LayerKind, Placement, PlacementAlign, PlacementSide,
        tooltip::DEFAULT_SKIP_DELAY,
    },
    semantics::{SemanticsFlags as Flags, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue, ValueKind,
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
    registry::{CONTENT, HANDLE, TRIGGER, action_port, project, schema_parts, value_ports},
};

pub(super) use dismissal::{
    DismissIntent, can_delegate_dismiss, delegate_dismiss, dismiss_allowed,
    has_deliverable_dismiss, interactive_modal_close,
};
use dismissal::{LayerDismiss, LayerWrite, PendingClosePayload, top_modal};
use hover::{Hover, PATIENT_CLICK, Truncation, hover_focus, opposite};
use presentation::layer_live;
pub(super) use swipe::{Swipe, SwipeDirection, SwipeRelease, cancel_swipe, route_swipe};

const SAFE_ACTION: PartId = PartId("safe_action");
const CLOSE: PartId = PartId("close");
const AUTHORED_CLOSE: PartId = PartId("authored_close");
const POPOVER_ANCHOR: PartId = PartId("popover_anchor");

pub(in crate::runtime) fn is_layer_close_part(part: PartId) -> bool {
    matches!(part, CLOSE | SAFE_ACTION | AUTHORED_CLOSE)
}
const TITLE: PartId = PartId("overlay_title");
const DESCRIPTION: PartId = PartId("overlay_description");
const CONTENT_TITLE: ControlPartSpec = ControlPartSpec {
    placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
    ..ControlPartSpec::new(TITLE.0, Count::ZeroOrOne)
};
const CONTENT_DESCRIPTION: ControlPartSpec = ControlPartSpec {
    placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
    ..ControlPartSpec::new(DESCRIPTION.0, Count::ZeroOrOne)
};
const OPEN_VALUE_PORTS: [ControlPortSpec; 2] = value_ports(OPEN);
const OPEN_PORTS: &[ControlPortSpec] = &[
    OPEN_VALUE_PORTS[0],
    OPEN_VALUE_PORTS[1],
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
];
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
    PropSpec::new("swipe-threshold", PropType::Scalar),
    PropSpec::new("swipe", PropType::Bool),
    PropSpec::new("snap-points", PropType::Value(ValueKind::List)),
    PropSpec::new("default-snap-point", PropType::Scalar),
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
const DRAWER_PARTS: [ControlPartSpec; 6] = [
    MODAL_PARTS[0],
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec::new(HANDLE.0, Count::ZeroOrOne),
    CONTENT_TITLE,
    CONTENT_DESCRIPTION,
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
pub(crate) const SHEET: ControlSpec = overlay_spec(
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
);
pub(crate) const DRAWER: ControlSpec = ControlSpec {
    tag: "drawer",
    kind: ControlKind::Drawer,
    ..SHEET
};
pub(crate) const POPOVER: ControlSpec = ControlSpec {
    metadata: HOVER_METADATA,
    ..overlay_spec(
        "popover",
        ControlKind::Popover,
        &POPOVER_PARTS,
        &schema_parts(POPOVER_PARTS),
        DIALOG_PROJECTIONS,
    )
};
const HOVER_METADATA: crate::spec::TagMetadata = crate::spec::TagMetadata {
    reset: crate::spec::TagMetadata::RESETTABLE.reset,
    ..OVERLAY_METADATA
};
pub(crate) const TOOLTIP: ControlSpec = ControlSpec {
    metadata: HOVER_METADATA,
    ..overlay_spec(
        "tooltip",
        ControlKind::Tooltip,
        &TOOLTIP_PARTS,
        &schema_parts(TOOLTIP_PARTS),
        &[
            ROOT,
            DISMISS,
            project(Some(TRIGGER), Role::Auto, P::empty(), ATTRS),
            project(Some(CONTENT), Role::Tooltip, P::OPEN, ATTRS),
        ],
    )
};
pub(crate) const HOVER_CARD: ControlSpec = ControlSpec {
    metadata: HOVER_METADATA,
    ..overlay_spec(
        "hover_card",
        ControlKind::HoverCard,
        &HOVER_CARD_PARTS,
        &schema_parts(HOVER_CARD_PARTS),
        DIALOG_PROJECTIONS,
    )
};

const MAX_SNAP_POINTS: usize = 32;

#[derive(Debug)]
struct SnapPoints {
    fractions: SmallVec<[f32; 4]>,
    active: f32,
    extent: Option<f32>,
}

impl SnapPoints {
    fn configure(
        previous: Option<&Self>,
        prop: &TypedProps<impl Fn(&str) -> UiValue>,
    ) -> Option<Self> {
        let value = prop.raw("snap-points");
        let mut fractions: SmallVec<[f32; 4]> = value
            .as_list()?
            .iter()
            .take(MAX_SNAP_POINTS)
            .filter_map(|value| {
                let fraction = scalar(value)?;
                let narrowed = fraction as f32;
                (narrowed > 0.0 && fraction <= 1.0).then_some(narrowed)
            })
            .collect();
        fractions.sort_unstable_by(f32::total_cmp);
        fractions.dedup();
        let requested = previous
            .map(|points| points.active)
            .or_else(|| prop.f32("default-snap-point"))
            .filter(|fraction| *fraction > 0.0 && *fraction <= 1.0)
            .or_else(|| fractions.last().copied())?;
        let active = Self::nearest(&fractions, requested)?;
        Some(Self {
            fractions,
            active,
            extent: previous.and_then(|points| points.extent),
        })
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

    fn resting_offset(&self, side: PlacementSide) -> f32 {
        (1.0 - self.active) * self.extent.unwrap_or(0.0) * SwipeDirection::from(side).sign()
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
    truncation: Option<Truncation>,
    delegate_open: bool,
    delegate_close: bool,
    delegate_dismiss: bool,
    trigger_wrapper: bool,
    wrapped_trigger: Option<OccupantId>,
    delay: Duration,
    close_delay: Duration,
    modal: bool,
    auto_focus: bool,
    pub(in crate::runtime) warm_group: crate::overlay::HoverGroup,
    skip_delay: Duration,
    hover: Hover,
    swipe_threshold: f32,
    swipe_enabled: bool,
    edge_viewport: Option<[f32; 2]>,
    snap_points: Option<Box<SnapPoints>>,
    release: Option<SwipeRelease>,
    swipe: Option<Swipe>,
    touch_target: Option<NodeId>,
    recovery: Option<DragSpring>,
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
            truncation: None,
            delegate_open: false,
            delegate_close: false,
            delegate_dismiss: false,
            trigger_wrapper: false,
            wrapped_trigger: None,
            delay: PATIENT_CLICK,
            close_delay: Duration::ZERO,
            modal: true,
            auto_focus: true,
            warm_group: crate::overlay::HoverGroup::default(),
            skip_delay: DEFAULT_SKIP_DELAY,
            hover: Hover::default(),
            swipe_threshold: 48.0,
            swipe_enabled: false,
            edge_viewport: None,
            snap_points: None,
            release: None,
            swipe: None,
            touch_target: None,
            recovery: None,
        };
        layers.configure(TypedProps::new(|_: &str| UiValue::Null));
        layers
    }

    pub fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.anchor_props = AnchorProps::read(&prop);
        self.modal = self.kind != ControlKind::Dialog || prop.bool("modal", true);
        self.auto_focus = prop.bool("auto-focus", true);
        self.scrim = prop.color("scrim-color").unwrap_or(Color::TRANSPARENT);
        self.scrim_blur = prop.nonnegative_pixels("scrim-blur", 0.0);
        self.dismiss_escape = prop.bool("dismiss-on-escape", true);
        self.allow_alert_backdrop = prop.bool("allow-alert-backdrop", false);
        self.dismiss_backdrop = prop.bool("dismiss-on-backdrop", !self.hover_kind());
        self.dismiss_blur = !self.modal() && prop.bool("dismiss-on-blur", true);
        self.dismiss_wheel = prop.bool("dismiss-on-wheel", false);
        self.sloppy_outside_press = prop.bool("sloppy-outside-press", false);
        self.interactive = self.kind != ControlKind::Tooltip || prop.bool("interactive", false);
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
        self.snap_points = if self.swipe_enabled {
            SnapPoints::configure(self.snap_points.as_deref(), &prop).map(Box::new)
        } else {
            None
        };
    }

    pub(super) fn resolved_placement(&self, rtl: bool) -> Placement {
        self.anchor_props.resolve(
            Placement {
                side: if self.kind == ControlKind::Sheet {
                    PlacementSide::Right
                } else {
                    PlacementSide::Below
                },
                gap: if self.modal() { 0.0 } else { 8.0 },
                margin: if self.modal() { 0.0 } else { 4.0 },
                ..Default::default()
            },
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
        tree.effective_layout_display(node) == Some(fret_core::layout::Display::Contents)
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
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let surface = self.floating.surface(tree, control.root, layers.content);
        if let Some(spring) = &mut layers.recovery
            && (tree.reduced_motion()
                || spring.advance(elapsed.as_secs_f32())
                || (spring.position() - spring.target()).abs() < 0.1
                    && spring.velocity().abs() < 0.5)
        {
            layers.recovery = None;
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
        } else {
            self.project(tree, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            tooltip.configure(TypedProps::new(|name: &str| match name {
                "delay-ms" => UiValue::F64(value),
                _ => UiValue::Null,
            }));
            assert_eq!(tooltip.delay, expected, "delay-ms: {value}");
        }
    }
}
