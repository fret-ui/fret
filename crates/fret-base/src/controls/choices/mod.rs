mod delegation;
mod hold;
mod input;
mod projection;
mod specs;

pub(in crate::runtime) use input::SpacePressTable;
pub(crate) use specs::{
    BUTTON, CHECKBOX, CHECKBOX_GROUP, HOLD_BUTTON, RADIO_GROUP, SWITCH, TOGGLE_GROUP, TOOLBAR,
};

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
use fret_data::{DataStore, UiValue, frame::SettlementOutcome};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use super::{
    BaseRuntime, PointerContact, collection::sync_selection_readback,
    disclosure::WrappedDisclosureState, input::RoutedInput, next_roving, roving_keys, within,
};
use crate::{
    ControlEvent, ControlId, ControlInput, ControlKind, ControlProjector, ControlState, DraftPhase,
    EditKey, EditOrigin, EditProposal, PortDelta, RowKey,
    controls::{
        Behavior, ControlAdmission, pointer_lease::KeyPressLease, props::TypedProps, subtree,
    },
    logical_axis::{drag_sign, is_rtl},
    pending_intent::DeferredActivations,
    projector::{Projection, activatable, activation},
    registry::{INDICATOR, ITEM, TRIGGER},
};

use hold::{Hold, HoldBinding, HoldInput, PressBinding};
use specs::{
    BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS, BUTTON_WRAPPED_SORTABLE_PROJECTIONS,
    BUTTON_WRAPPED_TOGGLE_PROJECTIONS, DOT, GLYPH, HOLD_BUTTON_WRAPPED_DISCLOSURE_PROJECTIONS,
    HOLD_BUTTON_WRAPPED_SORTABLE_PROJECTIONS, HOLD_BUTTON_WRAPPED_TOGGLE_PROJECTIONS, HOLD_FILL,
    HOLD_READY, ON_OFF, PRESS, RADIO_DOT, RADIO_INDICATOR, THUMB, TOGGLE_ITEM_WRAPPER_PROJECTIONS,
    TRACK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) struct WrappedToggleItemState {
    pub(super) checked: bool,
    pub(super) invalid: bool,
    pub(super) writable: bool,
    pub(super) duplicate: bool,
    pub(super) position: usize,
    pub(super) set_size: usize,
    pub(super) orientation: Orientation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WrappedDelegateKind {
    Disclosure,
    ToggleItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WrappedDelegateStamp {
    pub(super) kind: WrappedDelegateKind,
    pub(super) controller: ControlId,
    pub(super) generation: u32,
    pub(super) wrapper: OccupantId,
    pub(super) key_hash: u64,
}

pub(super) fn row_key_hash(key: Option<&RowKey>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug)]
pub(crate) struct Choices {
    pub(super) kind: ControlKind,
    pub(super) orientation: Orientation,
    pub(super) multiple: bool,
    pub(super) allow_empty: bool,
    pub(super) manual: bool,
    pub(super) enter_activates: bool,
    pub(super) focus_order: Vec<NodeId>,
    pub(super) queued_activations: DeferredActivations,
    pub(super) duplicates: FxHashSet<NodeId>,
    pub(super) item_keys: Vec<RowKey>,
    pub(super) group_glyphs: Vec<(NodeId, NodeId)>,
    pub(super) last_switch: bool,
    pub(super) loading: bool,
    press_binding: PressBinding,
    pub(super) hold_duration: Duration,
    pub(super) cancel_threshold: f32,
    pub(super) decay_rate: f64,
    hold_binding: Option<HoldBinding>,
    hold: Option<Hold>,
    pub(super) wrapped_disclosure: Option<WrappedDisclosureState>,
    pub(super) wrapped_toggle_item: Option<WrappedToggleItemState>,
    pub(super) wrapped_sortable_handle:
        Option<crate::controls::sortable::WrappedSortableHandleState>,
    pub(super) wrapped_items: SmallVec<[(NodeId, OccupantId); 4]>,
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

    pub(in crate::runtime) fn wrapped_disclosure(&self) -> Option<WrappedDisclosureState> {
        self.wrapped_disclosure
    }

    pub(in crate::runtime) fn is_toggle_group(&self) -> bool {
        self.kind == ControlKind::ToggleGroup
    }

    pub(in crate::runtime) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        subtree::is_display_contents(tree, node)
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

    pub(super) fn is_owned_item(
        &self,
        tree: &UiTree,
        control: &ControlState,
        node: NodeId,
    ) -> bool {
        !(matches!(
            self.kind,
            ControlKind::RadioGroup | ControlKind::ToggleGroup
        ) && is_inside_choice_item(tree, control.root, node, &control.parts))
    }

    pub(super) fn effective_item(&self, tree: &UiTree, node: NodeId) -> NodeId {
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

    pub(crate) fn configure(&mut self, prop: TypedProps<'_>) {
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

    pub(super) fn roves(&self) -> bool {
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

    pub(super) fn control_keys(&self) -> ControlKeys {
        if self.kind == ControlKind::RadioGroup {
            roving_keys(Orientation::Horizontal) | roving_keys(Orientation::Vertical)
        } else {
            roving_keys(self.orientation)
        }
    }

    pub(super) fn activation_keys(&self) -> ControlKeys {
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

    pub(super) fn items<'a>(
        &'a self,
        tree: &'a UiTree,
        control: &'a ControlState,
    ) -> impl Iterator<Item = (NodeId, &'a RowKey)> {
        items(self, tree, control).filter(|(node, _)| !self.duplicates.contains(node))
    }

    pub(super) fn normalize(&self, tree: &UiTree, control: &ControlState) -> Option<UiValue> {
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

    pub(super) fn selection(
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
}

pub(super) fn unblocked_within_group(tree: &UiTree, node: NodeId, group_root: NodeId) -> bool {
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

pub(super) fn item_key<'a>(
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

pub(super) fn items<'a>(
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

pub(super) fn value_matches_key(value: &UiValue, key: &RowKey) -> bool {
    match (value, key) {
        (UiValue::Str(value), RowKey::String(key)) => value.as_ref() == key.as_str(),
        (UiValue::I64(value), RowKey::Int(key)) => value == key,
        (UiValue::U64(value), RowKey::Uint(key)) => value == key,
        _ => false,
    }
}

pub(super) fn selection_contains(accepted: &UiValue, key: &RowKey) -> bool {
    crate::controls::props::list_or_single(accepted)
        .iter()
        .any(|item| value_matches_key(item, key))
}

pub(super) fn selection_keys(value: &UiValue) -> FxHashSet<RowKey> {
    crate::controls::props::list_or_single(value)
        .iter()
        .filter_map(RowKey::from_value)
        .collect()
}

pub(super) fn keyboard_click(tree: &mut UiTree, surface: NodeId, seat: SeatId, target: NodeId) {
    let source = ChangeSource::Keyboard;
    let point = tree.bounds(target).map_or([0.0; 2], |rect| {
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    });
    let _ = tree.emit_cue(target, CueTrigger::Click, source, seat, point);
    let _ = tree.with_input_origin(surface, seat, |tree| {
        tree.trigger_for_seat(target, &EventKind::Click, source, seat)
    });
}

pub(super) fn button_trigger(control: &ControlState) -> NodeId {
    control.part(TRIGGER).unwrap_or(control.root)
}

pub(super) fn is_inside_choice_item(
    tree: &UiTree,
    root: NodeId,
    node: NodeId,
    parts: &[crate::PartBinding],
) -> bool {
    tree.parent(node).is_some_and(|parent| {
        subtree::any_ancestor_until(tree, parent, root, |ancestor| {
            parts
                .iter()
                .any(|part| part.owner.part == ITEM && part.node == ancestor)
        })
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
    pub(super) fn hold_button_projects_ready_state_and_label_without_hold_fill() {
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
