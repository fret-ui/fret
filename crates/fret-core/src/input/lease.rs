//! Retained input leases for one pointer contact or keyboard activation.

use crate::{NodeId, OccupantId, UiTree, behaviors::Interaction};

use super::{
    ArenaCandidateId, CandidateState, CaptureRequest, GestureId, InputDeviceId, InputEvent,
    InputResponse, InputRoutingVerdict, KeyCode, PhysicalSequenceId, PointerButton, PointerCapture,
    PointerId, PointerLockCursor, SeatId, SeatStamp, SequencePhase, TransactionId,
};

type PointerContact = (InputDeviceId, PointerId);

/// Input routing evidence used by the lease after Core dispatch.
#[derive(Debug, Clone, Copy)]
pub struct PointerRoute<'a> {
    surface: NodeId,
    seat: SeatId,
    device: InputDeviceId,
    event: &'a InputEvent,
    target: Option<NodeId>,
    capture_token_before: Option<TransactionId>,
    gesture_before: Option<GestureId>,
    composing: bool,
    cleanup_only: bool,
}

impl<'a> PointerRoute<'a> {
    /// Identifies one routed event on a surface, seat, and physical device.
    pub fn new(
        surface: NodeId,
        seat: SeatId,
        device: InputDeviceId,
        event: &'a InputEvent,
    ) -> Self {
        Self {
            surface,
            seat,
            device,
            event,
            target: None,
            capture_token_before: None,
            gesture_before: None,
            composing: false,
            cleanup_only: false,
        }
    }

    /// Routes a dispatched event with Core's release credentials and ownership verdict.
    pub fn from_response(surface: NodeId, event: &'a InputEvent, response: &InputResponse) -> Self {
        let mut route = Self::new(surface, response.seat, response.pointer_device, event)
            .with_target(response.target)
            .with_composing(response.ime_owned)
            .with_cleanup_only(
                response.suppressed || response.verdict == InputRoutingVerdict::CleanupOnly,
            );
        if let Some(capture) = response.released_capture {
            route = route.with_capture_before(capture.token, capture.gesture);
        }
        route
    }

    /// Records the target returned by input dispatch.
    #[must_use]
    pub fn with_target(mut self, target: Option<NodeId>) -> Self {
        self.target = target;
        self
    }

    /// Records the capture token and gesture observed before input dispatch.
    #[must_use]
    pub fn with_capture_before(
        mut self,
        token: Option<TransactionId>,
        gesture: Option<GestureId>,
    ) -> Self {
        self.capture_token_before = token;
        self.gesture_before = gesture;
        self
    }

    /// Records whether the input method owned composition before dispatch.
    #[must_use]
    pub fn with_composing(mut self, composing: bool) -> Self {
        self.composing = composing;
        self
    }

    /// Marks a route that may retire interaction state and cannot start new work.
    #[must_use]
    pub fn with_cleanup_only(mut self, cleanup_only: bool) -> Self {
        self.cleanup_only = cleanup_only;
        self
    }

    /// Presenting root for this event.
    pub fn surface(self) -> NodeId {
        self.surface
    }

    /// Seat to which the event is routed.
    pub fn seat(self) -> SeatId {
        self.seat
    }

    /// Physical input device associated with the event.
    pub fn device(self) -> InputDeviceId {
        self.device
    }

    /// Input event received from the host.
    pub fn event(self) -> &'a InputEvent {
        self.event
    }

    /// Target resolved by input dispatch.
    pub fn target(self) -> Option<NodeId> {
        self.target
    }

    /// Controller capture token observed before input dispatch.
    pub fn capture_token_before(self) -> Option<TransactionId> {
        self.capture_token_before
    }

    /// Gesture observed before input dispatch.
    pub fn gesture_before(self) -> Option<GestureId> {
        self.gesture_before
    }

    /// Whether the input method owned composition before dispatch.
    pub fn is_composing(self) -> bool {
        self.composing
    }

    /// Whether the event is routed for cleanup only.
    pub fn is_cleanup_only(self) -> bool {
        self.cleanup_only
    }

    /// The device and contact carried by the event, if it is a pointer event.
    pub fn pointer_contact(self) -> Option<(InputDeviceId, PointerId)> {
        Some((self.device, self.event.pointer_id()?))
    }
}

/// The seat, contact, button, and retained owner admitted for one pointer press/drag/hold.
#[derive(Debug, Clone, Copy)]
pub struct PointerLease {
    surface: NodeId,
    seat_stamp: SeatStamp,
    contact: PointerContact,
    button: PointerButton,
    owner: OccupantId,
    capture_token: Option<TransactionId>,
    press_sequence: Option<PhysicalSequenceId>,
    gesture: Option<GestureId>,
}

impl PointerLease {
    /// Observes the initiating press of an arena candidate without acquiring a capture token.
    pub fn observe_press(tree: &UiTree, gesture: GestureId, target: NodeId) -> Option<Self> {
        let sequence = tree.gesture_arena().sequence(gesture)?;
        let lease = Self {
            surface: sequence.surface,
            seat_stamp: sequence.seat_stamp,
            contact: (sequence.key.device, sequence.key.pointer),
            button: sequence.key.button,
            owner: tree.occupant_id(target)?,
            capture_token: None,
            press_sequence: Some(sequence.key.sequence),
            gesture: Some(gesture),
        };
        (lease.is_pointer_live(tree) && lease.has_capture(tree)).then_some(lease)
    }

    /// Atomically claims a non-edit pointer capture for a pre-dispatch `PointerDown`
    /// before `UiTree::dispatch` runs (for example, eyedropper interception).
    pub fn claim_pre_dispatch_pointer(
        tree: &mut UiTree,
        input: PointerRoute<'_>,
        owner: NodeId,
        button: PointerButton,
        cancel_on_escape: bool,
    ) -> Option<Self> {
        let InputEvent::PointerDown {
            id: pointer,
            button: pressed,
            ..
        } = *input.event
        else {
            return None;
        };
        if input.cleanup_only || pressed != button {
            return None;
        }
        let device = input.device;
        if tree
            .controller_capture_token_for_device(device, pointer)
            .is_some()
            || tree
                .dispatched_press_key(input.surface, device, pointer, button)
                .is_some()
        {
            return None;
        }
        let mut lease = Self {
            surface: input.surface,
            seat_stamp: tree.seat_stamp(input.seat),
            contact: (device, pointer),
            button,
            owner: tree.occupant_id(owner)?,
            capture_token: None,
            press_sequence: None,
            gesture: None,
        };
        if !lease.is_pointer_live(tree) {
            return None;
        }
        let spec = PointerCapture {
            id: pointer,
            target: lease.owner.node,
            button,
            pointer_lock: false,
            cancel_on_escape,
        };
        if !tree.capture_pointer(CaptureRequest::controller_pointer(spec).with_device(device)) {
            return None;
        }
        lease.capture_token = tree.controller_capture_token_for_device(device, pointer);
        lease.capture_token.is_some().then_some(lease)
    }

    /// Creates an edit lease for a dispatched primary-button down.
    pub fn new(tree: &UiTree, input: PointerRoute<'_>, owner: NodeId) -> Option<Self> {
        Self::new_with_button(tree, input, owner, PointerButton::Primary)
    }

    /// Creates an edit lease for a dispatched down of the specified button.
    pub fn new_with_button(
        tree: &UiTree,
        input: PointerRoute<'_>,
        owner: NodeId,
        button: PointerButton,
    ) -> Option<Self> {
        let lease = Self::for_input(tree, input, owner, button)?;
        lease.is_live(tree).then_some(lease)
    }

    /// Creates a pointer-eligible lease for a dispatched down of the specified button.
    pub fn new_pointer_with_button(
        tree: &UiTree,
        input: PointerRoute<'_>,
        owner: NodeId,
        button: PointerButton,
    ) -> Option<Self> {
        let lease = Self::for_input(tree, input, owner, button)?;
        lease.is_pointer_live(tree).then_some(lease)
    }

    fn for_input(
        tree: &UiTree,
        input: PointerRoute<'_>,
        owner: NodeId,
        button: PointerButton,
    ) -> Option<Self> {
        let InputEvent::PointerDown {
            id: pointer,
            button: pressed,
            ..
        } = *input.event
        else {
            return None;
        };
        if input.cleanup_only || pressed != button {
            return None;
        }
        let device = input.device;
        let press = tree.dispatched_press_key(input.surface, device, pointer, button)?;
        Some(Self {
            surface: input.surface,
            seat_stamp: tree.seat_stamp(input.seat),
            contact: (device, pointer),
            button,
            owner: tree.occupant_id(owner)?,
            capture_token: None,
            press_sequence: Some(press.sequence),
            gesture: tree.pointer_gesture_for_device(input.surface, device, pointer, button),
        })
    }

    /// Presenting root that admitted the initiating press.
    pub fn surface(self) -> NodeId {
        self.surface
    }

    /// Seat identity and retirement generation captured at press time.
    pub fn seat_stamp(self) -> SeatStamp {
        self.seat_stamp
    }

    /// Device and pointer identifying the initiating contact.
    pub fn contact(self) -> (InputDeviceId, PointerId) {
        self.contact
    }

    /// Button that initiated the interaction.
    pub fn button(self) -> PointerButton {
        self.button
    }

    /// Retained occupant that owns the interaction.
    pub fn owner(self) -> OccupantId {
        self.owner
    }

    /// Ownership token for the claimed capture, if any.
    pub fn capture_token(self) -> Option<TransactionId> {
        self.capture_token
    }

    /// Arena sequence associated with the press, if any.
    pub fn gesture(self) -> Option<GestureId> {
        self.gesture
    }

    /// Seat owning the interaction.
    pub fn seat(self) -> SeatId {
        self.seat_stamp.seat
    }

    /// Physical device owning the pointer.
    pub fn device(self) -> InputDeviceId {
        self.contact.0
    }

    /// Pointer ID within this lease's device.
    pub fn pointer(self) -> PointerId {
        self.contact.1
    }

    /// Retargets the lease to another occupant without carrying a capture token.
    pub fn for_owner(self, tree: &UiTree, owner: NodeId) -> Option<Self> {
        Some(Self {
            owner: tree.occupant_id(owner)?,
            capture_token: None,
            ..self
        })
    }

    /// Whether this route belongs to the lease's surface, seat, and contact.
    pub fn matches_input(self, input: PointerRoute<'_>) -> bool {
        self.surface == input.surface
            && self.seat() == input.seat
            && input.pointer_contact() == Some(self.contact)
    }

    /// Whether this route cancels the lease. Claimed captures survive pointer leave.
    pub fn matches_cancel(self, input: PointerRoute<'_>) -> bool {
        self.surface == input.surface
            && match input.event {
                InputEvent::WindowFocus(false) => true,
                InputEvent::Cancel { seat, .. } => *seat == self.seat() && !input.composing,
                InputEvent::KeyDown {
                    stroke,
                    repeat: false,
                } => {
                    input.seat == self.seat()
                        && stroke.key == KeyCode::Escape
                        && !stroke.modifiers.shortcut()
                        && !input.composing
                }
                InputEvent::PointerCancel { .. } => input.pointer_contact() == Some(self.contact),
                InputEvent::PointerLeave { .. } if self.capture_token.is_none() => {
                    input.pointer_contact() == Some(self.contact)
                }
                _ => false,
            }
    }

    /// A cleanup-only termination that Core filtered while preserving this capture or
    /// the initiating press, whose implicit capture may still belong to a hit child.
    pub fn is_stale_termination(self, tree: &UiTree, input: PointerRoute<'_>) -> bool {
        input.is_cleanup_only()
            && self.matches_input(input)
            && match input.event {
                InputEvent::PointerUp { button, .. } => *button == self.button,
                InputEvent::PointerCancel { .. } => true,
                _ => false,
            }
            && self.can_claim_capture(tree)
    }

    /// Whether the owner, seat, and edit route are still live.
    pub fn is_live(self, tree: &UiTree) -> bool {
        self.is_pointer_live(tree)
            && tree.can_interact_for_seat(
                self.surface,
                self.seat(),
                self.owner.node,
                Interaction::Edit,
            )
    }

    /// Whether the owner, seat, and pointer route are still live.
    pub fn is_pointer_live(self, tree: &UiTree) -> bool {
        self.owner.is_live_in(tree)
            && tree.is_seat_stamp_live(self.seat_stamp)
            && tree.pointer_device_seat(self.device()) == self.seat()
            && tree.window_has_focus(self.surface)
            && tree.interaction_root(self.owner.node) == self.surface
            && tree.can_interact_for_seat(
                self.surface,
                self.seat(),
                self.owner.node,
                Interaction::Pointer,
            )
    }

    /// Whether the same press or claimed capture is still routed to the owner.
    pub fn has_capture(self, tree: &UiTree) -> bool {
        self.has_capture_at(tree, self.owner)
    }

    /// A pending candidate uses the implicit capture at its original hit.
    pub fn has_capture_at(self, tree: &UiTree, owner: OccupantId) -> bool {
        owner.is_live_in(tree)
            && tree
                .pointer_capture_for_device(self.device(), self.pointer())
                .is_some_and(|capture| {
                    capture.target == owner.node && capture.button == self.button
                })
            && tree.controller_capture_token_for_device(self.device(), self.pointer())
                == self.capture_token
            && (self.capture_token.is_some()
                || self.gesture.is_some_and(|gesture| {
                    tree.pointer_gesture_for_device(
                        self.surface,
                        self.device(),
                        self.pointer(),
                        self.button,
                    ) == Some(gesture)
                }))
    }

    /// Matches the capture that Core removed while routing this release.
    pub fn accepts_release(
        self,
        input: PointerRoute<'_>,
        capture: Option<PointerCapture>,
        target: NodeId,
    ) -> bool {
        !input.cleanup_only
            && self.matches_input(input)
            && matches!(
                input.event,
                InputEvent::PointerUp { button, .. } if *button == self.button
            )
            && input.target == Some(target)
            && capture.is_some_and(|capture| {
                capture.id == self.pointer()
                    && capture.target == target
                    && capture.button == self.button
            })
            && input.capture_token_before == self.capture_token
            && (self.capture_token.is_some()
                || self.gesture.is_some() && input.gesture_before == self.gesture)
    }

    /// Current arena state of a candidate on the lease's sequence.
    pub fn candidate_state(
        self,
        tree: &UiTree,
        candidate: ArenaCandidateId,
    ) -> Option<CandidateState> {
        tree.gesture_arena()
            .candidate_state(self.gesture?, candidate)
    }

    /// Whether the sequence ended with the given candidate as its winner.
    pub fn ended_as_winner(self, tree: &UiTree, candidate: ArenaCandidateId) -> bool {
        self.gesture
            .and_then(|gesture| tree.gesture_arena().sequence(gesture))
            .is_some_and(|sequence| {
                sequence.phase == SequencePhase::Ended && sequence.winner == Some(candidate)
            })
    }

    /// Withdraws a candidate from the lease's sequence.
    pub fn cancel_candidate(self, tree: &mut UiTree, candidate: ArenaCandidateId) {
        if let Some(gesture) = self.gesture {
            tree.cancel_gesture_candidate(gesture, candidate);
        }
    }

    /// Claims edit capture, optionally through a registered drag candidate.
    pub fn claim(&mut self, tree: &mut UiTree, candidate: Option<ArenaCandidateId>) -> bool {
        self.claim_with_options(tree, candidate, false, true, PointerLockCursor::Visible)
    }

    /// Claims edit capture with explicit lock, cursor, and cancellation options.
    pub fn claim_with_options(
        &mut self,
        tree: &mut UiTree,
        candidate: Option<ArenaCandidateId>,
        pointer_lock: bool,
        cancel_on_escape: bool,
        cursor: PointerLockCursor,
    ) -> bool {
        let spec = PointerCapture {
            id: self.pointer(),
            target: self.owner.node,
            button: self.button,
            pointer_lock,
            cancel_on_escape,
        };
        let request = if let Some(candidate) = candidate {
            let Some(gesture) = self.gesture else {
                return false;
            };
            CaptureRequest::gesture_edit(gesture, candidate, spec)
        } else {
            CaptureRequest::controller_edit(spec)
        };
        if !self.is_live(tree) || !self.claim_capture(tree, request.with_lock_cursor(cursor)) {
            return false;
        }
        if candidate.is_none() {
            self.gesture = None;
        }
        true
    }

    /// Acquires a standard non-edit pointer capture (e.g. menu bar / trigger press).
    pub fn claim_pointer(&mut self, tree: &mut UiTree, cancel_on_escape: bool) -> bool {
        let spec = PointerCapture {
            id: self.pointer(),
            target: self.owner.node,
            button: self.button,
            pointer_lock: false,
            cancel_on_escape,
        };
        self.is_pointer_live(tree)
            && self.claim_capture(tree, CaptureRequest::controller_pointer(spec))
    }

    fn claim_capture(&mut self, tree: &mut UiTree, request: CaptureRequest) -> bool {
        if !self.can_claim_capture(tree)
            || !tree.capture_pointer(request.with_device(self.device()))
        {
            return false;
        }
        self.capture_token =
            tree.controller_capture_token_for_device(self.device(), self.pointer());
        self.capture_token.is_some()
    }

    fn can_claim_capture(self, tree: &UiTree) -> bool {
        if self.capture_token.is_some() {
            return self.has_capture(tree);
        }
        let Some(press_sequence) = self.press_sequence else {
            return false;
        };
        tree.controller_capture_token_for_device(self.device(), self.pointer())
            .is_none()
            && tree
                .dispatched_press_key(self.surface, self.device(), self.pointer(), self.button)
                .is_some_and(|key| key.sequence == press_sequence)
    }

    /// Transfers this lease's claimed capture to a new owner and adopts its rotated token.
    pub fn transfer_capture(&mut self, tree: &mut UiTree, target: NodeId) -> bool {
        let Some(mut next) = self.for_owner(tree, target) else {
            return false;
        };
        if !next.is_pointer_live(tree)
            || self.capture_token.is_none()
            || !self.has_capture(tree)
            || !tree.transfer_pointer_capture_for_device(self.device(), self.pointer(), target)
        {
            return false;
        }
        next.capture_token =
            tree.controller_capture_token_for_device(self.device(), self.pointer());
        *self = next;
        true
    }

    /// Transfers this lease's claimed capture to `target`, or reclaims pointer capture for
    /// `target` when the previous owner retired synchronously while the same press stays held.
    pub fn transfer_or_reclaim_pointer(
        &mut self,
        tree: &mut UiTree,
        target: NodeId,
        cancel_on_escape: bool,
    ) -> bool {
        if self.has_capture(tree) {
            return self.transfer_capture(tree, target);
        }
        let (Some(token), Some(press_sequence)) = (self.capture_token, self.press_sequence) else {
            return false;
        };
        let Some(mut next) = self.for_owner(tree, target) else {
            return false;
        };
        if !next.is_pointer_live(tree) {
            return false;
        }
        let spec = PointerCapture {
            id: next.pointer(),
            target: next.owner.node,
            button: next.button,
            pointer_lock: false,
            cancel_on_escape,
        };
        next.capture_token =
            tree.reclaim_pointer_capture(self.surface, self.device(), spec, token, press_sequence);
        if next.capture_token.is_none() {
            return false;
        }
        *self = next;
        true
    }

    /// Takes ownership of an implicit press while keeping its gesture candidates alive.
    pub fn claim_press(&mut self, tree: &mut UiTree) -> bool {
        if !self.is_pointer_live(tree) || !self.has_capture(tree) {
            return false;
        }
        let Some(capture) = tree
            .pointer_capture_for_device(self.device(), self.pointer())
            .filter(|capture| capture.target == self.owner.node && capture.button == self.button)
        else {
            return false;
        };
        if let Some(token) = tree.lease_pointer_press(self.device(), capture) {
            self.capture_token = Some(token);
            true
        } else {
            false
        }
    }

    /// A pending gesture borrows the press capture. Only a capture claimed by this lease can release it.
    pub fn release(self, tree: &mut UiTree) -> bool {
        self.capture_token.is_some()
            && self.has_capture(tree)
            && tree.release_pointer_capture_for_device(
                self.device(),
                self.pointer(),
                self.owner.node,
            )
    }
}

/// An edit drag that claims capture when its initiating pointer moves past tap slop.
#[derive(Debug)]
pub struct SlopDragLease {
    lease: PointerLease,
    anchor: [f32; 2],
    slop: f32,
    state: DragState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragState {
    Armed,
    Active,
    Ended,
}

impl SlopDragLease {
    /// Arms a drag at the press point using the tree's slop for that pointer modality.
    pub fn new(tree: &UiTree, lease: PointerLease, anchor: [f32; 2]) -> Self {
        Self {
            lease,
            anchor,
            slop: tree.gesture_slop(lease.pointer()),
            state: DragState::Armed,
        }
    }

    /// Overrides the threshold in logical pixels with a finite nonnegative distance.
    #[must_use]
    pub fn with_slop(mut self, slop: f32) -> Self {
        if slop.is_finite() && slop >= 0.0 {
            self.slop = slop;
        }
        self
    }

    /// Initiating pointer lease, including the capture token after promotion.
    pub fn pointer_lease(&self) -> PointerLease {
        self.lease
    }

    /// Surface-local press point.
    pub fn anchor(&self) -> [f32; 2] {
        self.anchor
    }

    /// Distance the pointer must exceed to start dragging.
    pub fn slop(&self) -> f32 {
        self.slop
    }

    /// Whether the drag is waiting for threshold crossing.
    pub fn is_armed(&self) -> bool {
        self.state == DragState::Armed
    }

    /// Whether the drag has promoted to active capture.
    pub fn is_active(&self) -> bool {
        self.state == DragState::Active
    }

    /// Processes a routed event and reports whether the drag owns this motion.
    /// A matching release, cancellation, or loss of eligibility ends the lease.
    pub fn update(&mut self, tree: &mut UiTree, input: PointerRoute<'_>) -> bool {
        if self.state == DragState::Ended {
            return false;
        }
        let matches = self.lease.matches_input(input);
        let owns_press = if self.is_active() {
            self.lease.has_capture(tree)
        } else {
            self.armed_press_is_current(tree)
        };
        let terminated = self.lease.matches_cancel(input)
            || matches
                && matches!(input.event, InputEvent::PointerUp { button, .. } if *button == self.lease.button);
        if (terminated && !self.lease.is_stale_termination(tree, input))
            || !self.lease.is_live(tree)
            || !owns_press
        {
            self.end(tree);
            return false;
        }
        let InputEvent::PointerMove { point, .. } = input.event else {
            return false;
        };
        if !matches || input.cleanup_only || !point.iter().all(|axis| axis.is_finite()) {
            return false;
        }
        if self.is_active() {
            return true;
        }
        let distance = (f64::from(point[0]) - f64::from(self.anchor[0]))
            .hypot(f64::from(point[1]) - f64::from(self.anchor[1]));
        if !distance.is_finite() || distance <= f64::from(self.slop) {
            return false;
        }
        if !self.lease.claim(tree, None) {
            self.end(tree);
            return false;
        }
        self.state = DragState::Active;
        true
    }

    fn armed_press_is_current(&self, tree: &UiTree) -> bool {
        let lease = self.lease;
        lease.can_claim_capture(tree)
            && lease.gesture.is_none_or(|gesture| {
                tree.pointer_gesture_for_device(
                    lease.surface(),
                    lease.device(),
                    lease.pointer(),
                    lease.button(),
                ) == Some(gesture)
                    && tree
                        .gesture_arena()
                        .sequence(gesture)
                        .is_some_and(|sequence| {
                            matches!(
                                sequence.phase,
                                SequencePhase::Collecting | SequencePhase::Pending
                            )
                        })
            })
    }

    /// Ends the drag, releasing any capture owned by the lease and reporting whether it was active.
    pub fn end(&mut self, tree: &mut UiTree) -> bool {
        let was_active = self.is_active();
        if self.state != DragState::Ended {
            self.lease.release(tree);
            self.state = DragState::Ended;
        }
        was_active
    }
}

/// Seat-stamped keyboard activation lease for multi-seat Space/Hold controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPressLease {
    surface: NodeId,
    seat_stamp: SeatStamp,
    owner: OccupantId,
}

impl KeyPressLease {
    /// Captures the current seat generation and target occupant for a key press.
    pub fn new(tree: &UiTree, surface: NodeId, seat: SeatId, target: NodeId) -> Option<Self> {
        Some(Self {
            surface,
            seat_stamp: tree.seat_stamp(seat),
            owner: tree.occupant_id(target)?,
        })
    }

    /// Presenting root that admitted the key press.
    pub fn surface(self) -> NodeId {
        self.surface
    }

    /// Seat identity and retirement generation captured at press time.
    pub fn seat_stamp(self) -> SeatStamp {
        self.seat_stamp
    }

    /// Occupant that owned keyboard focus when the press was admitted.
    pub fn owner(self) -> OccupantId {
        self.owner
    }

    /// Seat owning the interaction.
    pub fn seat(self) -> SeatId {
        self.seat_stamp.seat
    }

    /// Whether the original owner still has edit eligibility and focus for this seat.
    pub fn is_live(self, tree: &UiTree) -> bool {
        self.owner.is_live_in(tree)
            && tree.is_seat_stamp_live(self.seat_stamp)
            && tree.window_has_focus(self.surface)
            && tree.interaction_root(self.owner.node) == self.surface
            && tree.focused_for_seat(self.seat()) == Some(self.owner.node)
            && tree.can_interact_for_seat(
                self.surface,
                self.seat(),
                self.owner.node,
                Interaction::Edit,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActiveInputDevice, KeyStroke, Modifiers, NodeKind, NodeStyle};
    use fret_render::Rect;

    fn claimed_pointer() -> (UiTree, NodeId, PointerLease) {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let owner = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        for node in [root, owner] {
            tree.node_mut(node)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
                .unwrap();
        }
        let down = InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: [20.0, 20.0],
        };
        let response = tree.dispatch(root, down.clone(), Default::default());
        let mut lease = PointerLease::new(
            &tree,
            PointerRoute::from_response(root, &down, &response),
            owner,
        )
        .unwrap();
        assert!(lease.claim_pointer(&mut tree, true));
        (tree, root, lease)
    }

    #[test]
    fn released_capture_cannot_be_reclaimed_by_a_lease_copy() {
        let (mut tree, root, lease) = claimed_pointer();
        let mut copy = lease;
        assert!(lease.release(&mut tree));
        assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
        assert!(tree.pointer_capture(lease.pointer()).is_none());
    }

    #[test]
    fn cancelled_capture_cannot_be_reclaimed_by_a_lease_copy() {
        for event in [
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                repeat: false,
            },
            InputEvent::WindowFocus(false),
        ] {
            let (mut tree, root, mut copy) = claimed_pointer();
            let _ = tree.dispatch(root, event, Default::default());
            assert!(!copy.has_capture(&tree));
            if !tree.window_has_focus(root) {
                let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
            }
            assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
            assert!(tree.pointer_capture(copy.pointer()).is_none());
        }
    }

    #[test]
    fn unmounted_capture_handoff_expires_before_the_next_routed_input() {
        let (mut tree, root, mut lease) = claimed_pointer();
        assert!(tree.remove_subtree(lease.owner().node));
        let motion = InputEvent::PointerMove {
            id: lease.pointer(),
            point: [30.0, 20.0],
            delta: [10.0, 0.0],
        };
        let response = tree.dispatch(root, motion, Default::default());
        assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        assert!(!lease.transfer_or_reclaim_pointer(&mut tree, root, true));
    }

    #[test]
    fn only_the_last_capture_token_can_reclaim_each_unmounted_press_once() {
        let (mut tree, root, mut lease) = claimed_pointer();
        let next = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let mut original = lease;
        assert!(tree.remove_subtree(lease.owner().node));
        assert!(!lease.transfer_or_reclaim_pointer(&mut tree, original.owner().node, true));
        assert!(lease.transfer_or_reclaim_pointer(&mut tree, next, true));
        assert_ne!(original.capture_token(), lease.capture_token());
        assert!(tree.remove_subtree(next));
        assert!(!original.transfer_or_reclaim_pointer(&mut tree, root, true));
        let mut copy = lease;
        assert!(lease.transfer_or_reclaim_pointer(&mut tree, root, true));
        assert!(lease.release(&mut tree));
        assert!(!copy.transfer_or_reclaim_pointer(&mut tree, root, true));
    }

    #[test]
    fn cancel_respects_ime_ownership_and_ignores_repeated_escape() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 100.0, 50.0))
            .unwrap();
        let pointer = PointerId::Mouse;
        let down = InputEvent::PointerDown {
            id: pointer,
            button: PointerButton::Primary,
            point: [20.0, 20.0],
        };
        let dispatch = tree.dispatch(root, down.clone(), Default::default());
        let lease = PointerLease::new(
            &tree,
            PointerRoute::from_response(root, &down, &dispatch),
            root,
        )
        .unwrap();
        let route = |event| PointerRoute::new(root, SeatId::PRIMARY, InputDeviceId::DEFAULT, event);
        let cancel = InputEvent::Cancel {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        };
        let escape = |repeat| InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat,
        };
        let first_escape = escape(false);
        let repeated_escape = escape(true);
        for event in [&cancel, &first_escape] {
            assert!(lease.matches_cancel(route(event)));
            assert!(!lease.matches_cancel(route(event).with_composing(true)));
        }
        assert!(!lease.matches_cancel(route(&repeated_escape)));
    }
}
