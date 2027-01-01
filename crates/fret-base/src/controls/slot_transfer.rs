//! Unified inventory/hotbar `slot_transfer` controller supporting mouse drag-drop and
//! gamepad/keyboard pick-move-swap-cancel in a single headless state machine.

use crate::controls::ControlAdmission;
use crate::controls::props::TypedProps;
use std::sync::Arc;

use fret_core::{
    ChangeSource, EventKind, FocusMode, InputEvent, InputRoutePolicy, NodeId, OccupantId,
    PseudoState as P, SeatId, SeatStamp, TransactionId, UiTree,
    behaviors::Interaction,
    input::{AuthoredEventInput, ControlKeys, KeyCode, NavDirection, PointerButton},
    semantics::{LiveRegion, SemanticsRole as R},
};
use fret_data::{
    UiValue,
    schema::{PropSpec, PropType},
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlId, ControlKind, ControlPartSpec, ControlProjector, ControlSpec,
    ControlState, EditOrigin, PartCardinality, PartId, RowKey,
    controls::{Behavior, pointer_lease::PointerLease},
    logical_axis::{inline_step, is_rtl},
    projector::Projection,
    registry::{action_port, project, schema_parts},
    runtime::RoutedInput,
};

const SLOT: PartId = PartId("slot");
const PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(SLOT.0, PartCardinality::ZeroOrMore)];
const ROOT_OUTPUTS: &[&str] = &[
    "data-state",
    "data-transfer-active",
    "data-preview-rejected",
    "data-drop-rejected",
];
const SLOT_OUTPUTS: &[&str] = &[
    "data-picked",
    "data-drop-target",
    "data-preview-rejected",
    "data-drop-rejected",
];

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &[
        action_port("transfer"),
        action_port("pickup"),
        action_port("preview"),
        action_port("cancel"),
    ],
    keyed_parts: &[SLOT],
    properties: &[
        PropSpec::new("enabled", PropType::Bool),
        PropSpec::new("wrap", PropType::Bool),
        PropSpec::new("preview-rejected", PropType::Bool),
        PropSpec::new("preview-target", PropType::Any),
        PropSpec::new("drop-rejected", PropType::Bool),
    ],
    projections: &[
        project(None, R::Grid, P::INVALID, ROOT_OUTPUTS),
        project(
            Some(SLOT),
            R::GridCell,
            P::INVALID.union(P::SELECTED),
            SLOT_OUTPUTS,
        ),
    ],
    visual_outputs: ROOT_OUTPUTS,
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..ControlSpec::leaf("slot_transfer", ControlKind::SlotTransfer)
};

/// Host-supplied, public status copy for one slot transfer controller.
///
/// The default messages are English. Update the copy after the host changes locale.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SlotTransferCopy {
    /// Live announcement when an item is picked up.
    pub picked: SmolStr,
    /// Live announcement when the item is dropped successfully.
    pub dropped: SmolStr,
    /// Live announcement when the active transfer is cancelled.
    pub cancelled: SmolStr,
    /// Live announcement and held cell description when the drop is rejected.
    pub rejected: SmolStr,
    /// Semantic description on the held cell during an active pick.
    pub held: SmolStr,
}

static DEFAULT_COPY: SlotTransferCopy = SlotTransferCopy {
    picked: SmolStr::new_inline("Item picked up"),
    dropped: SmolStr::new_inline("Item dropped"),
    cancelled: SmolStr::new_inline("Transfer cancelled"),
    rejected: SmolStr::new_inline("Drop rejected"),
    held: SmolStr::new_inline("Picked up"),
};

impl Default for SlotTransferCopy {
    fn default() -> Self {
        DEFAULT_COPY.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotOccupant {
    identity: OccupantId,
    key: RowKey,
}

impl SlotOccupant {
    fn node(&self) -> NodeId {
        self.identity.node()
    }

    fn is_current(&self, tree: &UiTree, keys: &FxHashMap<NodeId, RowKey>, root: NodeId) -> bool {
        self.identity.is_live_in(tree)
            && keys.get(&self.node()) == Some(&self.key)
            && tree.interaction_mount_live(self.node())
            && super::within(tree, self.node(), root)
    }
}

fn transfer_payload(from: &RowKey, to: &RowKey) -> UiValue {
    UiValue::Object(Arc::new(
        [
            (SmolStr::new_inline("from"), from.to_value()),
            (SmolStr::new_inline("to"), to.to_value()),
        ]
        .into(),
    ))
}

#[derive(Debug)]
struct ActivePick {
    surface: NodeId,
    seat_stamp: SeatStamp,
    source: SlotOccupant,
    drag: Option<PointerLease>,
    hovered: Option<SlotOccupant>,
    pending: Option<[f32; 2]>,
    tapped: bool,
    rejected: Rejection,
}

impl ActivePick {
    fn seat(&self) -> SeatId {
        self.seat_stamp.seat
    }

    fn owns_pointer(&self, input: &RoutedInput<'_>) -> bool {
        self.drag
            .is_some_and(|drag| drag.matches_input(input.pointer_route()))
    }

    fn drag_is_eligible(&self, tree: &UiTree) -> bool {
        self.drag.is_none_or(|drag| {
            drag.is_pointer_live(tree)
                && tree.input_route_policy_for_seat(self.surface, self.seat(), self.source.node())
                    != InputRoutePolicy::EngineOnly
        })
    }

    fn drag_is_live(&self, tree: &UiTree) -> bool {
        self.drag_is_eligible(tree) && self.drag.is_none_or(|drag| drag.has_capture(tree))
    }

    fn source_is_eligible(
        &self,
        tree: &UiTree,
        keys: &FxHashMap<NodeId, RowKey>,
        root: NodeId,
    ) -> bool {
        tree.is_seat_stamp_live(self.seat_stamp)
            && self.source.is_current(tree, keys, root)
            && SlotTransfer::slot_interactive(tree, self.surface, self.seat(), self.source.node())
    }

    fn is_live(&self, tree: &UiTree, keys: &FxHashMap<NodeId, RowKey>, root: NodeId) -> bool {
        self.source_is_eligible(tree, keys, root) && self.drag_is_live(tree)
    }

    fn preview(
        &mut self,
        target: Option<SlotOccupant>,
        source: ChangeSource,
    ) -> Option<(EditOrigin, UiValue)> {
        self.rejected = Rejection::default();
        self.hovered = target;
        let slot = self.hovered.as_ref()?;
        let origin = EditOrigin {
            target: slot.node(),
            surface: self.surface,
            seat: self.seat(),
            source,
        };
        Some((origin, transfer_payload(&self.source.key, &slot.key)))
    }

    fn retire(&mut self, tree: &mut UiTree) {
        if let Some(drag) = self.drag.take() {
            drag.release(tree);
        }
        for slot in std::iter::once(&self.source).chain(self.hovered.as_ref()) {
            if slot.identity.is_live_in(tree) {
                SlotTransfer::clear_slot_state(tree, slot.node());
            }
        }
    }

    fn emit_cancel(self, tree: &mut UiTree, control: &ControlState, source: ChangeSource) {
        if self.pending.is_none() {
            self.emit_refusal(tree, control, source, false);
        }
    }
    fn emit_refusal(
        self,
        tree: &mut UiTree,
        control: &ControlState,
        source: ChangeSource,
        rejected: bool,
    ) {
        let Behavior::SlotTransfer(st) = &control.behavior else {
            return;
        };
        let copy = st.copy();
        let message = if rejected {
            &copy.rejected
        } else {
            &copy.cancelled
        };
        tree.announce(self.surface, message, LiveRegion::Polite);
        // A retired source cannot originate a mounted event for its previous occupant.
        let origin = if self.source.is_current(tree, &control.keys, control.root) {
            self.source.node()
        } else {
            control.root
        };
        let Some((owner, route)) = [origin, control.root]
            .into_iter()
            .find_map(|node| Some((node, *control.actions.get(&("cancel", node))?)))
        else {
            return;
        };
        let seat = self.seat();
        let command_context = std::iter::successors(Some(origin), |&node| tree.parent(node))
            .find_map(|node| tree.layer_command_context(node, seat).cloned());
        route.dispatch(
            tree,
            owner,
            origin,
            &EventKind::named("cancel"),
            AuthoredEventInput {
                payload: Some(self.source.key.to_value()),
                source_kind: source,
                seat,
                surface: tree.surface_origin(self.surface),
                tx: TransactionId::allocate(),
                point: None,
                command_context,
            },
        );
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Rejection {
    preview: bool,
    drop: bool,
}

#[derive(Debug)]
pub(crate) struct SlotTransfer {
    enabled: bool,
    wrap: bool,
    preview_rejected: bool,
    drop_rejected: bool,
    active: Option<ActivePick>,
    copy: Option<Box<SlotTransferCopy>>,
}

impl Default for SlotTransfer {
    fn default() -> Self {
        Self {
            enabled: true,
            wrap: true,
            preview_rejected: false,
            drop_rejected: false,
            active: None,
            copy: None,
        }
    }
}

impl SlotTransfer {
    fn copy(&self) -> &SlotTransferCopy {
        self.copy.as_deref().unwrap_or(&DEFAULT_COPY)
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.enabled = prop.bool("enabled", true);
        self.wrap = prop.bool("wrap", true);
        let preview = prop.bool("preview-rejected", false);
        let drop = prop.bool("drop-rejected", false);
        // Host flags are level signals. Only changes since this exact preview
        // began belong to its source and target occupants.
        if let Some(pick) = self.active.as_mut().filter(|pick| pick.hovered.is_some()) {
            // Keyed feedback can move between two rejected targets without a boolean edge.
            if let Some(target) = RowKey::from_value(&prop.raw("preview-target")) {
                pick.rejected.preview =
                    preview && pick.hovered.as_ref().is_some_and(|slot| slot.key == target);
            } else if preview != self.preview_rejected {
                pick.rejected.preview = preview;
            }
            if drop != self.drop_rejected {
                pick.rejected.drop = drop;
            }
        }
        self.preview_rejected = preview;
        self.drop_rejected = drop;
    }

    pub(super) fn reset(&mut self, tree: &mut UiTree) {
        if let Some(mut pick) = self.active.take() {
            pick.retire(tree);
        }
    }

    pub(super) fn clear_slot_state(tree: &mut UiTree, node: NodeId) {
        tree.set_pseudo_state(node, P::DRAGGING | P::DRAG_OVER, false);
    }

    pub(super) fn reconcile(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        let control = &mut runtime.controls[id];
        let Behavior::SlotTransfer(st) = &mut control.behavior else {
            return;
        };
        let enabled = st.enabled;
        let keys = &control.keys;
        let root = control.root;
        if let Some(mut pick) = st
            .active
            .take_if(|pick| !enabled || !pick.is_live(tree, keys, root))
        {
            runtime.active.picked_transfers.remove(&id);
            pick.retire(tree);
            pick.emit_cancel(tree, control, ChangeSource::Programmatic);
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::Null
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null)
    }
}

impl Rejection {
    fn allowed(self) -> bool {
        !self.preview && !self.drop
    }

    fn project(self, projection: &mut Projection) {
        projection.pseudo.set(P::INVALID, !self.allowed());
        if self.preview {
            projection.attr("data-preview-rejected", "true");
        }
        if self.drop {
            projection.attr("data-drop-rejected", "true");
        }
    }
}

impl SlotTransfer {
    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let active = self.active.as_ref().filter(|pick| {
            pick.pending.is_none()
                && self.enabled
                && pick.is_live(tree, &control.keys, control.root)
        });
        let drop_target = active
            .and_then(|pick| pick.hovered.as_ref())
            .filter(|slot| slot.is_current(tree, &control.keys, control.root))
            .map(SlotOccupant::node);
        let mut root_proj = Projection {
            state: Some(if active.is_some() { "active" } else { "idle" }),
            ..Projection::default()
        };
        if active.is_some() {
            root_proj.attr("data-transfer-active", "true");
        }
        let rejection = match active {
            Some(pick) if drop_target.is_some() => pick.rejected,
            Some(_) => Rejection::default(),
            None => Rejection {
                preview: self.preview_rejected,
                drop: self.drop_rejected,
            },
        };
        rejection.project(&mut root_proj);
        projector.project(tree, &SPEC, control.root, None, root_proj);

        for binding in &control.parts {
            if binding.owner.part != SLOT {
                continue;
            }
            let node = binding.node;
            let picked = active.is_some_and(|pick| pick.source.node() == node);
            let targeted = drop_target == Some(node);
            // The runtime maps DRAG_OVER to the authored `.drop_target` pseudo-state.
            tree.set_pseudo_state(node, P::DRAGGING, picked);
            tree.set_pseudo_state(node, P::DRAG_OVER, targeted);
            let mut slot_proj = Projection::default();
            slot_proj.semantics.pressed = Some(picked);
            slot_proj.pseudo.set(P::SELECTED, picked);
            if picked {
                let copy = self.copy();
                slot_proj.semantics.description = Some(
                    if rejection.allowed() {
                        &copy.held
                    } else {
                        &copy.rejected
                    }
                    .clone(),
                );
                slot_proj.attr("data-picked", "true");
            }
            if targeted {
                rejection.project(&mut slot_proj);
                if rejection.allowed() {
                    slot_proj.attr("data-drop-target", "true");
                }
            }
            slot_proj.semantics.actions = crate::projector::activatable(self.enabled);
            projector.project(tree, &SPEC, node, Some(SLOT), slot_proj);
            tree.set_control_focus_mode(node, Some(FocusMode::All));
            tree.set_control_keys(
                node,
                ControlKeys::HORIZONTAL
                    .union(ControlKeys::VERTICAL)
                    .union(ControlKeys::SPACE)
                    .union(ControlKeys::ENTER),
            );
        }
    }

    fn slot_at(control: &ControlState, tree: &UiTree, node: NodeId) -> Option<SlotOccupant> {
        Some(SlotOccupant {
            key: control.keys.get(&node)?.clone(),
            identity: tree.occupant_id(node)?,
        })
    }

    fn find_slot_ancestor(
        tree: &UiTree,
        control: &ControlState,
        node: NodeId,
    ) -> Option<SlotOccupant> {
        std::iter::successors(Some(node), |&current| tree.parent(current))
            .take_while(|&current| current != control.root)
            .find_map(|current| Self::slot_at(control, tree, current))
    }

    fn cancel_active(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        source: ChangeSource,
    ) -> bool {
        let cancelled = {
            let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
                return false;
            };
            st.active.take()
        };
        let Some(mut pick) = cancelled else {
            return false;
        };
        runtime.active.picked_transfers.remove(&id);
        pick.retire(tree);
        pick.emit_cancel(tree, &runtime.controls[id], source);
        runtime.project(tree, id);
        true
    }

    pub(in crate::runtime) fn cleanup(
        runtime: &mut BaseRuntime,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        let source = match input.event {
            InputEvent::WindowFocus(false) => ChangeSource::Programmatic,
            InputEvent::Cancel { device, .. } => device.source(),
            InputEvent::PointerCancel { id, .. } => id.source(),
            InputEvent::PointerUp {
                id,
                button: PointerButton::Primary,
                ..
            } => id.source(),
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.key == KeyCode::Escape => ChangeSource::Keyboard,
            _ => return false,
        };
        let ids: SmallVec<[ControlId; 2]> = runtime
            .active
            .picked_transfers
            .iter()
            .copied()
            .filter(|&id| {
                matches!(
                    &runtime.controls[id].behavior,
                    Behavior::SlotTransfer(st) if st.active.as_ref().is_some_and(|pick| {
                        !input.tree.is_seat_stamp_live(pick.seat_stamp)
                            || pick.surface == input.surface && match input.event {
                                InputEvent::WindowFocus(false) => true,
                                InputEvent::PointerCancel { .. } | InputEvent::PointerUp { .. } => {
                                    pick.owns_pointer(input) && !pick.drag_is_live(input.tree)
                                }
                                _ => pick.seat() == input.seat,
                            }
                    })
                )
            })
            .collect();
        let mut cancelled = false;
        for id in ids {
            cancelled |= Self::cancel_active(runtime, input.tree, id, source);
        }
        cancelled
    }

    fn begin_pick(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        slot: SlotOccupant,
        origin: EditOrigin,
        pointer: Option<(PointerLease, [f32; 2])>,
    ) {
        let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
            return;
        };

        st.active = Some(ActivePick {
            surface: origin.surface,
            seat_stamp: tree.seat_stamp(origin.seat),
            source: slot,
            drag: pointer.map(|p| p.0),
            pending: pointer.map(|p| p.1),
            tapped: false,
            rejected: Rejection::default(),
            hovered: None,
        });
        runtime.active.picked_transfers.insert(id);
        if pointer.is_none() {
            Self::activate_pick(runtime, tree, id, origin.source);
        }
    }

    fn activate_pick(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        source: ChangeSource,
    ) {
        let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
            return;
        };
        let Some(pick) = st.active.as_mut() else {
            return;
        };
        pick.pending = None;
        let origin = EditOrigin {
            target: pick.source.node(),
            surface: pick.surface,
            seat: pick.seat(),
            source,
        };
        let payload = pick.source.key.to_value();
        tree.announce(origin.surface, &st.copy().picked, LiveRegion::Polite);
        let _ = runtime.emit_control_action(tree, id, origin, "pickup", Some(payload));
        runtime.project(tree, id);
    }

    fn update_preview(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
        hovered: Option<SlotOccupant>,
    ) {
        let control = &mut runtime.controls[id];
        let Behavior::SlotTransfer(st) = &mut control.behavior else {
            return;
        };
        let keys = &control.keys;
        let Some(pick) = st.active.as_mut().filter(|pick| {
            pick.pending.is_none()
                && pick.surface == input.surface
                && pick.seat() == input.seat
                && (pick.drag.is_none() || pick.owns_pointer(input))
        }) else {
            return;
        };
        let hovered = hovered.filter(|slot| {
            slot.node() != pick.source.node()
                && pick.source.is_current(input.tree, keys, control.root)
        });
        if pick.hovered == hovered {
            return;
        }
        if let Some((origin, payload)) = pick.preview(hovered, input.source()) {
            let _ = runtime.emit_control_action(input.tree, id, origin, "preview", Some(payload));
        }
        runtime.project(input.tree, id);
    }

    fn finish_pick(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        mut pick: ActivePick,
        destination: Option<SlotOccupant>,
        source: ChangeSource,
    ) {
        // A coalesced drag may arrive directly from the source. Tab and
        // accessibility focus can likewise bypass directional navigation.
        // Never replace a pressed tap target or a recycled preview on release.
        if (pick.drag.is_none() || (!pick.tapped && pick.hovered.is_none()))
            && let Some(slot) = &destination
            && pick.source.node() != slot.node()
            && pick
                .hovered
                .as_ref()
                .is_none_or(|old| old.node() != slot.node())
            && matches!(&runtime.controls[id].behavior, Behavior::SlotTransfer(st)
                if pick.source_is_eligible(tree, &runtime.controls[id].keys, runtime.controls[id].root))
            && let Some((origin, payload)) = pick.preview(Some(slot.clone()), source)
        {
            let _ = runtime.emit_control_action(tree, id, origin, "preview", Some(payload));
        }
        runtime.active.picked_transfers.remove(&id);
        pick.retire(tree);
        let control = &runtime.controls[id];
        let Behavior::SlotTransfer(st) = &control.behavior else {
            return;
        };
        let rejected =
            destination.is_some() && destination == pick.hovered && !pick.rejected.allowed();
        let destination = destination.filter(|slot| {
            slot.node() != pick.source.node()
                && st.enabled
                && !rejected
                && pick.hovered.as_ref() == Some(slot)
                && pick.source_is_eligible(tree, &control.keys, control.root)
                && slot.is_current(tree, &control.keys, control.root)
        });
        if let Some(slot) = destination {
            tree.announce(pick.surface, &st.copy().dropped, LiveRegion::Polite);
            let _ = runtime.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: slot.node(),
                    surface: pick.surface,
                    seat: pick.seat(),
                    source,
                },
                "transfer",
                Some(transfer_payload(&pick.source.key, &slot.key)),
            );
        } else {
            pick.emit_refusal(tree, control, source, rejected);
        }
        runtime.project(tree, id);
    }

    fn slot_interactive(tree: &UiTree, surface: NodeId, seat: SeatId, node: NodeId) -> bool {
        ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Activate)
    }

    pub(in crate::runtime) fn route(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        if !matches!(&runtime.controls[id].behavior, Behavior::SlotTransfer(st) if st.enabled) {
            return false;
        }
        if matches!(
            &runtime.controls[id].behavior,
            Behavior::SlotTransfer(st)
                if st.active.as_ref().is_some_and(|pick| !input.tree.is_seat_stamp_live(pick.seat_stamp))
        ) {
            let _ = Self::cancel_active(runtime, input.tree, id, ChangeSource::Programmatic);
        }
        let seat = input.seat;
        let surface = input.surface;
        match input.event {
            InputEvent::WindowFocus(false) => {
                Self::cancel_active(runtime, input.tree, id, ChangeSource::Programmatic)
            }
            InputEvent::Cancel { device, .. } => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::SlotTransfer(st)
                        if st.active.as_ref().is_some_and(|p| p.surface == surface && p.seat() == seat)
                );
                owns && Self::cancel_active(runtime, input.tree, id, device.source())
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if stroke.key == KeyCode::Escape => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::SlotTransfer(st)
                        if st.active.as_ref().is_some_and(|p| p.surface == surface && p.seat() == seat)
                );
                owns && Self::cancel_active(runtime, input.tree, id, ChangeSource::Keyboard)
            }
            InputEvent::PointerCancel { id: pointer, .. } => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::SlotTransfer(st) if st.active.as_ref().is_some_and(|p| p.owns_pointer(input))
                );
                owns && Self::cancel_active(runtime, input.tree, id, pointer.source())
            }
            _ if input.cleanup_only => false,
            InputEvent::PointerDown {
                id: pointer,
                button: PointerButton::Primary,
                point,
            } => {
                let Some(hit) = input.target else {
                    return false;
                };
                let Some(slot) = Self::find_slot_ancestor(input.tree, &runtime.controls[id], hit)
                else {
                    return false;
                };
                let slot_node = slot.node();
                if !Self::slot_interactive(input.tree, surface, seat, slot_node) {
                    return false;
                }
                let active_owner = match &runtime.controls[id].behavior {
                    Behavior::SlotTransfer(st) => st.active.as_ref(),
                    _ => None,
                };
                let replacing = if let Some(pick) = active_owner {
                    if (pick.surface, pick.seat()) != (surface, seat) {
                        return false;
                    }
                    if pick.drag.is_some() && pick.drag_is_live(input.tree) {
                        return false;
                    }
                    true
                } else {
                    false
                };
                let Some(mut drag) = PointerLease::new_pointer_with_button(
                    input.tree,
                    input.pointer_route(),
                    hit,
                    PointerButton::Primary,
                )
                .filter(|drag| {
                    drag.has_capture(input.tree)
                        && drag.gesture() != input.gesture_before
                        && input
                            .tree
                            .input_route_policy_for_seat(surface, seat, slot_node)
                            != InputRoutePolicy::EngineOnly
                }) else {
                    return false;
                };
                if !drag.claim_press(input.tree) {
                    return false;
                }
                let _ = input.tree.set_focus_for_seat(surface, seat, slot_node);
                if replacing {
                    if let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior
                        && let Some(pick) = st.active.as_mut().filter(|p| p.tapped)
                    {
                        pick.drag = Some(drag);
                        Self::update_preview(runtime, id, input, Some(slot));
                        return true;
                    }
                    Self::cancel_active(runtime, input.tree, id, pointer.source());
                }
                Self::begin_pick(
                    runtime,
                    input.tree,
                    id,
                    slot,
                    EditOrigin {
                        target: slot_node,
                        surface,
                        seat,
                        source: pointer.source(),
                    },
                    Some((drag, *point)),
                );
                true
            }
            InputEvent::PointerMove {
                point, id: pointer, ..
            } => {
                let control = &runtime.controls[id];
                let matching_pointer = matches!(
                    &control.behavior,
                    Behavior::SlotTransfer(st) if st.active.as_ref().is_some_and(|pick| {
                        pick.owns_pointer(input) && pick.is_live(input.tree, &control.keys, control.root)
                    })
                );
                if !matching_pointer {
                    return false;
                }
                if let Behavior::SlotTransfer(st) = &control.behavior
                    && let Some([x, y]) = st.active.as_ref().and_then(|p| p.pending)
                {
                    let distance = (point[0] - x).hypot(point[1] - y);
                    if !distance.is_finite() || distance <= input.tree.gesture_slop(*pointer) {
                        return true;
                    }
                    Self::activate_pick(runtime, input.tree, id, pointer.source());
                }
                let hovered = input
                    .hit_at(*point)
                    .and_then(|node| {
                        Self::find_slot_ancestor(input.tree, &runtime.controls[id], node)
                    })
                    .filter(|slot| Self::slot_interactive(input.tree, surface, seat, slot.node()));
                Self::update_preview(runtime, id, input, hovered);
                true
            }
            InputEvent::PointerUp {
                id: pointer,
                button: PointerButton::Primary,
                point,
                ..
            } => {
                let active_pick = {
                    let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
                        return false;
                    };
                    st.active.take_if(|pick| pick.owns_pointer(input))
                };
                let Some(pick) = active_pick else {
                    return false;
                };
                let dest = input
                    .hit_at(*point)
                    .and_then(|node| {
                        Self::find_slot_ancestor(input.tree, &runtime.controls[id], node)
                    })
                    .filter(|slot| Self::slot_interactive(input.tree, surface, seat, slot.node()))
                    .filter(|_| {
                        pick.drag_is_eligible(input.tree)
                            && pick.drag.is_some_and(|drag| {
                                drag.accepts_release(
                                    input.pointer_route(),
                                    input.capture_before,
                                    drag.owner().node(),
                                )
                            })
                    });
                if let Some([x, y]) = pick.pending {
                    let mut pick = pick;
                    let tap =
                        (point[0] - x).hypot(point[1] - y) <= input.tree.gesture_slop(*pointer);
                    if dest.is_none() || (tap && dest.as_ref() != Some(&pick.source)) {
                        runtime.active.picked_transfers.remove(&id);
                        pick.retire(input.tree);
                        return true;
                    }
                    if tap {
                        if let Some(drag) = pick.drag.take() {
                            drag.release(input.tree);
                        }
                        pick.tapped = true;
                    }
                    let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
                        return false;
                    };
                    st.active = Some(pick);
                    Self::activate_pick(runtime, input.tree, id, pointer.source());
                    if tap {
                        return true;
                    }
                    let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
                        return false;
                    };
                    let Some(pick) = st.active.take() else {
                        return true;
                    };
                    Self::finish_pick(runtime, input.tree, id, pick, dest, pointer.source());
                } else {
                    Self::finish_pick(runtime, input.tree, id, pick, dest, pointer.source());
                }
                true
            }
            InputEvent::Confirm { device, .. } => {
                let source = device.source();
                Self::confirm_keyboard_or_gamepad(runtime, input.tree, id, surface, seat, source)
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            } if input.tree.input_activation().is_some_and(|node| {
                Self::find_slot_ancestor(input.tree, &runtime.controls[id], node).is_some()
            }) =>
            {
                Self::confirm_keyboard_or_gamepad(
                    runtime,
                    input.tree,
                    id,
                    surface,
                    seat,
                    ChangeSource::Gamepad,
                )
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if matches!(
                stroke.key,
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space
            ) && !stroke.modifiers.shortcut() =>
            {
                Self::confirm_keyboard_or_gamepad(
                    runtime,
                    input.tree,
                    id,
                    surface,
                    seat,
                    ChangeSource::Keyboard,
                )
            }
            InputEvent::Navigate { direction, .. }
            | InputEvent::GamepadButton {
                button: KeyCode::Arrow(direction),
                pressed: true,
                ..
            } => Self::step_focus(runtime, id, input, *direction),
            InputEvent::KeyDown { stroke, .. } => match stroke.key {
                KeyCode::Arrow(direction) => Self::step_focus(runtime, id, input, direction),
                _ => false,
            },
            _ => false,
        }
    }

    pub(in crate::runtime) fn activate_semantic(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        target: NodeId,
        seat: SeatId,
    ) -> bool {
        let enabled = matches!(
            runtime.controls.get(id).map(|c| &c.behavior),
            Some(Behavior::SlotTransfer(st)) if st.enabled
        );
        if !enabled {
            return false;
        }
        let Some(slot) = Self::find_slot_ancestor(tree, &runtime.controls[id], target) else {
            return false;
        };
        let slot_node = slot.node();
        if !Self::slot_interactive(tree, surface, seat, slot_node) {
            return false;
        }
        let _ = tree.set_focus_for_seat(surface, seat, slot_node);
        Self::confirm_keyboard_or_gamepad(
            runtime,
            tree,
            id,
            surface,
            seat,
            ChangeSource::Programmatic,
        )
    }

    fn confirm_keyboard_or_gamepad(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> bool {
        let Some(focused) = tree.focused_for_seat(seat) else {
            return false;
        };
        let Some(slot) = Self::find_slot_ancestor(tree, &runtime.controls[id], focused) else {
            return false;
        };
        let slot_node = slot.node();
        if !Self::slot_interactive(tree, surface, seat, slot_node) {
            return false;
        }
        if matches!(
            &runtime.controls[id].behavior,
            Behavior::SlotTransfer(st)
                if st.active.as_ref().is_some_and(|pick| !tree.is_seat_stamp_live(pick.seat_stamp))
        ) {
            let _ = Self::cancel_active(runtime, tree, id, ChangeSource::Programmatic);
        }
        let existing = {
            let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
                return false;
            };
            match st.active.as_ref() {
                Some(pick) if pick.seat() != seat || pick.surface != surface => return false,
                Some(pick) if pick.drag.is_some() => return true,
                Some(_) => st.active.take(),
                None => None,
            }
        };
        if let Some(pick) = existing {
            Self::finish_pick(runtime, tree, id, pick, Some(slot), source);
            return true;
        }
        Self::begin_pick(
            runtime,
            tree,
            id,
            slot,
            EditOrigin {
                target: slot_node,
                surface,
                seat,
                source,
            },
            None,
        );
        true
    }

    fn step_focus(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
        direction: NavDirection,
    ) -> bool {
        let control = &runtime.controls[id];
        let Behavior::SlotTransfer(st) = &control.behavior else {
            return false;
        };
        let slots: SmallVec<[NodeId; 8]> = control
            .parts
            .iter()
            .map(|binding| binding.node)
            .filter(|node| control.keys.contains_key(node))
            .collect();
        let surface = input.surface;
        let seat = input.seat;
        let tree = &mut *input.tree;
        let current = tree
            .focused_for_seat(seat)
            .and_then(|node| slots.iter().position(|&slot| slot == node));
        let Some(index) = current else {
            return false;
        };
        let next_node = if matches!(direction, NavDirection::Down | NavDirection::Up) {
            let Some(origin) = tree.bounds(slots[index]) else {
                return false;
            };
            let mut cells: SmallVec<[NodeId; 16]> = slots
                .iter()
                .copied()
                .filter(|&node| {
                    ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus)
                })
                .collect();
            let rows: SmallVec<[&[NodeId]; 8]> =
                tree.visual_grid_rows(control.root, &mut cells).collect();
            let Some(current) = rows.iter().position(|row| row.contains(&slots[index])) else {
                return false;
            };
            let down = direction == NavDirection::Down;
            let next = if down {
                (current + 1) % rows.len()
            } else {
                (current + rows.len() - 1) % rows.len()
            };
            if next == current || (!st.wrap && (next > current) != down) {
                return false;
            }
            let distance = |node| {
                let rect = tree.bounds(node).unwrap_or_default();
                (rect.x + rect.width * 0.5 - origin.x - origin.width * 0.5).abs()
            };
            rows[next]
                .iter()
                .copied()
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
        } else {
            let Some(step) = inline_step(direction, is_rtl(tree, control.root)).map(isize::from)
            else {
                return false;
            };
            let len = slots.len() as isize;
            (1..len)
                .map(|n| index as isize + n * step)
                .take_while(|i| st.wrap || (0..len).contains(i))
                .map(|i| slots[i.rem_euclid(len) as usize])
                .find(|&node| {
                    ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus)
                })
        };
        let Some(next_node) = next_node else {
            return false;
        };
        if !tree.set_focus_for_seat(surface, seat, next_node) {
            return false;
        }
        let hovered = Self::slot_at(control, tree, next_node);
        Self::update_preview(runtime, id, input, hovered);
        true
    }

    pub(crate) fn advance(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        let mut retired = SmallVec::<[_; 4]>::new();
        runtime.active.picked_transfers.retain(|&id| {
            let Some(control) = runtime.controls.get(id) else {
                return false;
            };
            let Behavior::SlotTransfer(transfer) = &control.behavior else {
                return false;
            };
            let Some(pick) = &transfer.active else {
                return false;
            };
            if !transfer.enabled || !pick.is_live(tree, &control.keys, control.root) {
                retired.push(id);
                return false;
            }
            true
        });
        for id in retired {
            Self::cancel_active(runtime, tree, id, ChangeSource::Programmatic);
        }
    }
}

impl BaseRuntime {
    /// Sets the messages for a live slot transfer on this runtime's tree.
    ///
    /// An active cell's description updates in place. Queued announcements keep
    /// their original text. Passing the default restores the built-in English copy.
    pub fn set_slot_transfer_copy(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        copy: SlotTransferCopy,
    ) -> bool {
        if !self.owner.is_some_and(|(owner, _)| owner == tree.id()) {
            return false;
        }
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::SlotTransfer(st) = &mut control.behavior else {
            return false;
        };
        if st.copy() != &copy {
            st.copy = (copy != DEFAULT_COPY).then(|| Box::new(copy));
            self.project(tree, id);
        }
        true
    }

    /// Returns the currently picked text key of a `slot_transfer` control.
    pub fn slot_transfer_picked_key(&self, id: ControlId) -> Option<&str> {
        self.slot_transfer_picked_row_key(id)?.as_str()
    }

    /// Returns the typed key captured when a `slot_transfer` control picked its source slot.
    pub fn slot_transfer_picked_row_key(&self, id: ControlId) -> Option<&RowKey> {
        match &self.controls.get(id)?.behavior {
            Behavior::SlotTransfer(st) => st
                .active
                .as_ref()
                .filter(|p| p.pending.is_none())
                .map(|pick| &pick.source.key),
            _ => None,
        }
    }
}
