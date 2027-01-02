use crate::controls::ControlAdmission;
use fret_core::{
    ChangeReason, ChangeSource, EditPhase, InputEvent, InputRoutePolicy, NodeId, PointerId, SeatId,
    TransactionId, UiTree,
    behaviors::{DismissReason, Interaction},
    input::{
        ArenaCandidateId, DispatchOptions, EventKind, GestureAdmissionError, GestureEvents,
        GestureId, GestureSpec, HitFilter, InputContext, InputDeviceId, InputOrigin, InputResponse,
        InputRoutingVerdict, InputSample, KeyCode, Modifiers, OwnerStamp, PointerButton,
        PointerCapture, PointerSequenceKey,
    },
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags},
};
use fret_data::{DataStore, UiValue};
use fret_render::Rect;

use super::{BaseRuntime, PointerContact, drag_number::NumberTextOutcome, form::PinPasteSnapshot};
use crate::{
    ControlId, ControlKind, DraftPhase, EditKey, EditOrigin, EditProposal, EffectOp,
    controls::{Behavior, tabs},
    registry::{CLOSE, INPUT, TAB},
};

/// One host-supplied operation on a control in a presenting surface.
#[derive(Debug)]
pub struct ControlInput {
    target: NodeId,
    source: ChangeSource,
    seat: SeatId,
    event: ControlEvent,
}

impl ControlInput {
    /// Routes an event with its source and owning seat.
    pub fn new(target: NodeId, source: ChangeSource, seat: SeatId, event: ControlEvent) -> Self {
        Self {
            target,
            source,
            seat,
            event,
        }
    }

    /// Node receiving the operation, such as a control root or authored part.
    pub fn target(&self) -> NodeId {
        self.target
    }

    /// Source to attribute to any resulting value change.
    pub fn source(&self) -> ChangeSource {
        self.source
    }

    /// Seat supplying the operation and owning any resulting edit.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Operation to route to the target's controller.
    pub fn event(&self) -> &ControlEvent {
        &self.event
    }

    /// Returns the target, source, seat and event without cloning.
    pub fn into_parts(self) -> (NodeId, ChangeSource, SeatId, ControlEvent) {
        let Self {
            target,
            source,
            seat,
            event,
        } = self;
        (target, source, seat, event)
    }
}

/// Host-neutral operations for a routed control, including synthetic or accessibility input.
#[derive(Debug)]
pub enum ControlEvent {
    /// Invoke the target's activation behavior.
    Activate,
    /// Start an edit from the current accepted value.
    Begin,
    /// Stage a proposed value in a draft without submitting it.
    Preview(UiValue),
    /// Submit a value for settlement, beginning an edit if necessary.
    Commit(UiValue),
    /// Cancel the active edit belonging to this seat.
    Cancel,
}

/// Result of routing an accessibility action through the controller runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SemanticDispatch {
    /// Whether the controller handled the action, even when it produced no edit.
    pub handled: bool,
    /// Edit associated with the action, if one was created or updated.
    pub edit_key: Option<EditKey>,
    /// Whether activation was consumed and should stop propagating.
    pub consumed_activate: bool,
}

impl SemanticDispatch {
    fn from_edit(edit_key: Option<EditKey>) -> Self {
        Self {
            handled: edit_key.is_some(),
            edit_key,
            consumed_activate: false,
        }
    }
}

fn input_device(
    device: Option<InputDeviceId>,
    sequence: Option<PointerSequenceKey>,
) -> InputDeviceId {
    sequence
        .map(|key| key.device)
        .or(device)
        .unwrap_or_default()
}

/// State Base needs from immediately before a host dispatches an input event.
#[derive(Debug, Clone, Copy)]
pub struct ControlInputSnapshot {
    seat: SeatId,
    focus: Option<NodeId>,
    pin_paste: Option<PinPasteSnapshot>,
    editor_at_start: bool,
    composing: bool,
    ime_commit: bool,
    capture: Option<PointerCapture>,
    press_modifiers: Option<Modifiers>,
    capture_token: Option<TransactionId>,
    gesture: Option<GestureId>,
    action_start: usize,
    physical_pointer: bool,
    pointer_device: InputDeviceId,
    pointer_sequence: Option<PointerSequenceKey>,
}

impl ControlInputSnapshot {
    /// Reuses the captured seat and device with the surface and filter used during dispatch.
    pub fn context<'a>(
        self,
        surface: NodeId,
        hit_filter: Option<&'a HitFilter<'a>>,
    ) -> InputContext<'a> {
        InputContext::new(surface, self.seat, self.pointer_device).with_hit_filter(hit_filter)
    }
}

pub(super) struct RoutedInput<'a> {
    pub tree: &'a mut UiTree,
    pub store: &'a mut DataStore,
    pub surface: NodeId,
    pub event: &'a InputEvent,
    pub seat: SeatId,
    pub before: Option<NodeId>,
    pub target: Option<NodeId>,
    pub editor_at_start: bool,
    pub composing: bool,
    pub ime_commit: bool,
    pub confirmed_field_edit: bool,
    pub capture_before: Option<PointerCapture>,
    press_modifiers: Option<Modifiers>,
    pub capture_token_before: Option<TransactionId>,
    pub gesture_before: Option<GestureId>,
    pub hit_filter: Option<&'a HitFilter<'a>>,
    pub defer_dismissals: bool,
    pub physical_pointer: bool,
    pub pointer_device: InputDeviceId,
    pub cleanup_only: bool,
}

impl<'a> RoutedInput<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_snapshot(
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
        context: InputContext<'a>,
        event: &'a InputEvent,
        snapshot: ControlInputSnapshot,
        target: Option<NodeId>,
        confirmed_field_edit: bool,
        defer_dismissals: bool,
        cleanup_only: bool,
    ) -> Self {
        Self {
            tree,
            store,
            surface: context.surface(),
            event,
            seat: context.seat(),
            before: snapshot.focus,
            target,
            editor_at_start: snapshot.editor_at_start,
            composing: snapshot.composing,
            ime_commit: snapshot.ime_commit,
            confirmed_field_edit,
            capture_before: snapshot.capture,
            press_modifiers: snapshot.press_modifiers,
            capture_token_before: snapshot.capture_token,
            gesture_before: snapshot.gesture,
            hit_filter: context.hit_filter(),
            defer_dismissals,
            physical_pointer: snapshot.physical_pointer,
            pointer_device: context.device(),
            cleanup_only,
        }
    }

    pub fn context(&self) -> InputContext<'a> {
        InputContext::new(self.surface, self.seat, self.pointer_device)
            .with_hit_filter(self.hit_filter)
    }

    pub fn hit_at(&self, point: [f32; 2]) -> Option<NodeId> {
        self.context().hit_at(self.tree, point)
    }

    pub fn modifiers(&self) -> Modifiers {
        self.press_modifiers
            .unwrap_or_else(|| self.context().modifiers(self.tree, self.event))
    }

    pub fn key(&self) -> Option<KeyCode> {
        match self.event {
            InputEvent::KeyDown { stroke, .. } => Some(stroke.key.clone()),
            InputEvent::Navigate { direction, .. } => Some(KeyCode::Arrow(*direction)),
            _ => None,
        }
    }

    pub fn source(&self) -> ChangeSource {
        input_source(self.tree, self.seat, self.event)
    }

    pub fn pointer_contact(&self) -> Option<PointerContact> {
        Some((self.pointer_device, self.event.pointer_id()?))
    }
}

pub(super) fn input_source(tree: &UiTree, seat: SeatId, event: &InputEvent) -> ChangeSource {
    match event {
        InputEvent::TextCommit(_) | InputEvent::ImePreedit { .. } => ChangeSource::Keyboard,
        _ => event.pointer_id().map_or_else(
            || tree.active_input_device_for_seat(seat).source(),
            PointerId::source,
        ),
    }
}

#[derive(Debug, Default)]
pub(super) struct SeatScopes {
    boundaries: rustc_hash::FxHashSet<NodeId>,
    claims: rustc_hash::FxHashMap<SeatId, (fret_core::OccupantId, fret_core::SeatStamp)>,
}

impl Behavior {
    fn route_leaf(runtime: &mut BaseRuntime, id: ControlId, input: &mut RoutedInput<'_>) -> bool {
        match runtime.controls[id].behavior {
            Behavior::Carousel(_) => super::carousel::Carousel::route(runtime, id, input),
            Behavior::Typewriter(_) => super::typewriter::Typewriter::route(runtime, id, input),
            Behavior::SlotTransfer(_) => {
                super::slot_transfer::SlotTransfer::route(runtime, id, input)
            }
            Behavior::Sortable(_) => super::sortable::Sortable::route(runtime, id, input),
            Behavior::InputCapture(_) => {
                super::input_capture::InputCapture::route(runtime, id, input)
            }
            Behavior::Toggle(_)
            | Behavior::Tabs(_)
            | Behavior::DragNumber(_)
            | Behavior::Choices(_)
            | Behavior::Form(_)
            | Behavior::Rating(_)
            | Behavior::Range(_)
            | Behavior::Collection(_)
            | Behavior::Disclosure(_)
            | Behavior::Menus(_)
            | Behavior::Layers(_)
            | Behavior::Feedback(_)
            | Behavior::TreeView(_) => false,
        }
    }
}

impl BaseRuntime {
    pub(super) fn retire_seat_scopes(
        &mut self,
        tree: &mut UiTree,
        instance: fret_data::patch::InstanceId,
    ) {
        self.seat_scopes.remove(&instance);
        self.arbitrate_seat_scopes(tree);
    }

    pub(super) fn sync_seat_scopes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        delta: &fret_data::patch::MountDelta,
        spawned: &[NodeId],
    ) {
        let instance = mount.root_instance();
        let root = mount.root();
        if root == NodeId::default() {
            self.seat_scopes.remove(&instance);
        } else {
            let mut changed = !delta.removed.is_empty()
                || !spawned.is_empty()
                || !delta.props_changed.is_empty()
                || !delta.sessions_reset.is_empty();
            if let Some(scopes) = self.seat_scopes.get_mut(&instance) {
                for node in &delta.removed {
                    scopes.boundaries.remove(node);
                }
            }
            for node in std::iter::once(root).chain(
                spawned
                    .iter()
                    .chain(&delta.props_changed)
                    .chain(&delta.sessions_reset)
                    .copied(),
            ) {
                if let Some(role) = mount.input_seat_role(node)
                    && (node == root
                        || tree
                            .parent(node)
                            .and_then(|parent| mount.input_seat_role(parent))
                            != Some(role))
                {
                    changed |= self
                        .seat_scopes
                        .entry(instance)
                        .or_default()
                        .boundaries
                        .insert(node);
                } else if let Some(scopes) = self.seat_scopes.get_mut(&instance) {
                    changed |= scopes.boundaries.remove(&node);
                }
            }
            if let Some(scopes) = self.seat_scopes.get_mut(&instance) {
                scopes.claims.clear();
                for &node in &scopes.boundaries {
                    let Some(seat) = mount.live_input_scope_seat(tree, store, node) else {
                        continue;
                    };
                    let Some(occupant) = tree.occupant_id(node) else {
                        continue;
                    };
                    let claim = scopes
                        .claims
                        .entry(seat)
                        .or_insert((occupant, tree.seat_stamp(seat)));
                    if (node != root, node) < (claim.0.node() != root, claim.0.node()) {
                        claim.0 = occupant;
                    }
                }
                if scopes.boundaries.is_empty() {
                    self.seat_scopes.remove(&instance);
                }
            }
            if !changed
                && self.owned_seat_scopes.iter().all(|(&seat, &occupant)| {
                    occupant.is_live_in(tree)
                        && tree.interaction_mount_live(occupant.node())
                        && tree.seat_default_scope(seat) == Some(occupant.node())
                })
                && self.seat_scopes.values().all(|scopes| {
                    scopes.claims.iter().all(|(&seat, &(occupant, stamp))| {
                        !tree.is_seat_stamp_live(stamp)
                            || !occupant.is_live_in(tree)
                            || !tree.interaction_mount_live(occupant.node())
                            || self.owned_seat_scopes.contains_key(&seat)
                    })
                })
            {
                return;
            }
        }
        self.arbitrate_seat_scopes(tree);
    }

    fn arbitrate_seat_scopes(&mut self, tree: &mut UiTree) {
        if self.seat_scopes.is_empty() && self.owned_seat_scopes.is_empty() {
            return;
        }
        let mut candidates = std::mem::take(&mut self.scratch.seat_scope_candidates);
        candidates.clear();
        for scopes in self.seat_scopes.values() {
            for (&seat, &(occupant, stamp)) in &scopes.claims {
                if tree.is_seat_stamp_live(stamp)
                    && occupant.is_live_in(tree)
                    && tree.interaction_mount_live(occupant.node())
                {
                    let candidate = candidates.entry(seat).or_insert(occupant);
                    if self.owned_seat_scopes.get(&seat) == Some(&occupant)
                        || self.owned_seat_scopes.get(&seat) != Some(candidate)
                            && occupant.node() < candidate.node()
                    {
                        *candidate = occupant;
                    }
                }
            }
        }
        self.owned_seat_scopes.retain(|seat, occupant| {
            if candidates.get(seat) == Some(occupant)
                && tree.seat_default_scope(*seat) == Some(occupant.node())
            {
                return true;
            }
            if tree.seat_default_scope(*seat) == Some(occupant.node()) {
                tree.set_seat_default_scope(*seat, None);
            }
            false
        });
        for (seat, occupant) in candidates.drain() {
            if tree.seat_default_scope(seat).is_none()
                && tree.set_seat_default_scope(seat, Some(occupant.node()))
            {
                self.owned_seat_scopes.insert(seat, occupant);
            }
        }
        self.scratch.seat_scope_candidates = candidates;
    }

    /// Registers a control root or bound part during collection or while routing PointerDown.
    pub fn register_control_gesture(
        &self,
        tree: &mut UiTree,
        gesture: GestureId,
        control: ControlId,
        target: NodeId,
        spec: GestureSpec,
        immediate: bool,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        let state = self
            .state(control)
            .ok_or(GestureAdmissionError::Unavailable)?;
        if self.owner.is_none_or(|(owner, _)| owner != tree.id())
            || !(state.root == target
                || self
                    .part_owner(target)
                    .is_some_and(|owner| owner.control == control)
                || state.decorator_anchor == Some(target))
        {
            return Err(GestureAdmissionError::Unavailable);
        }
        let occupant = tree
            .occupant_epoch(target)
            .ok_or(GestureAdmissionError::Unavailable)?;
        tree.register_control_gesture_candidate(
            gesture,
            OwnerStamp {
                node: target,
                occupant,
                registration_gen: state.generation,
            },
            spec,
            immediate,
        )
    }

    /// Advances the shared arena once for a physical move and returns its ordered deliveries.
    pub fn advance_control_gestures(
        &self,
        tree: &mut UiTree,
        sequence: PointerSequenceKey,
        point: [f32; 2],
        time_ns: u64,
    ) -> GestureEvents {
        if self.owner.is_some_and(|(owner, _)| owner == tree.id()) {
            tree.advance_pointer_sequence(sequence, point, time_ns)
        } else {
            GestureEvents::new()
        }
    }

    /// Snapshots focus, capture, and editor state before dispatching real input on the default device.
    pub fn capture_input(&self, tree: &UiTree, event: &InputEvent) -> ControlInputSnapshot {
        self.capture_input_with_origin(tree, event, InputOrigin::Real)
    }

    /// Captures a native text event whose replacement is an IME transaction even when
    /// the protocol supplies no visible preedit before the atomic splice.
    pub fn capture_ime_input(&self, tree: &UiTree, event: &InputEvent) -> ControlInputSnapshot {
        let mut snapshot = self.capture_input_with_origin(tree, event, InputOrigin::Real);
        snapshot.ime_commit = true;
        snapshot
    }

    /// Captures the input origin for callers dispatching a classified sample through the tree.
    pub fn capture_input_with_origin(
        &self,
        tree: &UiTree,
        event: &InputEvent,
        origin: InputOrigin,
    ) -> ControlInputSnapshot {
        self.capture_input_for_device(tree, event, origin, InputDeviceId::DEFAULT)
    }

    /// Captures pre-dispatch state belonging to the event's physical pointer device.
    pub fn capture_input_for_device(
        &self,
        tree: &UiTree,
        event: &InputEvent,
        origin: InputOrigin,
        device: InputDeviceId,
    ) -> ControlInputSnapshot {
        self.capture_input_with_sequence(tree, event, origin, (Some(device), None))
    }

    /// Captures pre-dispatch state for staged input using the same credentials as
    /// [`Self::dispatch_core_input_for_pointer`]. The sequence supplies its own device.
    pub fn capture_input_with_sequence(
        &self,
        tree: &UiTree,
        event: &InputEvent,
        origin: InputOrigin,
        (device, sequence): (Option<InputDeviceId>, Option<PointerSequenceKey>),
    ) -> ControlInputSnapshot {
        let device = input_device(device, sequence);
        let seat = tree.seat_for_input(event, device);
        let focus = tree.focused_for_seat(seat);
        let capture = match *event {
            InputEvent::PointerDown { id, .. }
            | InputEvent::PointerUp { id, .. }
            | InputEvent::PointerMove { id, .. }
            | InputEvent::PointerCancel { id }
            | InputEvent::PointerLeave { id } => tree.pointer_capture_for_device(device, id),
            _ => None,
        };
        ControlInputSnapshot {
            seat,
            focus,
            pin_paste: self.capture_pin_paste(tree, event, focus),
            action_start: tree.pending_actions().len(),
            physical_pointer: origin == InputOrigin::Real,
            pointer_device: device,
            pointer_sequence: sequence,
            editor_at_start: matches!(event, InputEvent::KeyDown { .. })
                && focus
                    .and_then(|node| tree.text_edit(node))
                    .is_some_and(|edit| edit.selection() == (0..0)),
            composing: focus.is_some_and(|node| tree.marked_range_utf16(node).is_some()),
            ime_commit: matches!(event, InputEvent::TextCommit(_))
                && focus.is_some_and(|node| tree.text_commit_is_ime(node)),
            capture,
            press_modifiers: capture
                .filter(|_| matches!(event, InputEvent::PointerUp { .. }))
                .and_then(|capture| tree.pointer_press_modifiers_for_device(device, capture.id())),
            capture_token: capture
                .and_then(|capture| tree.controller_capture_token_for_device(device, capture.id())),
            gesture: capture.and_then(|capture| {
                tree.pointer_gesture_for_device(
                    tree.interaction_root(capture.target()),
                    device,
                    capture.id(),
                    capture.button(),
                )
            }),
        }
    }

    /// Routes a host-supplied operation through the surface and seat's control eligibility checks.
    ///
    /// Returns the affected edit key, if any. Some activations emit an action without an edit.
    pub fn handle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        input: ControlInput,
    ) -> Option<EditKey> {
        self.handle_with_reason(tree, store, surface, input, ChangeReason::Programmatic)
    }

    pub(super) fn handle_with_reason(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        input: ControlInput,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let modifiers = tree.input_modifiers_for_seat(surface, input.seat);
        self.handle_with_activation_detailed(
            tree,
            store,
            surface,
            input,
            reason,
            (false, modifiers),
        )
        .1
    }

    fn handle_with_activation_detailed(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        input: ControlInput,
        reason: ChangeReason,
        (enter, modifiers): (bool, Modifiers),
    ) -> (bool, Option<EditKey>) {
        if !self.owns(tree, store) {
            return (false, None);
        }
        let attached = if matches!(input.event, ControlEvent::Activate) {
            self.activate_attached_popover(
                tree,
                store,
                EditOrigin {
                    target: input.target,
                    surface,
                    seat: input.seat,
                    source: input.source,
                },
            )
        } else {
            None
        };
        let Some((id, target)) = self
            .text_field_at(tree, input.target)
            .map(|id| (id, input.target))
            .or_else(|| self.target(tree, input.target))
        else {
            return (attached.is_some(), attached);
        };
        // A native editor embedded in an option owns its own activation.
        if target != input.target
            && self
                .part_owner(target)
                .is_some_and(|part| part.part == super::collection::OPTION)
            && tree
                .text_edit(input.target)
                .is_some_and(|edit| edit.config().is_some())
        {
            return (attached.is_some(), attached);
        }
        let control = &self.controls[id];
        if matches!(input.event, ControlEvent::Cancel) {
            let Some(key) = control.edit_key().filter(|key| key.seat() == input.seat) else {
                return (false, None);
            };
            self.cancel_edit(tree, id, false, reason);
            if let Some(editor) = self.text_field_input(id) {
                let _ = tree.cancel_text_editing(editor);
            }
            self.project(tree, id);
            return (true, Some(key));
        }
        if let Behavior::Rating(rating) = &control.behavior {
            let next = match &input.event {
                ControlEvent::Activate => Some(rating.activate(control, None)),
                ControlEvent::Commit(value) => {
                    let Some(scalar) = crate::controls::props::scalar(value) else {
                        return (false, None);
                    };
                    Some(scalar)
                }
                _ => None,
            };
            if let Some(value) = next {
                let edit = self.commit_rating(
                    tree,
                    store,
                    id,
                    EditOrigin {
                        surface,
                        target: control.root,
                        seat: input.seat,
                        source: input.source,
                    },
                    value,
                    reason,
                );
                return (edit.is_some(), edit);
            }
        }
        if matches!(input.event, ControlEvent::Activate)
            && ControlAdmission::Routed(surface, input.seat).allows(
                tree,
                target,
                Interaction::Activate,
            )
            && !control
                .part(INPUT)
                .is_some_and(|node| tree.marked_range_utf16(node).is_some())
        {
            let seat = input.seat;
            let source = input.source;
            match control.behavior {
                Behavior::Tabs(_)
                    if self
                        .part_owner(target)
                        .is_some_and(|part| part.part == CLOSE) =>
                {
                    let edit = self.request_tab_close(tree, surface, id, target, seat, source);
                    return (edit.is_some(), edit);
                }
                Behavior::DragNumber(ref number) => {
                    let Some(part) = self.part_owner(target).map(|owner| owner.part) else {
                        return (false, None);
                    };
                    let Some(proposal) = number.button_step(control, part) else {
                        return (false, None);
                    };
                    let edit = self.commit_atomic_edit(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target,
                            surface,
                            seat,
                            source,
                        },
                        proposal,
                    );
                    return (edit.is_some(), edit);
                }
                Behavior::Choices(ref choices) => {
                    let button_active = choices.is_activatable_button()
                        && ControlAdmission::Routed(surface, seat).allows(
                            tree,
                            target,
                            Interaction::Edit,
                        );
                    let choice_edit =
                        self.activate_choices(tree, store, surface, id, target, seat, source);
                    let (wrapped_handled, wrapped_edit) = if button_active && attached.is_none() {
                        self.activate_wrapped_layer_part_detailed(
                            tree,
                            store,
                            EditOrigin {
                                target,
                                surface,
                                seat,
                                source,
                            },
                        )
                    } else {
                        (false, None)
                    };
                    let edit = wrapped_edit.or(choice_edit).or(attached);
                    return (wrapped_handled || edit.is_some(), edit);
                }
                Behavior::Form(_) => {
                    let edit = self.activate_form(tree, store, surface, id, target, seat, source);
                    return (edit.is_some(), edit);
                }
                Behavior::Collection(_) => {
                    let edit = self
                        .activate_collection(
                            tree,
                            store,
                            id,
                            EditOrigin {
                                target,
                                surface,
                                seat,
                                source,
                            },
                            false,
                            modifiers,
                        )
                        .edit_key;
                    return (edit.is_some(), edit);
                }
                Behavior::Disclosure(_) => {
                    let edit =
                        self.activate_disclosure(tree, store, surface, id, target, seat, source);
                    return (edit.is_some(), edit);
                }
                Behavior::Menus(_) => {
                    let edit =
                        self.activate_menus(tree, store, surface, id, target, seat, source, enter);
                    return (edit.is_some(), edit);
                }
                Behavior::Layers(_) => {
                    return self.activate_layers_detailed(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            surface,
                            target,
                            seat,
                            source,
                        },
                    );
                }
                Behavior::Feedback(_) => {
                    let edit =
                        self.activate_feedback(tree, store, surface, id, target, seat, source);
                    return (edit.is_some(), edit);
                }
                Behavior::Carousel(_) => {
                    let edit = super::carousel::Carousel::activate(
                        self,
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target,
                            surface,
                            seat,
                            source,
                        },
                    );
                    return (edit.is_some(), edit);
                }
                Behavior::TreeView(_) => {
                    let edit = self.activate_tree_view(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target,
                            surface,
                            seat,
                            source,
                        },
                        modifiers,
                    );
                    return (edit.is_some(), edit);
                }
                Behavior::Toggle(_)
                | Behavior::Tabs(_)
                | Behavior::Rating(_)
                | Behavior::Range(_)
                | Behavior::Typewriter(_)
                | Behavior::SlotTransfer(_)
                | Behavior::Sortable(_)
                | Behavior::InputCapture(_) => {}
            }
        }
        if attached.is_some() {
            return (true, attached);
        }
        let origin = EditOrigin {
            target,
            surface,
            seat: input.seat,
            source: input.source,
        };
        let value = match input.event {
            ControlEvent::Activate => {
                let Some(proposal) = control.behavior.activation(target, control.read_view())
                else {
                    return (false, None);
                };
                let edit = self.commit_atomic_edit(tree, store, id, origin, proposal);
                return (edit.is_some(), edit);
            }
            ControlEvent::Commit(value) => {
                let proposal = EditProposal::absolute(value, EditPhase::Commit, reason);
                let edit = self.commit_atomic_edit(tree, store, id, origin, proposal);
                return (edit.is_some(), edit);
            }
            ControlEvent::Preview(value) => {
                Some(if let Behavior::Rating(rating) = &control.behavior {
                    let Some(scalar) = crate::controls::props::scalar(&value) else {
                        return (false, None);
                    };
                    UiValue::F64(rating.user_value(control, scalar))
                } else {
                    value
                })
            }
            ControlEvent::Begin => None,
            ControlEvent::Cancel => return (false, None),
        };
        if !self.value_edit_allowed(tree, store, id, origin, value.as_ref()) {
            return (false, None);
        }
        let field_changed = self.field_proposal_changed(id, value.as_ref());
        let Some(key) = self.begin_edit(tree, id, origin, reason) else {
            return (false, None);
        };
        if field_changed {
            self.invalidate_field_validation(id);
        }
        self.start_host_edit(tree, store, id);
        if let Some(value) = value
            && self
                .preview_edit(
                    tree,
                    id,
                    EditProposal::absolute(value, EditPhase::Live, reason),
                )
                .is_none()
        {
            return (false, None);
        }
        self.project(tree, id);
        (true, Some(key))
    }

    pub(super) fn value_edit_allowed(
        &self,
        tree: &UiTree,
        store: &DataStore,
        id: ControlId,
        origin: EditOrigin,
        value: Option<&UiValue>,
    ) -> bool {
        let control = &self.controls[id];
        control.spec.value_port().is_some()
            && control.can_write(store)
            && !(control.spec.kind == ControlKind::PinInput
                && self.pin_input_has_private_editor(id))
            && (control.spec.kind != ControlKind::Field
                || (self.text_field_at(tree, origin.target) == Some(id)
                    && !tree
                        .semantic_flags(origin.target)
                        .contains(SemanticsFlags::SECRET)))
            && ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                origin.target,
                Interaction::Edit,
            )
            && control
                .part(INPUT)
                .is_none_or(|node| tree.marked_range_utf16(node).is_none())
            && value.is_none_or(|value| control.accepts_edit(value))
    }

    fn field_proposal_changed(&self, id: ControlId, value: Option<&UiValue>) -> bool {
        let control = &self.controls[id];
        control.spec.kind == ControlKind::Field
            && value.is_some_and(|value| {
                value
                    != control
                        .value_state
                        .logical_draft()
                        .unwrap_or_else(|| control.accepted_value())
            })
    }

    pub(super) fn commit_atomic_edit(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        proposal: EditProposal,
    ) -> Option<EditKey> {
        if !self.value_edit_allowed(tree, store, id, origin, Some(&proposal.value)) {
            return None;
        }
        if proposal.reason == ChangeReason::StepKey
            && matches!(self.controls[id].behavior, Behavior::DragNumber(_))
        {
            return self.commit_number_step(tree, store, id, origin, proposal);
        }
        self.commit_atomic_edit_with(tree, store, id, origin, proposal, |_, _, _, _| {})
    }

    /// Commits a caller-admitted edit with control-specific state registered before settlement.
    pub(super) fn commit_atomic_edit_with(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        mut proposal: EditProposal,
        prepare: impl FnOnce(&mut Self, &mut UiTree, EditKey, &UiValue),
    ) -> Option<EditKey> {
        let control = &self.controls[id];
        if control.accepted == UiValue::Null && control.port.writes_locally(store) {
            // A mounted nullable scalar has no numeric baseline for relative edits.
            proposal = EditProposal::absolute(proposal.value, proposal.phase, proposal.reason);
        }
        self.commit_atomic_edit_using(tree, id, origin, proposal, prepare, |runtime, tree, key| {
            runtime.submit(tree, store, key.control())
        })
    }

    pub(super) fn commit_atomic_edit_using(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
        mut proposal: EditProposal,
        prepare: impl FnOnce(&mut Self, &mut UiTree, EditKey, &UiValue),
        submit: impl FnOnce(&mut Self, &mut UiTree, EditKey) -> Option<EditKey>,
    ) -> Option<EditKey> {
        let field_changed = self.field_proposal_changed(id, Some(&proposal.value));
        let key = self.begin_edit(tree, id, origin, proposal.reason)?;
        prepare(self, tree, key, &proposal.value);
        if field_changed {
            self.invalidate_field_validation(id);
        }
        if proposal.reason == ChangeReason::Typing
            && self.controls[id]
                .draft
                .as_ref()
                .is_some_and(|draft| draft.reason == ChangeReason::ImeCommit)
        {
            proposal.reason = ChangeReason::ImeCommit;
        }
        let reason = proposal.reason;
        let result = self
            .preview_edit(tree, id, proposal)
            .and_then(|_| submit(self, tree, key));
        if result.is_none() && self.controls[id].edit_key() == Some(key) {
            self.settle_range_focus(tree, key, fret_data::frame::SettlementOutcome::Retired);
            self.cancel_edit(tree, id, false, reason);
            self.project(tree, id);
        }
        result
    }

    /// Routes input through the core before handling activation, roving focus and numeric edits.
    pub fn dispatch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_for_pointer(tree, store, surface, event, options, (None, None))
    }

    /// Routes an input through Core and Base with the adapter's physical device and
    /// optional press credential. A press credential supplies its own device.
    pub fn dispatch_for_pointer(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
        pointer: (Option<InputDeviceId>, Option<PointerSequenceKey>),
    ) -> InputResponse {
        let sample = event.into();
        let event = sample.event();
        let snapshot = self.capture_input_with_sequence(tree, event, sample.origin(), pointer);
        if sample.origin() != InputOrigin::TouchEmulated
            && let Some(response) =
                self.pre_dispatch(tree, store, surface, event, options, snapshot)
        {
            return response;
        }
        let mut response =
            self.dispatch_prepared_input(tree, store, surface, sample.clone(), options, snapshot);
        self.route_input_with_context(
            tree,
            store,
            snapshot.context(surface, options.hit_filter),
            event,
            snapshot,
            &mut response,
            false,
        );
        response
    }

    /// Dispatches Core input with Base's gesture candidates. Hosts can apply clipboard effects
    /// to the response before passing it to [`Self::route_host_input`].
    pub fn dispatch_core_input(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        surface: NodeId,
        sample: InputSample,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_core_input_for_pointer(tree, store, surface, sample, options, (None, None))
    }

    /// Dispatches native pointer input with the adapter's device and optional press credential.
    /// Capture the pre-dispatch state with [`Self::capture_input_with_sequence`] using the same
    /// device and press credential.
    pub fn dispatch_core_input_for_pointer(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        surface: NodeId,
        sample: InputSample,
        options: DispatchOptions<'_>,
        pointer: (Option<InputDeviceId>, Option<PointerSequenceKey>),
    ) -> InputResponse {
        let snapshot =
            self.capture_input_with_sequence(tree, sample.event(), sample.origin(), pointer);
        self.dispatch_captured_input(tree, store, surface, sample, options, snapshot)
    }

    /// Dispatches a sample with the same routing identity used by Base's pre-dispatch phase.
    pub fn dispatch_captured_input(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        surface: NodeId,
        sample: InputSample,
        options: DispatchOptions<'_>,
        snapshot: ControlInputSnapshot,
    ) -> InputResponse {
        if sample.origin() != InputOrigin::TouchEmulated {
            self.offer_number_wheel(
                tree,
                store,
                snapshot.context(surface, options.hit_filter),
                sample.event(),
            );
        }
        self.dispatch_prepared_input(tree, store, surface, sample, options, snapshot)
    }

    fn dispatch_prepared_input(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        surface: NodeId,
        mut sample: InputSample,
        options: DispatchOptions<'_>,
        snapshot: ControlInputSnapshot,
    ) -> InputResponse {
        let context = snapshot.context(surface, options.hit_filter);
        if self.owns(tree, store) {
            self.sample_floating_hover_time(tree);
        }
        if matches!(sample.event(), InputEvent::TextCommit(_))
            && self.owns(tree, store)
            && let Some(response) = self.filter_pin_input_sample(tree, context, &mut sample)
        {
            return response;
        }
        let collect_primary = matches!(
            sample.event(),
            InputEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        ) && self.owns(tree, store);
        let mut collect = |collector: &mut fret_core::input::GestureCollector<'_>| {
            self.collect_choice_gesture(collector, store);
            self.collect_slider_gesture(collector, store);
            if !snapshot.composing {
                self.collect_context_hold(collector, store);
            }
        };
        tree.dispatch_input_with_options(
            context,
            sample,
            options,
            collect_primary.then_some(&mut collect),
            snapshot.pointer_sequence,
        )
    }

    /// Prepares Base controllers for split dispatch, including offering a wheel candidate.
    /// When this returns a response, skip dispatch and [`Self::route_input`] for the event.
    pub fn pre_dispatch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        options: DispatchOptions<'_>,
        snapshot: ControlInputSnapshot,
    ) -> Option<InputResponse> {
        let response = self.prepare_input(tree, store, surface, event, options, snapshot);
        if response.is_none() {
            self.offer_number_wheel(
                tree,
                store,
                snapshot.context(surface, options.hit_filter),
                event,
            );
        }
        response
    }

    fn prepare_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        options: DispatchOptions<'_>,
        snapshot: ControlInputSnapshot,
    ) -> Option<InputResponse> {
        if !self.owns(tree, store) {
            return None;
        }
        self.retire_stale_edits(tree);
        let context = snapshot.context(surface, options.hit_filter);
        if matches!(event, InputEvent::PointerDown { .. })
            || matches!(event, InputEvent::PointerMove { id, .. }
                if tree.pointer_capture_for_device(context.device(), *id).is_some())
        {
            self.cancel_menu_alt(surface, context.seat());
        }
        if let Some(response) = super::input_capture::InputCapture::intercept_pre_dispatch(
            self,
            tree,
            store,
            context,
            event,
            snapshot.pointer_sequence,
        ) {
            return Some(response);
        }
        if !snapshot.composing
            && let Some(response) = self.route_menu_entry_key(tree, context, event)
        {
            return Some(response);
        }
        if matches!(
            event,
            InputEvent::TextCommit(_) | InputEvent::ImePreedit { .. }
        ) && let Some((id, node)) = snapshot.focus.and_then(|node| self.number_input(node))
            && self.controls[id].writable()
            && !self.controls[id].waiting_for_receipt()
            && !tree.is_text_editing(node)
            && tree.window_has_focus(surface)
            && tree.input_route_policy_for_seat(surface, snapshot.seat, node)
                != InputRoutePolicy::EngineOnly
            && ControlAdmission::Routed(surface, snapshot.seat).allows(
                tree,
                node,
                Interaction::Edit,
            )
        {
            tree.set_text_editing(node, true);
        }
        if matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Space)
            && let Some(node) = snapshot.focus
            && let Some((id, _)) = self.target(tree, node)
        {
            let now = crate::Typeahead::input_time(tree);
            let active = self
                .collection(id)
                .is_some_and(|collection| collection.typeahead_active(now))
                || self
                    .tree_view(id)
                    .is_some_and(|view| view.typeahead_active(now))
                || self.menu_typeahead_active(tree, snapshot.seat, node, now);
            tree.set_control_typeahead_space(node, active && !snapshot.composing);
        }
        if snapshot.composing
            && let InputEvent::PointerDown { point, .. } = *event
            && let Some((id, _)) = context
                .hit_at(tree, point)
                .and_then(|target| self.target(tree, target))
            && snapshot
                .focus
                .and_then(|node| self.number_input(node))
                .is_some_and(|(editor_id, _)| editor_id == id)
        {
            return Some(InputResponse::default().with(|response| {
                response.consumed = true;
                response.target = snapshot.focus;
                response.seat = context.seat();
                response.pointer_device = context.device();
                response.verdict = InputRoutingVerdict::Ime;
            }));
        }
        None
    }

    /// Handles the result of an event already dispatched through the tree by a host.
    /// Call this once per event using the snapshot from [`Self::capture_input`].
    #[allow(clippy::too_many_arguments)]
    pub fn route_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        response: &mut InputResponse,
    ) {
        self.route_input_with_context(
            tree,
            store,
            snapshot.context(surface, None),
            event,
            snapshot,
            response,
            false,
        );
    }

    /// Routes control input while leaving managed layer dismissal decisions to the host.
    /// Use [`Self::route_host_input_with_context`] when dispatch supplied a hit filter.
    #[allow(clippy::too_many_arguments)]
    pub fn route_host_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        response: &mut InputResponse,
    ) {
        self.route_host_input_with_context(
            tree,
            store,
            snapshot.context(surface, None),
            event,
            snapshot,
            response,
        );
    }

    /// Routes staged host input using the same surface and hit filter used for Core dispatch.
    pub fn route_host_input_with_context(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        response: &mut InputResponse,
    ) {
        self.route_input_with_context(tree, store, context, event, snapshot, response, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn route_input_with_context(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        response: &mut InputResponse,
        defer_dismissals: bool,
    ) {
        if response.suppressed || !self.owns(tree, store) {
            return;
        }
        let surface = context.surface();
        let seat = context.seat();
        self.route_radial_trigger_sample(tree, store, surface, event, response);
        if matches!(event, InputEvent::WindowFocus(false)) && !tree.window_has_focus(surface) {
            self.cleanup_number_surface(tree, store, surface);
            self.tabs.cleanup_surface(tree, &mut self.controls, surface);
            self.cleanup_menu_surface(tree, surface);
        }
        let pen_pointer = match event {
            InputEvent::Pen(pen) => Some(pen.pointer_event()),
            _ => None,
        };
        let rating_event = pen_pointer.as_ref().unwrap_or(event);
        self.route_rating_hover(tree, store, context, rating_event);
        if event.scroll_delta().is_some()
            && let Some(target) = tree.take_number_wheel_sample(surface)
        {
            self.commit_number_wheel(tree, store, surface, seat, event, target);
            return;
        }
        if response.ime_owned {
            self.project_focused_pin_slots(tree, seat, snapshot.focus);
            if let Some(node) = snapshot.focus
                && tree.marked_range_utf16(node).is_none()
                && let Some(id) = self.part_owner(node).map(|owner| owner.control)
            {
                let escape = matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape);
                if escape || matches!(event, InputEvent::Cancel { .. }) {
                    self.sync_collection_editor_text(tree, id, node);
                }
                if escape && self.number_input(node).is_some() {
                    self.project(tree, id);
                }
                if snapshot.composing && !matches!(event, InputEvent::TextCommit(_)) {
                    self.queue_collection_ime_announcement(tree, id, node);
                }
            }
            return;
        }
        let gamepad_axis_for_ui = matches!(event, InputEvent::GamepadAxis { .. })
            && tree.window_has_focus(surface)
            && tree.input_route_policy_for_seat(surface, seat, snapshot.focus.unwrap_or(surface))
                != InputRoutePolicy::EngineOnly;
        let control_owned = match response.verdict {
            InputRoutingVerdict::ControlDefault | InputRoutingVerdict::ConsumedByUi => true,
            InputRoutingVerdict::PassToEngine if gamepad_axis_for_ui => true,
            InputRoutingVerdict::Capture => matches!(
                event,
                InputEvent::PointerMove { .. } | InputEvent::PointerUp { .. }
            ),
            InputRoutingVerdict::Ime => matches!(
                event,
                InputEvent::TextCommit(_) | InputEvent::ImePreedit { .. }
            ),
            InputRoutingVerdict::PassToEngine
            | InputRoutingVerdict::CleanupOnly
            | InputRoutingVerdict::Command
            | InputRoutingVerdict::ChordPrefix => false,
        };
        if !control_owned {
            let (cleaned, rmb_cancel) =
                self.cleanup_routed_input(tree, store, context, event, snapshot, defer_dismissals);
            if rmb_cancel {
                let _ = tree.take_matching_dismiss_attempts(|attempt| {
                    attempt.surface == surface
                        && attempt.seat == seat
                        && attempt.reason == DismissReason::PointerDownOutside
                });
            }
            response.consumed |=
                (cleaned && response.verdict == InputRoutingVerdict::CleanupOnly) || rmb_cancel;
            if let Some(lock) = tree.take_pointer_lock_request() {
                response.pointer_lock = Some(lock);
            }
            return;
        }
        self.hover_switch_menu(tree, store, context, event);
        if matches!(event, InputEvent::PointerUp { .. }) {
            self.emit_tree_drop(tree, surface, seat, snapshot.action_start);
        }
        let source = input_source(tree, seat, event);
        let confirm = matches!(event, InputEvent::KeyDown { stroke, repeat: false } if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter) && !stroke.modifiers.shortcut());
        let escape = matches!(event, InputEvent::Cancel { .. })
            || matches!(event, InputEvent::KeyDown { stroke, repeat: false } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut());
        let confirmed_field_edit = self.route_number_editor_input(
            tree, store, surface, seat, event, snapshot, confirm, escape, response,
        );
        let target = response
            .target
            .or_else(|| gamepad_axis_for_ui.then_some(snapshot.focus).flatten());
        let mut input = RoutedInput::from_snapshot(
            tree,
            store,
            context,
            event,
            snapshot,
            target,
            confirmed_field_edit,
            defer_dismissals,
            false,
        );
        let transfer_priority = !self.active.picked_transfers.is_empty()
            && matches!(
                event,
                InputEvent::PointerDown {
                    button: PointerButton::Secondary,
                    ..
                }
            )
            && super::slot_transfer::SlotTransfer::cleanup(self, &mut input);
        if transfer_priority {
            let _ = input.tree.take_matching_dismiss_attempts(|attempt| {
                attempt.surface == surface
                    && attempt.seat == seat
                    && attempt.reason == DismissReason::PointerDownOutside
            });
            response.consumed = true;
            self.settle_logical_focus(input.tree);
            super::carousel::Carousel::refresh_timers(self, input.tree);
            if let Some(lock) = input.tree.take_pointer_lock_request() {
                response.pointer_lock = Some(lock);
            }
            return;
        }
        if let InputEvent::PointerDown {
            button: PointerButton::Secondary,
            point,
            ..
        } = event
            && snapshot.physical_pointer
            && snapshot.capture.is_none()
        {
            self.stage_popup_context(&mut input, *point);
        }
        if !defer_dismissals {
            response.consumed |= self.dismiss_secondary_pointer_down(&mut input);
        }
        response.consumed |= self.route_number_pointer(&mut input);
        let text_edit = self.route_text_field(&mut input, snapshot.pin_paste);
        input.confirmed_field_edit |= text_edit;
        let enter = self.collection_enter(&input);
        let allow_form = enter.is_none_or(|enter| enter.allows_form());
        let sortable_priority = super::sortable::Sortable::route_priority(self, &mut input);
        let rating_key = !sortable_priority && self.route_rating(&mut input, rating_event);
        let mut routed = sortable_priority
            | rating_key
            | text_edit
            | self.route_number_step_hold(&mut input)
            | self.route_tabs_input(&mut input)
            | self.route_number_key(&mut input)
            | (!sortable_priority && self.route_choices(&mut input));
        let form_submit =
            !rating_key && self.route_form(&mut input, snapshot.action_start, allow_form);
        routed |= form_submit
            | self.route_range(&mut input)
            | (!form_submit
                && match enter {
                    Some(enter) => self.execute_collection_enter(&mut input, enter),
                    None => self.route_collection(&mut input),
                })
            | self.route_disclosure(&mut input)
            | self.route_menus(&mut input);
        let (layer_routed, click_through_dismissed) = self.route_layers(&mut input);
        let escape_handled = response.consumed || routed || layer_routed;
        routed |= layer_routed
            | self.route_feedback(&mut input, escape_handled)
            | self.route_tree_view(&mut input)
            | (!sortable_priority && self.route_leaf(&mut input));
        let confirmed_field_edit = input.confirmed_field_edit;
        let modifiers = input.modifiers();
        response.consumed |= routed || click_through_dismissed;
        if gamepad_axis_for_ui && routed && response.verdict == InputRoutingVerdict::PassToEngine {
            response.verdict = InputRoutingVerdict::ControlDefault;
        }
        if !routed {
            response.consumed |=
                self.route_tabs_fallback_key(tree, store, surface, seat, source, event);
        }
        if !snapshot.composing
            && enter.is_none()
            && !confirmed_field_edit
            && !routed
            && let Some(target) = tree.input_activation()
            && !self.finish_palette_click(
                tree,
                crate::EditOrigin {
                    target,
                    surface,
                    seat,
                    source,
                },
            )
        {
            response.consumed |= self
                .handle_with_activation_detailed(
                    tree,
                    store,
                    surface,
                    ControlInput {
                        target,
                        source,
                        seat,
                        event: ControlEvent::Activate,
                    },
                    ChangeReason::Programmatic,
                    (confirm, modifiers),
                )
                .0;
        }
        if !defer_dismissals {
            response.consumed |= self.resolve_routed_dismissals(tree, store, surface, None);
        }
        self.settle_logical_focus(tree);
        super::carousel::Carousel::refresh_timers(self, tree);
        if let Some(lock) = tree.take_pointer_lock_request() {
            response.pointer_lock = Some(lock);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn route_number_editor_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        confirm: bool,
        escape: bool,
        response: &mut InputResponse,
    ) -> bool {
        let Some((id, node)) = snapshot.focus.and_then(|node| self.number_input(node)) else {
            return false;
        };
        let origin = EditOrigin {
            target: node,
            surface,
            seat,
            source: ChangeSource::Keyboard,
        };
        let blurred = tree.focused_for_seat(seat) != Some(node)
            || !tree.window_has_focus(tree.interaction_root(node));
        if blurred && self.number_text_pending(id, seat) {
            match self.update_number_text(tree, store, origin, true, ChangeReason::Blur) {
                Some(NumberTextOutcome::Rejected) => self.end_blurred_number_edit(tree, id, seat),
                None | Some(NumberTextOutcome::Cancelled) => {
                    self.cancel_edit(tree, id, false, ChangeReason::Blur);
                    self.project(tree, id);
                }
                Some(
                    NumberTextOutcome::Edited
                    | NumberTextOutcome::Committed
                    | NumberTextOutcome::AwaitingReceipt,
                ) => {}
            }
            false
        } else if !snapshot.composing
            && escape
            && self.controls[id]
                .edit_key()
                .is_some_and(|key| key.seat() == seat)
        {
            self.cancel_edit(tree, id, false, ChangeReason::Escape);
            self.project(tree, id);
            response.consumed = true;
            false
        } else if !snapshot.composing && confirm && seat == SeatId::PRIMARY {
            let confirmed = self
                .update_number_text(tree, store, origin, true, ChangeReason::Typing)
                .is_some();
            response.consumed |= confirmed;
            confirmed
        } else {
            if seat == SeatId::PRIMARY
                && tree.marked_range_utf16(node).is_none()
                && response.target == Some(node)
                && (matches!(event, InputEvent::TextCommit(_))
                    || (!snapshot.composing
                        && matches!(event, InputEvent::KeyDown { .. })
                        && tree.is_text_editing(node)))
            {
                let reason = if snapshot.ime_commit {
                    ChangeReason::ImeCommit
                } else {
                    ChangeReason::Typing
                };
                let _ = self.update_number_text(tree, store, origin, false, reason);
            }
            false
        }
    }

    fn dismiss_secondary_pointer_down(&mut self, input: &mut RoutedInput<'_>) -> bool {
        if !matches!(
            input.event,
            InputEvent::PointerDown {
                button: PointerButton::Secondary | PointerButton::Middle,
                ..
            }
        ) {
            return false;
        }
        let surface = input.surface;
        let seat = input.seat;
        let attempts = input.tree.take_matching_dismiss_attempts(|attempt| {
            attempt.surface == surface
                && attempt.seat == seat
                && attempt.reason == DismissReason::PointerDownOutside
                && self.part_owner(attempt.root).is_some_and(|owner| {
                    matches!(
                        self.controls[owner.control].behavior,
                        Behavior::Layers(_) | Behavior::Collection(_)
                    )
                })
        });
        let mut consumed = false;
        for attempt in attempts {
            consumed |= self.dismiss_attempt(input.tree, input.store, attempt);
        }
        consumed
    }

    fn route_tabs_fallback_key(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        source: ChangeSource,
        event: &InputEvent,
    ) -> bool {
        let Some(target) = tree.input_control_key() else {
            return false;
        };
        let key = match event {
            InputEvent::KeyDown { stroke, .. } => Some(stroke.key.clone()),
            InputEvent::Navigate { direction, .. } => Some(KeyCode::Arrow(*direction)),
            _ => None,
        };
        let Some(key) = key else {
            return false;
        };
        let Some((id, header)) = self.target(tree, target) else {
            return false;
        };
        let Behavior::Tabs(tabs) = &self.controls[id].behavior else {
            return false;
        };
        let Some(next) = tabs.navigate(tree, surface, seat, header, &key) else {
            return false;
        };
        let step = tabs::step(
            tabs,
            tabs::Event::Navigate(next),
            self.controls[id].read_view(),
        );
        let focused = matches!(step.effects.as_slice(), [EffectOp::Focus(node)] if tree.set_focus_for_seat(surface, seat, *node));
        if focused {
            if let Behavior::Tabs(tabs) = &mut self.controls[id].behavior {
                tabs.roving = step.changes;
            }
            self.project(tree, id);
            if let Some(proposal) = step.proposal {
                self.handle_with_reason(
                    tree,
                    store,
                    surface,
                    ControlInput {
                        target: next,
                        source,
                        seat,
                        event: ControlEvent::Commit(proposal.value),
                    },
                    proposal.reason,
                );
            }
        }
        true
    }

    pub(super) fn clear_rating_hover(&mut self, id: ControlId) -> bool {
        let Behavior::Rating(rating) = &mut self.controls[id].behavior else {
            return false;
        };
        rating.hover.clear();
        self.active.hovered_ratings.retain(|active| *active != id);
        rating.preview.take().is_some()
    }

    fn route_rating_hover(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
    ) {
        if let InputEvent::PointerMove { id: pointer, .. } = *event
            && let Some(hit) =
                tree.pointer_hit_in_for_device(context.surface(), context.device(), pointer)
            && let Some((id, _)) = self.target(tree, hit)
            && let control = &mut self.controls[id]
            && control.can_write(store)
            && let Behavior::Rating(rating) = &mut control.behavior
        {
            let contact = (context.device(), pointer);
            // Keep the most recently sampled contact last, including moves within one star.
            rating.hover.remove(contact);
            rating.hover.insert(tree, context.surface(), contact, ());
            if !self.active.hovered_ratings.contains(&id) {
                self.active.hovered_ratings.push(id);
            }
        }
        self.reconcile_rating_hover(tree);
    }

    pub(super) fn reconcile_rating_hover(&mut self, tree: &mut UiTree) {
        for index in (0..self.active.hovered_ratings.len()).rev() {
            let id = self.active.hovered_ratings[index];
            let control = &mut self.controls[id];
            let writable = control.writable();
            let Behavior::Rating(rating) = &mut control.behavior else {
                continue;
            };
            let mut preview = None;
            rating.hover.retain_live(tree, |entry, point| {
                let (device, pointer) = entry.contact;
                if !writable
                    || !tree.pointer_hovers_for_device(device, pointer, control.root)
                    || !ControlAdmission::Routed(entry.surface.node(), entry.seat.seat).allows(
                        tree,
                        control.root,
                        Interaction::Edit,
                    )
                {
                    return false;
                }
                let Some(hit) = rating.domain.hit(tree, control.root, &control.parts, point) else {
                    return false;
                };
                preview = Some(hit);
                true
            });
            if rating.hover.is_empty() {
                self.active.hovered_ratings.swap_remove(index);
            }
            if rating.preview != preview {
                rating.preview = preview;
                self.project(tree, id);
            }
        }
    }

    fn commit_rating(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        next: f64,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        if self.clear_rating_hover(id) {
            self.project(tree, id);
        }
        let control = &self.controls[id];
        let Behavior::Rating(rating) = &control.behavior else {
            return None;
        };
        let value = UiValue::F64(rating.user_value(control, next));
        control.admit_discrete(store, &value, |value| rating.value(value))?;
        self.commit_atomic_edit(
            tree,
            store,
            id,
            origin,
            EditProposal::absolute(value, EditPhase::Commit, reason),
        )
    }

    fn route_rating(&mut self, input: &mut RoutedInput<'_>, event: &InputEvent) -> bool {
        let tree = &*input.tree;
        let Some((id, _)) = tree
            .input_control_key()
            .or(tree.input_activation())
            .and_then(|node| self.target(tree, node))
        else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Rating(rating) = &control.behavior else {
            return false;
        };
        if input.composing || !control.can_write(input.store) {
            return false;
        }
        let (value, reason) = match event {
            InputEvent::PointerUp {
                point,
                button: PointerButton::Primary,
                ..
            } if tree.input_activation().is_some() => {
                let Some(hit) = rating
                    .domain
                    .hit(tree, control.root, control.parts(), *point)
                else {
                    return true;
                };
                (
                    rating.activate(control, Some(hit)),
                    ChangeReason::TriggerToggle,
                )
            }
            InputEvent::KeyDown {
                stroke,
                repeat: true,
            } if matches!(
                stroke.key,
                KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter
            ) =>
            {
                return true;
            }
            _ => {
                let Some(value) = input.key().and_then(|key| rating.key(tree, control, key)) else {
                    return false;
                };
                (value, ChangeReason::StepKey)
            }
        };
        let origin = EditOrigin {
            surface: input.surface,
            target: control.root,
            seat: input.seat,
            source: input.source(),
        };
        self.commit_rating(input.tree, input.store, id, origin, value, reason);
        true
    }

    fn route_leaf(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let Some((id, _)) = input
            .tree
            .input_control_key()
            .and_then(|target| self.target(input.tree, target))
            .or_else(|| {
                input
                    .target
                    .or(input.before)
                    .and_then(|target| self.target(input.tree, target))
            })
        else {
            return false;
        };
        Behavior::route_leaf(self, id, input)
    }

    fn cleanup_routed_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
        snapshot: ControlInputSnapshot,
        defer_dismissals: bool,
    ) -> (bool, bool) {
        let surface = context.surface();
        self.cancel_lost_scrubs(tree, store, event);
        self.retire_stale_edits(tree);
        let window_blurred =
            matches!(event, InputEvent::WindowFocus(false)) && !tree.window_has_focus(surface);
        let mut input = RoutedInput::from_snapshot(
            tree,
            store,
            context,
            event,
            snapshot,
            None,
            false,
            defer_dismissals || !window_blurred,
            true,
        );
        self.cleanup_range_drags(&mut input);
        let mut consumed =
            self.cleanup_choices(&mut input) | self.route_number_step_hold(&mut input);
        let slot_transfer_cleaned = super::slot_transfer::SlotTransfer::cleanup(self, &mut input);
        consumed |= slot_transfer_cleaned;
        let transfer_rmb_cancelled = slot_transfer_cleaned
            && matches!(
                event,
                InputEvent::PointerDown {
                    button: PointerButton::Secondary,
                    ..
                }
            );
        consumed |= super::sortable::Sortable::cleanup(self, &mut input);
        self.cleanup_tab_presses(&mut input);
        if matches!(
            event,
            InputEvent::PointerMove { .. } | InputEvent::PointerDown { .. }
        ) {
            self.cleanup_toast_hover(&mut input);
        }
        if matches!(event, InputEvent::PointerMove { .. }) {
            self.route_layers(&mut input);
        }
        if matches!(
            event,
            InputEvent::WindowFocus(_)
                | InputEvent::PointerCancel { .. }
                | InputEvent::PointerLeave { .. }
        ) {
            self.hover_switch_menu(input.tree, input.store, context, event);
            if window_blurred
                && let Some(node) = input
                    .before
                    .filter(|&node| input.tree.interaction_root(node) == surface)
                && let Some(id) = self
                    .number_input(node)
                    .map(|(id, _)| id)
                    .or_else(|| self.text_field_at(input.tree, node))
                && let Some(draft) = self.controls[id].draft.as_ref()
                && draft.key.seat() == snapshot.seat
                && draft.phase == DraftPhase::Editing
            {
                self.cancel_edit(input.tree, id, false, ChangeReason::Blur);
                self.project(input.tree, id);
            }
        }
        if matches!(
            event,
            InputEvent::WindowFocus(_)
                | InputEvent::PointerUp { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::PointerLeave { .. }
                | InputEvent::Cancel { .. }
        ) || matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut())
        {
            consumed |= self.route_menus(&mut input);
            let (layer_routed, click_through_dismissed) = self.route_layers(&mut input);
            consumed |= layer_routed || click_through_dismissed;
            self.route_feedback(&mut input, consumed);
            self.route_tree_view(&mut input);
            self.route_collection(&mut input);
        }
        if window_blurred && !defer_dismissals {
            consumed |= self.resolve_routed_dismissals(
                input.tree,
                input.store,
                surface,
                Some(DismissReason::Blur),
            );
        }
        if let Some(capture) = input.capture_before
            && let Some((id, _)) = self.target(input.tree, capture.target())
            && matches!(self.controls[id].behavior, Behavior::Carousel(_))
        {
            consumed |= super::carousel::Carousel::route(self, id, &mut input);
        }
        self.settle_logical_focus(input.tree);
        super::carousel::Carousel::refresh_timers(self, input.tree);
        self.project_focused_pin_slots(input.tree, snapshot.seat, snapshot.focus);
        (consumed, transfer_rmb_cancelled)
    }

    fn resolve_routed_dismissals(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        reason: Option<DismissReason>,
    ) -> bool {
        let attempts = tree.take_matching_dismiss_attempts(|attempt| {
            attempt.surface == surface
                && reason.is_none_or(|reason| attempt.reason == reason)
                && self.part_owner(attempt.root).is_some_and(|owner| {
                    match &self.controls[owner.control].behavior {
                        Behavior::Menus(_) => true,
                        Behavior::Collection(collection) => collection.is_controlled_open(),
                        Behavior::Toggle(_)
                        | Behavior::Tabs(_)
                        | Behavior::DragNumber(_)
                        | Behavior::Choices(_)
                        | Behavior::Form(_)
                        | Behavior::Rating(_)
                        | Behavior::Range(_)
                        | Behavior::Disclosure(_)
                        | Behavior::Layers(_)
                        | Behavior::Feedback(_)
                        | Behavior::TreeView(_)
                        | Behavior::Carousel(_)
                        | Behavior::Typewriter(_)
                        | Behavior::SlotTransfer(_)
                        | Behavior::Sortable(_)
                        | Behavior::InputCapture(_) => false,
                    }
                })
        });
        let mut consumed = false;
        for attempt in attempts {
            consumed |= self.dismiss_attempt(tree, store, attempt);
        }
        consumed
    }

    /// Whether a layer dismissal must be routed through its Base value port.
    pub fn manages_dismissal(&self, root: NodeId) -> bool {
        self.part_owner(root).is_some_and(|owner| {
            matches!(
                self.controls[owner.control].behavior,
                Behavior::Menus(_) | Behavior::Layers(_) | Behavior::Collection(_)
            )
        })
    }

    /// Processes a dismissal request dequeued by an embedding host.
    pub fn dismiss_attempt(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        attempt: fret_core::behaviors::DismissAttempt,
    ) -> bool {
        if !self.owns(tree, store) {
            return false;
        }
        let Some(owner) = self.part_owner(attempt.root) else {
            return false;
        };
        let handled = self.dismiss_menus(tree, store, owner.control, attempt)
            || self.dismiss_layers(tree, store, owner.control, attempt)
            || self.resolve_collection_dismissal(tree, store, attempt, true);
        self.resume_popup_contexts(tree, store);
        handled
    }

    /// Routes an accessibility request and returns its edit key, if any.
    ///
    /// Use [`Self::dispatch_semantic_detailed`] to observe handling without an edit.
    pub fn dispatch_semantic(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> Option<EditKey> {
        self.dispatch_semantic_detailed(tree, store, surface, seat, request)
            .edit_key
    }

    /// Validates the live semantic target and routes the action on the supplied surface and seat.
    ///
    /// Reports both the edit and whether the action was handled or consumed.
    pub fn dispatch_semantic_detailed(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> SemanticDispatch {
        self.dispatch_semantic_detailed_for_seat(tree, store, surface, seat, request)
    }

    /// Validates and routes an accessibility request for the supplied input seat.
    pub fn dispatch_semantic_detailed_for_seat(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> SemanticDispatch {
        let target = request.target();
        if !self.owns(tree, store)
            || request.semantics_id() != tree.semantics_id(target)
            || !tree.semantic_action_allowed_for_seat(surface, seat, target, request.action())
        {
            return SemanticDispatch::default();
        }
        if request.action() == SemanticsActions::SHOW_CONTEXT_MENU {
            return SemanticDispatch {
                handled: self.show_context_menu(tree, store, surface, seat, request),
                ..Default::default()
            };
        }
        if request.action() == SemanticsActions::ACTIVATE {
            tree.dismiss_tooltip_on_activation(surface, target);
        }
        if let Some((id, owner)) = self.target(tree, target) {
            let control = &self.controls[id];
            if let Behavior::DragNumber(number) = &control.behavior
                && number.scrub_active(control)
            {
                return SemanticDispatch {
                    consumed_activate: request.action() == SemanticsActions::ACTIVATE,
                    ..Default::default()
                };
            }
            match (request.action(), self.controls[id].spec.kind) {
                (SemanticsActions::FOCUS, ControlKind::Tabs)
                    if self.part_owner(target).is_some_and(|part| part.part == TAB)
                        && tree.focused_for_seat(seat) == Some(target)
                        && tree.focus_cause_for_seat(seat)
                            == Some(fret_core::behaviors::FocusCause::Accessibility) =>
                {
                    let edit_key = self.select_focused_tab(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target,
                            surface,
                            seat,
                            source: ChangeSource::Programmatic,
                        },
                        ChangeReason::TriggerToggle,
                    );
                    return SemanticDispatch {
                        handled: true,
                        edit_key,
                        ..Default::default()
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::Menu)
                    if self.menu_trigger(id) == Some(owner)
                        && self
                            .owned_menu_trigger_part(tree, id)
                            .is_some_and(|(_, wrapper)| wrapper == owner)
                        && ControlAdmission::Routed(surface, seat).allows(
                            tree,
                            owner,
                            Interaction::Activate,
                        ) =>
                {
                    let source = ChangeSource::Programmatic;
                    let click = tree.with_input_origin(surface, seat, |tree| {
                        tree.trigger_for_seat(owner, &EventKind::Click, source, seat)
                    });
                    let edit_key =
                        self.activate_menus(tree, store, surface, id, owner, seat, source, false);
                    return SemanticDispatch {
                        handled: click || edit_key.is_some(),
                        edit_key,
                        consumed_activate: true,
                    };
                }
                (
                    SemanticsActions::ACTIVATE,
                    ControlKind::MenuItemCheckbox | ControlKind::MenuItemRadio,
                ) if ControlAdmission::Routed(surface, seat).allows(
                    tree,
                    owner,
                    Interaction::Activate,
                ) =>
                {
                    let source = ChangeSource::Programmatic;
                    let click = tree.with_input_origin(surface, seat, |tree| {
                        tree.trigger_for_seat(owner, &EventKind::Click, source, seat)
                    });
                    let edit_key =
                        self.activate_menus(tree, store, surface, id, owner, seat, source, false);
                    return SemanticDispatch {
                        handled: click || edit_key.is_some(),
                        edit_key,
                        consumed_activate: true,
                    };
                }
                (
                    SemanticsActions::ACTIVATE,
                    ControlKind::Dialog
                    | ControlKind::AlertDialog
                    | ControlKind::Sheet
                    | ControlKind::Drawer,
                ) if self
                    .part_owner(owner)
                    .is_some_and(|part| super::layers::is_layer_close_part(part.part))
                    && ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        owner,
                        Interaction::Activate,
                    ) =>
                {
                    let source = ChangeSource::Programmatic;
                    let click_target = if target != owner
                        && super::layers::Layers::is_display_contents(tree, owner)
                    {
                        target
                    } else {
                        owner
                    };
                    let click = tree.with_input_origin(surface, seat, |tree| {
                        tree.trigger_for_seat(click_target, &EventKind::Click, source, seat)
                    });
                    let (activated, edit_key) = self.activate_layers_detailed(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target: owner,
                            surface,
                            seat,
                            source,
                        },
                    );
                    return SemanticDispatch {
                        handled: click || activated,
                        edit_key,
                        consumed_activate: true,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::Carousel)
                    if super::carousel::Carousel::activate_autoplay_toggle(
                        self,
                        tree,
                        id,
                        EditOrigin {
                            target: owner,
                            surface,
                            seat,
                            source: ChangeSource::Programmatic,
                        },
                    ) =>
                {
                    return SemanticDispatch {
                        handled: true,
                        consumed_activate: true,
                        edit_key: None,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::Typewriter) => {
                    let handled = super::typewriter::Typewriter::activate_semantic(
                        self, tree, id, surface, target, seat,
                    );
                    return SemanticDispatch {
                        handled,
                        edit_key: None,
                        consumed_activate: handled,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::InputCapture) => {
                    let handled = super::input_capture::InputCapture::arm_semantic(
                        self, tree, id, surface, seat,
                    );
                    return SemanticDispatch {
                        handled,
                        edit_key: None,
                        consumed_activate: handled,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::SlotTransfer) => {
                    let handled = super::slot_transfer::SlotTransfer::activate_semantic(
                        self, tree, id, surface, target, seat,
                    );
                    return SemanticDispatch {
                        handled,
                        edit_key: None,
                        consumed_activate: handled,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::Sortable) => {
                    let handled = super::sortable::Sortable::activate_semantic(
                        self, tree, id, surface, target, seat,
                    );
                    return SemanticDispatch {
                        handled,
                        edit_key: None,
                        consumed_activate: handled,
                    };
                }
                (SemanticsActions::ACTIVATE, ControlKind::Button | ControlKind::HoldButton)
                    if self.wrapped_sortable_handle_owner(tree, target).is_some() =>
                {
                    if let Some((sortable_id, _)) = self.wrapped_sortable_handle_owner(tree, target)
                        && self.is_wrapped_sortable_handle_target(tree, sortable_id, target)
                        && super::sortable::Sortable::activate_semantic(
                            self,
                            tree,
                            sortable_id,
                            surface,
                            target,
                            seat,
                        )
                    {
                        return SemanticDispatch {
                            handled: true,
                            edit_key: None,
                            consumed_activate: true,
                        };
                    }
                }
                (SemanticsActions::ACTIVATE, ControlKind::HoldButton) => {
                    let (handled, edit_key) = self.confirm_hold(
                        tree,
                        store,
                        id,
                        surface,
                        owner,
                        seat,
                        ChangeSource::Programmatic,
                    );
                    return SemanticDispatch {
                        handled,
                        edit_key,
                        consumed_activate: handled,
                    };
                }
                (SemanticsActions::ACTIVATE, _)
                    if self.collection(id).is_some()
                        && ControlAdmission::Routed(surface, seat).allows(
                            tree,
                            owner,
                            Interaction::Activate,
                        ) =>
                {
                    return self.activate_collection(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            target: owner,
                            surface,
                            seat,
                            source: ChangeSource::Programmatic,
                        },
                        true,
                        Modifiers::default(),
                    );
                }
                (SemanticsActions::EDIT_TEXT, _) => {
                    return SemanticDispatch {
                        handled: self.semantic_collection_edit(tree, surface, seat, id, target),
                        ..Default::default()
                    };
                }
                (SemanticsActions::EXPAND | SemanticsActions::COLLAPSE, ControlKind::TreeView) => {
                    return SemanticDispatch::from_edit(
                        self.semantic_tree_view(tree, store, surface, seat, request),
                    );
                }
                _ => {}
            }
        }
        let (handled, edit_key) =
            self.dispatch_semantic_edit_detailed(tree, store, surface, seat, request);
        SemanticDispatch {
            handled: handled || edit_key.is_some(),
            edit_key,
            consumed_activate: false,
        }
    }

    fn dispatch_semantic_edit_detailed(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> (bool, Option<EditKey>) {
        let target = request.target();
        let event = match request.action() {
            SemanticsActions::ACTIVATE | SemanticsActions::EXPAND | SemanticsActions::COLLAPSE => {
                ControlEvent::Activate
            }
            SemanticsActions::SET_VALUE
            | SemanticsActions::INCREMENT
            | SemanticsActions::DECREMENT => {
                let Some((id, _)) = self.target(tree, target) else {
                    return (false, None);
                };
                let control = &self.controls[id];
                if let Behavior::Rating(rating) = &control.behavior {
                    let operand = if request.action() == SemanticsActions::SET_VALUE {
                        request.numeric()
                    } else {
                        None
                    };
                    let Some(value) = rating
                        .numeric(control)
                        .action_value(request.action(), operand)
                    else {
                        return (false, None);
                    };
                    let edit = self.commit_rating(
                        tree,
                        store,
                        id,
                        EditOrigin {
                            surface,
                            target,
                            seat,
                            source: ChangeSource::Programmatic,
                        },
                        value,
                        ChangeReason::Programmatic,
                    );
                    return (edit.is_some(), edit);
                }
                match &control.behavior {
                    Behavior::DragNumber(number) if self.number_input(target).is_some() => {
                        let Some(proposal) = number.semantic_proposal(&control.accepted, request)
                        else {
                            return (false, None);
                        };
                        let origin = EditOrigin {
                            target,
                            surface,
                            seat,
                            source: ChangeSource::Programmatic,
                        };
                        if matches!(
                            request.action(),
                            SemanticsActions::INCREMENT | SemanticsActions::DECREMENT
                        ) {
                            if !self.value_edit_allowed(
                                tree,
                                store,
                                id,
                                origin,
                                Some(&proposal.value),
                            ) {
                                return (false, None);
                            }
                            let edit = self.commit_number_step(tree, store, id, origin, proposal);
                            return (edit.is_some(), edit);
                        }
                        let edit = self.commit_atomic_edit(tree, store, id, origin, proposal);
                        return (edit.is_some(), edit);
                    }
                    Behavior::Range(_) => {
                        let edit = self.semantic_range(tree, store, surface, seat, request);
                        return (edit.is_some(), edit);
                    }
                    Behavior::Toggle(_)
                    | Behavior::Tabs(_)
                    | Behavior::DragNumber(_)
                    | Behavior::Choices(_)
                    | Behavior::Form(_)
                    | Behavior::Rating(_)
                    | Behavior::Collection(_)
                    | Behavior::Disclosure(_)
                    | Behavior::Menus(_)
                    | Behavior::Layers(_)
                    | Behavior::Feedback(_)
                    | Behavior::TreeView(_)
                    | Behavior::Carousel(_)
                    | Behavior::Typewriter(_)
                    | Behavior::SlotTransfer(_)
                    | Behavior::Sortable(_)
                    | Behavior::InputCapture(_) => return (false, None),
                }
            }
            _ => return (false, None),
        };
        let modifiers = tree.input_modifiers_for_seat(surface, seat);
        self.handle_with_activation_detailed(
            tree,
            store,
            surface,
            ControlInput {
                target,
                source: ChangeSource::Programmatic,
                seat,
                event,
            },
            ChangeReason::Programmatic,
            (false, modifiers),
        )
    }

    pub(super) fn target(&self, tree: &UiTree, node: NodeId) -> Option<(ControlId, NodeId)> {
        for current in std::iter::successors(Some(node), |&node| tree.parent(node)) {
            if let Some(owner) = self.wrapped_menu_trigger_owner(tree, current) {
                return Some((owner, current));
            }
            if let Some(id) = self
                .control(current)
                .or_else(|| self.part_owner(current).map(|owner| owner.control))
            {
                let trigger = self.controls[id]
                    .part(crate::registry::TRIGGER)
                    .unwrap_or(self.controls[id].root);
                if trigger != current && self.wrapped_menu_trigger_owner(tree, trigger).is_some() {
                    continue;
                }
                return Some((id, current));
            }
        }
        None
    }

    pub(super) fn can_replace_rejected_draft(&self, id: ControlId, seat: SeatId) -> bool {
        let control = &self.controls[id];
        control.issue().is_some()
            && control.draft.as_ref().is_some_and(|draft| {
                draft.key.seat() == seat
                    && draft.phase == DraftPhase::Editing
                    && draft.scrub.is_none()
            })
    }
}

// Intersect a coalesced motion segment with a control's border box. Sampling
// inside the intersection lets the normal hit test check clips and overlays.
pub(super) fn pointer_segment_crossing(
    bounds: Rect,
    from: [f32; 2],
    to: [f32; 2],
) -> Option<(f32, [f32; 2])> {
    let mut enter = 0.0_f32;
    let mut exit = 1.0_f32;
    let delta = [to[0] - from[0], to[1] - from[1]];
    for (axis, start, end) in [
        (0, bounds.x, bounds.x + bounds.width),
        (1, bounds.y, bounds.y + bounds.height),
    ] {
        if delta[axis] == 0.0 {
            if !(start..=end).contains(&from[axis]) {
                return None;
            }
        } else {
            let a = (start - from[axis]) / delta[axis];
            let b = (end - from[axis]) / delta[axis];
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
        }
    }
    let fraction = (enter + exit) * 0.5;
    (enter < exit).then(|| {
        (
            enter,
            std::array::from_fn(|axis| from[axis] + fraction * delta[axis]),
        )
    })
}
