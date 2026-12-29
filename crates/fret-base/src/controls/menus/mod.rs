mod context_menu;
mod dismissal;
mod hover;
mod input;
mod menu;
mod menu_bar;
mod projection;
mod radial_menu;
mod radio;

use crate::controls::props::{AnchorProps, OPEN, TypedProps, pixel_property, value_props};
use std::{sync::Arc, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, EditPhase, FocusMode, InputEvent, NodeId, OccupantId,
    PseudoState as P, SeatId, UiTree,
    behaviors::{Interaction, LayerKind},
    input::{
        ControlKeys, EventKind, GamepadAxis, HitFilter, InputDeviceId, KeyCode, NavDirection,
        PointerButton,
    },
    semantics::{Orientation, SemanticsActions as A, SemanticsFlags as F, SemanticsRole as R},
};
use fret_data::{
    DataStore, SandboxTags, UiValue, ValueKind,
    schema::{PropSpec, PropType, PropertyCoercion, PropertyCoercionSpec},
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BaseRuntime, RoutedInput};
use crate::{
    ControlEvent, ControlId, ControlInput, ControlKind, ControlPartSpec, ControlPortSpec,
    ControlSpec, ControlState, EditKey, EditOrigin, EditProposal, OverlayOpenState,
    PartCardinality as Count, PartId, PortDelta, PortKind, PortMode, Typeahead,
    controls::Behavior,
    hover::HoverTracker,
    logical_axis::is_rtl,
    pending_intent::{PendingIntent, PendingIntentSlot},
    projector::{Projection, activation},
    registry::{CONTENT, ITEM, TRIGGER, action_port, project, schema_parts, value_ports},
    runtime::PointerContact,
};

use context_menu::{ContextHold, ContextInvocation};
use dismissal::{MenuAfter, MenuClose, MenuCloseResult, MenuSelection, MenuSwitch, MenuTab};
use hover::{MenuHover, MenuLeave, MenuPointerFocusTable, menu_scope_eligible};
use input::{MenuSearch, release_allows_target};
pub(in crate::runtime) use menu::WrappedMenuCredential;
use menu::{MenuInitialFocus, MenuIntent, MenuLayer, MenuOpening, PendingMenuOpenPayload};
use menu_bar::{MenuBarPress, MenuKeyEntry, MenuSwitchScope, MenuTarget};
use radial_menu::{RadialAim, RadialPointer, RadialTriggerPress};

pub(super) const SELECTED_ITEM: &str = "selected_item";
pub(super) const SELECTED_INDEX: &str = "selected_index";

#[derive(Debug, Default)]
pub(super) struct RadialOutputs {
    pub(super) item: bool,
    pub(super) index: bool,
    pub(super) pending: bool,
    keys: Vec<UiValue>,
    selected: Option<(NodeId, usize)>,
}
pub(super) use radio::{RadioEdit, RadioEditState, RadioGroupEdit};
use radio::{RadioGroup, RadioGroupId, RadioRetirement};

#[derive(Debug, Default)]
pub(super) struct MenuRuntime {
    projected_scratch: SmallVec<[OccupantId; 8]>,
    radials: FxHashMap<PointerContact, ControlId>,
    radial_aims: FxHashMap<(NodeId, SeatId), SmallVec<[ControlId; 1]>>,
    radial_triggers: FxHashMap<(SeatId, GamepadAxis), RadialTriggerPress>,
    menu_key_entries: FxHashMap<(NodeId, SeatId), MenuKeyEntry>,
    menu_alt_presses: FxHashMap<(NodeId, SeatId, InputDeviceId), (fret_core::SeatStamp, u64)>,
    menu_bar_presses: FxHashMap<(NodeId, PointerContact), MenuBarPress>,
    wrapped_menu_triggers: FxHashMap<NodeId, ControlId>,
    menu_pointer_focus: MenuPointerFocusTable,
    delegated_menu_closes: Vec<MenuSwitch>,
    context_switches: Vec<context_menu::ContextSwitch>,
    menu_radio_groups: FxHashMap<RadioGroupId, RadioGroup>,
    open_menu_scratch: Vec<(ControlId, NodeId, fret_core::behaviors::Layer)>,
    branch_hover_scratch: Vec<(ControlId, NodeId)>,
}

impl MenuRuntime {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.radials.is_empty()
            && self.radial_aims.is_empty()
            && self.radial_triggers.is_empty()
            && self.menu_key_entries.is_empty()
            && self.menu_alt_presses.is_empty()
            && self.menu_bar_presses.is_empty()
            && self.wrapped_menu_triggers.is_empty()
            && self.menu_pointer_focus.is_empty()
            && self.delegated_menu_closes.is_empty()
            && self.context_switches.is_empty()
            && self.menu_radio_groups.is_empty()
    }

    fn retire_control(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        controls: &mut slotmap::SlotMap<ControlId, ControlState>,
    ) -> RadioRetirement {
        self.radials.retain(|_, owner| *owner != id);
        self.radial_aims.retain(|_, owners| {
            owners.retain(|owner| *owner != id);
            !owners.is_empty()
        });
        for press in self.radial_triggers.values_mut() {
            // A retired owner cannot claim the eventual release of a still-held axis.
            press.retire_owner(id);
        }
        self.menu_key_entries.retain(|_, entry| entry.bar != id);
        self.menu_bar_presses.retain(|_, press| {
            if press.bar != Some(id)
                && press.menu != id
                && press.panel.is_none_or(|(owner, _)| owner != id)
            {
                return true;
            }
            press.lease.release(tree);
            false
        });
        self.wrapped_menu_triggers.retain(|_, owner| *owner != id);
        self.menu_pointer_focus.retire_control(&controls[id]);
        self.context_switches.retain(|switch| {
            switch.invocation.menu != id && controls[id].part(CONTENT) != Some(switch.attempt.root)
        });
        self.delegated_menu_closes
            .retain(|close| !close.owns_control(id));
        self.unregister_radio(controls, id)
    }

    fn cleanup_surface(
        &mut self,
        tree: &mut UiTree,
        controls: &mut slotmap::SlotMap<ControlId, ControlState>,
        surface: NodeId,
    ) -> SmallVec<[ControlId; 4]> {
        self.menu_alt_presses
            .retain(|&(root, _, _), _| root != surface);
        self.menu_key_entries
            .retain(|&(root, _), _| root != surface);
        self.menu_pointer_focus.cleanup_surface(surface);
        self.context_switches
            .retain(|switch| switch.attempt.surface != surface);
        self.menu_bar_presses.retain(|&(root, _), press| {
            if root != surface {
                return true;
            }
            press.lease.release(tree);
            false
        });
        for press in self.radial_triggers.values_mut() {
            press.retire_surface_owner(surface);
        }
        // A delegated continuation has not yet started its ancestor edits.
        self.delegated_menu_closes
            .retain(|close| close.0.surface != surface);

        let mut changed = SmallVec::new();
        self.radials.retain(|_, &mut id| {
            let Some(control) = controls.get_mut(id) else {
                return false;
            };
            let Behavior::Menus(menu) = &mut control.behavior else {
                return false;
            };
            if let Some(pointer) = menu.pointer.take_if(|pointer| pointer.surface() == surface) {
                pointer.release(tree, control.root);
                changed.push(id);
                false
            } else {
                menu.pointer.is_some()
            }
        });
        self.radial_aims.retain(|&(root, seat), owners| {
            if root != surface {
                return true;
            }
            for &id in owners.iter() {
                if let Some(control) = controls.get_mut(id)
                    && let Behavior::Menus(menu) = &mut control.behavior
                {
                    menu.set_radial_target(surface, seat, None);
                    changed.push(id);
                }
            }
            false
        });
        changed.sort_unstable();
        changed.dedup();
        changed
    }

    pub(super) fn retire_missing_surfaces(&mut self, tree: &UiTree) {
        self.menu_alt_presses
            .retain(|&(surface, seat, _), (stamp, revision)| {
                tree.kind(surface).is_some()
                    && tree.is_seat_stamp_live(*stamp)
                    && tree.focus_revision_for_seat(seat) == *revision
            });
        self.radial_triggers.retain(|_, press| press.is_live(tree));
    }

    pub(super) fn clear(&mut self) {
        // Physical trigger holds can outlive every mounted menu.
        *self = Self {
            radial_triggers: std::mem::take(&mut self.radial_triggers),
            ..Self::default()
        };
    }
}

impl BaseRuntime {
    pub(super) fn cleanup_menu_surface(&mut self, tree: &mut UiTree, surface: NodeId) {
        for id in self
            .menus
            .cleanup_surface(tree, &mut self.controls, surface)
        {
            self.project(tree, id);
        }
    }
}

const CHECKED: ControlPortSpec = ControlPortSpec::value(PortKind::Bool);
const RADIAL_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::String);
const ENTRY: PartId = PartId("entry");
const ARROW: PartId = PartId("arrow");
const INDICATOR: PartId = PartId("indicator");
const MENU_SUB_TRIGGER: PartId = PartId("menu_sub_trigger");
const MENU_RADIO_GROUP: PartId = PartId("menu_radio_group");
const CHECK_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(INDICATOR.0, Count::ZeroOrOne)];
const MENU_PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(ITEM.0, Count::ZeroOrMore),
    ControlPartSpec::new(ENTRY.0, Count::ZeroOrMore),
];
const POPUP_PARTS: [ControlPartSpec; 7] = [
    ControlPartSpec::new(TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(MENU_SUB_TRIGGER.0, Count::ZeroOrOne),
    ControlPartSpec::new(CONTENT.0, Count::One),
    MENU_PARTS[0],
    MENU_PARTS[1],
    ControlPartSpec {
        placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
        ..ControlPartSpec::new(MENU_RADIO_GROUP.0, Count::ZeroOrMore)
    },
    ControlPartSpec {
        placement: fret_data::schema::PartPlacement::DescendantOf(CONTENT.0),
        ..ControlPartSpec::new(ARROW.0, Count::ZeroOrOne)
    },
];
const GROUP_PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(ITEM.0, Count::OneOrMore)];
const ITEM_STATE: &[&str] = &["data-state", "data-invalid", "data-disabled"];
const OPEN_STATE: &[&str] = &["data-state", "data-orientation"];
const PANEL_STATE: &[&str] = &["data-state", "data-orientation", "data-instant"];
const CLOSE_ON_SELECT: PropSpec = PropSpec::new("close-on-select", PropType::Bool);
const ARG: PropSpec = PropSpec::new("arg", PropType::Any);
const MENU_GROUP: PropSpec = PropSpec::new("menu-group", PropType::Text);
const SAFE_CORRIDOR: PropSpec = PropSpec::new("safe-corridor", PropType::Bool);
const MENU_PROPERTIES: [PropSpec; 11] = [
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
    value_props(OPEN)[0],
    value_props(OPEN)[1],
    MENU_GROUP,
    CLOSE_ON_SELECT,
    ARG,
    SAFE_CORRIDOR,
];
const MENU_KEYS: ControlKeys = ControlKeys::VERTICAL
    .union(ControlKeys::HORIZONTAL)
    .union(ControlKeys::EDGES)
    .union(Typeahead::KEYS);
const BAR_KEYS: ControlKeys = ControlKeys::HORIZONTAL
    .union(ControlKeys::VERTICAL)
    .union(ControlKeys::EDGES);

pub(crate) const MENU: ControlSpec = ControlSpec {
    tag: "menu",
    kind: ControlKind::Menu,
    sandbox_tag: SandboxTags::BOX,
    parts: &POPUP_PARTS,
    schema_parts: &schema_parts(POPUP_PARTS),
    ports: &[
        OPEN,
        action_port("open_change"),
        action_port("select"),
        action_port("dismiss"),
    ],
    focus_owner: Some(TRIGGER),
    active_descendant_target: None,
    keyed_parts: &[ITEM],
    visual_outputs: PANEL_STATE,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("placement-gap"),
            pixel_property("placement-margin"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    properties: &MENU_PROPERTIES,
    projections: &[
        project(None, R::Box, P::OPEN.union(P::INVALID), OPEN_STATE),
        project(
            Some(TRIGGER),
            R::Button,
            P::OPEN.union(P::INVALID),
            OPEN_STATE,
        ),
        project(
            Some(MENU_SUB_TRIGGER),
            R::MenuItem,
            P::OPEN.union(P::INVALID),
            OPEN_STATE,
        ),
        project(Some(CONTENT), R::Menu, P::empty(), PANEL_STATE),
        project(Some(ITEM), R::MenuItem, P::empty(), ITEM_STATE),
    ],
};
pub(crate) const CONTEXT_MENU: ControlSpec = ControlSpec {
    tag: "context_menu",
    kind: ControlKind::ContextMenu,
    focus_owner: Some(ITEM),
    properties: &{
        let [
            side,
            align,
            gap,
            margin,
            placement,
            open,
            default_open,
            group,
            close,
            arg,
            corridor,
        ] = MENU_PROPERTIES;
        [
            side,
            align,
            gap,
            margin,
            placement,
            open,
            default_open,
            group,
            close,
            arg,
            corridor,
            PropSpec::new("placement-point", PropType::Value(ValueKind::Vec2)),
        ]
    },
    ..MENU
};
const COMPOSITE_TRIGGER: ControlSpec = ControlSpec {
    projections: &[
        project(
            Some(TRIGGER),
            R::MenuItem,
            P::OPEN.union(P::INVALID),
            OPEN_STATE,
        ),
        project(
            Some(MENU_SUB_TRIGGER),
            R::MenuItem,
            P::OPEN.union(P::INVALID),
            OPEN_STATE,
        ),
    ],
    ..MENU
};
pub(crate) const MENU_BAR: ControlSpec = ControlSpec {
    tag: "menu_bar",
    metadata: crate::spec::TagMetadata::EMPTY,
    kind: ControlKind::MenuBar,
    parts: &MENU_PARTS,
    schema_parts: &schema_parts(MENU_PARTS),
    ports: &[action_port("select")],
    properties: &[],
    projections: &[
        project(None, R::MenuBar, P::empty(), OPEN_STATE),
        project(Some(ITEM), R::MenuItem, P::empty(), ITEM_STATE),
    ],
    focus_owner: Some(ITEM),
    ..MENU
};
pub(crate) const MENU_ITEM: ControlSpec = ControlSpec {
    tag: "menu_item",
    kind: ControlKind::MenuItem,
    sandbox_tag: SandboxTags::BOX,
    parts: &[],
    schema_parts: &[],
    ports: &[action_port("select")],
    properties: &[CLOSE_ON_SELECT, ARG],
    projections: &[project(None, R::MenuItem, P::empty(), ITEM_STATE)],
    focus_owner: None,
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: ITEM_STATE,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::RESETTABLE,
};
pub(crate) const MENU_ITEM_CHECKBOX: ControlSpec = ControlSpec {
    tag: "menu_item_checkbox",
    kind: ControlKind::MenuItemCheckbox,
    ports: &value_ports(CHECKED),
    parts: &CHECK_PARTS,
    schema_parts: &schema_parts(CHECK_PARTS),
    properties: &[
        value_props(CHECKED)[0],
        value_props(CHECKED)[1],
        CLOSE_ON_SELECT,
    ],
    projections: &[
        project(
            None,
            R::MenuItemCheckBox,
            P::CHECKED.union(P::INVALID),
            ITEM_STATE,
        ),
        project(Some(INDICATOR), R::Box, P::CHECKED, ITEM_STATE),
    ],
    ..MENU_ITEM
};
pub(crate) const MENU_ITEM_RADIO: ControlSpec = ControlSpec {
    tag: "menu_item_radio",
    kind: ControlKind::MenuItemRadio,
    ports: &value_ports(CHECKED),
    properties: &[
        value_props(CHECKED)[0],
        value_props(CHECKED)[1],
        PropSpec::new("group", PropType::Text),
        PropSpec::new("host-owned-group", PropType::Bool),
        CLOSE_ON_SELECT,
    ],
    projections: &[
        project(
            None,
            R::MenuItemRadio,
            P::CHECKED.union(P::INVALID),
            ITEM_STATE,
        ),
        project(Some(INDICATOR), R::Box, P::CHECKED, ITEM_STATE),
    ],
    ..MENU_ITEM_CHECKBOX
};
pub(crate) const RADIAL_MENU: ControlSpec = ControlSpec {
    tag: "radial_menu",
    kind: ControlKind::RadialMenu,
    sandbox_tag: SandboxTags::BOX,
    parts: &GROUP_PARTS,
    schema_parts: &schema_parts(GROUP_PARTS),
    ports: &[RADIAL_VALUE, action_port("change"), action_port("cancel")],
    focus_owner: None,
    active_descendant_target: Some(ITEM),
    keyed_parts: &[ITEM],
    visual_outputs: OPEN_STATE,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            PropertyCoercionSpec::new("deadzone", "deadzone", PropertyCoercion::LengthPxToF64),
            PropertyCoercionSpec::new(
                "confirm-radius",
                "confirm-radius",
                PropertyCoercion::LengthPxToF64,
            ),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    properties: &[
        value_props(RADIAL_VALUE)[0],
        value_props(RADIAL_VALUE)[1],
        PropSpec::new("cue-asset", PropType::Asset),
        PropSpec::new(
            "cue-haptic",
            PropType::Enum(fret_data::runtime::controller_keywords::CUE_HAPTIC),
        ),
        PropSpec::new("deadzone", PropType::Scalar),
        PropSpec::new("stick-deadzone", PropType::Scalar),
        PropSpec::new("drag-through", PropType::Bool),
        PropSpec::new("confirm-radius", PropType::Scalar),
        PropSpec::new("start-angle", PropType::Scalar),
    ],
    projections: &[
        project(None, R::Menu, P::INVALID, OPEN_STATE),
        project(Some(ITEM), R::MenuItem, P::SELECTED, ITEM_STATE),
    ],
};

#[derive(Debug)]
pub(crate) struct Menus {
    kind: ControlKind,
    open: OverlayOpenState,
    detached: bool,
    layer: Option<NodeId>,
    dismiss_handler: Option<u64>,
    root_dismiss_handler: Option<u64>,
    completion: Option<(EditKey, MenuClose)>,
    delegated_close: Option<Box<MenuClose>>,
    delegated_dismissal: Option<crate::overlay::PendingDismiss>,
    guarded_revision: Option<u64>,
    closing: bool,
    opening: Option<MenuOpening>,
    direction: fret_core::layout::LayoutDirection,
    close_on_select: Option<bool>,
    anchor_props: AnchorProps,
    safe_corridor: Option<bool>,
    selected_close: Option<(EditKey, bool, MenuSelection)>,
    active_child: Option<ControlId>,
    hover: Option<MenuHover>,
    hover_leave: Option<MenuLeave>,
    branch_hovers: HoverTracker,
    context_hold: Option<ContextHold>,
    parent: Option<ControlId>,
    children: SmallVec<[ControlId; 4]>,
    trigger: Option<OccupantId>,
    trigger_wrapper: Option<OccupantId>,
    retained_anchor: Option<OccupantId>,
    pub(in crate::runtime) trigger_binding_version: u64,
    // Root and delegated credentials, plus numeric trigger overrides only.
    pub(in crate::runtime) trigger_keys: crate::runtime::PartKeys,
    projected_items: SmallVec<[OccupantId; 8]>,
    pending_open: PendingIntentSlot<PendingMenuOpenPayload>,
    context_anchor: Option<Option<NodeId>>,
    context_anchor_source: Option<crate::AnchorSource>,
    context_authored_focus: bool,
    select_args: FxHashMap<NodeId, UiValue>,
    focus_order: SmallVec<[NodeId; 12]>,
    composite_trigger: bool,
    group: SmolStr,
    pub(in crate::runtime) host_owned_group: bool,
    pub(in crate::runtime) uses_default_value_port: bool,
    radio_group: Option<RadioGroupId>,
    radio_checked: bool,
    radio_selected: bool,
    deadzone: f32,
    stick_deadzone: Option<f32>,
    confirm_radius: Option<f32>,
    start_angle: f32,
    pub(in crate::runtime) owner_seat: SeatId,
    pub(super) radial_outputs: Option<Box<RadialOutputs>>,
    aims: SmallVec<[RadialAim; 1]>,
    pointer: Option<RadialPointer>,
    typeahead: SmallVec<[(NodeId, SeatId, MenuSearch); 1]>,
}

impl Menus {
    pub(crate) fn new(kind: ControlKind) -> Self {
        Self {
            kind,
            open: OverlayOpenState::default(),
            detached: false,
            layer: None,
            dismiss_handler: None,
            root_dismiss_handler: None,
            completion: None,
            delegated_close: None,
            delegated_dismissal: None,
            guarded_revision: None,
            closing: false,
            opening: None,
            direction: fret_core::layout::LayoutDirection::Inherit,
            close_on_select: None,
            anchor_props: Default::default(),
            safe_corridor: None,
            selected_close: None,
            active_child: None,
            hover: None,
            hover_leave: None,
            branch_hovers: HoverTracker::default(),
            context_hold: None,
            parent: None,
            children: SmallVec::new(),
            trigger: None,
            trigger_wrapper: None,
            retained_anchor: None,
            trigger_binding_version: 0,
            trigger_keys: FxHashMap::default(),
            projected_items: SmallVec::new(),
            pending_open: PendingIntentSlot::default(),
            context_anchor: None,
            context_anchor_source: None,
            context_authored_focus: false,
            select_args: FxHashMap::default(),
            focus_order: SmallVec::new(),
            composite_trigger: false,
            group: SmolStr::default(),
            host_owned_group: false,
            uses_default_value_port: false,
            radio_group: None,
            radio_checked: false,
            radio_selected: false,
            deadzone: 12.0,
            stick_deadzone: None,
            confirm_radius: None,
            start_angle: 0.0,
            owner_seat: SeatId::PRIMARY,
            radial_outputs: None,
            aims: SmallVec::new(),
            pointer: None,
            typeahead: SmallVec::new(),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        if self.kind == ControlKind::ContextMenu {
            self.context_anchor_source =
                prop.vec2("placement-point").map(crate::AnchorSource::Point);
        }
        self.close_on_select = prop.opt_bool("close-on-select");
        self.safe_corridor = prop.opt_bool("safe-corridor");
        if self.popup() {
            self.anchor_props = AnchorProps::read(&prop);
        }
        self.group = prop
            .smol_str(if self.popup() { "menu-group" } else { "group" })
            .unwrap_or_default();
        self.host_owned_group =
            self.kind == ControlKind::MenuItemRadio && prop.bool("host-owned-group", false);
        self.deadzone = prop.clamped_pixels("deadzone", 12.0, 0.0);
        if self.kind == ControlKind::RadialMenu {
            self.stick_deadzone = prop
                .f32("stick-deadzone")
                .filter(|value| value.is_finite() && *value >= 0.0 && *value < 1.0);
            self.confirm_radius = prop
                .bool("drag-through", false)
                .then(|| prop.clamped_pixels("confirm-radius", 48.0, self.deadzone));
            self.start_angle = prop.angle("start-angle");
        }
    }

    pub(super) fn configure_select_args(
        &mut self,
        nodes: impl Iterator<Item = NodeId>,
        arg: impl Fn(NodeId) -> Option<UiValue>,
    ) {
        self.select_args.clear();
        if !self.checkable() && self.kind != ControlKind::RadialMenu {
            self.select_args
                .extend(nodes.filter_map(|node| Some((node, arg(node)?))));
        }
    }

    fn popup(&self) -> bool {
        matches!(self.kind, ControlKind::Menu | ControlKind::ContextMenu)
    }

    fn checkable(&self) -> bool {
        matches!(
            self.kind,
            ControlKind::MenuItemCheckbox | ControlKind::MenuItemRadio
        )
    }

    pub(crate) fn default_value(&self) -> UiValue {
        if self.popup() || self.checkable() {
            UiValue::Bool(false)
        } else {
            UiValue::Null
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        if self.popup() || self.checkable() {
            matches!(value, UiValue::Bool(_))
        } else {
            matches!(value, UiValue::Str(_) | UiValue::Null)
        }
    }
}

pub(super) enum SubtreeVisit<T> {
    Found(T),
    Descend,
    SkipChildren,
}

pub(super) fn find_in_subtree<T>(
    tree: &UiTree,
    root: NodeId,
    mut visit: impl FnMut(NodeId) -> SubtreeVisit<T>,
) -> Option<T> {
    if tree.children(root).is_empty() {
        return None;
    }
    let mut stack: SmallVec<[(NodeId, usize); 16]> = SmallVec::new();
    stack.push((root, 0));
    while let Some((parent, index)) = stack.last_mut() {
        let children = tree.children(*parent);
        let Some(&node) = children.get(*index) else {
            stack.pop();
            continue;
        };
        *index += 1;
        match visit(node) {
            SubtreeVisit::Found(value) => return Some(value),
            SubtreeVisit::Descend => {
                if !tree.children(node).is_empty() {
                    stack.push((node, 0));
                }
            }
            SubtreeVisit::SkipChildren => {}
        }
    }
    None
}

pub(super) fn visit_subtree(tree: &UiTree, root: NodeId, mut visit: impl FnMut(NodeId) -> bool) {
    let _ = find_in_subtree(tree, root, |node| {
        if visit(node) {
            SubtreeVisit::<()>::Descend
        } else {
            SubtreeVisit::<()>::SkipChildren
        }
    });
}

pub(super) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
    matches!(
        tree.effective_layout_display(node),
        Some(fret_core::layout::Display::Contents)
    )
}

pub(super) fn is_laid_out_node(tree: &UiTree, node: NodeId) -> bool {
    matches!(
        tree.effective_layout_display(node),
        Some(display)
            if !matches!(
                display,
                fret_core::layout::Display::Contents | fret_core::layout::Display::None
            )
    )
}

pub(super) fn menu_trigger_part(control: &ControlState) -> Option<(PartId, NodeId)> {
    if control.spec.kind == ControlKind::Menu
        && let Some(node) = control.part(MENU_SUB_TRIGGER)
    {
        Some((MENU_SUB_TRIGGER, node))
    } else {
        control.part(TRIGGER).map(|node| (TRIGGER, node))
    }
}

pub(super) fn is_menu_trigger_part(kind: ControlKind, part: PartId) -> bool {
    part == TRIGGER || (kind == ControlKind::Menu && part == MENU_SUB_TRIGGER)
}

#[cfg(test)]
mod menus_tests;
