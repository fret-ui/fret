//! Unified inventory/hotbar `slot_transfer` controller supporting mouse drag-drop and
//! gamepad/keyboard pick-move-swap-cancel in a single headless state machine.

use crate::controls::ControlAdmission;
use crate::controls::props::TypedProps;
use std::sync::Arc;

use fret_core::{
    ActiveInputDevice, ChangeSource, EventKind, FocusMode, InputEvent, InputRoutePolicy, Modifiers,
    NodeId, OccupantId, PseudoState as P, SeatId, SeatStamp, TransactionId, UiTree,
    behaviors::Interaction,
    input::{AuthoredEventInput, ControlKeys, KeyCode, NavDirection, PointerButton, PointerId},
    semantics::{LiveRegion, SemanticsFlags, SemanticsRole as R},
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
const DRAG_OVERLAY: PartId = PartId("drag_overlay");
const PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(SLOT.0, PartCardinality::ZeroOrMore),
    ControlPartSpec::new(DRAG_OVERLAY.0, PartCardinality::ZeroOrOne),
];
const ROOT_OUTPUTS: &[&str] = &[
    "data-state",
    "data-transfer-active",
    "data-transfer-intent",
    "data-preview-rejected",
    "data-drop-rejected",
];
const SLOT_OUTPUTS: &[&str] = &[
    "data-picked",
    "data-drop-target",
    "data-preview-rejected",
    "data-drop-rejected",
];
const OVERLAY_OUTPUTS: &[&str] = &["data-active", "data-dragging"];

pub(in crate::runtime) const DRAGGING: &str = "dragging";

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &[
        action_port("transfer"),
        action_port("quick_transfer"),
        action_port("split_transfer"),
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
        project(Some(DRAG_OVERLAY), R::Box, P::DRAGGING, OVERLAY_OUTPUTS),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferIntent {
    Move,
    Quick,
    Split,
}

impl TransferIntent {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Quick => "quick",
            Self::Split => "split",
        }
    }

    const fn from_modifiers(modifiers: Modifiers) -> Self {
        if modifiers.meta {
            Self::Move
        } else if modifiers.ctrl || modifiers.alt {
            Self::Split
        } else if modifiers.shift {
            Self::Quick
        } else {
            Self::Move
        }
    }
}

#[derive(Debug)]
struct ActivePick {
    surface: NodeId,
    seat_stamp: SeatStamp,
    source: SlotOccupant,
    drag: Option<PointerLease>,
    hovered: Option<SlotOccupant>,
    pending: Option<[f32; 2]>,
    pointer_point: Option<[f32; 2]>,
    grab_offset: [f32; 2],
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

    fn owns_secondary_cancel(&self, input: &RoutedInput<'_>, pointer: PointerId) -> bool {
        self.surface == input.surface
            && self.seat() == input.seat
            && self.drag.is_none_or(|drag| {
                drag.device() == input.pointer_device && drag.pointer() == pointer
            })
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
                tree.set_pseudo_state(slot.node(), P::DRAGGING | P::DRAG_OVER, false);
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
            AuthoredEventInput::new(
                source,
                seat,
                tree.surface_origin(self.surface),
                TransactionId::allocate(),
            )
            .with_payload(Some(self.source.key.to_value()))
            .with_command_context(command_context),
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
    last_intent: Option<TransferIntent>,
    overlay: Option<OccupantId>,
    applied_overlay_offset: [f32; 2],
    copy: Option<Box<SlotTransferCopy>>,
    dragging_output: bool,
    pub(in crate::runtime) outputs_pending: bool,
    cached_dragging: Option<bool>,
}

impl Default for SlotTransfer {
    fn default() -> Self {
        Self {
            enabled: true,
            wrap: true,
            preview_rejected: false,
            drop_rejected: false,
            active: None,
            last_intent: None,
            overlay: None,
            applied_overlay_offset: [0.0, 0.0],
            copy: None,
            dragging_output: false,
            outputs_pending: false,
            cached_dragging: None,
        }
    }
}

impl SlotTransfer {
    fn copy(&self) -> &SlotTransferCopy {
        self.copy.as_deref().unwrap_or(&DEFAULT_COPY)
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<'_>) {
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
        self.last_intent = None;
        if let Some(mut pick) = self.active.take() {
            pick.retire(tree);
        }
        if let Some(overlay) = self.overlay.filter(|occ| occ.is_live_in(tree)) {
            self.hide_overlay(tree, overlay.node());
        } else {
            self.applied_overlay_offset = [0.0, 0.0];
        }
    }

    fn overlay_node(control: &ControlState) -> Option<NodeId> {
        control
            .parts
            .iter()
            .find(|binding| binding.owner.part == DRAG_OVERLAY)
            .map(|binding| binding.node)
    }

    fn restore_overlay_transform(&mut self, tree: &mut UiTree, overlay: NodeId) {
        let applied = std::mem::replace(&mut self.applied_overlay_offset, [0.0, 0.0]);
        if applied == [0.0, 0.0] {
            return;
        }
        let mut transform = tree.transform(overlay).unwrap_or_default();
        let next_translate = [
            transform.translate[0] - applied[0],
            transform.translate[1] - applied[1],
        ];
        if next_translate[0].is_finite() && next_translate[1].is_finite() {
            transform.translate = next_translate;
            let _ = tree
                .node_mut(overlay)
                .map(|mut node| node.set_transform(transform));
        }
    }

    fn apply_overlay_offset(&mut self, tree: &mut UiTree, overlay: NodeId, offset: [f32; 2]) {
        if !offset[0].is_finite() || !offset[1].is_finite() {
            return;
        }
        if offset == self.applied_overlay_offset {
            return;
        }
        let mut transform = tree.transform(overlay).unwrap_or_default();
        let next_translate = [
            transform.translate[0] - self.applied_overlay_offset[0] + offset[0],
            transform.translate[1] - self.applied_overlay_offset[1] + offset[1],
        ];
        if next_translate[0].is_finite() && next_translate[1].is_finite() {
            transform.translate = next_translate;
            self.applied_overlay_offset = offset;
            let _ = tree
                .node_mut(overlay)
                .map(|mut node| node.set_transform(transform));
        }
    }

    fn hide_overlay(&mut self, tree: &mut UiTree, overlay: NodeId) {
        tree.set_pseudo_state(overlay, P::DRAGGING, false);
        tree.set_control_debug_overlay(overlay, true);
        tree.set_control_focus_mode(overlay, Some(FocusMode::None));
        tree.set_control_hidden(overlay, true);
        self.restore_overlay_transform(tree, overlay);
    }

    fn clear_overlay_flags(tree: &mut UiTree, overlay: NodeId) {
        tree.set_pseudo_state(overlay, P::DRAGGING, false);
        tree.set_control_debug_overlay(overlay, false);
        tree.set_control_focus_mode(overlay, None);
        tree.set_control_hidden(overlay, false);
    }

    fn clear_overlay_state(&mut self, tree: &mut UiTree, overlay: NodeId) {
        Self::clear_overlay_flags(tree, overlay);
        self.restore_overlay_transform(tree, overlay);
    }

    fn compute_overlay_offset(
        tree: &UiTree,
        overlay: NodeId,
        pick: &ActivePick,
        drop_target: Option<NodeId>,
    ) -> [f32; 2] {
        let local_bounds = tree.local_bounds(overlay);
        let parent_to_surface =
            std::iter::successors(tree.parent(overlay), |&node| tree.parent(node))
                .find_map(|parent| tree.child_homography(parent));
        let overlay_surface_rect = local_bounds
            .and_then(|lb| parent_to_surface.map_or(Some(lb), |homography| homography.bounds(lb)))
            .or_else(|| tree.visual_bounds(overlay))
            .or_else(|| tree.bounds(overlay))
            .unwrap_or_default();
        let target_surface = if let Some(point) = pick.pointer_point.filter(|_| pick.drag.is_some())
        {
            [
                point[0] - pick.grab_offset[0],
                point[1] - pick.grab_offset[1],
            ]
        } else {
            let anchor = drop_target.unwrap_or_else(|| pick.source.node());
            if let Some(slot_rect) = tree.visual_bounds(anchor).or_else(|| tree.bounds(anchor)) {
                let dx = if overlay_surface_rect.width > 0.0 {
                    (slot_rect.width - overlay_surface_rect.width) * 0.5
                } else {
                    0.0
                };
                let dy = if overlay_surface_rect.height > 0.0 {
                    (slot_rect.height - overlay_surface_rect.height) * 0.5
                } else {
                    0.0
                };
                [slot_rect.x + dx, slot_rect.y + dy]
            } else {
                [overlay_surface_rect.x, overlay_surface_rect.y]
            }
        };
        if let Some(homography) = parent_to_surface
            && let Some(target_local) = homography.unproject(target_surface)
        {
            let base = local_bounds.unwrap_or_default();
            [target_local[0] - base.x, target_local[1] - base.y]
        } else {
            let base = local_bounds
                .or_else(|| tree.bounds(overlay))
                .unwrap_or_default();
            [target_surface[0] - base.x, target_surface[1] - base.y]
        }
    }

    pub(in crate::runtime) fn sync_overlay_transform(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        let Some(control) = runtime.controls.get_mut(id) else {
            return;
        };
        let overlay = Self::overlay_node(control);
        let ControlState {
            keys,
            root,
            behavior,
            ..
        } = control;
        let Behavior::SlotTransfer(st) = behavior else {
            return;
        };
        let Some(overlay) = overlay else {
            st.applied_overlay_offset = [0.0, 0.0];
            return;
        };
        if let Some(occ) = tree.occupant_id(overlay)
            && st.overlay != Some(occ)
        {
            if let Some(prev) = st.overlay.filter(|prev| prev.is_live_in(tree)) {
                st.clear_overlay_state(tree, prev.node());
            } else {
                st.applied_overlay_offset = [0.0, 0.0];
            }
            st.overlay = Some(occ);
        }
        let active = st
            .active
            .as_ref()
            .filter(|pick| pick.pending.is_none() && st.enabled && pick.is_live(tree, keys, *root));
        if let Some(pick) = active {
            let drop_target = pick
                .hovered
                .as_ref()
                .filter(|slot| slot.is_current(tree, keys, *root))
                .map(SlotOccupant::node);
            tree.set_control_hidden(overlay, false);
            tree.set_control_debug_overlay(overlay, true);
            tree.set_control_focus_mode(overlay, Some(FocusMode::None));
            tree.set_pseudo_state(overlay, P::DRAGGING, true);
            let offset = Self::compute_overlay_offset(tree, overlay, pick, drop_target);
            st.apply_overlay_offset(tree, overlay, offset);
        } else {
            st.hide_overlay(tree, overlay);
        }
    }

    pub(super) fn clear_slot_state(tree: &mut UiTree, node: NodeId) {
        tree.set_pseudo_state(node, P::DRAGGING | P::DRAG_OVER, false);
        if tree
            .semantic_flags(node)
            .contains(SemanticsFlags::DEBUG_OVERLAY)
        {
            Self::clear_overlay_flags(tree, node);
        }
    }

    pub(super) fn reconcile(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        let cancelled = {
            let control = &mut runtime.controls[id];
            let current_overlay =
                Self::overlay_node(control).and_then(|node| tree.occupant_id(node));
            let ControlState {
                keys,
                root,
                behavior,
                ..
            } = control;
            let Behavior::SlotTransfer(st) = behavior else {
                return;
            };
            if let Some(prev) = st.overlay
                && Some(prev) != current_overlay
            {
                if prev.is_live_in(tree) {
                    st.clear_overlay_state(tree, prev.node());
                } else {
                    st.applied_overlay_offset = [0.0, 0.0];
                }
            }
            st.overlay = current_overlay;
            let enabled = st.enabled;
            let overlay = st.overlay;
            if let Some(mut pick) = st
                .active
                .take_if(|pick| !enabled || !pick.is_live(tree, keys, *root))
            {
                st.last_intent = None;
                pick.retire(tree);
                if let Some(overlay) = overlay.filter(|occ| occ.is_live_in(tree)) {
                    st.hide_overlay(tree, overlay.node());
                } else {
                    st.applied_overlay_offset = [0.0, 0.0];
                }
                Some(pick)
            } else {
                None
            }
        };
        if let Some(pick) = cancelled {
            runtime.active.picked_transfers.remove(&id);
            pick.emit_cancel(tree, &runtime.controls[id], ChangeSource::Programmatic);
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::Null
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null)
    }

    pub(in crate::runtime) fn set_dragging_output(&mut self, subscribed: bool) {
        if subscribed && !self.dragging_output {
            self.outputs_pending = true;
            self.cached_dragging = None;
        } else if !subscribed {
            self.outputs_pending = false;
            self.cached_dragging = None;
        }
        self.dragging_output = subscribed;
    }

    pub(in crate::runtime) fn has_dragging_output(&self) -> bool {
        self.dragging_output
    }

    pub(in crate::runtime) fn is_dragging(&self, tree: &UiTree, control: &ControlState) -> bool {
        self.active.as_ref().is_some_and(|pick| {
            pick.pending.is_none()
                && self.enabled
                && pick.is_live(tree, &control.keys, control.root)
        })
    }

    pub(in crate::runtime) fn mark_outputs_if_changed(
        &mut self,
        tree: &UiTree,
        keys: &FxHashMap<NodeId, RowKey>,
        root: NodeId,
    ) -> bool {
        if !self.dragging_output {
            return false;
        }
        let dragging = self.active.as_ref().is_some_and(|pick| {
            pick.pending.is_none() && self.enabled && pick.is_live(tree, keys, root)
        });
        if self.cached_dragging != Some(dragging) {
            self.cached_dragging = Some(dragging);
            self.outputs_pending = true;
            return true;
        }
        false
    }

    pub(in crate::runtime) fn retained_output(&self, name: &str) -> Option<UiValue> {
        (name == DRAGGING && self.dragging_output)
            .then(|| UiValue::Bool(self.cached_dragging.unwrap_or(false)))
    }
}

impl Rejection {
    fn allowed(self) -> bool {
        !self.preview && !self.drop
    }

    fn project(self, projection: &mut Projection) {
        projection.pseudo.set(P::INVALID, !self.allowed());
        if self.preview {
            projection.attr_static("data-preview-rejected", "true");
        }
        if self.drop {
            projection.attr_static("data-drop-rejected", "true");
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
            root_proj.attr_static("data-transfer-active", "true");
            root_proj.attr_static("data-transfer-intent", TransferIntent::Move.as_str());
        } else if let Some(intent) = self.last_intent {
            root_proj.attr_static("data-transfer-intent", intent.as_str());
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
                slot_proj.attr_static("data-picked", "true");
            }
            if targeted {
                rejection.project(&mut slot_proj);
                if rejection.allowed() {
                    slot_proj.attr_static("data-drop-target", "true");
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

        if let Some(overlay) = Self::overlay_node(control) {
            let mut overlay_proj = Projection::default();
            overlay_proj.semantics.inert = true;
            overlay_proj.semantics.live_off = true;
            if active.is_some() {
                tree.set_control_hidden(overlay, false);
                tree.set_control_debug_overlay(overlay, true);
                tree.set_control_focus_mode(overlay, Some(FocusMode::None));
                tree.set_pseudo_state(overlay, P::DRAGGING, true);
                overlay_proj.pseudo.set(P::DRAGGING, true);
                overlay_proj.attr_static("data-active", "true");
                overlay_proj.attr_static("data-dragging", "true");
            } else {
                tree.set_pseudo_state(overlay, P::DRAGGING, false);
                tree.set_control_debug_overlay(overlay, true);
                tree.set_control_focus_mode(overlay, Some(FocusMode::None));
                tree.set_control_hidden(overlay, true);
            }
            projector.project(tree, &SPEC, overlay, Some(DRAG_OVERLAY), overlay_proj);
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
            let pick = st.active.take();
            if pick.is_some() {
                st.last_intent = None;
            }
            pick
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
            InputEvent::PointerDown {
                id,
                button: PointerButton::Secondary,
                ..
            } => id.source(),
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
                                InputEvent::PointerDown {
                                    id: pointer,
                                    button: PointerButton::Secondary,
                                    ..
                                } => pick.owns_secondary_cancel(input, *pointer),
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
        let overlay = Self::overlay_node(&runtime.controls[id]).and_then(|n| tree.occupant_id(n));
        let grab_offset = pointer
            .as_ref()
            .and_then(|(_, point)| {
                let rect = tree
                    .visual_bounds(slot.node())
                    .or_else(|| tree.bounds(slot.node()))?;
                Some([point[0] - rect.x, point[1] - rect.y])
            })
            .unwrap_or([0.0, 0.0]);
        let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior else {
            return;
        };
        st.overlay = overlay;
        st.active = Some(ActivePick {
            surface: origin.surface,
            seat_stamp: tree.seat_stamp(origin.seat),
            source: slot,
            drag: pointer.map(|p| p.0),
            pending: pointer.map(|p| p.1),
            pointer_point: pointer.map(|p| p.1),
            grab_offset,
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
        st.last_intent = Some(TransferIntent::Move);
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

    fn emit_instant_intent(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        slot: SlotOccupant,
        origin: EditOrigin,
        intent: TransferIntent,
    ) {
        let action = match intent {
            TransferIntent::Quick => "quick_transfer",
            TransferIntent::Split => "split_transfer",
            TransferIntent::Move => return,
        };
        if let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior {
            st.last_intent = Some(intent);
        }
        let _ = runtime.emit_control_action(tree, id, origin, action, Some(slot.key.to_value()));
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
            if let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior {
                st.last_intent = Some(TransferIntent::Move);
            }
            let Behavior::SlotTransfer(st) = &runtime.controls[id].behavior else {
                return;
            };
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
            if let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior {
                st.last_intent = None;
            }
            pick.emit_refusal(tree, &runtime.controls[id], source, rejected);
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
            InputEvent::PointerDown {
                id: pointer,
                button: PointerButton::Secondary,
                ..
            } => {
                let owns = matches!(
                    &runtime.controls[id].behavior,
                    Behavior::SlotTransfer(st)
                        if st.active.as_ref().is_some_and(|pick| {
                            pick.owns_secondary_cancel(input, *pointer)
                        })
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
                let intent = TransferIntent::from_modifiers(input.modifiers());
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
                if intent != TransferIntent::Move {
                    if replacing {
                        Self::cancel_active(runtime, input.tree, id, pointer.source());
                    }
                    let _ = input.tree.set_focus_for_seat(surface, seat, slot_node);
                    Self::emit_instant_intent(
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
                        intent,
                    );
                    return true;
                }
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
                        pick.pointer_point = Some(*point);
                        if let Some(rect) = input
                            .tree
                            .visual_bounds(slot_node)
                            .or_else(|| input.tree.bounds(slot_node))
                        {
                            pick.grab_offset = [point[0] - rect.x, point[1] - rect.y];
                        }
                        Self::update_preview(runtime, id, input, Some(slot));
                        Self::sync_overlay_transform(runtime, input.tree, id);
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
                if let Behavior::SlotTransfer(st) = &mut runtime.controls[id].behavior
                    && let Some(pick) = st.active.as_mut()
                {
                    pick.pointer_point = Some(*point);
                }
                if let Behavior::SlotTransfer(st) = &runtime.controls[id].behavior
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
                Self::sync_overlay_transform(runtime, input.tree, id);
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
                let intent = if *device == ActiveInputDevice::Keyboard {
                    TransferIntent::from_modifiers(input.modifiers())
                } else {
                    TransferIntent::Move
                };
                Self::confirm_keyboard_or_gamepad(
                    runtime, input.tree, id, surface, seat, source, intent,
                )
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
                    TransferIntent::Move,
                )
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if matches!(
                stroke.key,
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space
            ) && !stroke.modifiers.meta =>
            {
                let intent = TransferIntent::from_modifiers(stroke.modifiers);
                Self::confirm_keyboard_or_gamepad(
                    runtime,
                    input.tree,
                    id,
                    surface,
                    seat,
                    ChangeSource::Keyboard,
                    intent,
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
            TransferIntent::Move,
        )
    }

    fn confirm_keyboard_or_gamepad(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
        source: ChangeSource,
        intent: TransferIntent,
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
        if intent != TransferIntent::Move {
            let replacing = match &runtime.controls[id].behavior {
                Behavior::SlotTransfer(st) => match st.active.as_ref() {
                    Some(pick) if pick.seat() != seat || pick.surface != surface => return false,
                    Some(pick) if pick.drag.is_some() => return true,
                    Some(_) => true,
                    None => false,
                },
                _ => return false,
            };
            if replacing {
                Self::cancel_active(runtime, tree, id, source);
            }
            Self::emit_instant_intent(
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
                intent,
            );
            return true;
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
        let mut live = SmallVec::<[_; 4]>::new();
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
            live.push(id);
            true
        });
        for id in retired {
            Self::cancel_active(runtime, tree, id, ChangeSource::Programmatic);
        }
        for id in live {
            Self::sync_overlay_transform(runtime, tree, id);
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

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc, time::Duration};

    use super::*;
    use fret_core::{
        InputDeviceId, InputResponse, KeyStroke, PseudoState, Transform2d, UiAction,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{DataStore, parse_blueprint, runtime::MountedBundle};

    const SOURCE: &str = r#"@fret(1)
struct Transfer { from: String; to: String }
action picked(String)
action moved(Transfer)
action quick_moved(String)
action split_moved(String)
action cancelled(String)
export component Main() {
    slot_transfer &inventory {
        on pickup(key) => emit picked(key)
        on transfer(from: source, to: destination) => emit moved({ from: source, to: destination })
        on quick_transfer(key) => emit quick_moved(key)
        on split_transfer(key) => emit split_moved(key)
        on cancel(key) => emit cancelled(key)
        row {
            row &source(key: "source", item_key: "sword", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
            row &dest(key: "dest", item_key: "shield", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
        }
        frame &overlay(key: "overlay", w: 80px, h: 32px) @wire(headless::SlotTransfer::DragOverlay) as part drag_overlay
    }
}
"#;

    struct Scene {
        base: BaseRuntime,
        tree: UiTree,
        store: DataStore,
        mount: MountedBundle,
        root: NodeId,
        id: ControlId,
        source: NodeId,
        dest: NodeId,
        overlay: NodeId,
    }

    impl Scene {
        fn new() -> Self {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut base = BaseRuntime::default();
            let mount = base
                .mount(
                    &mut tree,
                    &mut store,
                    parse_blueprint(SOURCE).unwrap(),
                    "Main",
                    Default::default(),
                )
                .unwrap();
            tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
            base.sync_layout(&mut tree);
            let root = mount.named_node("inventory").unwrap();
            let id = base.control(root).unwrap();
            let source = mount.named_node("source").unwrap();
            let dest = mount.named_node("dest").unwrap();
            let overlay = mount.named_node("overlay").unwrap();
            Self {
                base,
                tree,
                store,
                mount,
                root,
                id,
                source,
                dest,
                overlay,
            }
        }

        fn send(&mut self, event: InputEvent) -> InputResponse {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            )
        }

        fn send_from_device(&mut self, device: InputDeviceId, event: InputEvent) -> InputResponse {
            self.base.dispatch_for_pointer(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
                (Some(device), None),
            )
        }

        fn set_modifiers(&mut self, modifiers: Modifiers) {
            self.tree.set_input_modifiers_for_device(
                self.mount.root(),
                InputDeviceId::DEFAULT,
                modifiers,
            );
        }

        fn center(&self, node: NodeId) -> [f32; 2] {
            let rect = self.tree.bounds(node).unwrap();
            [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
        }

        fn publish(&mut self) -> Vec<UiAction> {
            self.store
                .publish_frame(&mut self.tree, [&mut self.mount])
                .unwrap()
                .into_actions()
                .collect()
        }

        fn assert_trigger(&mut self, name: &str, expected: UiValue) {
            let actions = self.publish();
            let [
                UiAction::Trigger {
                    action,
                    payload: Some(payload),
                    ..
                },
            ] = actions.as_slice()
            else {
                panic!("expected one {name} trigger, got {actions:?}");
            };
            assert_eq!(self.store.action_interner().resolve(*action), Some(name));
            assert_eq!(payload, &expected);
        }
    }

    fn transfer_obj(from: &str, to: &str) -> UiValue {
        UiValue::Object(Arc::new(BTreeMap::from([
            ("from".into(), UiValue::from(from)),
            ("to".into(), UiValue::from(to)),
        ])))
    }

    #[test]
    fn drag_overlay_hidden_when_idle_tracks_pointer_and_resets_on_drop_and_cancel() {
        let mut scene = Scene::new();
        let src_center = scene.center(scene.source);
        let dst_center = scene.center(scene.dest);

        // Idle: overlay is hidden, non-hit-testing, non-focusable, and untransformed.
        assert!(!scene.tree.is_painted(scene.overlay));
        assert_eq!(scene.tree.transform(scene.overlay), None);
        assert_eq!(scene.tree.state_attr(scene.overlay, "data-active"), None);
        assert_eq!(scene.tree.state_attr(scene.overlay, "data-dragging"), None);
        assert!(
            !scene
                .tree
                .pseudo_state(scene.overlay)
                .contains(PseudoState::DRAGGING)
        );
        assert!(
            scene
                .tree
                .semantic_flags(scene.overlay)
                .contains(SemanticsFlags::DEBUG_OVERLAY)
        );

        // Right-click while idle must not be consumed.
        assert!(
            !scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Secondary,
                })
                .consumed
        );

        // Press primary on source: still within slop -> overlay remains hidden.
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        assert!(!scene.tree.is_painted(scene.overlay));

        // Move past slop -> drag activates, overlay becomes visible and tracks pointer.
        let mid = [src_center[0] + 20.0, src_center[1] + 10.0];
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: mid,
                    delta: [20.0, 10.0],
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert!(scene.tree.is_painted(scene.overlay));
        assert_eq!(
            scene.tree.state_attr(scene.overlay, "data-active"),
            Some("true")
        );
        assert_eq!(
            scene.tree.state_attr(scene.overlay, "data-dragging"),
            Some("true")
        );
        assert!(
            scene
                .tree
                .pseudo_state(scene.overlay)
                .contains(PseudoState::DRAGGING)
        );
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("move")
        );
        let mid_translate = scene.tree.transform(scene.overlay).unwrap().translate;
        assert!((mid_translate[0] - 20.0).abs() < 0.01);
        assert!((mid_translate[1] - 10.0).abs() < 0.01);

        // Move over dest: overlay does not block hit-testing, dest previews, transform follows.
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: dst_center,
                    delta: [dst_center[0] - mid[0], dst_center[1] - mid[1]],
                })
                .consumed
        );
        assert_eq!(
            scene.tree.state_attr(scene.dest, "data-drop-target"),
            Some("true")
        );
        let dst_translate = scene.tree.transform(scene.overlay).unwrap().translate;
        assert!((dst_translate[0] - 80.0).abs() < 0.01);
        assert!(dst_translate[1].abs() < 0.01);

        // Drop commits transfer and hides/resets overlay cleanly.
        assert!(
            scene
                .send(InputEvent::PointerUp {
                    id: PointerId::Mouse,
                    point: dst_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        scene.assert_trigger("moved", transfer_obj("sword", "shield"));
        assert!(!scene.tree.is_painted(scene.overlay));
        assert_eq!(scene.tree.transform(scene.overlay), None);
        assert_eq!(scene.tree.state_attr(scene.overlay, "data-active"), None);
        assert_eq!(scene.tree.state_attr(scene.overlay, "data-dragging"), None);
        assert!(
            !scene
                .tree
                .pseudo_state(scene.overlay)
                .contains(PseudoState::DRAGGING)
        );
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("move")
        );

        // Start a second drag and cancel with right-click (PointerButton::Secondary).
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [src_center[0] + 24.0, src_center[1]],
                    delta: [24.0, 0.0],
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert!(scene.tree.is_painted(scene.overlay));
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: [260.0, 180.0],
                    button: PointerButton::Secondary,
                })
                .consumed
        );
        scene.assert_trigger("cancelled", "sword".into());
        assert!(!scene.tree.is_painted(scene.overlay));
        assert_eq!(scene.tree.transform(scene.overlay), None);
        assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), None);
        assert_eq!(scene.base.slot_transfer_picked_key(scene.id), None);
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            None
        );
    }

    #[test]
    fn drag_overlay_follows_keyboard_and_gamepad_hovered_slot() {
        let mut scene = Scene::new();
        assert!(
            scene
                .tree
                .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.source)
        );

        // Gamepad pick activates overlay over source slot (x=0, y=0).
        assert!(
            scene
                .send(InputEvent::Confirm {
                    device: ActiveInputDevice::Gamepad,
                    seat: SeatId::PRIMARY,
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert!(scene.tree.is_painted(scene.overlay));
        assert_eq!(
            scene.tree.state_attr(scene.overlay, "data-active"),
            Some("true")
        );
        assert_eq!(
            scene.tree.state_attr(scene.overlay, "data-dragging"),
            Some("true")
        );
        assert_eq!(scene.tree.transform(scene.overlay), None);

        // Navigating right moves hover to dest (x=80) and shifts overlay to x=80.
        assert!(
            scene
                .send(InputEvent::Navigate {
                    direction: NavDirection::Right,
                    device: ActiveInputDevice::Gamepad,
                    seat: SeatId::PRIMARY,
                })
                .consumed
        );
        let translate = scene.tree.transform(scene.overlay).unwrap().translate;
        assert!((translate[0] - 80.0).abs() < 0.01);
        assert!(translate[1].abs() < 0.01);

        // Navigating back to source returns overlay over source slot.
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(
                        KeyCode::Arrow(NavDirection::Left),
                        Modifiers::default(),
                    ),
                    repeat: false,
                })
                .consumed
        );
        assert_eq!(scene.tree.transform(scene.overlay), None);

        // Escape cancels pick and hides/resets overlay.
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("cancelled", "sword".into());
        assert!(!scene.tree.is_painted(scene.overlay));
        assert_eq!(scene.tree.transform(scene.overlay), None);
    }

    #[test]
    fn modifier_intents_fire_quick_and_split_without_breaking_move_or_rmb_cancel() {
        let mut scene = Scene::new();
        let src_center = scene.center(scene.source);
        let dst_center = scene.center(scene.dest);
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Shift + primary click emits one-shot quick_transfer without entering drag.
        scene.set_modifiers(shift);
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        scene.assert_trigger("quick_moved", "sword".into());
        assert_eq!(scene.base.slot_transfer_picked_key(scene.id), None);
        assert!(!scene.tree.is_painted(scene.overlay));
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("quick")
        );
        let _ = scene.send(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: src_center,
            button: PointerButton::Primary,
        });
        assert!(scene.publish().is_empty());

        // Ctrl + primary click emits one-shot split_transfer.
        scene.set_modifiers(ctrl);
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        scene.assert_trigger("split_moved", "sword".into());
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("split")
        );
        let _ = scene.send(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: src_center,
            button: PointerButton::Primary,
        });

        // Alt + primary click on dest emits split_transfer for dest key.
        scene.set_modifiers(alt);
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: dst_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        scene.assert_trigger("split_moved", "shield".into());
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("split")
        );
        let _ = scene.send(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point: dst_center,
            button: PointerButton::Primary,
        });
        scene.set_modifiers(Modifiers::default());

        // Keyboard Shift+Enter emits quick_transfer; Ctrl+Space and Alt+Enter emit split_transfer.
        assert!(
            scene
                .tree
                .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.source)
        );
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, shift),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("quick_moved", "sword".into());
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("quick")
        );

        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Space, ctrl),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("split_moved", "sword".into());
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("split")
        );

        assert!(
            scene
                .tree
                .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.dest)
        );
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, alt),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("split_moved", "shield".into());

        // Unmodified keyboard pick-move-drop still emits classic { from, to } move transfer.
        assert!(
            scene
                .tree
                .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.source)
        );
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(
                        KeyCode::Arrow(NavDirection::Right),
                        Modifiers::default(),
                    ),
                    repeat: false,
                })
                .consumed
        );
        assert!(
            scene
                .send(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                    repeat: false,
                })
                .consumed
        );
        scene.assert_trigger("moved", transfer_obj("sword", "shield"));
        assert_eq!(
            scene.tree.state_attr(scene.root, "data-transfer-intent"),
            Some("move")
        );
    }

    #[test]
    fn rmb_cancel_requires_same_input_device_for_pointer_drags() {
        const MOUSE_A: InputDeviceId = InputDeviceId(1);
        const MOUSE_B: InputDeviceId = InputDeviceId(2);
        let mut scene = Scene::new();
        let src_center = scene.center(scene.source);

        assert!(
            scene
                .send_from_device(
                    MOUSE_A,
                    InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        point: src_center,
                        button: PointerButton::Primary,
                    },
                )
                .consumed
        );
        assert!(
            scene
                .send_from_device(
                    MOUSE_A,
                    InputEvent::PointerMove {
                        id: PointerId::Mouse,
                        point: [src_center[0] + 24.0, src_center[1]],
                        delta: [24.0, 0.0],
                    },
                )
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert_eq!(scene.base.slot_transfer_picked_key(scene.id), Some("sword"));
        assert!(scene.tree.is_painted(scene.overlay));

        // Another physical mouse on the same seat must NOT cancel device A's drag,
        // whether targeting a control or empty space.
        for point in [src_center, [260.0, 180.0]] {
            assert!(
                !scene
                    .send_from_device(
                        MOUSE_B,
                        InputEvent::PointerDown {
                            id: PointerId::Mouse,
                            point,
                            button: PointerButton::Secondary,
                        },
                    )
                    .consumed
            );
            assert!(scene.publish().is_empty());
            assert_eq!(scene.base.slot_transfer_picked_key(scene.id), Some("sword"));
            assert!(scene.tree.is_painted(scene.overlay));
        }

        // Device A's own secondary button cancels the active drag cleanly.
        assert!(
            scene
                .send_from_device(
                    MOUSE_A,
                    InputEvent::PointerDown {
                        id: PointerId::Mouse,
                        point: [260.0, 180.0],
                        button: PointerButton::Secondary,
                    },
                )
                .consumed
        );
        scene.assert_trigger("cancelled", "sword".into());
        assert_eq!(scene.base.slot_transfer_picked_key(scene.id), None);
        assert!(!scene.tree.is_painted(scene.overlay));
    }

    #[test]
    fn rmb_cancel_preempts_context_menu_on_same_secondary_pointer_down() {
        let source = r#"@fret(1)
action picked(String)
action cancelled(String)
export component Main() {
    col {
        slot_transfer &inventory {
            on pickup(key) => emit picked(key)
            on cancel(key) => emit cancelled(key)
            row {
                row &source(key: "source", item_key: "sword", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
                row &dest(key: "dest", item_key: "shield", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
            }
            frame &overlay(key: "overlay", w: 80px, h: 32px) @wire(headless::SlotTransfer::DragOverlay) as part drag_overlay
        }
        context_menu &context(key: "context") {
            row &worktop(key: "worktop", w: 140px, h: 28px) @wire(headless::ContextMenu::Trigger) as part trigger
            row &context_items(key: "context_items", w: 102px, h: 44px) @wire(headless::ContextMenu::Content) as part content {
                text("Sample", item_key: "sample", h: 26px) @wire(headless::ContextMenu::Item) as part item
            }
        }
    }
}
"#;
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
        tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
        base.sync_layout(&mut tree);
        let root = mount.root();
        let inv = mount.named_node("inventory").unwrap();
        let inv_id = base.control(inv).unwrap();
        let src = mount.named_node("source").unwrap();
        let worktop = mount.named_node("worktop").unwrap();
        let context_items = mount.named_node("context_items").unwrap();
        let worktop_bounds = tree.visual_bounds(worktop).unwrap();
        let worktop_center = [
            worktop_bounds.x + worktop_bounds.width * 0.5,
            worktop_bounds.y + worktop_bounds.height * 0.5,
        ];

        assert!(tree.set_focus_for_seat(root, SeatId::PRIMARY, src));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
                    repeat: false,
                },
                Default::default(),
            )
            .consumed
        );
        let _ = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        assert_eq!(base.slot_transfer_picked_key(inv_id), Some("sword"));

        // Right-clicking the context menu trigger cancels the active transfer without opening the menu.
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: worktop_center,
                    button: PointerButton::Secondary,
                },
                Default::default(),
            )
            .consumed
        );
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert!(matches!(
            actions.as_slice(),
            [UiAction::Trigger { action, .. }]
                if store.action_interner().resolve(*action) == Some("cancelled")
        ));
        assert_eq!(base.slot_transfer_picked_key(inv_id), None);
        assert!(tree.opening_id(context_items).is_none());
        assert!(
            tree.layer_command_context(context_items, SeatId::PRIMARY)
                .is_none()
        );

        // A subsequent right-click when idle opens the context menu normally.
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: worktop_center,
                    button: PointerButton::Secondary,
                },
                Default::default(),
            )
            .consumed
        );
        assert!(tree.opening_id(context_items).is_some());
        assert!(
            tree.layer_command_context(context_items, SeatId::PRIMARY)
                .is_some()
        );
    }

    #[test]
    fn drag_overlay_preserves_author_transform_across_drag_drop_and_cancel() {
        let mut scene = Scene::new();
        let src_center = scene.center(scene.source);
        let dst_center = scene.center(scene.dest);
        let authored = Transform2d {
            translate: [3.0, -4.0],
            scale: [1.05, 1.05],
            rotation: 0.25,
            ..Default::default()
        };
        scene
            .tree
            .node_mut(scene.overlay)
            .unwrap()
            .set_transform(authored)
            .unwrap();

        // Start drag and move by (+20, +10): authored translate/scale/rotation must all be preserved.
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        let mid = [src_center[0] + 20.0, src_center[1] + 10.0];
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: mid,
                    delta: [20.0, 10.0],
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        let during_mid = scene.tree.transform(scene.overlay).unwrap();
        assert!((during_mid.translate[0] - 23.0).abs() < 0.01);
        assert!((during_mid.translate[1] - 6.0).abs() < 0.01);
        assert_eq!(during_mid.scale, authored.scale);
        assert_eq!(during_mid.rotation, authored.rotation);

        // Move over dest (+80, 0): offset updates cleanly without accumulating prior offsets.
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: dst_center,
                    delta: [dst_center[0] - mid[0], dst_center[1] - mid[1]],
                })
                .consumed
        );
        let during_dest = scene.tree.transform(scene.overlay).unwrap();
        assert!((during_dest.translate[0] - 83.0).abs() < 0.01);
        assert!((during_dest.translate[1] - (-4.0)).abs() < 0.01);
        assert_eq!(during_dest.scale, authored.scale);
        assert_eq!(during_dest.rotation, authored.rotation);

        // Drop restores the exact authored transform instead of overwriting with default().
        assert!(
            scene
                .send(InputEvent::PointerUp {
                    id: PointerId::Mouse,
                    point: dst_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        scene.assert_trigger("moved", transfer_obj("sword", "shield"));
        let after_drop = scene.tree.transform(scene.overlay).unwrap();
        assert!((after_drop.translate[0] - authored.translate[0]).abs() < 0.01);
        assert!((after_drop.translate[1] - authored.translate[1]).abs() < 0.01);
        assert_eq!(after_drop.scale, authored.scale);
        assert_eq!(after_drop.rotation, authored.rotation);

        // Cancel with RMB also restores the exact authored transform.
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                })
                .consumed
        );
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [src_center[0] + 24.0, src_center[1]],
                    delta: [24.0, 0.0],
                })
                .consumed
        );
        scene.assert_trigger("picked", "sword".into());
        assert!(
            scene
                .send(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: [260.0, 180.0],
                    button: PointerButton::Secondary,
                })
                .consumed
        );
        scene.assert_trigger("cancelled", "sword".into());
        let after_cancel = scene.tree.transform(scene.overlay).unwrap();
        assert!((after_cancel.translate[0] - authored.translate[0]).abs() < 0.01);
        assert!((after_cancel.translate[1] - authored.translate[1]).abs() < 0.01);
        assert_eq!(after_cancel.scale, authored.scale);
        assert_eq!(after_cancel.rotation, authored.rotation);
    }

    #[test]
    fn drag_overlay_tracks_scrolled_container_and_post_layout_sync_without_drift() {
        let source = r#"@fret(1)
action picked(String)
action cancelled(String)
export component Main() {
    slot_transfer &inventory {
        on pickup(key) => emit picked(key)
        on cancel(key) => emit cancelled(key)
        scroll_view &viewport(axis: .y, w: 200px, h: 64px) {
            col(w: 160px) {
                frame(w: 160px, h: 60px)
                row(w: 160px, h: 32px) {
                    row &source(key: "source", item_key: "sword", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
                    row &dest(key: "dest", item_key: "shield", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
                }
                frame(w: 160px, h: 80px)
                frame &overlay(key: "overlay", w: 80px, h: 32px) @wire(headless::SlotTransfer::DragOverlay) as part drag_overlay
            }
        }
    }
}
"#;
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
        let viewport_metrics = ViewportMetrics::new([320.0, 240.0]);
        tree.layout(LayoutPass::new(viewport_metrics));
        base.sync_layout(&mut tree);

        let root = mount.root();
        let viewport = mount.named_node("viewport").unwrap();
        let src = mount.named_node("source").unwrap();
        let overlay = mount.named_node("overlay").unwrap();

        assert!(tree.set_scroll_offset(viewport, [0.0, 40.0]));
        let src_visual = tree.visual_bounds(src).unwrap();
        assert!((src_visual.x - 0.0).abs() < 0.01);
        assert!((src_visual.y - 20.0).abs() < 0.01);
        let src_center = [
            src_visual.x + src_visual.width * 0.5,
            src_visual.y + src_visual.height * 0.5,
        ];

        // Start pointer drag inside the scrolled viewport and move by (+20, +10).
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point: src_center,
                    button: PointerButton::Primary,
                },
                Default::default(),
            )
            .consumed
        );
        let mid = [src_center[0] + 20.0, src_center[1] + 10.0];
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: mid,
                    delta: [20.0, 10.0],
                },
                Default::default(),
            )
            .consumed
        );
        let _ = store.publish_frame(&mut tree, [&mut mount]).unwrap();

        // After overlay unhides from Display::None and gets laid out at a non-zero local Y,
        // post-layout sync snaps its visual position directly to (20, 30) with zero drift.
        tree.layout(LayoutPass::new(viewport_metrics));
        base.advance(&mut tree, &mut store, 1, Duration::from_millis(16));
        let overlay_visual = tree.visual_bounds(overlay).unwrap();
        assert!((overlay_visual.x - 20.0).abs() < 0.01);
        assert!((overlay_visual.y - 30.0).abs() < 0.01);

        // Further scrolling while dragging keeps the overlay pinned to the cursor on screen.
        assert!(tree.set_scroll_offset(viewport, [0.0, 50.0]));
        base.advance(&mut tree, &mut store, 2, Duration::from_millis(16));
        let overlay_after_scroll = tree.visual_bounds(overlay).unwrap();
        assert!((overlay_after_scroll.x - 20.0).abs() < 0.01);
        assert!((overlay_after_scroll.y - 30.0).abs() < 0.01);
    }
}
