use crate::{
    InputRoutePolicy, NodeId, OccupantId, PseudoState, UiTree,
    behaviors::Interaction,
    input::{
        ButtonPress, ButtonState, Capture, CaptureMode, ChangeReason, GestureSlop, HoverKey,
        InputDeviceId, Modifiers, PhysicalSequenceId, PointerButton, PointerCapture, PointerId,
        PointerLockCursor, TransactionId,
        arena::{ArenaCandidateId, CandidateState, GestureId, GestureSpec, SequencePhase},
        capture::TouchScroll,
        pen::PEN_TAP_SLOP,
        take_by,
    },
    tree::accessors,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferPressPolicy {
    Clear,
    PreservePrevious,
    RedirectToTarget,
}

/// Ownership and edit policy for a pointer capture request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CaptureKind {
    /// Explicit pointer routing with no controller token or edit lifecycle.
    Pointer,
    /// Pointer routing with a controller ownership token.
    ControllerPointer,
    /// Edit routing with terminal delivery for bound path edits handled by the tree.
    Edit,
    /// Edit routing with a token and terminal delivery owned by the controller.
    ControllerEdit,
    /// Controller edit routing tied to an admitted arena candidate.
    GestureEdit {
        /// Sequence containing the drag candidate.
        gesture: GestureId,
        /// Candidate registered for the target's current occupant.
        candidate: ArenaCandidateId,
    },
}

/// A request to route an identified pointer to a retained node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CaptureRequest {
    kind: CaptureKind,
    spec: PointerCapture,
    device: Option<InputDeviceId>,
    lock_cursor: PointerLockCursor,
    pressed: bool,
}

impl CaptureRequest {
    fn new(kind: CaptureKind, spec: PointerCapture, lock_cursor: PointerLockCursor) -> Self {
        Self {
            kind,
            spec,
            device: None,
            lock_cursor,
            pressed: false,
        }
    }

    /// Requests explicit pointer routing.
    pub fn pointer(spec: PointerCapture) -> Self {
        Self::new(CaptureKind::Pointer, spec, PointerLockCursor::Hidden)
    }

    /// Requests pointer routing with a controller token.
    pub fn controller_pointer(spec: PointerCapture) -> Self {
        Self::new(
            CaptureKind::ControllerPointer,
            spec,
            PointerLockCursor::Visible,
        )
    }

    /// Requests capture for an edit that ends if its target becomes read-only.
    pub fn edit(spec: PointerCapture) -> Self {
        Self::new(CaptureKind::Edit, spec, PointerLockCursor::Hidden)
    }

    /// Requests edit capture with controller-owned terminal delivery.
    pub fn controller_edit(spec: PointerCapture) -> Self {
        Self::new(CaptureKind::ControllerEdit, spec, PointerLockCursor::Hidden)
    }

    /// Requests edit capture for a winning drag or reserves unlocked capture for a
    /// pending non-touch drag. The device defaults to the gesture's device.
    pub fn gesture_edit(
        gesture: GestureId,
        candidate: ArenaCandidateId,
        spec: PointerCapture,
    ) -> Self {
        Self::new(
            CaptureKind::GestureEdit { gesture, candidate },
            spec,
            PointerLockCursor::Hidden,
        )
    }

    /// Identifies the physical device. A gesture capture must use the gesture's device.
    #[must_use]
    pub fn with_device(mut self, device: InputDeviceId) -> Self {
        self.device = Some(device);
        self
    }

    /// Sets cursor visibility while platform pointer lock is active.
    #[must_use]
    pub fn with_lock_cursor(mut self, cursor: PointerLockCursor) -> Self {
        self.lock_cursor = cursor;
        self
    }

    /// Preserves `PseudoState::ACTIVE` (`.pressed`) on the capture target while held.
    #[must_use]
    pub fn with_pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
        self
    }

    /// Requested ownership and edit policy.
    pub fn kind(self) -> CaptureKind {
        self.kind
    }

    /// Pointer, button, target, and lock and cancellation flags.
    pub fn spec(self) -> PointerCapture {
        self.spec
    }

    /// Explicit device, if supplied. Other requests use the gesture device or the default device.
    pub fn device(self) -> Option<InputDeviceId> {
        self.device
    }

    /// Requested cursor policy under pointer lock.
    pub fn lock_cursor(self) -> PointerLockCursor {
        self.lock_cursor
    }
}

impl CaptureMode {
    pub(super) fn edits(self) -> bool {
        matches!(
            self,
            Self::BoundEdit | Self::ControllerEdit | Self::GestureEdit(..)
        )
    }

    pub(in crate::input) fn captures_path_edits(self) -> bool {
        matches!(self, Self::BoundEdit | Self::ExplicitPointer)
    }
}

impl UiTree {
    accessors! {
        pub(in crate::input) fn captures(&self) -> impl Iterator<Item = Capture> + '_ =
            self.input.captures.iter().map(|capture| capture.route);
        pub(in crate::input) fn capture_for(&self, device: InputDeviceId, id: PointerId) -> Option<Capture> =
            self.captures().find(|c| c.device == device && c.spec.id == id);
        pub(in crate::input) fn capture(&self, id: PointerId) -> Option<Capture> = self.capture_for(InputDeviceId::DEFAULT, id);
        /// Returns retained capture for a pointer on the default input device.
        pub fn pointer_capture(&self, id: PointerId) -> Option<PointerCapture> = Some(self.capture(id)?.spec);
        /// Reports capture for an explicitly identified physical device.
        pub fn pointer_capture_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<PointerCapture> =
            Some(self.capture_for(device, id)?.spec);
        /// Returns the controller transaction owning capture on the default device, if any.
        pub fn controller_capture_token(&self, id: PointerId) -> Option<TransactionId> = self.capture(id)?.token;
        /// Returns the controller transaction owning capture for this physical pointer, if any.
        pub fn controller_capture_token_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<TransactionId> = self.capture_for(device, id)?.token;
        /// Reports retained captures with their owning surface, including ineligible captures.
        pub fn pointer_captures(&self) -> impl Iterator<Item = (NodeId, PointerCapture)> + '_ =
            self.captures().map(|capture| (capture.surface, capture.spec));
        /// Reports retained captures with their physical device and owning surface.
        pub fn pointer_captures_with_devices(&self) -> impl Iterator<Item = (InputDeviceId, NodeId, PointerCapture)> + '_ =
            self.captures().map(|capture| (capture.device, capture.surface, capture.spec));
        /// Iterates active captures whose targets remain eligible on their captured surfaces.
        pub fn eligible_pointer_captures(&self) -> impl Iterator<Item = PointerCapture> + '_ =
            self.captures().filter(|&capture| self.capture_available(capture)).map(|capture| capture.spec);
        /// Whether an active lock for this pointer asks the platform to hide the cursor.
        pub fn pointer_lock_hides_cursor(&self, id: PointerId) -> bool = self.pointer_lock_hides_cursor_for_device(InputDeviceId::DEFAULT, id);
        /// Whether the specified device and pointer have a lock requesting a hidden cursor.
        pub fn pointer_lock_hides_cursor_for_device(&self, device: InputDeviceId, id: PointerId) -> bool = self.capture_for(device, id)
            .is_some_and(|capture| capture.spec.pointer_lock && capture.lock_cursor == PointerLockCursor::Hidden);
        /// Consecutive click count on the active implicit press for this pointer.
        pub fn pointer_press_count(&self, id: PointerId) -> Option<u8> = Some(self.capture(id)?.press?.count);
        /// Consecutive click count on the specified device's active implicit press.
        pub fn pointer_press_count_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<u8> = Some(self.capture_for(device, id)?.press?.count);
        /// Modifier state from the beginning of the specified device's implicit press.
        pub fn pointer_press_modifiers_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<Modifiers> =
            Some(self.capture_for(device, id)?.press?.modifiers);
        /// Sets the logical-pixel travel required to begin drag and scrub gestures.
        pub fn set_gesture_slop(&mut self, slop: GestureSlop) -> () = {
            let valid = |value: f32, fallback| if value.is_finite() && value >= 0.0 { value } else { fallback };
            let default = GestureSlop::default();
            self.input.gesture_slop = GestureSlop { mouse: valid(slop.mouse, default.mouse), touch: valid(slop.touch, default.touch) };
        };
        /// Returns the travel threshold for drag and scrub recognition in logical pixels.
        pub fn gesture_slop(&self, pointer: PointerId) -> f32 = if matches!(pointer, PointerId::Touch(_)) {
            self.input.gesture_slop.touch
        } else {
            self.input.gesture_slop.mouse
        };
        pub(in crate::input) fn tap_slop(&self, pointer: PointerId) -> f32 = if matches!(pointer, PointerId::Pen(_)) {
            PEN_TAP_SLOP
        } else {
            self.gesture_slop(pointer)
        };
        pub(in crate::input) fn capture_available(&self, capture: Capture) -> bool =
            self.pointer_target_eligible(
                capture.surface,
                capture.device,
                capture.seat,
                capture.spec.target,
                true,
                capture.mode.edits(),
            );
    }

    /// Claims pointer capture according to the request's ownership and edit policy.
    #[must_use]
    pub fn capture_pointer(&mut self, request: CaptureRequest) -> bool {
        let CaptureRequest {
            kind,
            spec,
            device,
            lock_cursor,
            pressed,
        } = request;
        let explicit_or_default = device.unwrap_or_default();
        let (device, mode) = match kind {
            CaptureKind::GestureEdit { gesture, candidate } => {
                let Some(device) = self.gesture_capture_device(gesture, candidate, spec, device)
                else {
                    return false;
                };
                (device, CaptureMode::GestureEdit(gesture, candidate))
            }
            CaptureKind::Pointer => (explicit_or_default, CaptureMode::ExplicitPointer),
            CaptureKind::ControllerPointer => (explicit_or_default, CaptureMode::ControllerPointer),
            CaptureKind::Edit => (explicit_or_default, CaptureMode::BoundEdit),
            CaptureKind::ControllerEdit => (explicit_or_default, CaptureMode::ControllerEdit),
        };
        self.capture_pointer_for(device, spec, mode, lock_cursor, pressed)
    }

    /// Grants one exclusive lease of an implicit press while preserving tap and pan recognition.
    pub fn lease_pointer_press(
        &mut self,
        device: InputDeviceId,
        spec: PointerCapture,
    ) -> Option<TransactionId> {
        let capture = self
            .input
            .captures
            .iter_mut()
            .map(|entry| &mut entry.route)
            .find(|capture| {
                capture.device == device
                    && capture.spec == spec
                    && capture.mode == CaptureMode::Pointer
                    && capture.press.is_some()
                    && capture.token.is_none()
            })?;
        let token = TransactionId::allocate();
        capture.token = Some(token);
        let surface = capture.surface;
        if let Some(gesture) =
            self.pointer_gesture_for_device(surface, device, spec.id, spec.button)
        {
            self.withdraw_pointer_holds(gesture);
        }
        Some(token)
    }

    /// Consumes the implicit press after a Hold candidate has won its arena.
    #[must_use]
    pub fn consume_gesture_hold(
        &mut self,
        gesture: GestureId,
        candidate: ArenaCandidateId,
    ) -> bool {
        let Some(sequence) = self.input.arena.sequence(gesture).copied() else {
            return false;
        };
        let key = sequence.key;
        if sequence.phase != SequencePhase::Won
            || sequence.winner != Some(candidate)
            || self.pointer_gesture_for_device(
                sequence.surface,
                key.device,
                key.pointer,
                key.button,
            ) != Some(gesture)
            || !self
                .input
                .arena
                .candidate_registration(gesture, candidate)
                .is_some_and(|registration| matches!(registration.spec, GestureSpec::Hold { .. }))
            || !self
                .capture_for(key.device, key.pointer)
                .is_some_and(|capture| {
                    capture.mode == CaptureMode::Pointer
                        && capture.token.is_none()
                        && capture.spec.button == key.button
                        && capture.surface == sequence.surface
                        && capture.seat.seat == sequence.seat
                        && self.capture_available(capture)
                })
        {
            return false;
        }
        let _ = self.release_gesture(gesture, sequence.last, sequence.time_ns, false);
        if self
            .input
            .arena
            .sequence(gesture)
            .is_none_or(|sequence| sequence.phase != SequencePhase::Ended)
        {
            return false;
        }
        self.set_capture_for(key.device, key.pointer, None);
        self.suppress_for(key.device, key.pointer, key.button);
        true
    }

    fn gesture_capture_device(
        &self,
        gesture: GestureId,
        candidate: ArenaCandidateId,
        spec: PointerCapture,
        requested_device: Option<InputDeviceId>,
    ) -> Option<InputDeviceId> {
        let surface = self.interaction_root(spec.target);
        let sequence = self.input.arena.sequence(gesture)?;
        let device = sequence.key.device;
        let admitted = match self.input.arena.candidate_state(gesture, candidate) {
            Some(CandidateState::Claimed) => true,
            Some(CandidateState::Pending) => {
                !spec.pointer_lock && !matches!(spec.id, PointerId::Touch(_))
            }
            _ => false,
        };
        if requested_device.is_some_and(|requested| requested != device)
            || self.pointer_gesture_for_device(surface, device, spec.id, spec.button)
                != Some(gesture)
            || !admitted
            || !self
                .input
                .arena
                .candidate_registration(gesture, candidate)
                .is_some_and(|registration| {
                    registration.owner.node == spec.target
                        && self.occupant_epoch(spec.target) == Some(registration.owner.occupant)
                        && matches!(
                            registration.spec,
                            GestureSpec::AxisDrag { .. } | GestureSpec::FreeDrag { .. }
                        )
                })
        {
            return None;
        }
        Some(device)
    }

    fn capture_pointer_for(
        &mut self,
        device: InputDeviceId,
        spec: PointerCapture,
        mode: CaptureMode,
        lock_cursor: PointerLockCursor,
        pressed: bool,
    ) -> bool {
        let surface = self.interaction_root(spec.target);
        let seat = self.pointer_device_seat(device);
        let visual_press = pressed.then(|| self.occupant_id(spec.target)).flatten();
        if self.pointer_transfer_for(device, spec.id).is_some()
            || self.capture_for(device, spec.id).is_some_and(|capture| {
                capture.surface != surface
                    || capture.press.is_none()
                        && capture.spec.target != spec.target
                        && !(matches!(
                            capture.mode,
                            CaptureMode::Pointer | CaptureMode::ExplicitPointer
                        ) && matches!(mode, CaptureMode::GestureEdit(..)))
            })
            || !self.can_interact_for_seat(surface, seat, spec.target, Interaction::Pointer)
            || self.input_route_policy_for_seat(surface, seat, spec.target)
                == InputRoutePolicy::EngineOnly
            || mode.edits()
                && !self.can_interact_for_seat(surface, seat, spec.target, Interaction::Edit)
        {
            return false;
        }
        if let Some(mut old) = self.capture_for(device, spec.id)
            && old.mode.captures_path_edits()
        {
            if old.mode == mode && old.spec == spec && old.seat == self.seat_stamp(seat) {
                if old.lock_cursor != lock_cursor || old.visual_press != visual_press {
                    old.lock_cursor = lock_cursor;
                    old.visual_press = visual_press;
                    self.set_capture_for(device, spec.id, Some(old));
                }
                return true;
            }
            self.cancel_captured_edits(device, spec.id, ChangeReason::CaptureLost);
        }
        if let Some(gesture) =
            self.pointer_gesture_for_device(surface, device, spec.id, spec.button)
            && !matches!(mode, CaptureMode::GestureEdit(id, _) if id == gesture)
        {
            let _ = self.cancel_gesture(gesture);
        }
        self.input.buttons.retain_mut(|press| {
            match (
                press.device == device && press.key.0 == spec.id,
                press.state,
            ) {
                (true, ButtonState::AwaitRelease) => false,
                (true, _) => {
                    press.state = ButtonState::Held;
                    true
                }
                _ => true,
            }
        });
        let sequence = self
            .dispatched_press_key(surface, device, spec.id, spec.button)
            .or_else(|| {
                self.capture_for(device, spec.id)
                    .filter(|capture| capture.spec.button == spec.button)
                    .map(Capture::sequence_key)
            })
            .or_else(|| self.synthetic_press_key(device, spec.id, spec.button));
        let Some(key) = sequence else {
            return false;
        };
        let capture = Capture {
            spec,
            device,
            sequence: key.sequence,
            seat: self.seat_stamp(seat),
            surface,
            press: None,
            visual_press,
            touch_scroll: None,
            mode,
            lock_cursor,
            point: self.pointer_point_for(HoverKey {
                root: surface,
                device,
                id: spec.id,
            }),
            token: matches!(
                mode,
                CaptureMode::ControllerPointer
                    | CaptureMode::ControllerEdit
                    | CaptureMode::GestureEdit(..)
            )
            .then(TransactionId::allocate),
            edge_scroll: None,
        };
        self.set_capture_for(device, spec.id, Some(capture));
        true
    }

    /// Hands an active capture to an eligible node on the same surface.
    /// Keeps the button and lock ownership, while retiring any pending click or touch pan.
    #[must_use]
    pub fn transfer_pointer_capture(&mut self, pointer: PointerId, new_target: NodeId) -> bool {
        self.transfer_pointer_capture_for_device(InputDeviceId::DEFAULT, pointer, new_target)
    }

    /// Hands a specific device's active capture to another node on its surface.
    #[must_use]
    pub fn transfer_pointer_capture_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        new_target: NodeId,
    ) -> bool {
        self.transfer_pointer_capture_inner(device, pointer, new_target, TransferPressPolicy::Clear)
    }

    /// Hands a specific device's active capture to another node while retaining the
    /// prior visual press state on the originating control (e.g. Select trigger drag-open).
    #[must_use]
    pub fn transfer_pointer_capture_preserving_press_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        new_target: NodeId,
    ) -> bool {
        self.transfer_pointer_capture_inner(
            device,
            pointer,
            new_target,
            TransferPressPolicy::PreservePrevious,
        )
    }

    /// Hands a specific device's active capture to another node and redirects visual
    /// `.pressed` state to the new target (e.g. multi-thumb Slider ownership swap).
    #[must_use]
    pub fn transfer_pointer_capture_pressed_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        new_target: NodeId,
    ) -> bool {
        self.transfer_pointer_capture_inner(
            device,
            pointer,
            new_target,
            TransferPressPolicy::RedirectToTarget,
        )
    }

    /// Clears visual `.pressed` feedback retained by a controller capture without ending the capture.
    pub fn clear_pointer_visual_press_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
    ) {
        let Some(index) = self
            .input
            .captures
            .iter()
            .position(|c| c.route.device == device && c.route.spec.id == pointer)
        else {
            return;
        };
        let old = self.input.captures[index].route;
        if old.visual_press.is_some() {
            self.input.captures[index].route.visual_press = None;
            self.refresh_press_path(old);
        }
    }

    fn transfer_pointer_capture_inner(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        new_target: NodeId,
        press_policy: TransferPressPolicy,
    ) -> bool {
        let Some(index) = self
            .input
            .captures
            .iter()
            .position(|c| c.route.device == device && c.route.spec.id == pointer)
        else {
            return false;
        };
        let old = self.input.captures[index].route;
        let mut next = old;
        next.spec.target = new_target;
        if !self.capture_available(next) {
            return false;
        }
        if old.spec.target != new_target || old.touch_scroll.is_some() {
            next.press = None;
            match press_policy {
                TransferPressPolicy::Clear => next.visual_press = None,
                TransferPressPolicy::PreservePrevious => {
                    if next
                        .visual_press
                        .is_some_and(|visual| !self.visual_press_available(next, visual))
                    {
                        next.visual_press = None;
                    }
                }
                TransferPressPolicy::RedirectToTarget => {
                    next.visual_press = self.occupant_id(new_target);
                }
            }
            next.touch_scroll = None;
            next.edge_scroll = None;
            next.token = next.token.map(|_| TransactionId::allocate());
            self.cancel_captured_edits(device, pointer, ChangeReason::CaptureLost);
            self.input.captures[index] = self.retain_capture(next);
            self.retire_edge_scroll_capture(old);
            self.refresh_press_path(old);
            self.refresh_press_path(next);
            if let Some(TouchScroll::Active(source)) = old.touch_scroll {
                self.cancel_touch_pan(old.surface, source);
            }
            if let Some(gesture) = self.input.arena.active_id(old.sequence_key())
                && !matches!(old.mode, CaptureMode::GestureEdit(id, _) if id == gesture)
            {
                let _ = self.cancel_gesture(gesture);
            }
            self.break_pointer_clicks(old.surface, old.device, pointer, Some(old.spec.button));
            let key = HoverKey {
                root: old.surface,
                device,
                id: pointer,
            };
            if let Some(position) = self
                .input
                .pointer_positions
                .iter_mut()
                .find(|position| position.key() == key)
            {
                position.corridor = None;
            }
            if let Some(point) = next.point {
                self.hover_at_for(key, point, Some(new_target));
            }
            self.invalidate_pointer_geometry();
        }
        true
    }

    /// Releases a controller-owned capture and consumes its outstanding button release.
    #[must_use]
    pub fn release_pointer_capture(&mut self, id: PointerId, owner: NodeId) -> bool {
        self.release_pointer_capture_for_device(InputDeviceId::DEFAULT, id, owner)
    }

    /// Releases the owner's capture of a specific physical pointer.
    #[must_use]
    pub fn release_pointer_capture_for_device(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        owner: NodeId,
    ) -> bool {
        let Some(capture) = self
            .capture_for(device, id)
            .filter(|capture| capture.spec.target == owner)
        else {
            return false;
        };
        self.set_capture_for(device, id, None);
        if let Some(TouchScroll::Active(source)) = capture.touch_scroll {
            self.cancel_touch_pan(capture.surface, source);
        }
        if let Some(gesture) = self.input.arena.active_id(capture.sequence_key()) {
            let _ = self.cancel_gesture(gesture);
        }
        self.retire_button_for(device, id, capture.spec.button);
        self.reconcile_active_pointer_hover();
        true
    }

    pub(in crate::input) fn set_capture_for(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        next: Option<Capture>,
    ) -> Option<Capture> {
        let entry = take_by(&mut self.input.captures, |c| {
            c.route.device == device && c.route.spec.id == id
        });
        let old = entry.as_ref().map(|entry| entry.route);
        if let Some(route) = next {
            let entry = if let Some(mut entry) = entry.filter(|entry| {
                let previous = entry.route;
                previous.spec == route.spec
                    && previous.mode == route.mode
                    && previous.seat == route.seat
                    && previous.sequence == route.sequence
                    && previous.surface == route.surface
            }) {
                entry.route = route;
                entry
            } else {
                self.retain_capture(route)
            };
            self.input.captures.push(entry);
        }
        if next.is_some_and(|c| c.spec.pointer_lock) {
            self.input.pointer_lock = Some(true);
        } else if old.is_some_and(|c| c.spec.pointer_lock)
            && !self.captures().any(|c| c.spec.pointer_lock)
        {
            self.input.pointer_lock = Some(false);
        }
        if next.is_none_or(|capture| capture.press.is_none()) {
            self.clear_touch_highlight(device, id);
        }
        if let Some(old) = old {
            if next.is_none_or(|next| {
                next.surface != old.surface
                    || next.spec.target != old.spec.target
                    || next.spec.button != old.spec.button
                    || next.mode != old.mode
                    || next.sequence != old.sequence
                    || next.token != old.token
                    || old.point.is_some() && next.point.is_none()
            }) {
                self.retire_edge_scroll_capture(old);
            }
            self.refresh_press_path(old);
        }
        if let Some(capture) = next {
            self.refresh_press_path(capture);
            self.cancel_key_chord_for_mount(capture.surface, capture.seat.seat, None);
        }
        old
    }

    pub(super) fn visual_press_available(&self, capture: Capture, visual: OccupantId) -> bool {
        visual.is_live_in(self)
            && self.pointer_target_eligible(
                capture.surface,
                capture.device,
                capture.seat,
                visual.node,
                true,
                capture.mode.edits(),
            )
    }

    pub(super) fn prune_visual_press_where(
        &mut self,
        mut predicate: impl FnMut(&Self, Capture, OccupantId) -> bool,
    ) {
        let mut cleared = smallvec::SmallVec::<[NodeId; 4]>::new();
        for index in 0..self.input.captures.len() {
            let capture = self.input.captures[index].route;
            if let Some(visual) = capture.visual_press
                && predicate(self, capture, visual)
            {
                self.input.captures[index].route.visual_press = None;
                cleared.push(visual.node);
            }
        }
        for node in cleared {
            self.refresh_pressed_pseudo(node);
        }
    }

    pub(crate) fn refresh_pressed_pseudo(&mut self, node: NodeId) {
        let occupant = self.occupant_id(node);
        let active = self.has_active_space_press_on(node)
            || self.captures().any(|capture| {
                capture.point.is_some()
                    && !self.touch_highlight_pending(capture)
                    && (capture.press.is_some_and(|press| {
                        self.is_within(capture.spec.target, node)
                            && self.is_within(node, press.owner)
                    }) || capture.visual_press.is_some_and(|visual| {
                        Some(visual) == occupant && self.visual_press_available(capture, visual)
                    }))
            });
        self.set_pseudo_state(node, PseudoState::ACTIVE, active);
    }

    pub(in crate::input) fn refresh_press_path(&mut self, capture: Capture) {
        if let Some(press) = capture.press {
            let mut current = Some(capture.spec.target);
            while let Some(id) = current {
                self.refresh_pressed_pseudo(id);
                current = if id == press.owner {
                    None
                } else {
                    self.route_parent(id)
                };
            }
        }
        if let Some(visual_press) = capture.visual_press {
            self.refresh_pressed_pseudo(visual_press.node);
        }
    }

    pub(in crate::input) fn reclaim_pointer_capture(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        spec: PointerCapture,
        token: TransactionId,
        sequence: PhysicalSequenceId,
        preserve_visual_press: bool,
    ) -> Option<TransactionId> {
        if self.capture_for(device, spec.id).is_some() {
            return None;
        }
        let saved_visual_press = self.input.buttons.iter().find_map(|press| {
            let ButtonState::Reclaimable {
                token: saved_token,
                visual_press,
            } = press.state
            else {
                return None;
            };
            (press.device == device
                && press.key == (spec.id, spec.button)
                && press.surface == Some(surface)
                && press.sequence == Some(sequence)
                && saved_token == token)
                .then_some(visual_press)
        })?;
        // Installing capture changes the matching button back to Held, consuming the token.
        if !self.capture_pointer(CaptureRequest::controller_pointer(spec).with_device(device)) {
            return None;
        }
        if preserve_visual_press
            && let Some(visual) = saved_visual_press
            && let Some(index) = self
                .input
                .captures
                .iter()
                .position(|c| c.route.device == device && c.route.spec.id == spec.id)
        {
            let capture = self.input.captures[index].route;
            if self.visual_press_available(capture, visual) {
                self.input.captures[index].route.visual_press = Some(visual);
                let updated = self.input.captures[index].route;
                self.refresh_press_path(updated);
            }
        }
        self.controller_capture_token_for_device(device, spec.id)
    }

    /// Demotes matching held/suppressed button records to `AwaitRelease`, pruning touch
    /// pointers (and non-suppressed entries when `only_suppressed` is set).
    pub(super) fn demote_buttons_where(
        &mut self,
        only_suppressed: bool,
        mut predicate: impl FnMut(&ButtonPress) -> bool,
    ) {
        self.input.buttons.retain_mut(|press| {
            if !predicate(press) {
                return true;
            }
            let keep_state = !only_suppressed || press.state != ButtonState::Held;
            press.state = ButtonState::AwaitRelease;
            keep_state && !matches!(press.key.0, PointerId::Touch(_))
        });
    }

    pub(in crate::input) fn release_buttons_for(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
    ) {
        self.demote_buttons_where(true, |press| {
            press.device == device && press.key.0 == pointer
        });
    }

    pub(super) fn suppress_for(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        button: PointerButton,
    ) {
        let key = (id, button);
        let old = take_by(&mut self.input.buttons, |p| {
            p.device == device && p.key == key
        });
        self.input.buttons.push(ButtonPress {
            key,
            device,
            sequence: old.and_then(|press| press.sequence),
            state: if old
                .as_ref()
                .is_some_and(|p| p.state != ButtonState::AwaitRelease)
            {
                ButtonState::Suppressed
            } else {
                ButtonState::AwaitRelease
            },
            surface: old.and_then(|p| p.surface).or(self.input.root),
        });
    }

    pub(in crate::input) fn retire_button_for(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        button: PointerButton,
    ) {
        if matches!(id, PointerId::Touch(_)) {
            self.release_buttons_for(device, id);
        } else {
            self.suppress_for(device, id, button);
        }
    }
}
