use crate::tree::NodeCapabilities as Caps;
use std::time::Duration;

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
    Capture, EventKind, GestureCollection, InputDeviceId, Modifiers, PointerButton, PointerId,
    Press, ScrollPhase, ScrollSample,
    arena::{
        ArenaCandidateId, GestureAdmissionError, GestureArena, GestureDelivery, GestureEvents,
        GestureId, GestureRegistration, GestureSpec, OwnerStamp, PointerSequenceKey, SequencePhase,
    },
    take_by,
};
use crate::{
    ActiveInputDevice, DirtyFlags, NodeId, SeatId, SeatStamp, UiTree, WakeDemand, WakeReason,
    behaviors::{Interaction, wake::ScopedWakeLease},
};

const CLICK_WINDOW: f64 = 0.5;
const TOUCH_HIGHLIGHT_DELAY_NS: u64 = 60_000_000;

#[derive(Debug, Default)]
pub(super) struct GestureClock {
    now: f64,
    frame_sample: f64,
    advanced_ns: u64,
    clicks: SmallVec<[Click; 4]>,
    modifiers: FxHashMap<(Option<NodeId>, SeatId), ModifierSnapshot>,
    inactive_windows: SmallVec<[NodeId; 2]>,
    touch_highlights: SmallVec<[TouchHighlight; 2]>,
    touch_pan_axes: SmallVec<[(GestureId, [bool; 2]); 2]>,
}

#[derive(Debug, Clone, Copy)]
struct ModifierSnapshot {
    seat: SeatStamp,
    device: InputDeviceId,
    modifiers: Modifiers,
}

#[derive(Debug)]
struct TouchHighlight {
    device: InputDeviceId,
    pointer: PointerId,
    deadline: u64,
    host_clock: bool,
    _wake: ScopedWakeLease,
}

#[derive(Debug, Clone, Copy)]
struct Click {
    at: f64,
    surface: NodeId,
    device: InputDeviceId,
    pointer: PointerId,
    button: PointerButton,
    press: Press,
}

impl GestureClock {
    #[cfg(debug_assertions)]
    pub(super) fn retired(&self, id: NodeId) -> bool {
        !self.inactive_windows.contains(&id)
            && self
                .modifiers
                .keys()
                .all(|(surface, _)| *surface != Some(id))
            && self
                .clicks
                .iter()
                .all(|click| click.surface != id && click.press.owner != id)
    }

    pub(super) fn remove_node(&mut self, id: NodeId) {
        self.inactive_windows.retain(|window| *window != id);
        self.modifiers
            .retain(|(surface, _), _| *surface != Some(id));
        self.clicks
            .retain(|click| click.surface != id && click.press.owner != id);
    }

    pub(super) fn forget_seat_modifiers(&mut self, seat: SeatId) {
        self.modifiers.retain(|(_, owner), _| *owner != seat);
    }

    pub(super) fn forget_device_modifiers(&mut self, device: InputDeviceId) -> bool {
        let previous = self.modifiers.len();
        self.modifiers
            .retain(|_, snapshot| snapshot.device != device);
        self.modifiers.len() != previous
    }
}

/// The registration window of a routed primary pointer press.
pub struct GestureCollector<'a> {
    tree: &'a mut UiTree,
    gesture: GestureId,
    target: NodeId,
}

impl std::fmt::Debug for GestureCollector<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GestureCollector")
            .field("gesture", &self.gesture)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl GestureCollector<'_> {
    /// Borrows the retained tree for candidate admission and geometry queries.
    pub fn tree(&self) -> &UiTree {
        self.tree
    }

    /// Returns the opened arena sequence that receives registrations.
    pub fn gesture(&self) -> GestureId {
        self.gesture
    }

    /// Returns the routed hit target of the initiating press.
    pub fn target(&self) -> NodeId {
        self.target
    }

    /// Registers a candidate while the collection window is open. Returns the admission
    /// error if the owner is ineligible or the arena cannot admit it.
    pub fn register(
        &mut self,
        candidate: GestureRegistration,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        self.tree
            .register_gesture_candidate(self.gesture, candidate)
    }

    /// Registers a controller intent at its depth on the active input route.
    pub fn register_controller(
        &mut self,
        owner: OwnerStamp,
        spec: GestureSpec,
        immediate: bool,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        let surface = self
            .tree
            .gesture_registration_surface(self.gesture, owner)?;
        let depth = self.tree.routed_ancestors(surface, owner.node).count();
        self.tree.input.arena.register(
            self.gesture,
            GestureRegistration {
                owner,
                spec,
                depth,
                immediate,
                strict_tap: false,
            },
        )
    }

    /// Registers a hold with the control's own maximum surface excursion.
    pub fn register_hold(
        &mut self,
        owner: OwnerStamp,
        depth: usize,
        min_duration_ms: u64,
        max_excursion: f32,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        let candidate = self.register(GestureRegistration {
            owner,
            spec: GestureSpec::Hold { min_duration_ms },
            depth,
            immediate: false,
            strict_tap: false,
        })?;
        self.tree
            .input
            .arena
            .set_hold_slop(self.gesture, candidate, max_excursion.max(0.0));
        Ok(candidate)
    }

    /// Registers a controller hold whose cancellation is delivered only to its arena candidate.
    /// Depth follows the routed path from the owner to this surface.
    /// With `cancel_on_leave`, a move outside the owner withdraws the hold before arbitration.
    pub fn register_controller_hold(
        &mut self,
        owner: OwnerStamp,
        min_duration_ms: u64,
        max_excursion: f32,
        cancel_on_leave: bool,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        let candidate =
            self.register_controller(owner, GestureSpec::Hold { min_duration_ms }, false)?;
        self.tree
            .input
            .arena
            .set_hold_slop(self.gesture, candidate, max_excursion.max(0.0));
        self.tree
            .input
            .arena
            .configure_controller_hold(self.gesture, candidate, cancel_on_leave);
        Ok(candidate)
    }
}

impl UiTree {
    pub(super) fn input_time_ns(&self) -> u64 {
        ((self.input_time() * 1e9) as u64).max(self.input.gestures.advanced_ns)
    }

    /// Collects candidates for one host-identified press. Seal the sequence before routing moves.
    pub fn begin_pointer_sequence(
        &mut self,
        root: NodeId,
        seat: SeatId,
        key: PointerSequenceKey,
        down: [f32; 2],
        time_ns: u64,
    ) -> Result<GestureId, GestureAdmissionError> {
        if key.sequence.is_synthetic() {
            return Err(GestureAdmissionError::Unavailable);
        }
        self.begin_admitted_pointer_sequence(root, self.seat_stamp(seat), key, down, time_ns)
    }

    pub(super) fn begin_admitted_pointer_sequence(
        &mut self,
        root: NodeId,
        seat: SeatStamp,
        key: PointerSequenceKey,
        down: [f32; 2],
        time_ns: u64,
    ) -> Result<GestureId, GestureAdmissionError> {
        if !self.is_available(root) || !self.is_seat_stamp_live(seat) {
            return Err(GestureAdmissionError::Unavailable);
        }
        let slop = self.tap_slop(key.pointer);
        self.input
            .arena
            .begin_admitted(key, seat, root, down, time_ns, slop)
    }

    /// Registers a live occupant on the sequence's surface during candidate collection.
    pub fn register_gesture_candidate(
        &mut self,
        id: GestureId,
        candidate: GestureRegistration,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        self.gesture_registration_surface(id, candidate.owner)?;
        self.input.arena.register(id, candidate)
    }

    /// Identifies the sequence opened by ordinary pointer dispatch for this press.
    pub fn pointer_gesture(
        &self,
        surface: NodeId,
        pointer: PointerId,
        button: super::PointerButton,
    ) -> Option<GestureId> {
        self.pointer_gesture_for_device(surface, InputDeviceId::DEFAULT, pointer, button)
    }

    /// Identifies an arena sequence opened by dispatch for a specific physical device.
    pub fn pointer_gesture_for_device(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<GestureId> {
        let key = self.dispatched_press_key(surface, device, pointer, button)?;
        self.input.arena.active_id(key)
    }

    /// Registers a controller during collection or immediately after a dispatched press.
    /// A sampled, resolved, or cancelled sequence is closed to controller registrations.
    pub fn register_control_gesture_candidate(
        &mut self,
        id: GestureId,
        owner: OwnerStamp,
        spec: GestureSpec,
        immediate: bool,
    ) -> Result<ArenaCandidateId, GestureAdmissionError> {
        let surface = self.gesture_registration_surface(id, owner)?;
        let depth = self.routed_ancestors(surface, owner.node).count();
        let (candidate, reseal) = self.input.arena.register_control(
            id,
            GestureRegistration {
                owner,
                spec,
                depth,
                immediate,
                strict_tap: spec == GestureSpec::Tap,
            },
        )?;
        if reseal {
            let _ = self.seal_pointer_sequence(id);
        }
        if !immediate
            && matches!(spec, GestureSpec::AxisDrag { .. })
            && let Some(sequence) = self.input.arena.sequence(id)
            && matches!(sequence.key.pointer, PointerId::Touch(_))
            && !self.input.arena.has_scroll_candidate(id)
            && let Some(capture) = self
                .capture_for(sequence.key.device, sequence.key.pointer)
                .filter(|capture| capture.sequence_key() == sequence.key)
        {
            // An editor normally reserves touch for selection. Its axis drag shares
            // the same press with ancestor pans so cross-axis motion can scroll.
            self.collect_scroll_gestures(id, surface, sequence.seat, capture.spec.target);
        }
        Ok(candidate)
    }

    fn gesture_registration_surface(
        &self,
        id: GestureId,
        owner: OwnerStamp,
    ) -> Result<NodeId, GestureAdmissionError> {
        let sequence = self
            .input
            .arena
            .sequence(id)
            .ok_or(GestureAdmissionError::Unavailable)?;
        if self.occupant_epoch(owner.node) != Some(owner.occupant)
            || self.input_route_policy_for_seat(sequence.surface, sequence.seat, owner.node)
                == crate::InputRoutePolicy::EngineOnly
            || !self.can_interact_for_seat(
                sequence.surface,
                sequence.seat,
                owner.node,
                Interaction::Pointer,
            )
        {
            return Err(GestureAdmissionError::Unavailable);
        }
        Ok(sequence.surface)
    }

    /// Closes registration, validates live candidates, and returns any events emitted on seal.
    pub fn seal_pointer_sequence(&mut self, id: GestureId) -> GestureEvents {
        let mut events = self.validate_gesture(id);
        let sealed = self.input.arena.seal(id);
        self.publish_gesture_events(&sealed, [0.0; 2]);
        events.extend(sealed);
        events
    }

    /// Advances one physical sequence. Supply every point of a coalesced path in order.
    pub fn advance_pointer_sequence(
        &mut self,
        key: PointerSequenceKey,
        point: [f32; 2],
        time_ns: u64,
    ) -> GestureEvents {
        self.input
            .arena
            .active_id(key)
            .map_or_else(GestureEvents::new, |id| {
                self.advance_gesture(id, point, time_ns)
            })
    }

    pub(super) fn advance_gesture(
        &mut self,
        id: GestureId,
        point: [f32; 2],
        time_ns: u64,
    ) -> GestureEvents {
        let mut events = self.validate_gesture(id);
        let Some(sequence) = self.input.arena.sequence(id).copied() else {
            return events;
        };
        let foreign_transfer = self
            .input
            .arena
            .transfer(id)
            .is_some_and(|transfer| transfer.session.origin().tree != self.id());
        let mut arena = std::mem::take(&mut self.input.arena);
        let advanced = arena.advance(id, point, time_ns, |owner, from, to| {
            if foreign_transfer {
                return Some([to[0] - from[0], to[1] - from[1]]);
            }
            let space = self.node_to_surface(owner.node)?;
            let [x, y] = space.unproject(from)?;
            let [u, v] = space.unproject(to)?;
            let delta = [u - x, v - y];
            let roundoff = f32::EPSILON * delta[0].abs().max(delta[1].abs());
            Some(delta.map(|step| if step.abs() <= roundoff { 0.0 } else { step }))
        });
        self.input.arena = arena;
        let last = self
            .input
            .arena
            .sequence(id)
            .map_or(sequence.last, |sequence| sequence.last);
        self.publish_gesture_events(
            &advanced,
            [sequence.last[0] - last[0], sequence.last[1] - last[1]],
        );
        events.extend(advanced);
        events
    }

    /// Settles a press without offering a drop. Route a transfer release through
    /// [`Self::dispatch_transfer_drag`] to deliver its drop.
    pub fn end_pointer_sequence(
        &mut self,
        key: PointerSequenceKey,
        point: [f32; 2],
        time_ns: u64,
        allow_tap: bool,
    ) -> GestureEvents {
        let Some(id) = self.input.arena.active_id(key) else {
            return GestureEvents::new();
        };
        if self.input.arena.transfer(id).is_some() {
            self.cancel_gesture(id)
        } else {
            self.release_gesture(id, point, time_ns, allow_tap)
        }
    }

    pub(super) fn release_gesture(
        &mut self,
        id: GestureId,
        point: [f32; 2],
        time_ns: u64,
        allow_tap: bool,
    ) -> GestureEvents {
        let mut events = self.validate_gesture(id);
        let released = self.input.arena.release(id, point, time_ns, allow_tap);
        self.publish_gesture_events(&released, [0.0; 2]);
        self.forget_touch_pan_axes(id);
        self.retire_edge_scroll_gesture(id);
        events.extend(released);
        events
    }

    fn validate_gesture(&mut self, id: GestureId) -> GestureEvents {
        self.revoke_gesture_candidates(id, |tree, sequence, _, candidate, foreign, attached| {
            let owner = candidate.owner;
            tree.is_available(sequence.surface)
                && (foreign
                    || tree.occupant_epoch(owner.node) == Some(owner.occupant)
                        && tree.input_route_policy_for_seat(
                            sequence.surface,
                            sequence.seat,
                            owner.node,
                        ) != crate::InputRoutePolicy::EngineOnly
                        && tree.can_interact_for_seat(
                            sequence.surface,
                            sequence.seat,
                            owner.node,
                            Interaction::Pointer,
                        ))
                && match candidate.spec {
                    GestureSpec::TransferDrag { kind, .. } => {
                        attached || tree.transfer_candidate_live(owner, kind)
                    }
                    GestureSpec::ScrollPan { .. } => {
                        tree.is_seat_stamp_live(sequence.seat_stamp)
                            && tree.pointer_device_seat(sequence.key.device) == sequence.seat
                    }
                    _ => true,
                }
        })
    }

    /// Advances a locked pointer with relative surface-logical movement.
    pub fn advance_pointer_sequence_relative(
        &mut self,
        key: PointerSequenceKey,
        delta: [f32; 2],
        time_ns: u64,
    ) -> GestureEvents {
        self.input
            .arena
            .active_id(key)
            .map_or_else(GestureEvents::new, |id| {
                self.advance_gesture_relative(id, delta, time_ns)
            })
    }

    pub(super) fn advance_gesture_relative(
        &mut self,
        id: GestureId,
        delta: [f32; 2],
        time_ns: u64,
    ) -> GestureEvents {
        let Some(sequence) = self.input.arena.sequence(id) else {
            return GestureEvents::new();
        };
        let point = [sequence.last[0] + delta[0], sequence.last[1] + delta[1]];
        self.advance_gesture(id, point, time_ns)
    }

    /// Earliest pending Hold deadline, in the input adapter's monotonic nanoseconds.
    pub fn next_gesture_deadline(&self) -> Option<u64> {
        self.input
            .arena
            .hold_deadlines()
            .map(|(_, deadline)| deadline)
            .min()
    }

    /// Whether the caret/input clock needs a fresh host sample before settling a delayed press.
    #[doc(hidden)]
    pub fn has_pending_touch_highlight(&self) -> bool {
        !self.input.gestures.touch_highlights.is_empty()
    }

    /// Resolves due Hold candidates even when no pointer movement arrives.
    pub fn advance_gestures(&mut self, time_ns: u64) -> GestureEvents {
        let time_ns = time_ns.max(self.input_time_ns());
        self.input.gestures.advanced_ns = time_ns;
        self.input.gestures.now = self.input_time().max(time_ns as f64 / 1e9);
        self.settle_touch_highlights();
        let due: SmallVec<[_; GestureArena::MAX_SEQUENCES]> = self
            .input
            .arena
            .hold_deadlines()
            .filter_map(|(id, deadline)| (deadline <= time_ns).then_some(id))
            .collect();
        let mut events = GestureEvents::new();
        for id in due {
            if let Some(sequence) = self.input.arena.sequence(id) {
                events.extend(self.advance_gesture(id, sequence.last, time_ns));
            }
        }
        events
    }

    /// Withdraws one registration while preserving any competing candidates on the press.
    pub fn cancel_gesture_candidate(&mut self, id: GestureId, candidate: ArenaCandidateId) {
        let _ = self.revoke_gesture_candidates(id, |_, _, index, _, _, _| index != candidate);
    }

    pub(super) fn withdraw_pointer_holds(&mut self, id: GestureId) {
        let _ = self.revoke_gesture_candidates(id, |_, _, _, registration, _, _| {
            !matches!(registration.spec, GestureSpec::Hold { .. })
        });
    }

    pub(super) fn withdraw_holds_outside_hit(&mut self, id: GestureId, hit: Option<NodeId>) {
        let departed: SmallVec<[_; 2]> = self
            .input
            .arena
            .pending_hit_holds(id)
            .filter_map(|(candidate, owner)| {
                hit.is_none_or(|hit| !self.is_within(hit, owner))
                    .then_some(candidate)
            })
            .collect();
        if !departed.is_empty() {
            let _ = self.revoke_gesture_candidates(id, |_, _, candidate, _, _, _| {
                !departed.contains(&candidate)
            });
        }
    }

    fn revoke_gesture_candidates(
        &mut self,
        id: GestureId,
        valid: impl Fn(
            &Self,
            &super::arena::PointerSequence,
            ArenaCandidateId,
            GestureRegistration,
            bool,
            bool,
        ) -> bool,
    ) -> GestureEvents {
        let Some(sequence) = self.input.arena.sequence(id).copied() else {
            return GestureEvents::new();
        };
        let transfer = self.input.arena.transfer(id);
        let attached = transfer.is_some();
        let foreign = transfer.is_some_and(|transfer| transfer.session.origin().tree != self.id());
        let live = transfer.is_none_or(|transfer| transfer.session.is_live());
        let mut arena = std::mem::take(&mut self.input.arena);
        let events = arena.revoke_invalid(id, |index, candidate| {
            live && valid(self, &sequence, index, candidate, foreign, attached)
        });
        self.input.arena = arena;
        self.publish_gesture_events(&events, [0.0; 2]);
        if self
            .input
            .arena
            .sequence(id)
            .is_some_and(|sequence| sequence.phase == SequencePhase::Cancelled)
        {
            self.forget_touch_pan_axes(id);
            self.retire_edge_scroll_gesture(id);
            self.cancel_transfer(id);
        }
        events
    }

    /// Cancels the live sequence for this physical press and returns the resulting events.
    pub fn cancel_pointer_sequence(&mut self, key: PointerSequenceKey) -> GestureEvents {
        self.input
            .arena
            .active_id(key)
            .map_or_else(GestureEvents::new, |id| self.cancel_gesture(id))
    }

    /// Revokes gestures that belong to this exact occupant and retires its drag and scroll state.
    /// Returns the number of gesture sequences affected.
    pub fn cancel_gestures_for_occupant(&mut self, occupant: crate::OccupantId) -> usize {
        if occupant.tree != self.id() {
            return 0;
        }
        let cancelled = self.revoke_gestures_where(|_, _, owner, foreign| {
            !foreign && owner.node == occupant.node && owner.occupant == occupant.epoch
        });
        self.retire_drag_occupant(occupant);
        self.retire_scroll_occupant(occupant);
        cancelled
    }

    /// Retires sequences presented on the removed surface and revokes candidates on removed nodes.
    pub fn cancel_gestures_for_node(&mut self, node: NodeId, subtree: bool) -> usize {
        let matches =
            |tree: &Self, target| target == node || subtree && tree.is_within(target, node);
        let cancelled =
            self.cancel_sequences_where(|tree, _, sequence| matches(tree, sequence.surface));
        cancelled
            + self.revoke_gestures_where(|tree, _, owner, foreign| {
                !foreign && matches(tree, owner.node)
            })
    }

    /// Revokes candidates blocked by current interaction policy, or cancels all sequences
    /// on an unavailable surface. Returns the number of sequences affected.
    pub fn cancel_blocked_gestures(&mut self, surface: NodeId) -> usize {
        let pinch_cancelled = self.cancel_blocked_pinch_sessions(surface);
        if !self.is_available(surface) {
            return pinch_cancelled
                + self.cancel_sequences_where(|_, _, sequence| sequence.surface == surface);
        }
        pinch_cancelled
            + self.revoke_gestures_where(|tree, sequence, owner, foreign| {
                sequence.surface == surface
                    && !foreign
                    && !tree.can_interact_for_seat(
                        surface,
                        sequence.seat,
                        owner.node,
                        Interaction::Pointer,
                    )
            })
    }

    pub(super) fn cancel_gesture(&mut self, id: GestureId) -> GestureEvents {
        let events = self.input.arena.cancel(id);
        self.publish_gesture_events(&events, [0.0; 2]);
        self.forget_touch_pan_axes(id);
        self.retire_edge_scroll_gesture(id);
        if !events.is_empty() {
            self.cancel_transfer(id);
        }
        events
    }

    pub(super) fn revoke_gestures_where(
        &mut self,
        matches: impl Fn(&Self, &super::arena::PointerSequence, OwnerStamp, bool) -> bool,
    ) -> usize {
        let ids = self.input.arena.matching(|id, sequence, owner| {
            let foreign = self
                .input
                .arena
                .transfer(id)
                .is_some_and(|transfer| transfer.session.origin().tree != self.id());
            matches(self, sequence, owner, foreign)
        });
        for &id in &ids {
            let _ =
                self.revoke_gesture_candidates(id, |tree, sequence, _, candidate, foreign, _| {
                    !matches(tree, sequence, candidate.owner, foreign)
                });
        }
        ids.len()
    }

    pub(super) fn cancel_sequences_where(
        &mut self,
        matches: impl Fn(&Self, GestureId, &super::arena::PointerSequence) -> bool,
    ) -> usize {
        let ids: SmallVec<[_; GestureArena::MAX_SEQUENCES]> = self
            .input
            .arena
            .active_sequences()
            .filter_map(|(id, sequence)| matches(self, id, sequence).then_some(id))
            .collect();
        for &id in &ids {
            let _ = self.cancel_gesture(id);
        }
        ids.len()
    }

    /// Uses peak excursion to reject taps on this occupant after moving outside tap slop.
    pub fn set_strict_pointer_tap(&mut self, node: NodeId, strict: bool) {
        let epoch = strict.then(|| self.occupant_epoch(node)).flatten();
        crate::tree::update_sparse(&mut self.input.arena.strict_taps, node, epoch);
    }

    pub(super) fn install_pointer_gestures(
        &mut self,
        capture: Capture,
        point: [f32; 2],
        collector: Option<&mut GestureCollection<'_>>,
    ) -> bool {
        let root = capture.surface;
        let device = capture.device;
        let pointer = capture.spec.id;
        let key = capture.sequence_key();
        let seat = capture.seat.seat;
        let Ok(id) = self.begin_admitted_pointer_sequence(
            root,
            capture.seat,
            key,
            point,
            self.input_time_ns(),
        ) else {
            return false;
        };
        self.input.arena.open_dispatch_registration(id);
        let target = capture.spec.target;
        let depth = self.routed_ancestors(root, target).count();
        if let Some(press) = capture.press
            && let Some(occupant) = self.occupant_epoch(press.owner)
        {
            let _ = self.input.arena.register(
                id,
                GestureRegistration {
                    owner: OwnerStamp {
                        node: press.owner,
                        occupant,
                        registration_gen: 0,
                    },
                    spec: GestureSpec::Tap,
                    depth,
                    immediate: false,
                    strict_tap: matches!(pointer, PointerId::Pen(_))
                        || self.input.arena.strict_taps.get(press.owner) == Some(&occupant),
                },
            );
        }
        let transfer = (capture.press.is_some() && !capture.spec.pointer_lock)
            .then(|| self.transfer_gesture_candidate(root, target, pointer, depth))
            .flatten();
        if let Some(transfer) = transfer {
            let _ = self.input.arena.register(id, transfer);
        }
        if matches!(pointer, PointerId::Touch(_))
            && (capture.touch_scroll.is_some()
                || !self
                    .routed_ancestors(root, target)
                    .take_while(|&node| !self.styles.flags[node].scrolls())
                    .any(|node| {
                        self.selection_edit(node).is_some()
                            || self.drag_source(node).is_some()
                            || self
                                .input
                                .nodes
                                .get(node)
                                .is_some_and(|input| input.touch_drag)
                    }))
        {
            self.collect_scroll_gestures(id, root, seat, target);
        }
        if self.input.arena.has_scroll_candidate(id) {
            self.defer_touch_highlight(capture);
        }
        self.set_capture_for(device, pointer, Some(capture));
        if let Some(collect) = collector {
            collect(&mut GestureCollector {
                tree: self,
                gesture: id,
                target,
            });
        }
        let _ = self.seal_pointer_sequence(id);
        true
    }

    fn collect_scroll_gestures(
        &mut self,
        id: GestureId,
        root: NodeId,
        seat: SeatId,
        target: NodeId,
    ) {
        let allowed = self
            .routed_ancestors(root, target)
            .fold([true; 2], |axes, node| {
                let local = self
                    .styles
                    .touch_action(node)
                    .copied()
                    .unwrap_or_default()
                    .pan_axes();
                [axes[0] && local[0], axes[1] && local[1]]
            });
        if allowed == [false; 2] {
            return;
        }
        let mut node = Some(target);
        let mut depth = self.routed_ancestors(root, target).count();
        while let Some(scroller) = node {
            let limits = self.scroll_limit(scroller);
            let [horizontal, vertical] =
                std::array::from_fn(|axis| allowed[axis] && limits[axis] != 0.0);
            if (horizontal || vertical)
                && self.can_interact_for_seat(root, seat, scroller, Interaction::Pointer)
                && let Some(occupant) = self.occupant_epoch(scroller)
                && self
                    .input
                    .arena
                    .register_control(
                        id,
                        GestureRegistration {
                            owner: OwnerStamp {
                                node: scroller,
                                occupant,
                                registration_gen: 0,
                            },
                            spec: GestureSpec::ScrollPan {
                                horizontal,
                                vertical,
                            },
                            depth,
                            immediate: false,
                            strict_tap: false,
                        },
                    )
                    .is_err()
            {
                break;
            }
            if self.scroll_chain_boundary(root, scroller) {
                break;
            }
            node = self.route_parent(scroller);
            depth = depth.saturating_sub(1);
        }
        if allowed != [true; 2] && self.input.arena.has_scroll_candidate(id) {
            self.input.gestures.touch_pan_axes.push((id, allowed));
        }
    }

    fn forget_touch_pan_axes(&mut self, id: GestureId) {
        self.input
            .gestures
            .touch_pan_axes
            .retain(|(gesture, _)| *gesture != id);
    }

    fn touch_pan_delta(&self, id: GestureId, delta: [f32; 2]) -> [f32; 2] {
        self.input
            .gestures
            .touch_pan_axes
            .iter()
            .find(|&&(gesture, _)| gesture == id)
            .map_or(delta, |&(_, axes)| {
                std::array::from_fn(|axis| if axes[axis] { delta[axis] } else { 0.0 })
            })
    }

    fn defer_touch_highlight(&mut self, capture: Capture) {
        let Some(owner) = capture
            .press
            .and_then(|press| self.occupant_id(press.owner))
        else {
            return;
        };
        let (now, elapsed) = self.frame_monotonic_ns.map_or_else(
            || {
                let now = self.input_time_ns();
                (now, Some(Duration::from_nanos(now)))
            },
            |now| (now, None),
        );
        let deadline = now.saturating_add(TOUCH_HIGHLIGHT_DELAY_NS);
        let demand = WakeDemand::OneShotDeadline {
            deadline_ns: deadline,
        };
        if let Some(wake) = self.register_scoped_wake(
            capture.surface,
            owner,
            WakeReason::PointerWork,
            demand,
            elapsed,
        ) {
            self.input.gestures.touch_highlights.push(TouchHighlight {
                device: capture.device,
                pointer: capture.spec.id,
                deadline,
                host_clock: elapsed.is_none(),
                _wake: wake,
            });
        }
    }

    pub(super) fn touch_highlight_pending(&self, capture: Capture) -> bool {
        self.input
            .gestures
            .touch_highlights
            .iter()
            .any(|pending| (pending.device, pending.pointer) == (capture.device, capture.spec.id))
    }

    pub(super) fn clear_touch_highlight(&mut self, device: InputDeviceId, pointer: PointerId) {
        self.input
            .gestures
            .touch_highlights
            .retain(|pending| (pending.device, pending.pointer) != (device, pointer));
    }

    fn settle_touch_highlights(&mut self) -> bool {
        let elapsed = self.input_time_ns();
        let host = self.frame_monotonic_ns;
        let due = |pending: &TouchHighlight| {
            let now = if pending.host_clock {
                host.unwrap_or(elapsed)
            } else {
                elapsed
            };
            pending.deadline <= now
        };
        let mut changed = false;
        while let Some(pending) = take_by(&mut self.input.gestures.touch_highlights, due) {
            if let Some(capture) = self.capture_for(pending.device, pending.pointer) {
                self.refresh_press_path(capture);
                changed = true;
            }
        }
        changed
    }

    pub(super) fn publish_gesture_events(
        &mut self,
        events: &[super::arena::GestureEvent],
        surface_delta: [f32; 2],
    ) {
        use GestureDelivery::{Begin, Cancel, End, SuppressClick, Update};
        let mut cancelled_touch_owners = SmallVec::<[_; 4]>::new();
        for event in events {
            let Some(sequence) = self.input.arena.sequence(event.gesture).copied() else {
                continue;
            };
            let pointer = sequence.key.pointer;
            let pan = matches!(event.spec, GestureSpec::ScrollPan { .. });
            let source = sequence.key.scroll_source();
            if matches!(event.delivery, Begin { .. }) {
                self.record_diagnostic(crate::FrameDiagnosticRecord::GestureClaim {
                    key: sequence.key,
                    gesture: event.gesture,
                    candidate: event.candidate,
                });
            }
            match event.delivery {
                Cancel => {
                    if pan {
                        self.cancel_touch_pan(sequence.surface, source);
                    }
                    if let Some(capture) = self.capture_for(sequence.key.device, pointer)
                        && capture.mode
                            == super::CaptureMode::GestureEdit(event.gesture, event.candidate)
                    {
                        if sequence
                            .winner
                            .is_some_and(|winner| winner != event.candidate)
                        {
                            self.set_capture_for(sequence.key.device, pointer, None);
                        } else {
                            let _ = self.release_pointer_capture_for_device(
                                sequence.key.device,
                                pointer,
                                capture.spec.target,
                            );
                        }
                    }
                    let touch_lease = matches!(pointer, PointerId::Touch(_));
                    let owner = (event.gesture, event.owner.node);
                    if self
                        .input
                        .arena
                        .publishes_authored_cancel(event.gesture, event.candidate)
                        && (!touch_lease || !cancelled_touch_owners.contains(&owner))
                        && self.occupant_epoch(event.owner.node) == Some(event.owner.occupant)
                        && self
                            .input
                            .arena
                            .transfer(event.gesture)
                            .is_none_or(|transfer| transfer.session.origin().tree == self.id())
                    {
                        if touch_lease {
                            cancelled_touch_owners.push(owner);
                        }
                        self.with_pointer_input_origin(
                            sequence.surface,
                            sequence.seat,
                            sequence.key.device,
                            pointer,
                            |tree| {
                                let _ = tree.trigger(
                                    event.owner.node,
                                    &EventKind::Cancel,
                                    pointer.source(),
                                );
                            },
                        );
                    }
                }
                SuppressClick => {
                    self.clear_gesture_press(sequence);
                    self.break_pointer_clicks(
                        sequence.surface,
                        sequence.key.device,
                        pointer,
                        Some(sequence.key.button),
                    );
                }
                Begin { .. } if matches!(event.spec, GestureSpec::TransferDrag { .. }) => {
                    self.start_transfer(event.gesture, sequence, event.owner);
                }
                Begin { .. } if pan => self.start_touch_pan(
                    sequence.surface,
                    event.owner.node,
                    sequence.seat_stamp,
                    ScrollSample {
                        source,
                        phase: ScrollPhase::Started,
                        delta: self.touch_pan_delta(
                            event.gesture,
                            [
                                sequence.down[0] - sequence.last[0],
                                sequence.down[1] - sequence.last[1],
                            ],
                        ),
                        point: sequence.last,
                        time_ns: sequence.time_ns,
                    },
                ),
                Update { .. } if pan => self.move_touch_pan(
                    sequence.surface,
                    ScrollSample {
                        source,
                        phase: ScrollPhase::Moved,
                        delta: self.touch_pan_delta(event.gesture, surface_delta),
                        point: sequence.last,
                        time_ns: sequence.time_ns,
                    },
                ),
                End if pan => self.finish_touch_pan(sequence.surface, source, sequence.time_ns),
                _ => {}
            }
        }
    }

    fn clear_gesture_press(&mut self, sequence: super::arena::PointerSequence) {
        let key = sequence.key;
        if let Some(mut capture) = self.capture_for(key.device, key.pointer).filter(|capture| {
            capture.surface == sequence.surface
                && capture.sequence_key() == key
                && capture.press.is_some()
        }) {
            capture.press = None;
            self.set_capture_for(key.device, key.pointer, Some(capture));
        }
    }

    /// Current virtual input time in seconds, advanced by [`Self::tick_caret`].
    pub fn input_time(&self) -> f64 {
        self.input.gestures.now
    }

    /// Updates modifiers for the primary seat on its current surface (or before one is known).
    pub fn set_input_modifiers(&mut self, modifiers: Modifiers) {
        let surface = self.focus_surface(SeatId::PRIMARY).or(self.input.root);
        self.record_input_modifiers(surface, SeatId::PRIMARY, InputDeviceId::DEFAULT, modifiers);
    }

    /// Returns modifiers for the primary seat on its current surface.
    pub fn input_modifiers(&self) -> Modifiers {
        self.modifiers_on(
            self.focus_surface(SeatId::PRIMARY).or(self.input.root),
            SeatId::PRIMARY,
        )
    }

    /// Updates a physical keyboard's modifiers on a presenting surface.
    pub fn set_input_modifiers_for_device(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        modifiers: Modifiers,
    ) {
        self.record_input_modifiers(
            Some(surface),
            self.pointer_device_seat(device),
            device,
            modifiers,
        );
    }

    /// Returns current modifiers shared by a seat's devices on this surface.
    pub fn input_modifiers_for_seat(&self, surface: NodeId, seat: SeatId) -> Modifiers {
        self.modifiers_on(Some(surface), seat)
    }

    fn modifiers_on(&self, surface: Option<NodeId>, seat: SeatId) -> Modifiers {
        let snapshots = &self.input.gestures.modifiers;
        snapshots
            .get(&(surface, seat))
            .or_else(|| snapshots.get(&(None, seat)))
            .filter(|snapshot| self.is_seat_stamp_live(snapshot.seat))
            .map_or_else(Modifiers::default, |snapshot| snapshot.modifiers)
    }

    pub(super) fn record_input_modifiers(
        &mut self,
        surface: Option<NodeId>,
        seat: SeatId,
        device: InputDeviceId,
        modifiers: Modifiers,
    ) {
        let snapshot = ModifierSnapshot {
            seat: self.seat_stamp(seat),
            device,
            modifiers,
        };
        if let Some(value) = surface {
            self.note(value, Caps::INPUT);
        }
        if surface.is_some() {
            self.input.gestures.modifiers.remove(&(None, seat));
        }
        self.input
            .gestures
            .modifiers
            .insert((surface, seat), snapshot);
        self.refresh_drag_effect(surface, seat);
    }

    /// Commits keyboard intent when a controller consumes a key before normal Core dispatch.
    pub fn accept_keyboard_input(
        &mut self,
        context: super::InputContext<'_>,
        modifiers: Modifiers,
    ) {
        let super::InputContext {
            surface,
            seat,
            device,
            ..
        } = context;
        if self.is_available(surface) && self.window_has_focus(surface) {
            self.record_input_modifiers(Some(surface), seat, device, modifiers);
            self.with_input_origin(surface, seat, |tree| {
                tree.switch_device(seat, ActiveInputDevice::Keyboard)
            });
        }
    }

    /// Reports whether the platform window for this surface is active. Headless surfaces start active.
    pub fn window_has_focus(&self, root: NodeId) -> bool {
        !self
            .surface_ancestors(root)
            .any(|node| self.input.gestures.inactive_windows.contains(&node))
    }

    pub(crate) fn change_window_focus(&mut self, root: NodeId, active: bool) {
        self.note(root, Caps::INPUT);
        let live = self.kind(root).is_some();
        let windows = &mut self.input.gestures.inactive_windows;
        let changed = if active {
            take_by(windows, |&window| window == root).is_some()
        } else if !windows.contains(&root) && live {
            windows.push(root);
            true
        } else {
            false
        };
        if changed {
            if !active {
                self.cancel_inactive_window_jumps();
                self.input
                    .gestures
                    .modifiers
                    .retain(|(surface, _), _| surface.is_some_and(|surface| surface != root));
                self.break_click_sequence_in(root);
            }
            let mut after = None;
            while let Some((seat, id)) = self.next_focused_seat(after) {
                after = Some(seat);
                if self.surface_ancestors(id).any(|node| node == root) {
                    self.reset_caret_blink(id);
                    self.mark_dirty(id, DirtyFlags::PAINT | DirtyFlags::A11Y);
                }
            }
            if !self.document_selections.is_empty() {
                // A document selection paints every participating leaf, even
                // when only one of them owns the seat's keyboard focus.
                let selected: SmallVec<[_; 8]> = self
                    .document_selections
                    .iter()
                    .flat_map(|active| active.leaves().iter().copied())
                    .filter(|&id| {
                        self.document_selected_byte_range(id).is_some()
                            && self.surface_ancestors(id).any(|node| node == root)
                    })
                    .collect();
                for id in selected {
                    self.mark_dirty(id, DirtyFlags::PAINT);
                }
            }
            self.mark_semantics(root);
        }
    }

    pub(super) fn new_press(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
        owner: NodeId,
        point: [f32; 2],
    ) -> Press {
        let radius = self.tap_slop(pointer);
        let modifiers = self.input_modifiers_for_seat(root, self.event_seat());
        let gestures = &mut self.input.gestures;
        let count = take_by(&mut gestures.clicks, |click| {
            (click.surface, click.device, click.pointer, click.button)
                == (root, device, pointer, button)
        })
        .filter(|click| {
            !modifiers.shift
                && click.press.owner == owner
                && gestures.now - click.at <= CLICK_WINDOW
                && distance(point, click.press.point) <= radius
        })
        .map_or(1, |click| click.press.count % 3 + 1);
        Press {
            point,
            owner,
            count,
            modifiers,
        }
    }

    pub(super) fn finish_click(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
        press: Press,
        point: [f32; 2],
    ) -> bool {
        if press.modifiers.shift
            || self.input_modifiers_for_seat(root, self.event_seat()).shift
            || distance(press.point, point) > self.tap_slop(pointer)
        {
            return false;
        }
        self.note(press.owner, Caps::INPUT);
        self.note(root, Caps::INPUT);
        let gestures = &mut self.input.gestures;
        gestures.clicks.retain(|click| {
            gestures.now - click.at <= CLICK_WINDOW
                && (click.surface, click.device, click.pointer, click.button)
                    != (root, device, pointer, button)
        });
        if gestures.clicks.len() == GestureArena::MAX_SEQUENCES
            && let Some((oldest, _)) = gestures
                .clicks
                .iter()
                .enumerate()
                .min_by(|(_, left), (_, right)| left.at.total_cmp(&right.at))
        {
            gestures.clicks.swap_remove(oldest);
        }
        gestures.clicks.push(Click {
            at: gestures.now,
            surface: root,
            device,
            pointer,
            button,
            press,
        });
        press.count == 2
    }

    pub(crate) fn break_click_sequence_in(&mut self, root: NodeId) {
        let mut clicks = std::mem::take(&mut self.input.gestures.clicks);
        clicks.retain(|click| click.surface != root && !self.is_within(click.press.owner, root));
        self.input.gestures.clicks = clicks;
    }

    pub(super) fn break_pointer_clicks(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        button: Option<PointerButton>,
    ) {
        self.input.gestures.clicks.retain(|click| {
            (click.surface, click.device, click.pointer) != (surface, device, pointer)
                || button.is_some_and(|button| button != click.button)
        });
    }

    /// Advances the part of a frame that the input adapter has yet to advance.
    pub(crate) fn tick_frame_caret(&mut self, dt: f32) -> bool {
        let clock = &self.input.gestures;
        // Compare at frame-delta precision to preserve an adapter's exact input clock.
        let sampled = (clock.now - clock.frame_sample) as f32;
        let changed = self.tick_caret(dt - sampled);
        self.input.gestures.frame_sample = self.input.gestures.now;
        changed
    }

    /// Advances the virtual input clock in seconds. Returns whether a caret blink or delayed
    /// touch highlight changed the surface visuals.
    pub fn tick_caret(&mut self, dt: f32) -> bool {
        let advance = dt.is_finite() && dt > 0.0;
        if advance {
            self.input.gestures.now += f64::from(dt);
        }
        let highlight = self.settle_touch_highlights();
        if !advance {
            return highlight;
        }
        let mut changed = highlight;
        let mut after = None;
        while let Some((seat, id)) = self.next_focused_seat(after) {
            after = Some(seat);
            if let Some(root) = self.focus_surface(seat)
                && self.window_has_focus(root)
                && self.blink_target(root, id) == Some(seat)
                && let Some(half_period) = self.caret_half_period(id)
            {
                let elapsed = self.caret_elapsed(id);
                let cycle = 2.0 * half_period;
                let next = (elapsed + dt % cycle) % cycle;
                self.set_caret_elapsed(id, next);
                if (elapsed < half_period) != (next < half_period) {
                    changed = true;
                    self.mark_dirty(id, DirtyFlags::PAINT);
                }
            }
        }
        changed
    }

    /// Returns the delay until the next caret blink for a host's on-demand redraw scheduler.
    pub fn caret_redraw_after(&self, root: NodeId) -> Option<f32> {
        if !self.window_has_focus(root) {
            return None;
        }
        self.focused_seats()
            .filter_map(|(seat, id)| {
                (self.blink_target(root, id) == Some(seat)).then_some(())?;
                let half_period = self.caret_half_period(id)?;
                Some(half_period - self.caret_elapsed(id) % half_period)
            })
            .min_by(f32::total_cmp)
    }

    pub(crate) fn reset_caret_blink(&mut self, id: NodeId) {
        if self.caret_elapsed(id) != 0.0 {
            self.set_caret_elapsed(id, 0.0);
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
    }

    pub(crate) fn caret_is_visible(&self, root: NodeId, id: NodeId) -> bool {
        self.window_has_focus(root)
            && self.blink_target(root, id).is_some()
            && self
                .caret_half_period(id)
                .is_none_or(|half_period| self.caret_elapsed(id) < half_period)
    }

    fn caret_half_period(&self, id: NodeId) -> Option<f32> {
        if self.reduced_motion() {
            return None;
        }
        let millis = self
            .text_edit(id)?
            .config()
            .unwrap_or_default()
            .caret_blink_interval_ms?;
        (millis != 0).then_some(millis as f32 / 1000.0)
    }

    fn blink_target(&self, root: NodeId, id: NodeId) -> Option<SeatId> {
        let edit = self.selection_edit(id)?;
        if edit.selection().is_empty() && (edit.is_editing() || edit.config().is_some()) {
            self.visible_text_seat(root, id)
        } else {
            None
        }
    }
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// `@use-gesture` `PINCH_WHEEL_RATIO`: pixels of `Ctrl+Wheel` vertical travel per e-fold zoom.
pub const PINCH_WHEEL_RATIO: f64 = 100.0;

/// `@use-gesture` `SCALE_ANGLE_RATIO_INTENT_DEG`: scale-to-degree disambiguation ratio.
pub const PINCH_SCALE_ANGLE_RATIO_DEG: f64 = 30.0;

/// Maximum per-event log-magnification clamp (`e^4 ~= 54.6x`, `e^-4 ~= 0.0183x`).
const MAX_PINCH_LOG_DELTA: f64 = 4.0;

/// Locked dominant motion axis after crossing deadzone and directional cone checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LockedAxis {
    /// Motion locked along the horizontal (X) axis.
    Horizontal,
    /// Motion locked along the vertical (Y) axis.
    Vertical,
}

/// Configuration for `@use-gesture`-parity axis locking.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisLockConfig {
    /// Minimum displacement along the winning axis before locking (logical px).
    /// `@use-gesture` defaults: `mouse: 0.0`, `touch: 0.0`, `pen: 8.0`.
    pub deadzone_px: f32,
    /// Maximum `cross / dominant` tangent ratio to admit a lock.
    /// `1.0` = 45 degrees (`|dx| > |dy|`); `0.57735` = 30 degrees tight trackpad lock.
    pub max_cross_ratio: f32,
}

impl Default for AxisLockConfig {
    fn default() -> Self {
        Self {
            deadzone_px: 0.0,
            max_cross_ratio: 1.0,
        }
    }
}

impl AxisLockConfig {
    /// Per-pointer default matching `@use-gesture`'s `DEFAULT_DRAG_AXIS_THRESHOLD`.
    pub fn for_pointer(pointer: PointerId) -> Self {
        Self {
            deadzone_px: match pointer {
                PointerId::Pen(_) => 8.0,
                PointerId::Mouse | PointerId::Touch(_) | PointerId::Ray(_) => 0.0,
            },
            max_cross_ratio: 1.0,
        }
    }

    /// Tighter 30-degree cone with a 2.0 dp deadzone for two-finger trackpad scroll disambiguation.
    pub const fn trackpad_scroll() -> Self {
        Self {
            deadzone_px: 2.0,
            max_cross_ratio: 0.577_350_26, // tan(30 deg)
        }
    }
}

/// Selects a locked axis once movement exceeds `deadzone_px` within the directional cone.
pub fn select_locked_axis(delta: [f32; 2], config: AxisLockConfig) -> Option<LockedAxis> {
    if !delta[0].is_finite() || !delta[1].is_finite() {
        return None;
    }
    let deadzone = if config.deadzone_px.is_finite() {
        config.deadzone_px.max(0.0)
    } else {
        0.0
    };
    let ratio = if config.max_cross_ratio.is_finite() {
        config.max_cross_ratio.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let abs_x = delta[0].abs();
    let abs_y = delta[1].abs();
    if abs_x > abs_y && abs_x > deadzone && abs_y <= abs_x * ratio {
        Some(LockedAxis::Horizontal)
    } else if abs_y > abs_x && abs_y > deadzone && abs_x <= abs_y * ratio {
        Some(LockedAxis::Vertical)
    } else {
        None
    }
}

/// Projects a 2D delta onto `locked`, zeroing the orthogonal channel.
pub const fn restrict_to_locked_axis(delta: [f32; 2], locked: Option<LockedAxis>) -> [f32; 2] {
    match locked {
        Some(LockedAxis::Horizontal) => [delta[0], 0.0],
        Some(LockedAxis::Vertical) => [0.0, delta[1]],
        None => delta,
    }
}

/// Converts an incremental trackpad pinch delta into a strictly positive, exact-inverse
/// multiplicative scale factor: `f(d) * f(-d) == 1.0` and `f(d) = 1 + d + O(d^2)`.
#[inline]
pub fn pinch_magnification_factor(delta: f64) -> f64 {
    if !delta.is_finite() {
        return 1.0;
    }
    delta.clamp(-MAX_PINCH_LOG_DELTA, MAX_PINCH_LOG_DELTA).exp()
}

/// Converts a `Ctrl+Wheel` vertical logical-pixel delta (positive = scroll down / zoom out)
/// into a strictly positive exponential magnification factor.
#[inline]
pub fn wheel_pinch_magnification_factor(wheel_delta_y: f64, ratio: f64) -> f64 {
    if !wheel_delta_y.is_finite() || !ratio.is_finite() || ratio <= 0.0 {
        return 1.0;
    }
    (-wheel_delta_y / ratio)
        .clamp(-MAX_PINCH_LOG_DELTA, MAX_PINCH_LOG_DELTA)
        .exp()
}

/// Computes cursor-anchored pan/zoom update preserving the world point directly under `origin`.
/// Returns `(new_translation, new_scale)`.
pub fn cursor_anchored_zoom(
    origin: [f64; 2],
    translation: [f64; 2],
    old_scale: f64,
    factor: f64,
    min_scale: f64,
    max_scale: f64,
) -> ([f64; 2], f64) {
    if !(old_scale.is_finite()
        && old_scale > 0.0
        && factor.is_finite()
        && factor > 0.0
        && min_scale.is_finite()
        && max_scale.is_finite()
        && min_scale > 0.0
        && min_scale <= max_scale
        && origin.into_iter().all(f64::is_finite)
        && translation.into_iter().all(f64::is_finite))
    {
        return (translation, old_scale);
    }
    let new_scale = (old_scale * factor).clamp(min_scale, max_scale);
    let ratio = new_scale / old_scale;
    let new_translation = [
        origin[0] - (origin[0] - translation[0]) * ratio,
        origin[1] - (origin[1] - translation[1]) * ratio,
    ];
    (new_translation, new_scale)
}

/// Dominant intent when disambiguating simultaneous pinch scaling vs two-finger rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinchAxis {
    /// Scale gesture dominates.
    Scale,
    /// Rotation gesture dominates.
    Angle,
}

/// Disambiguates simultaneous pinch scale vs two-finger rotation (`@use-gesture` `PinchEngine`).
pub fn select_pinch_axis(scale_movement: f64, angle_deg_movement: f64) -> Option<PinchAxis> {
    if !scale_movement.is_finite() || !angle_deg_movement.is_finite() {
        return None;
    }
    let diff = scale_movement.abs() * PINCH_SCALE_ANGLE_RATIO_DEG - angle_deg_movement.abs();
    if diff > 0.0 {
        Some(PinchAxis::Scale)
    } else if diff < 0.0 {
        Some(PinchAxis::Angle)
    } else {
        None
    }
}

/// Unwraps `[-180, 180]` touch-pair angles continuously across the `+/-180` degree branch cut.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PinchAngleUnwrapper {
    prev_raw_deg: Option<f64>,
    unwrapped_deg: f64,
}

impl PinchAngleUnwrapper {
    /// Samples a wrapped angle in degrees and returns the continuous unwrapped angle in degrees.
    /// Adjacent samples unwrap by the shortest signed angular difference in `[-180, 180]` (an exact
    /// 180° step preserves the sign of `raw_deg - prev_raw_deg`). Non-finite inputs are a no-op.
    pub fn sample(&mut self, raw_deg: f64) -> f64 {
        if !raw_deg.is_finite() {
            return self.unwrapped_deg;
        }
        let Some(prev) = self.prev_raw_deg else {
            self.prev_raw_deg = Some(raw_deg);
            self.unwrapped_deg = raw_deg;
            return self.unwrapped_deg;
        };
        let mut delta = (raw_deg.rem_euclid(360.0) - prev.rem_euclid(360.0)).rem_euclid(360.0);
        if delta > 180.0 {
            delta -= 360.0;
        } else if delta == 180.0 && raw_deg < prev {
            delta = -180.0;
        }
        self.prev_raw_deg = Some(raw_deg);
        self.unwrapped_deg += delta;
        self.unwrapped_deg
    }

    /// Resets accumulated turns and previous angle state for a new gesture sequence.
    pub fn reset(&mut self) {
        self.prev_raw_deg = None;
        self.unwrapped_deg = 0.0;
    }
}

/// Source unit for platform wheel deltas (`@use-gesture` wheel normalization).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WheelDeltaUnit {
    /// Already in logical pixels (trackpad or precision wheel).
    Pixel,
    /// Discrete mouse wheel notches (`LineDelta`, e.g., Windows `WM_MOUSEWHEEL`).
    Line,
    /// Page-scroll detents (`deltaMode == 2`).
    Page,
}

/// Semantic classification of a normalized wheel/trackpad stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollInputKind {
    /// Discrete mouse wheel detents (suitable for spring-glided scrolling or stepped zoom).
    DiscreteNotch,
    /// Continuous 1:1 trackpad or high-resolution precision wheel pan.
    PrecisionPan,
    /// `Ctrl+Wheel` / `Ctrl+TrackpadScroll` synthetic pinch-zoom stream.
    SyntheticPinch,
}

/// Configuration for cross-platform wheel normalization and inertia tracking.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelNormalizationConfig {
    /// Logical pixels per line notch (`40.0` web/`@use-gesture`, `24.0` compact desktop).
    pub line_height_px: f32,
    /// Logical pixels per page detent (`800.0` `@use-gesture`).
    pub page_height_px: f32,
    /// Idle gap (seconds) after which an unphased wheel stream ends (`0.12 s`).
    pub idle_timeout_s: f32,
    /// Guard window (seconds) before final event to prevent zero-velocity tail artifacts (`0.032 s`).
    pub before_last_kinematics_delay_s: f32,
}

impl Default for WheelNormalizationConfig {
    fn default() -> Self {
        Self {
            line_height_px: 40.0,
            page_height_px: 800.0,
            idle_timeout_s: 0.12,
            before_last_kinematics_delay_s: 0.032,
        }
    }
}

impl WheelNormalizationConfig {
    /// Compact desktop preset matching Fret's 24 dp per wheel-line convention.
    pub const fn desktop() -> Self {
        Self {
            line_height_px: 24.0,
            page_height_px: 800.0,
            idle_timeout_s: 0.12,
            before_last_kinematics_delay_s: 0.032,
        }
    }
}

/// Converts a platform wheel delta into logical pixels according to `unit` and `config`.
pub fn normalize_wheel_delta(
    delta: [f32; 2],
    unit: WheelDeltaUnit,
    config: WheelNormalizationConfig,
) -> [f32; 2] {
    let scale = match unit {
        WheelDeltaUnit::Pixel => 1.0,
        WheelDeltaUnit::Line => {
            if config.line_height_px.is_finite() {
                config.line_height_px.max(0.0)
            } else {
                0.0
            }
        }
        WheelDeltaUnit::Page => {
            if config.page_height_px.is_finite() {
                config.page_height_px.max(0.0)
            } else {
                0.0
            }
        }
    };
    delta.map(|d| if d.is_finite() { d * scale } else { 0.0 })
}

/// Classifies a wheel/trackpad sample into discrete notches, precision pan, or synthetic pinch.
pub fn classify_wheel_input(
    delta: [f32; 2],
    unit: WheelDeltaUnit,
    phased: bool,
    modifiers: Modifiers,
) -> ScrollInputKind {
    if modifiers.ctrl && !modifiers.alt && !modifiers.meta {
        return ScrollInputKind::SyntheticPinch;
    }
    let fractional_line = unit == WheelDeltaUnit::Line
        && ((delta[0].is_finite() && delta[0].fract() != 0.0)
            || (delta[1].is_finite() && delta[1].fract() != 0.0));
    if phased || unit == WheelDeltaUnit::Pixel || fractional_line {
        ScrollInputKind::PrecisionPan
    } else {
        ScrollInputKind::DiscreteNotch
    }
}

/// Zero-allocation inline classifier for phased vs synthetic inertial trackpad wheel tails.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WheelInertiaTracker {
    last_time_s: f64,
    last_delta: [f32; 2],
    velocity: [f32; 2],
    decay_streak: u8,
    active: bool,
}

impl WheelInertiaTracker {
    /// Records a logical-pixel wheel sample and returns `(velocity_px_per_s, likely_momentum_tail)`.
    pub fn record(
        &mut self,
        delta: [f32; 2],
        time_s: f64,
        phase: Option<ScrollPhase>,
        config: WheelNormalizationConfig,
    ) -> ([f32; 2], bool) {
        let delta = delta.map(|d| if d.is_finite() { d } else { 0.0 });
        if !time_s.is_finite() {
            return (self.velocity, false);
        }
        let dt = (time_s - self.last_time_s).max(0.0);
        let idle_timeout = if config.idle_timeout_s.is_finite() {
            f64::from(config.idle_timeout_s.max(0.0))
        } else {
            0.12
        };
        let guard_delay = if config.before_last_kinematics_delay_s.is_finite() {
            f64::from(config.before_last_kinematics_delay_s.max(0.0))
        } else {
            0.032
        };
        if matches!(phase, Some(ScrollPhase::Cancelled)) {
            self.active = false;
            self.decay_streak = 0;
            self.velocity = [0.0; 2];
            self.last_delta = [0.0; 2];
            self.last_time_s = time_s;
            return (self.velocity, false);
        }
        if matches!(phase, Some(ScrollPhase::Ended)) {
            let was_active = self.active;
            self.active = false;
            self.decay_streak = 0;
            if !was_active || dt > idle_timeout || dt > guard_delay {
                self.velocity = [0.0; 2];
            }
            self.last_delta = [0.0; 2];
            self.last_time_s = time_s;
            return (self.velocity, false);
        }
        if matches!(phase, Some(ScrollPhase::Started)) || !self.active || dt > idle_timeout {
            self.active = true;
            self.decay_streak = 0;
            self.velocity = [0.0; 2];
            self.last_delta = delta;
            self.last_time_s = time_s;
            return (self.velocity, false);
        }
        let same_sign =
            (delta[0] * self.last_delta[0] >= 0.0) && (delta[1] * self.last_delta[1] >= 0.0);
        let prev_mag = self.last_delta[0].hypot(self.last_delta[1]);
        let curr_mag = delta[0].hypot(delta[1]);
        if same_sign && curr_mag > 0.0 && curr_mag < prev_mag * 0.98 {
            self.decay_streak = self.decay_streak.saturating_add(1);
        } else {
            self.decay_streak = 0;
        }
        if dt > 1e-4 {
            let dt_clamped = dt.clamp(0.004, 0.08) as f32;
            const ALPHA: f32 = 0.72;
            for axis in 0..2 {
                let raw = (delta[axis] / dt_clamped).clamp(-2400.0, 2400.0);
                self.velocity[axis] = self.velocity[axis] * (1.0 - ALPHA) + raw * ALPHA;
            }
        }
        self.last_delta = delta;
        self.last_time_s = time_s;
        (self.velocity, self.decay_streak >= 3)
    }

    /// Returns the most recently estimated logical-pixel velocity in px/s.
    pub const fn velocity(self) -> [f32; 2] {
        self.velocity
    }

    /// Resets the tracker to idle with zero velocity.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
