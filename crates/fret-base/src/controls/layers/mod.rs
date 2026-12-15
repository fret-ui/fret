mod dismissal;
mod hover;
mod input;
mod presentation;
mod projection;
mod swipe;

use crate::controls::props::TypedProps;
use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, EventKind, InputEvent, NodeId, OccupantId, PointerButton,
    PointerId, PseudoState as P, SeatId, UiTree,
    behaviors::{Interaction, LayerKind, Placement, PlacementAlign, PlacementSide, SpringState},
    semantics::{SemanticsFlags as Flags, SemanticsRole as Role},
};
use fret_data::{
    DataStore, SandboxTags, UiValue,
    schema::{PartRole, PropSpec, PropType, PropertyCoercion, PropertyCoercionSpec},
};
use fret_render::Color;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BaseRuntime, RoutedInput, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, ControlState,
    DismissReason, EditOrigin, PartCardinality as Count, PartId, PortKind,
    controls::{Behavior, props::scalar},
    pending_intent::PendingIntentSlot,
    registry::{CONTENT, HANDLE, TRIGGER, action_port, project, schema_parts, value_ports},
};

pub(super) use dismissal::{
    DismissIntent, can_delegate_dismiss, delegate_dismiss, dismiss_allowed,
    has_deliverable_dismiss, interactive_modal_close,
};
use dismissal::{LayerDismiss, LayerWrite, PendingClosePayload, top_modal};
use hover::{Hover, PATIENT_CLICK, Truncation, WARM_GRACE, hover_focus, opposite};
use presentation::layer_live;
pub(super) use swipe::{Swipe, SwipeDirection, cancel_swipe, route_swipe};

const SAFE_ACTION: PartId = PartId("safe_action");
const CLOSE: PartId = PartId("close");
const AUTHORED_CLOSE: PartId = PartId("authored_close");
const OPEN: ControlPortSpec = ControlPortSpec {
    phase: fret_data::schema::PortPhase::Presence,
    name: "open",
    kind: PortKind::Bool,
    default_prop: Some("default-open"),
    request_action: Some("open_change"),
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
    "data-anchor-hidden",
    "data-instant",
];
const PROPERTIES: &[PropSpec] = &[
    OPEN.value_and_default_properties()
        .expect("port declares a default")[0],
    OPEN.value_and_default_properties()
        .expect("port declares a default")[1],
    PropSpec::new("side", PropType::Enum(&["top", "right", "bottom", "left"])),
    PropSpec::new("align", PropType::Enum(&["start", "center", "end"])),
    PropSpec::new("placement-gap", PropType::Scalar),
    PropSpec::new("placement-margin", PropType::Scalar),
    PropSpec::new("dismiss-on-escape", PropType::Bool),
    PropSpec::new("dismiss-on-backdrop", PropType::Bool),
    PropSpec::new("allow-alert-backdrop", PropType::Bool),
    PropSpec::new("dismiss-on-wheel", PropType::Bool),
    PropSpec::new("sloppy-outside-press", PropType::Bool),
    PropSpec::new("dismiss-on-blur", PropType::Bool),
    PropSpec::new("delay-ms", PropType::Scalar),
    PropSpec::new("close-delay", PropType::Scalar),
    PropSpec::new("spring-load-delay", PropType::Scalar),
    PropSpec::new("warm-group", PropType::Text),
    PropSpec::new("interactive", PropType::Bool),
    PropSpec::new("follow-cursor", PropType::Bool),
    PropSpec::new("only-when-truncated", PropType::Bool),
    PropSpec::new("swipe-threshold", PropType::Scalar),
    PropSpec::new("swipe", PropType::Bool),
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
const POPOVER_PARTS: [ControlPartSpec; 4] = [
    ANCHORED_PARTS[0].with_routes(&["context"]),
    ANCHORED_PARTS[1],
    ANCHORED_PARTS[2],
    ANCHORED_PARTS[3],
];
const ALERT_PARTS: [ControlPartSpec; 4] = [
    MODAL_PARTS[0],
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec {
        placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
        ..ControlPartSpec::new(SAFE_ACTION.0, Count::ZeroOrOne)
    },
];
const DIALOG_PARTS: [ControlPartSpec; 5] = [
    ALERT_PARTS[0],
    ALERT_PARTS[1],
    ALERT_PARTS[2],
    ALERT_PARTS[3],
    ControlPartSpec::new(AUTHORED_CLOSE.0, Count::ZeroOrMore),
];
const DRAWER_PARTS: [ControlPartSpec; 4] = [
    MODAL_PARTS[0],
    MODAL_PARTS[1],
    MODAL_PARTS[2],
    ControlPartSpec::new(HANDLE.0, Count::ZeroOrOne),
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
    scalar_coercions: &[PropertyCoercionSpec::new(
        "scrim-blur",
        "scrim-blur",
        PropertyCoercion::LengthPxToF64,
    )],
    ..crate::spec::TagMetadata::EMPTY
};

const ROOT: crate::ProjectionSpec = project(None, Role::Box, P::OPEN.union(P::INVALID), ATTRS);
const BUTTON: crate::ProjectionSpec = project(Some(TRIGGER), Role::Button, P::OPEN, ATTRS);
const TRIGGER_WRAPPER: &[crate::ProjectionSpec] =
    &[project(Some(TRIGGER), Role::Box, P::OPEN, ATTRS)];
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
        project(Some(HANDLE), Role::Box, P::empty(), ATTRS),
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
        &ANCHORED_PARTS,
        &schema_parts(ANCHORED_PARTS),
        DIALOG_PROJECTIONS,
    )
};

#[derive(Debug)]
pub(crate) struct Layers {
    scrim: Color,
    scrim_blur: f32,
    kind: ControlKind,
    requested_open: bool,
    content: Option<NodeId>,
    trigger: Option<OccupantId>,
    spring_target: Option<NodeId>,
    retired: bool,
    opening_seat: Option<fret_core::behaviors::PresentationSeat>,
    has_exit: bool,
    pending_close: PendingIntentSlot<PendingClosePayload>,
    close_readback: Option<crate::overlay::PendingDismiss>,
    exit_handlers: SmallVec<[(NodeId, u64); 2]>,
    guarded_revision: Option<u64>,
    anchor_hidden: bool,
    safe_focus: Option<(NodeId, bool)>,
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
    warm_group: SmolStr,
    hover: Hover,
    swipe_threshold: f32,
    swipe_enabled: bool,
    release: Option<Swipe>,
    swipe: Option<Swipe>,
    touch_target: Option<NodeId>,
    recovery: Option<SpringState>,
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
            spring_target: None,
            retired: false,
            opening_seat: None,
            has_exit: false,
            pending_close: PendingIntentSlot::default(),
            close_readback: None,
            exit_handlers: SmallVec::new(),
            guarded_revision: None,
            anchor_hidden: false,
            safe_focus: None,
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
            warm_group: SmolStr::default(),
            hover: Hover::default(),
            swipe_threshold: 48.0,
            swipe_enabled: false,
            release: None,
            swipe: None,
            touch_target: None,
            recovery: None,
        };
        layers.configure(TypedProps::new(|_: &str| UiValue::Null));
        layers
    }

    pub fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        let side = match prop.smol_str("side").as_deref() {
            Some("top") => PlacementSide::Above,
            Some("left") => PlacementSide::Left,
            Some("right") => PlacementSide::Right,
            Some("bottom") => PlacementSide::Below,
            _ if self.kind == ControlKind::Sheet => PlacementSide::Right,
            _ => PlacementSide::Below,
        };
        if self.placement.side != side {
            self.recovery = None;
        }
        self.placement.side = side;
        self.placement.align = match prop.smol_str("align").as_deref() {
            Some("center") => PlacementAlign::Center,
            Some("end") => PlacementAlign::End,
            _ => PlacementAlign::Start,
        };
        self.modal = self.kind != ControlKind::Dialog || prop.bool("modal", true);
        self.auto_focus = prop.bool("auto-focus", true);
        self.scrim = prop.color("scrim-color").unwrap_or(Color::TRANSPARENT);
        self.scrim_blur = prop.nonnegative_pixels("scrim-blur", 0.0);
        self.placement.gap =
            prop.nonnegative_pixels("placement-gap", if self.modal() { 0.0 } else { 8.0 });
        self.placement.margin =
            prop.nonnegative_pixels("placement-margin", if self.modal() { 0.0 } else { 4.0 });
        self.dismiss_escape = prop.bool("dismiss-on-escape", true);
        self.allow_alert_backdrop = prop.bool("allow-alert-backdrop", false);
        self.dismiss_backdrop = prop.bool("dismiss-on-backdrop", !self.hover_kind());
        self.dismiss_blur = !self.modal() && prop.bool("dismiss-on-blur", true);
        self.dismiss_wheel = prop.bool("dismiss-on-wheel", false);
        self.sloppy_outside_press = prop.bool("sloppy-outside-press", false);
        self.interactive = self.kind != ControlKind::Tooltip || prop.bool("interactive", false);
        if self.kind == ControlKind::Tooltip && prop.bool("only-when-truncated", false) {
            self.truncation.get_or_insert_with(Truncation::default);
        } else {
            self.truncation = None;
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
        self.warm_group = prop.smol_str("warm-group").unwrap_or_default();
        self.swipe_threshold = prop.nonnegative_pixels("swipe-threshold", 48.0).max(1.0);
        self.swipe_enabled = self.at_edge() && prop.bool("swipe", self.kind == ControlKind::Drawer);
    }

    pub fn default_value(&self) -> UiValue {
        UiValue::Bool(false)
    }

    pub fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null | UiValue::Bool(_))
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
        let now = self.timed.now(tree);
        let control = &mut self.controls[id];
        let trigger = control.part(TRIGGER);
        let content = control.part(CONTENT);
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let surface = self.floating.surface(tree, control.root, layers.content);
        if let Some(spring) = &mut layers.recovery {
            spring.advance(elapsed.as_secs_f32(), 0.32, 1.0);
            if tree.reduced_motion() || spring.pos.abs() < 0.1 && spring.vel.abs() < 0.5 {
                layers.recovery = None;
            }
        }
        if layers.hover_kind() {
            if layers.kind == ControlKind::Tooltip {
                tree.reconcile_active_pointer_hover();
            }
            let presented = layers.presented(tree);
            let hover = &mut layers.hover;
            hover.sample(tree, surface, now);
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
