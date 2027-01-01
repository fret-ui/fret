use crate::EventKind;
use crate::tree::NodeCapabilities as Caps;

use super::{
    ButtonPress, ButtonState, Capture, CaptureIntercept, CaptureMode, ChangeReason, CueTrigger,
    GestureSlop, HoverKey, HoverTracking, InputDeviceId, InputEvent, InputFilters, InputOrigin,
    InputPath, InputResponse, PhysicalSequenceId, PointerButton, PointerCapture, PointerId,
    PointerInput, PointerLockCursor, PointerPhase, PointerSequenceKey, Press, ReconcileScope,
    ReleasedPointerCapture, RoutingReason, ScrollDecision, ScrollPhase,
    arena::{
        ArenaCandidateId, CandidateState, GestureDelivery, GestureEvents, GestureId, GestureSpec,
        SequencePhase,
    },
    capture::TouchScroll,
    pen::PEN_TAP_SLOP,
    take_by,
};
use crate::{
    ActiveInputDevice, InputRoutePolicy, NodeId, OccupantId, PseudoState, RoutingVerdict, SeatId,
    SeatStamp, UiTree,
    behaviors::{DismissReason, FocusCause, Interaction, Layer},
    layout::{logical_axis::drag_sign, scroll::WheelRoute},
    semantics::Orientation,
    tree::accessors,
};

pub(super) use PointerPress as OutsidePress;

/// Continuation of a normalized wheel sample along the routed ancestor path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelBubbleOutcome {
    /// Hand this remainder to the named controller before continuing upstream.
    Controller {
        /// Next eligible strict ancestor.
        node: NodeId,
        /// Delta left by intervening scroll containers.
        remaining: [f32; 2],
    },
    /// No further controller needs to run.
    Settled {
        /// A parent scrolled or a boundary consumed the sample.
        consumed: bool,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PinchSession {
    pub(super) surface: NodeId,
    pub(super) device: InputDeviceId,
    pub(super) pointer: PointerId,
    pub(super) seat: SeatStamp,
    /// `Some(occupant)` while actively locked; `None` is a retired/blocked tombstone that
    /// swallows remaining `Moved`/`Ended`/`Cancelled` samples until termination or a new `Started`.
    pub(super) target: Option<OccupantId>,
}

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

#[derive(Clone, Copy, Debug)]
pub(super) struct PointerPress {
    device: InputDeviceId,
    pointer: PointerId,
    button: PointerButton,
    surface: NodeId,
    kind: PointerPressKind,
}

#[derive(Clone, Copy, Debug)]
enum PointerPressKind {
    Dismiss(DismissPress),
    Middle {
        target: OccupantId,
        start: [f32; 2],
        released: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct DismissPress {
    root: NodeId,
    revision: u64,
    issued: bool,
    blocked: bool,
    through: Option<(OccupantId, Press)>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct EmulatedPress {
    key: (PointerId, PointerButton),
    suppressed: bool,
}

fn emulated_motion_suppressed(held: &[EmulatedPress], id: PointerId, recent: bool) -> bool {
    let mut matching = held.iter().filter(|press| press.key.0 == id).peekable();
    if matching.peek().is_none() {
        recent
    } else {
        matching.all(|press| press.suppressed)
    }
}

fn wheel_delta(phase: PointerPhase) -> Option<[f32; 2]> {
    use PointerPhase::{TrackpadScroll, Wheel};
    let (delta, modifiers) = match phase {
        Wheel(delta, modifiers) | TrackpadScroll(delta, modifiers, _) => (delta, modifiers),
        _ => return None,
    };
    let [horizontal, vertical] = delta.map(|step| if step.is_finite() { step } else { 0.0 });
    Some(if modifiers.shift && vertical.abs() > horizontal.abs() {
        [vertical, 0.0]
    } else {
        [horizontal, vertical]
    })
}

fn raw_trackpad_delta(phase: PointerPhase) -> [f32; 2] {
    match phase {
        PointerPhase::TrackpadScroll(delta, ..) => {
            delta.map(|step| if step.is_finite() { step } else { 0.0 })
        }
        _ => [0.0; 2],
    }
}

fn control_wheel(phase: PointerPhase) -> bool {
    matches!(phase, PointerPhase::Wheel(_, modifiers) | PointerPhase::TrackpadScroll(_, modifiers, _) if modifiers.ctrl)
}

/// Overrides the primary pointer press's focus behavior along a routed subtree.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FocusOnPointer {
    /// Use ordinary pointer focus and blur behavior.
    #[default]
    Default,
    /// Use ordinary pointer focus and caret placement, ignoring overrides on ancestors.
    Local,
    /// Leave focus and any active text editing session in place.
    KeepPrior,
    /// Try to focus the given owner without placing its text caret.
    Redirect(NodeId),
}

impl CaptureMode {
    fn edits(self) -> bool {
        matches!(
            self,
            Self::BoundEdit | Self::ControllerEdit | Self::GestureEdit(..)
        )
    }

    pub(super) fn captures_path_edits(self) -> bool {
        matches!(self, Self::BoundEdit | Self::ExplicitPointer)
    }
}

impl UiTree {
    fn pointer_route_policy_at(
        &self,
        root: NodeId,
        seat: SeatId,
        target: Option<NodeId>,
        point: [f32; 2],
    ) -> InputRoutePolicy {
        if let Some(target) = target {
            return self.input_route_policy_for_seat(root, seat, target);
        }
        if point.into_iter().all(f32::is_finite)
            && self.is_available(root)
            && self.surface_mapping(root).is_none_or(|mapping| {
                !mapping.has_letterbox() || mapping.contains_logical_point(point)
            })
        {
            self.input_route_policy_for_seat(root, seat, root)
        } else {
            InputRoutePolicy::UiThenEngine
        }
    }

    pub(crate) fn wheel_hits_engine_only(
        &self,
        root: NodeId,
        seat: SeatId,
        point: [f32; 2],
        filter: Option<&super::HitFilter<'_>>,
    ) -> bool {
        let (hit, shield) = self.layer_hit::<false>(root, seat, point, filter);
        (hit.is_some() || shield.is_none())
            && self.input_route_policy_for_seat(root, seat, hit.unwrap_or(root))
                == InputRoutePolicy::EngineOnly
    }

    /// Whether a retired target still owns precise wheel samples on this surface.
    pub fn has_retired_wheel_gesture(&self, root: NodeId, pointer: PointerId) -> bool {
        self.wheel_tombstone(root, pointer).is_some()
    }

    /// Retains layer ownership of a precise wheel sample handled by an embedded controller.
    pub fn track_consumed_wheel(&mut self, root: NodeId, event: &InputEvent, target: NodeId) {
        let Some(PointerInput {
            id, phase, point, ..
        }) = event.pointer()
        else {
            return;
        };
        let PointerPhase::TrackpadScroll(_, modifiers, scroll_phase) = phase else {
            return;
        };
        if modifiers.ctrl || !matches!(scroll_phase, ScrollPhase::Started | ScrollPhase::Moved) {
            return;
        }
        if scroll_phase == ScrollPhase::Started {
            self.begin_smooth_wheel(root, id);
        }
        if let Some(boundary) = self.overlay_wheel_boundary(Some(target), None) {
            self.set_wheel_origin(root, id, None, Some(boundary));
        }
        self.refresh_smooth_wheel(root, id);
        self.remember_smooth_wheel_sample(root, id, point, raw_trackpad_delta(phase));
    }

    /// Reports whether pointer dispatch should handle an outside wheel dismissal
    /// before a controller handles the wheel itself.
    pub fn wheel_dismissal_pending(
        &self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        filter: Option<&super::HitFilter<'_>>,
    ) -> bool {
        if !self
            .dismissal_layers(root)
            .any(|layer| self.layer_dismisses(layer, DismissReason::Wheel))
            || self
                .capture_for(self.scroll_sample_device(), pointer)
                .is_some_and(|capture| {
                    capture.press.is_none()
                        && !matches!(capture.touch_scroll, Some(TouchScroll::Pending))
                })
        {
            return false;
        }
        let seat = self.pointer_device_seat(self.scroll_sample_device());
        let (hit, shield) = self.layer_hit::<false>(root, seat, point, filter);
        if self.wheel_hits_modal_scrim(hit, shield)
            || hit.is_none()
                && shield.is_some_and(|menu| {
                    let key = HoverKey {
                        root,
                        device: self.scroll_sample_device(),
                        id: pointer,
                    };
                    self.menu_corridor_gap_at(key, point, menu).is_some()
                })
        {
            return false;
        }
        let hit = hit.or_else(|| {
            shield.and_then(|menu| self.hit_below_menu(root, seat, menu, point, filter))
        });
        if hit.is_some_and(|target| {
            self.input_route_policy_for_seat(root, seat, target) == InputRoutePolicy::EngineOnly
        }) {
            return false;
        }
        self.outside_dismissal_layer(root, hit, shield, point, true)
            .is_some()
    }

    /// Reports whether a held outside press has armed or already requested dismissal.
    pub fn has_pending_outside_press(&self, root: NodeId) -> bool {
        self.input.outside_presses.iter().any(|press| {
            let PointerPressKind::Dismiss(dismiss) = press.kind else {
                return false;
            };
            if self.layer_dismissal_revision(dismiss.root) != Some(dismiss.revision) {
                return false;
            }
            if dismiss.root == root
                || self
                    .logical_layer_ancestors(dismiss.root)
                    .any(|ancestor| ancestor == root)
            {
                return true;
            }
            let mut current = dismiss.root;
            for _ in 0..self.scope_tree.len() {
                let Some(opener) = self.layer_logical_opener(current) else {
                    break;
                };
                if opener.node == root || self.is_within(opener.node, root) {
                    return true;
                }
                let Some(enclosing) = self.containing_layer(opener.node) else {
                    break;
                };
                if enclosing == current {
                    break;
                }
                current = enclosing;
            }
            false
        })
    }

    /// Takes the accepted start of a middle click after Core routes its release.
    pub fn take_middle_click(&mut self, surface: NodeId, pointer: PointerId) -> Option<NodeId> {
        self.take_middle_click_for_device(surface, InputDeviceId::DEFAULT, pointer)
    }

    /// Takes the accepted middle click for this physical device after its release.
    pub fn take_middle_click_for_device(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<NodeId> {
        let press = self.take_middle_press(surface, device, pointer)?;
        match press.kind {
            PointerPressKind::Middle {
                target,
                released: true,
                ..
            } if self.middle_target_live(surface, device, target) => Some(target.node),
            _ => None,
        }
    }

    fn middle_target_live(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        target: OccupantId,
    ) -> bool {
        target.is_live_in(self)
            && !ReconcileScope::Unavailable.rejects_pointer(
                self,
                surface,
                self.pointer_device_seat(device),
                target.node,
            )
    }

    fn reconcile_middle_presses(&mut self, scope: ReconcileScope) {
        // Dismissal presses are owned by the opening until its dismissal settles.
        let mut presses = std::mem::take(&mut self.input.outside_presses);
        presses.retain(|press| match press.kind {
            PointerPressKind::Dismiss(_) => true,
            PointerPressKind::Middle { target, .. } => {
                target.is_live_in(self)
                    && !scope.targets(self, press.surface)
                    && !scope.rejects_pointer(
                        self,
                        press.surface,
                        self.pointer_device_seat(press.device),
                        target.node,
                    )
            }
        });
        self.input.outside_presses = presses;
    }

    fn take_middle_press(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<PointerPress> {
        take_by(&mut self.input.outside_presses, |press| {
            press.device == device
                && press.pointer == pointer
                && press.surface == surface
                && matches!(press.kind, PointerPressKind::Middle { .. })
        })
    }

    /// Reports whether a press inside a swipe surface belongs to an interactive descendant.
    pub fn swipe_press_reserved(&self, target: NodeId, owner: NodeId) -> bool {
        self.ancestors(target)
            .take_while(|&node| self.is_within(node, owner))
            .any(|node| {
                self.activation_owner(&[node]).is_some()
                    || self.selection_edit(node).is_some()
                    || self.drag_source(node).is_some()
            })
    }

    pub(super) fn clear_outside_press(
        &mut self,
        surface: NodeId,
        pointer: PointerId,
        button: PointerButton,
    ) {
        self.input.outside_presses.retain(|press| {
            (press.surface, press.device, press.pointer, press.button)
                != (surface, InputDeviceId::DEFAULT, pointer, button)
                || !matches!(press.kind, PointerPressKind::Dismiss(_))
        });
    }

    pub(crate) fn clear_layer_outside_presses(&mut self, root: NodeId) {
        self.input.outside_presses.retain(|press| {
            !matches!(press.kind, PointerPressKind::Dismiss(dismiss) if dismiss.root == root)
        });
    }

    pub(super) fn suppress_emulated_input(
        &mut self,
        event: &InputEvent,
        origin: InputOrigin,
    ) -> bool {
        const TOUCH_COOLDOWN_SECONDS: f64 = 0.4;
        let pointer = event.pointer();
        let id = pointer.map(|sample| sample.id).or(match *event {
            InputEvent::PointerCancel { id } | InputEvent::PointerLeave { id } => Some(id),
            _ => None,
        });
        let Some(id) = id else {
            return false;
        };
        let now = self.input_time();
        if origin == InputOrigin::Real && matches!(id, PointerId::Touch(_)) {
            self.input.last_real_touch = Some(now);
        }
        if origin != InputOrigin::TouchEmulated {
            return false;
        }
        let recent = self
            .input
            .last_real_touch
            .is_some_and(|last| now - last <= TOUCH_COOLDOWN_SECONDS);
        let held = &mut self.input.emulated_buttons;
        match pointer.map(|sample| sample.phase) {
            Some(PointerPhase::Down(button)) => {
                let key = (id, button);
                if let Some(press) = held.iter().find(|press| press.key == key) {
                    return press.suppressed;
                }
                held.push(EmulatedPress {
                    key,
                    suppressed: recent,
                });
                recent
            }
            Some(PointerPhase::Up(button)) => take_by(held, |press| press.key == (id, button))
                .map_or(recent, |press| press.suppressed),
            None if matches!(event, InputEvent::PointerCancel { .. }) => {
                let suppressed = emulated_motion_suppressed(held, id, recent);
                held.retain(|press| press.key.0 != id);
                suppressed
            }
            _ => emulated_motion_suppressed(held, id, recent),
        }
    }

    /// Redirects primary pointer focus from `node` and its routed descendants to `owner`.
    /// Hit testing, capture, and activation retain their original targets. A delegated
    /// pointer press does not place a text caret in the owner. Pass `None` to clear it.
    pub fn set_control_pointer_focus(&mut self, node: NodeId, owner: Option<NodeId>) {
        self.set_focus_on_pointer(
            node,
            owner.map_or(FocusOnPointer::Default, FocusOnPointer::Redirect),
        );
    }

    /// Sets a sparse pointer-only override. The closest override on the hit route wins.
    pub fn set_focus_on_pointer(&mut self, node: NodeId, policy: FocusOnPointer) {
        match policy {
            FocusOnPointer::Local | FocusOnPointer::KeepPrior if self.kind(node).is_some() => {
                self.note(node, Caps::INPUT);
                self.input.control_pointer_focus.insert(node, policy);
            }
            FocusOnPointer::Redirect(owner)
                if self.kind(node).is_some() && self.kind(owner).is_some() =>
            {
                self.note(node, Caps::INPUT);
                self.input.control_pointer_focus.insert(node, policy);
            }
            _ => {
                self.input.control_pointer_focus.remove(node);
            }
        }
    }

    /// Returns a node's retained pointer-focus override or its default policy.
    pub fn focus_on_pointer(&self, node: NodeId) -> FocusOnPointer {
        self.input
            .control_pointer_focus
            .get(node)
            .copied()
            .unwrap_or_default()
    }

    fn apply_pointer_focus(
        &mut self,
        root: NodeId,
        path: &[NodeId],
        viewport: Option<NodeId>,
    ) -> Option<NodeId> {
        // A native editor owns its caret even inside a row that redirects clicks.
        // KeepPrior and explicit overrides on the editor itself still take precedence.
        let mut local_editor = false;
        let policy = path.iter().find_map(|&node| {
            let policy = self.input.control_pointer_focus.get(node).copied();
            if policy.is_none() && self.is_text_input(node) && self.accepts_pointer_focus(node) {
                local_editor = true;
            }
            policy
        });
        match policy {
            Some(FocusOnPointer::KeepPrior) => return None,
            Some(FocusOnPointer::Redirect(owner))
                if !local_editor
                    && self.focus_in(root, self.event_seat(), Some(owner), FocusCause::Pointer) =>
            {
                return None;
            }
            _ => {}
        }
        if let Some(focused) = self.focused_for_seat(self.event_seat())
            && path
                .iter()
                .any(|&node| self.text_clear_target(node) == Some(focused))
        {
            return None;
        }
        let focus = viewport
            .filter(|&id| self.accepts_pointer_focus(id))
            .or_else(|| {
                path.iter()
                    .copied()
                    .find(|&id| self.accepts_pointer_focus(id))
            });
        if let Some(focus) = focus {
            self.focus_in(root, self.event_seat(), Some(focus), FocusCause::Pointer);
        } else {
            self.blur_pointer_focus(root, path.first().copied());
        }
        focus
    }

    accessors! {
        pub(super) fn captures(&self) -> impl Iterator<Item = Capture> + '_ =
            self.input.captures.iter().map(|capture| capture.route);
        pub(super) fn capture_for(&self, device: InputDeviceId, id: PointerId) -> Option<Capture> =
            self.captures().find(|c| c.device == device && c.spec.id == id);
        pub(super) fn capture(&self, id: PointerId) -> Option<Capture> = self.capture_for(InputDeviceId::DEFAULT, id);
        /// Returns retained capture for a pointer on the default input device.
        pub fn pointer_capture(&self, id: PointerId) -> Option<PointerCapture> = Some(self.capture(id)?.spec);
        /// Reports capture for an explicitly identified physical device.
        pub fn pointer_capture_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<PointerCapture> =
            Some(self.capture_for(device, id)?.spec);
        /// Returns the controller transaction owning capture on the default device, if any.
        pub fn controller_capture_token(&self, id: PointerId) -> Option<super::TransactionId> = self.capture(id)?.token;
        /// Returns the controller transaction owning capture for this physical pointer, if any.
        pub fn controller_capture_token_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<super::TransactionId> = self.capture_for(device, id)?.token;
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
        pub fn pointer_press_modifiers_for_device(&self, device: InputDeviceId, id: PointerId) -> Option<super::Modifiers> =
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
        pub(super) fn tap_slop(&self, pointer: PointerId) -> f32 = if matches!(pointer, PointerId::Pen(_)) {
            PEN_TAP_SLOP
        } else {
            self.gesture_slop(pointer)
        };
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
    ) -> Option<super::TransactionId> {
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
        let token = super::TransactionId::allocate();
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
            .then(super::TransactionId::allocate),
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
            next.token = next.token.map(|_| super::TransactionId::allocate());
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

    pub(super) fn set_capture_for(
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

    fn visual_press_available(&self, capture: Capture, visual: OccupantId) -> bool {
        let seat = capture.seat.seat;
        visual.is_live_in(self)
            && self.is_seat_stamp_live(capture.seat)
            && self.pointer_device_seat(capture.device) == seat
            && self.can_interact_for_seat(capture.surface, seat, visual.node, Interaction::Pointer)
            && self.input_route_policy_for_seat(capture.surface, seat, visual.node)
                != InputRoutePolicy::EngineOnly
            && (!capture.mode.edits()
                || self.can_interact_for_seat(
                    capture.surface,
                    seat,
                    visual.node,
                    Interaction::Edit,
                ))
    }

    fn prune_visual_press_where(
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

    pub(super) fn refresh_press_path(&mut self, capture: Capture) {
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

    pub(crate) fn cancel_presses_in(&mut self, root: NodeId) {
        self.cancel_captures(
            |tree, c| c.press.is_some() && tree.is_within(c.spec.target, root),
            ChangeReason::Programmatic,
        );
    }

    pub(crate) fn cancel_edit_captures_in(&mut self, root: NodeId) {
        self.clear_space_press_where(|tree, _, _, target| {
            tree.surface_ancestors(target)
                .any(|ancestor| ancestor == root)
        });
        self.cancel_captures(
            |tree, capture| {
                capture.mode.edits()
                    && tree
                        .surface_ancestors(capture.spec.target)
                        .any(|ancestor| ancestor == root)
            },
            ChangeReason::Programmatic,
        );
        self.prune_visual_press_where(|tree, capture, visual| {
            capture.mode.edits()
                && tree
                    .surface_ancestors(visual.node)
                    .any(|ancestor| ancestor == root)
        });
    }

    /// Cancels the text, pointer-edit capture, and path transactions owned by one node.
    pub fn cancel_node_edits(&mut self, id: NodeId) {
        let _ = self.cancel_text_editing(id);
        self.cancel_captures(
            |_, capture| capture.spec.target == id && capture.mode.edits(),
            ChangeReason::Programmatic,
        );
        self.cancel_path_edits(id);
    }

    fn cancel_secondary_gesture(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        id: PointerId,
    ) -> bool {
        let pointer = self
            .pointer_transfer_for(device, id)
            .filter(|(_, transfer)| transfer.root == root)
            .map(|_| id)
            .or_else(|| {
                self.capture_for(device, id)
                    .filter(|capture| {
                        capture.surface == root
                            && (capture.spec.cancel_on_escape
                                || self
                                    .input
                                    .arena
                                    .active_id(capture.sequence_key())
                                    .is_some_and(|gesture| {
                                        self.input.arena.has_active_hold_candidate(gesture)
                                    }))
                    })
                    .map(|capture| capture.spec.id)
            });
        if let Some(pointer) = pointer {
            self.cancel_pointer_for(device, pointer, ChangeReason::Programmatic);
            self.suppress_for(device, id, PointerButton::Secondary);
        }
        pointer.is_some()
    }
    fn suppress_for(&mut self, device: InputDeviceId, id: PointerId, button: PointerButton) {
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
    pub(super) fn retire_button_for(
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
    pub(super) fn cancel_pointer_for(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        reason: ChangeReason,
    ) -> InputResponse {
        self.cancel_pointer_routes(device, id, None, reason)
    }

    pub(super) fn cancel_dispatched_press(
        &mut self,
        root: NodeId,
        key: PointerSequenceKey,
    ) -> InputResponse {
        let response = self.cancel_pointer_routes(
            key.device,
            key.pointer,
            Some(key.button),
            ChangeReason::CaptureLost,
        );
        take_by(&mut self.input.buttons, |press| {
            press.device == key.device
                && press.key == (key.pointer, key.button)
                && press.sequence == Some(key.sequence)
        });
        if key.button == PointerButton::Primary
            && !self.captures().any(|capture| {
                capture.surface == root
                    && capture.device == key.device
                    && capture.spec.id == key.pointer
            })
        {
            self.forget_pointer_in_for_device(root, key.device, key.pointer);
        }
        response
    }

    fn cancel_pointer_routes(
        &mut self,
        device: InputDeviceId,
        id: PointerId,
        button: Option<PointerButton>,
        reason: ChangeReason,
    ) -> InputResponse {
        let matches = |held| button.is_none_or(|button| held == button);
        self.input.outside_presses.retain(|press| {
            press.device != device || press.pointer != id || !matches(press.button)
        });
        let capture = self
            .capture_for(device, id)
            .filter(|capture| matches(capture.spec.button));
        if let Some(capture) = capture {
            if reason != ChangeReason::Escape || capture.spec.cancel_on_escape {
                self.cancel_captured_edits(device, id, reason);
            }
            self.set_capture_for(device, id, None);
        }
        if let Some(root) = capture.map(|capture| capture.surface).or_else(|| {
            self.input
                .buttons
                .iter()
                .find(|press| press.device == device && press.key.0 == id && matches(press.key.1))?
                .surface
        }) {
            self.break_pointer_clicks(root, device, id, button);
        }
        let drag = self
            .pointer_transfer_for(device, id)
            .filter(|(_, transfer)| matches(transfer.session.pointer_sequence().button))
            .map(|(id, _)| id)
            .is_some_and(|id| self.cancel_transfer(id));
        self.cancel_sequences_where(|tree, _, sequence| {
            sequence.key.device == device
                && sequence.key.pointer == id
                && matches(sequence.key.button)
                && (capture.is_some_and(|capture| capture.sequence_key() == sequence.key)
                    || tree.is_dispatched_sequence(sequence))
        });
        let target = capture.map(|c| {
            self.retire_button_for(device, id, c.spec.button);
            if let Some(TouchScroll::Active(source)) = c.touch_scroll {
                self.cancel_touch_pan(c.surface, source);
            }
            c.spec.target
        });
        InputResponse::routed(target, drag).with_verdict(RoutingVerdict::CleanupOnly)
    }
    fn cancel_captures(
        &mut self,
        matches: impl Fn(&Self, Capture) -> bool,
        reason: ChangeReason,
    ) -> bool {
        let mut released = false;
        while let Some(c) = self
            .input
            .captures
            .iter()
            .map(|entry| entry.route)
            .find(|&c| matches(self, c))
        {
            self.cancel_pointer_for(c.device, c.spec.id, reason);
            released = true;
        }
        released
    }
    pub(super) fn cancel_mount_pointers(
        &mut self,
        surface: NodeId,
        mount: NodeId,
        seat: SeatId,
    ) -> bool {
        let mut pinch_cancelled = false;
        let mut sessions = std::mem::take(&mut self.input.pinch_sessions);
        for session in &mut sessions {
            if session.surface == surface
                && session.seat.seat == seat
                && session
                    .target
                    .is_some_and(|target| self.mount_scope(target.node) == Some(mount))
            {
                session.target = None;
                pinch_cancelled = true;
            }
        }
        self.input.pinch_sessions = sessions;
        let mut presses = std::mem::take(&mut self.input.outside_presses);
        presses.retain(|press| {
            press.surface != surface
                || self.pointer_device_seat(press.device) != seat
                || match press.kind {
                    PointerPressKind::Dismiss(press) => self.layer_mount(press.root) != Some(mount),
                    PointerPressKind::Middle { target, .. } => {
                        self.mount_scope(target.node) != Some(mount)
                    }
                }
        });
        self.input.outside_presses = presses;
        pinch_cancelled
            | self.cancel_captures(
                |tree, capture| {
                    capture.surface == surface
                        && capture.seat.seat == seat
                        && tree.mount_scope(capture.spec.target) == Some(mount)
                },
                ChangeReason::Escape,
            )
            | self.cancel_transfers_where(|tree, transfer| {
                transfer.root == surface
                    && transfer.session.seat() == seat
                    && transfer.session.origin().tree == tree.id()
                    && tree.mount_scope(transfer.session.source()) == Some(mount)
            })
    }

    /// Returns the retained node currently locked to an active pinch gesture on `(surface, device, pointer)`.
    pub fn active_pinch_target(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<NodeId> {
        let session = self.input.pinch_sessions.iter().find(|session| {
            session.surface == surface && session.device == device && session.pointer == pointer
        })?;
        let target = session.target?;
        self.pinch_target_live(session, target)
            .then_some(target.node)
    }

    fn pinch_target_live(&self, session: &PinchSession, target: OccupantId) -> bool {
        target.is_live_in(self)
            && self.is_seat_stamp_live(session.seat)
            && self.pointer_device_seat(session.device) == session.seat.seat
            && !ReconcileScope::Unavailable.rejects_pointer(
                self,
                session.surface,
                session.seat.seat,
                target.node,
            )
    }

    /// Cancels all active pinch target locks owned by `surface`, keeping retired tombstones
    /// until each stream terminates or restarts so tail samples never re-hit another widget.
    pub fn cancel_pinch_sessions(&mut self, surface: NodeId) -> bool {
        let mut cancelled = false;
        for session in &mut self.input.pinch_sessions {
            if session.surface == surface && session.target.take().is_some() {
                cancelled = true;
            }
        }
        cancelled
    }

    pub(super) fn cancel_blocked_pinch_sessions(&mut self, surface: NodeId) -> usize {
        self.reconcile_pinch_sessions(ReconcileScope::Unavailable, Some(surface))
    }

    fn reconcile_pinch_sessions(
        &mut self,
        scope: ReconcileScope,
        surface: Option<NodeId>,
    ) -> usize {
        let mut cancelled = 0;
        let mut sessions = std::mem::take(&mut self.input.pinch_sessions);
        sessions.retain_mut(|session| {
            if surface.is_some_and(|root| root != session.surface) {
                return true;
            }
            // A removed surface cannot receive a tail. On a surviving surface
            // leave a tombstone so a replacement occupant never gets the tail.
            if matches!(scope, ReconcileScope::Target { root, subtree: true } if root == session.surface) {
                return false;
            }
            if let Some(target) = session.target {
                let revoked = match scope {
                    ReconcileScope::Unavailable => !self.pinch_target_live(session, target),
                    ReconcileScope::RoutePolicy | ReconcileScope::Target { .. } => {
                        scope.targets(self, session.surface)
                            || scope.rejects_pointer(self, session.surface, session.seat.seat, target.node)
                    }
                };
                if revoked {
                    session.target = None;
                    cancelled += 1;
                }
            }
            true
        });
        self.input.pinch_sessions = sessions;
        cancelled
    }

    fn record_pinch_session(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        seat: SeatId,
        target: NodeId,
    ) {
        let Some(occupant) = self.occupant_id(target) else {
            return;
        };
        let seat_stamp = self.seat_stamp(seat);
        if let Some(existing) = self.input.pinch_sessions.iter_mut().find(|session| {
            session.surface == surface && session.device == device && session.pointer == pointer
        }) {
            existing.seat = seat_stamp;
            existing.target = Some(occupant);
        } else {
            self.input.pinch_sessions.push(PinchSession {
                surface,
                device,
                pointer,
                seat: seat_stamp,
                target: Some(occupant),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn route_locked_pinch<const TRACE: bool>(
        &mut self,
        root: NodeId,
        seat: SeatId,
        device: InputDeviceId,
        id: PointerId,
        pinch_phase: ScrollPhase,
        event: PointerInput<'_>,
        path: &mut InputPath,
        hit_filter: Option<&super::HitFilter<'_>>,
    ) -> Option<InputResponse> {
        if pinch_phase == ScrollPhase::Started {
            self.input.pinch_sessions.retain(|session| {
                !(session.surface == root && session.device == device && session.pointer == id)
            });
            return None;
        }
        let index = self.input.pinch_sessions.iter().position(|session| {
            session.surface == root && session.device == device && session.pointer == id
        })?;
        let terminal = matches!(pinch_phase, ScrollPhase::Ended | ScrollPhase::Cancelled);
        let session = self.input.pinch_sessions[index];
        let Some(occupant) = session.target else {
            if terminal {
                self.input.pinch_sessions.swap_remove(index);
            }
            if TRACE {
                self.trace_decision(RoutingReason::Ineligible, None, None);
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        };
        let target = occupant.node;
        if !occupant.is_live_in(self)
            || !self.is_seat_stamp_live(session.seat)
            || session.seat.seat != seat
            || self.pointer_device_seat(device) != seat
            || !self.can_interact_for_seat(root, seat, target, Interaction::Pointer)
        {
            if terminal {
                self.input.pinch_sessions.swap_remove(index);
            } else {
                self.input.pinch_sessions[index].target = None;
            }
            if TRACE {
                self.trace_decision(RoutingReason::Ineligible, Some(target), None);
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        let policy = self.input_route_policy_for_seat(root, seat, target);
        if !policy.allows_ui() {
            if terminal {
                self.input.pinch_sessions.swap_remove(index);
            } else {
                self.input.pinch_sessions[index].target = None;
            }
            return Some(self.pass_engine_pointer(root, device, event));
        }
        if TRACE {
            let _ = self.dispatch_hit::<TRACE>(root, event.point, hit_filter);
            self.trace_gesture_owner(target);
        }
        self.route(root, target, path);
        let mut response = InputResponse::routed(Some(target), false).with_route_policy(policy);
        if let Some(stop) = path
            .iter()
            .position(|&node| self.styles.flags[node].stops_passive_pointer())
        {
            if TRACE {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[stop]), None);
            }
            path.truncate(stop + 1);
            response.consumed = true;
        }
        if self.disabled_in(path).is_some() {
            if terminal {
                self.input.pinch_sessions.swap_remove(index);
            } else {
                self.input.pinch_sessions[index].target = None;
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        if terminal {
            self.input.pinch_sessions.swap_remove(index);
        }
        let source = id.source();
        if let Some(intercepted) = self.capture_route(path, CaptureIntercept::POINTER, source) {
            if TRACE {
                self.trace_decision(RoutingReason::Capture, Some(intercepted), Some(intercepted));
            }
            return Some(
                InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture),
            );
        }
        self.stop_pointer_bubble(path);
        response.consumed |= self.bubble::<TRACE>(path, &EventKind::Pinch, source, event.pen);
        if !response.consumed {
            response.verdict = RoutingVerdict::ControlDefault;
        }
        Some(response)
    }

    pub(super) fn cancel_seat_pointers(&mut self, root: NodeId, seat: SeatId) -> bool {
        let mut pinch_cancelled = false;
        for session in &mut self.input.pinch_sessions {
            if session.surface == root
                && session.seat.seat == seat
                && session.target.take().is_some()
            {
                pinch_cancelled = true;
            }
        }
        let mut presses = std::mem::take(&mut self.input.outside_presses);
        presses.retain(|press| {
            press.surface != root || self.pointer_device_seat(press.device) != seat
        });
        self.input.outside_presses = presses;
        pinch_cancelled
            | self.cancel_captures(
                |_, capture| capture.surface == root && capture.seat.seat == seat,
                ChangeReason::Escape,
            )
            | self.cancel_transfers_where(|_, transfer| {
                transfer.root == root && transfer.session.seat() == seat
            })
            | (self.cancel_sequences_where(|_, _, sequence| {
                sequence.surface == root && sequence.seat == seat
            }) != 0)
    }

    pub(crate) fn clear_pointers(&mut self, root: NodeId, escape: bool) -> bool {
        let pinch_cancelled = self.cancel_pinch_sessions(root);
        self.input
            .outside_presses
            .retain(|press| press.surface != root);
        let reason = if escape {
            ChangeReason::Escape
        } else {
            ChangeReason::Programmatic
        };
        let mut released = pinch_cancelled
            | self.cancel_captures(|_, capture| capture.surface == root, reason)
            | self.cancel_transfers_where(|_, transfer| transfer.root == root);
        released |= self.cancel_sequences_where(|_, _, sequence| sequence.surface == root) != 0;
        if !escape {
            while let Some(position) = self
                .input
                .pointer_positions
                .iter()
                .find(|p| p.root == root)
                .copied()
            {
                self.forget_pointer_in_for_device(root, position.device, position.id);
            }
            self.clear_hovers(Some(root));
            self.input.buttons.retain_mut(|press| {
                if press.surface != Some(root) {
                    return true;
                }
                let suppressed = press.state != ButtonState::Held;
                press.state = ButtonState::AwaitRelease;
                suppressed && !matches!(press.key.0, PointerId::Touch(_))
            });
        }
        released
    }
    pub(super) fn release_buttons_for(&mut self, device: InputDeviceId, pointer: PointerId) {
        self.input.buttons.retain_mut(|press| {
            if device != press.device || pointer != press.key.0 {
                return true;
            }
            let suppressed = press.state != ButtonState::Held;
            press.state = ButtonState::AwaitRelease;
            suppressed && !matches!(pointer, PointerId::Touch(_))
        });
    }
    pub(crate) fn remove_subtree_input(&mut self, root: NodeId) {
        self.remove_transfer_preview(root);
        if !self.input.arena.strict_taps.is_empty() {
            let mut removed: smallvec::SmallVec<[NodeId; 16]> = smallvec::smallvec![root];
            let mut visits = 0;
            while let Some(node) = removed.pop() {
                self.input.arena.strict_taps.remove(node);
                removed.extend(self.inline_children(node));
                visits += 1;
            }
            self.track_observation(|stats| stats.strict_tap_prune_visits += visits);
        }
        self.cancel_target_input(root, true);
    }

    pub(super) fn retire_seat_pointers(&mut self, seat: SeatId) {
        for session in &mut self.input.pinch_sessions {
            if session.seat.seat == seat {
                session.target = None;
            }
        }
        let captures: smallvec::SmallVec<[(InputDeviceId, PointerId, PointerButton); 4]> = self
            .captures()
            .filter(|capture| capture.seat.seat == seat)
            .map(|capture| (capture.device, capture.spec.id, capture.spec.button))
            .collect();
        for (device, id, button) in captures {
            let _ = self.cancel_pointer_routes(device, id, Some(button), ChangeReason::CaptureLost);
        }
        self.cancel_transfers_where(|_, transfer| transfer.session.seat() == seat);
        self.retire_seat_drag_sources(seat);
        self.cancel_sequences_where(|_, _, sequence| sequence.seat == seat);
        let outside: smallvec::SmallVec<[(NodeId, InputDeviceId, PointerId, PointerButton); 4]> =
            self.input
                .outside_presses
                .iter()
                .filter(|press| self.pointer_device_seat(press.device) == seat)
                .map(|press| (press.surface, press.device, press.pointer, press.button))
                .collect();
        for (surface, device, pointer, button) in outside {
            self.break_pointer_clicks(surface, device, pointer, Some(button));
            self.retire_button_for(device, pointer, button);
        }
        let pointer_seats = &self.input.pointer_seats;
        self.input.outside_presses.retain(|press| {
            pointer_seats
                .get(&press.device)
                .copied()
                .unwrap_or_default()
                != seat
        });
        type LiveButton = (Option<NodeId>, InputDeviceId, PointerId, PointerButton);
        let live_buttons: smallvec::SmallVec<[LiveButton; 4]> = self
            .input
            .buttons
            .iter()
            .filter(|press| {
                self.pointer_device_seat(press.device) == seat
                    && press.state != ButtonState::AwaitRelease
            })
            .map(|press| (press.surface, press.device, press.key.0, press.key.1))
            .collect();
        for (surface, device, pointer, button) in live_buttons {
            if let Some(surface) = surface {
                self.break_pointer_clicks(surface, device, pointer, Some(button));
            }
            self.retire_button_for(device, pointer, button);
        }
    }

    pub(crate) fn reconcile_input_route_policy(&mut self) {
        self.reconcile_live_interactions(ReconcileScope::RoutePolicy);
    }

    pub(crate) fn cancel_unavailable_input(&mut self) {
        self.reconcile_live_interactions(ReconcileScope::Unavailable);
    }

    pub(crate) fn cancel_target_input(&mut self, root: NodeId, subtree: bool) {
        self.reconcile_live_interactions(ReconcileScope::Target { root, subtree });
    }

    /// Revoke live routes, preserving registrations and release suppression records.
    /// Target retirement is structural, even while the retiring node is still eligible.
    fn reconcile_live_interactions(&mut self, scope: ReconcileScope) {
        use ReconcileScope::*;

        // Lifecycle recovery runs before target retirement. Policy changes leave logical
        // focus intact. Only a lost projection needs focus recovery here.
        match scope {
            Unavailable => self.reconcile_unprojectable_focus(),
            Target { root, .. } => self.prune_retired_command_opener(root),
            RoutePolicy => self.invalidate_pointer_geometry(),
        }

        self.reconcile_pinch_sessions(scope, None);
        self.reconcile_middle_presses(scope);

        // A transfer's source belongs to its origin tree. Losing a destination only
        // removes its highlight and spring timer, not a still-valid source lease.
        self.cancel_transfers_where(|tree, transfer| {
            let session = &transfer.session;
            let local = session.origin().tree == tree.id();
            let seat = session.seat();
            let surface_lost = match scope {
                Target { subtree, .. } => subtree && scope.targets(tree, transfer.root),
                Unavailable => !tree.is_available(transfer.root),
                RoutePolicy => {
                    !local
                        && scope.rejects_pointer(
                            tree,
                            transfer.root,
                            seat,
                            transfer.over.map_or(transfer.root, |(node, _)| node),
                        )
                }
            };
            surface_lost
                || local
                    && scope.rejects_pointer(tree, session.origin().root, seat, session.source())
        });
        self.clear_transfer_overs(|tree, transfer, node| {
            scope.rejects_pointer(tree, transfer.root, transfer.session.seat(), node)
        });
        self.retire_drag_sources_where(|tree, surface, seat, source| {
            scope.rejects_pointer(tree, surface, seat, source)
        });
        if let Target {
            root,
            subtree: true,
        } = scope
        {
            self.cancel_gestures_for_node(root, true);
        } else {
            self.revoke_gestures_where(|tree, sequence, owner, foreign| {
                !foreign && scope.rejects_pointer(tree, sequence.surface, sequence.seat, owner.node)
            });
        }

        let invalid_capture = |tree: &Self| {
            tree.captures().find(|capture| match scope {
                Unavailable => !tree.capture_available(*capture),
                RoutePolicy | Target { .. } => scope.rejects_pointer(
                    tree,
                    capture.surface,
                    capture.seat.seat,
                    capture.spec.target,
                ),
            })
        };
        let reason = match scope {
            Target { .. } => ChangeReason::Programmatic,
            RoutePolicy | Unavailable => ChangeReason::CaptureLost,
        };
        while let Some(capture) = invalid_capture(self) {
            // Policy revocation is specific to the owned button. Other buttons can
            // still have independent sequences on the same device and pointer.
            let button = (scope == RoutePolicy).then_some(capture.spec.button);
            self.cancel_pointer_routes(capture.device, capture.spec.id, button, reason);
        }
        self.prune_visual_press_where(|tree, capture, visual| match scope {
            Unavailable => !tree.visual_press_available(capture, visual),
            _ => {
                !visual.is_live_in(tree)
                    || scope.rejects_pointer(tree, capture.surface, capture.seat.seat, visual.node)
            }
        });

        // Retire wheel ownership before stopping individual axes. A retired tail
        // must keep swallowing samples until the physical gesture ends.
        match scope {
            Target { root, subtree } => {
                self.retire_edge_scroll_overrides_in(root, subtree);
                self.retire_wheel_targets_in(root, subtree);
                if subtree {
                    self.cancel_surface_scroll(root);
                } else {
                    self.stop_scroll_motion(root);
                }
            }
            RoutePolicy | Unavailable => {
                self.retire_invalid_edge_scroll_overrides();
                self.retire_unavailable_wheel_targets();
                if scope == Unavailable {
                    self.retire_unavailable_scroll_tracks();
                } else {
                    self.retire_engine_only_scroll_tracks();
                }
            }
        }
        self.reconcile_gamepad_axes(scope);

        // Engine-only Space presses keep a cancelled credential until key-up,
        // including when reparenting changed the policy without a stack edit.
        if matches!(scope, RoutePolicy | Unavailable) {
            self.cancel_engine_only_space_press();
        }
        if scope != RoutePolicy {
            self.clear_space_press_where(|tree, surface, stamp, node| {
                scope.targets(tree, node)
                    || scope == Unavailable
                        && (!tree.is_seat_stamp_live(stamp)
                            || !tree.can_interact_for_seat(
                                surface,
                                stamp.seat,
                                node,
                                Interaction::Edit,
                            ))
            });
        }
        match scope {
            Target { root, .. } => self.cancel_key_chord_in_route(root),
            RoutePolicy | Unavailable => {
                self.prune_key_chord();
            }
        }
        self.reconcile_hover_routes(scope);
        self.reconcile_file_target(scope);
    }

    accessors! {
        pub(super) fn capture_available(&self, capture: Capture) -> bool = {
            let seat = capture.seat.seat;
            self.is_seat_stamp_live(capture.seat) && self.pointer_device_seat(capture.device) == seat
                && self.can_interact_for_seat(capture.surface, seat, capture.spec.target, Interaction::Pointer)
                && self.input_route_policy_for_seat(capture.surface, seat, capture.spec.target) != InputRoutePolicy::EngineOnly
                && (!capture.mode.edits() || self.can_interact_for_seat(capture.surface, seat, capture.spec.target, Interaction::Edit))
        };
        pub(super) fn pointer_owned_elsewhere_for(&self, root: NodeId, device: InputDeviceId, id: PointerId) -> bool = {
            self.capture_for(device, id).is_some_and(|capture| capture.surface != root)
                || self.pointer_transfer_for(device, id).is_some_and(|(_, transfer)| transfer.root != root)
        };
    }
    fn advance_capture_gesture(
        &mut self,
        event: PointerInput<'_>,
        capture: Capture,
        hit: Option<NodeId>,
    ) -> GestureEvents {
        let PointerPhase::Move(delta) = event.phase else {
            return GestureEvents::new();
        };
        let Some(id) = self.input.arena.active_id(capture.sequence_key()) else {
            return GestureEvents::new();
        };
        if capture.spec.pointer_lock {
            self.advance_gesture_relative(id, delta, self.input_time_ns())
        } else {
            self.withdraw_holds_outside_hit(id, hit);
            self.observe_pen_excursion(event, id);
            self.advance_gesture(id, event.point, self.input_time_ns())
        }
    }

    fn observe_pen_excursion(&mut self, event: PointerInput<'_>, gesture: GestureId) {
        if let Some(pen) = event.pen {
            self.input.arena.note_excursion(gesture, &pen.coalesced);
        }
    }

    pub(super) fn pointer<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        let PointerInput {
            id, point, phase, ..
        } = event;
        let device = filters.pointer.device.unwrap_or_default();
        let key = HoverKey { root, device, id };
        let PointerPhase::TrackpadScroll(_, _, scroll_phase) = phase else {
            if matches!(phase, PointerPhase::Wheel(..)) && self.wheel_tombstone(root, id).is_none()
            {
                self.finish_smooth_wheel(root, id, false);
            }
            let capture = matches!(phase, PointerPhase::Up(_))
                .then(|| self.capture_for(device, id))
                .flatten();
            let gesture = match phase {
                PointerPhase::Up(button) => {
                    self.pointer_gesture_for_device(root, device, id, button)
                }
                _ => None,
            };
            let response = self.route_pointer::<TRACE>(root, event, path, filters);
            if let Some(gesture) = gesture {
                let controller_tap = capture.is_some_and(|capture| {
                    matches!(capture.mode, CaptureMode::GestureEdit(id, _) if id == gesture)
                        && response.target == Some(capture.spec.target)
                });
                self.observe_pen_excursion(event, gesture);
                let _ = self.release_gesture(gesture, point, self.input_time_ns(), controller_tap);
            }
            return response;
        };
        let mut settled = scroll_phase == ScrollPhase::Started && self.begin_smooth_wheel(root, id);
        let raw_delta = raw_trackpad_delta(phase);
        if let Some(retired) = self.consume_retired_wheel(root, id, point, raw_delta, scroll_phase)
        {
            if TRACE {
                self.trace_decision(RoutingReason::SwallowingUntilEnded, Some(retired), None);
            }
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        let route = scroll_phase != ScrollPhase::Cancelled && raw_delta != [0.0; 2];
        let mut response = if route {
            self.route_pointer::<TRACE>(root, event, path, filters)
        } else {
            let (hit, shield) = self.dispatch_hit::<TRACE>(root, point, filters.hit);
            let seat = self.event_seat();
            let policy = self.pointer_route_policy_at(root, seat, hit.or(shield), point);
            if (hit.is_some() || shield.is_none()) && !policy.allows_ui() {
                self.pass_engine_pointer(root, device, event)
            } else {
                let gap = shield
                    .filter(|_| hit.is_none())
                    .and_then(|menu| self.menu_corridor_gap_at(key, point, menu));
                let boundary = gap
                    .map(|(_, layer)| layer)
                    .or_else(|| self.overlay_wheel_boundary(hit, shield));
                if TRACE {
                    let reason = if boundary.is_some() {
                        RoutingReason::OverlayBoundary
                    } else {
                        RoutingReason::NoScrollDelta
                    };
                    self.trace_decision(reason, boundary, None);
                }
                if !control_wheel(phase)
                    && (scroll_phase == ScrollPhase::Started
                        || scroll_phase == ScrollPhase::Moved && gap.is_some())
                {
                    if scroll_phase == ScrollPhase::Moved {
                        let _ = self.take_wheel_origin(root, id);
                    }
                    self.set_wheel_origin(root, id, hit, boundary);
                }
                let child = hit.filter(|&node| {
                    !control_wheel(phase)
                        && self.claims_wheel(node)
                        && self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
                });
                if let Some(child) = child {
                    self.defer_controller_sample(root, child);
                }
                InputResponse::routed(child, shield.is_some() || boundary.is_some())
                    .with_route_policy(policy)
            }
        };
        if response.consumed
            && matches!(scroll_phase, ScrollPhase::Started | ScrollPhase::Moved)
            && !control_wheel(phase)
        {
            self.refresh_overlay_wheel_boundary(root, id);
        }
        let deferred =
            response.target.is_some_and(|n| self.claims_wheel(n)) && !control_wheel(phase);
        match scroll_phase {
            // Cleanup dispatch never invokes a host bridge. Terminate while the
            // physical sample is still installed, even over a controller.
            ScrollPhase::Cancelled => settled |= self.cancel_scroll_phase(root, id),
            ScrollPhase::Ended if !deferred => settled |= self.finish_smooth_wheel(root, id, true),
            ScrollPhase::Started | ScrollPhase::Moved
                if deferred
                    || (self.routing_scroll_sample()
                        && response.consumed
                        && !control_wheel(phase)) =>
            {
                self.refresh_smooth_wheel(root, id)
            }
            _ => {}
        }
        if !control_wheel(phase) {
            self.remember_smooth_wheel_sample(root, id, point, raw_delta);
        }
        if settled && !response.consumed && !deferred {
            response = response.with_verdict(RoutingVerdict::CleanupOnly);
            response.consumed = true;
        }
        if scroll_phase == ScrollPhase::Cancelled && response.consumed && !deferred {
            response.verdict = RoutingVerdict::CleanupOnly;
        }
        response
    }

    fn route_pointer<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        let wheel = matches!(
            event.phase,
            PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
        );
        let revision = self.scroll_revision();
        let response = self.route_pointer_inner::<TRACE>(root, event, path, filters);
        if wheel {
            self.refresh_held_text_selection_after_scroll(root, revision);
        }
        response
    }

    fn refresh_held_text_selection_after_scroll(&mut self, root: NodeId, revision: u64) {
        self.refresh_scrolled_selections(Some(root), revision);
    }

    // Motion ticks can commit scroll offsets on multiple surfaces at once.
    pub(crate) fn refresh_scrolled_selections(&mut self, surface: Option<NodeId>, revision: u64) {
        if self.scroll_revision() == revision {
            return;
        }
        // Scroll samples can come from a different device than the held press.
        for index in 0..self.input.captures.len() {
            let capture = self.input.captures[index].route;
            let pointer = (capture.device, capture.spec.id);
            let root = capture.surface;
            if surface.is_some_and(|id| id != root)
                || capture.press.is_none()
                || !self.capture_allows_drag_scroll(capture)
            {
                continue;
            }
            let Some(point) = capture.point else { continue };
            let Some(target) = self.selection_drag_target(root, pointer, capture.spec.target)
            else {
                continue;
            };
            // A held caret can cross into another scrollport before it has
            // a nonempty document selection. Resolve from the live anchor.
            let scope = self.drag_document_scope(target);
            if self.scroll_changes_since(revision).is_none_or(|mut moved| {
                moved.any(|node| {
                    node != target
                        && (self.is_within(target, node)
                            || scope.is_some_and(|scope| {
                                self.is_within(node, scope) || self.is_within(scope, node)
                            }))
                })
            }) {
                self.refresh_text_selection_point(target, pointer, point);
            }
        }
    }

    fn drag_document_scope(&self, target: NodeId) -> Option<NodeId> {
        use crate::semantics::SemanticsFlags;
        if self.text_selection_scopes.is_empty()
            || !self.is_text_selectable(target)
            || self.is_text_selection_scope(target)
            || self.is_text_input(target)
            || self.is_text_editing(target)
            || self
                .semantic_flags(target)
                .intersects(SemanticsFlags::SECRET | SemanticsFlags::HIDDEN)
        {
            return None;
        }
        // selection_drag_target already validated the focused text occupant.
        let mut scope = None;
        for parent in std::iter::successors(self.parent(target), |&id| self.parent(id)) {
            if self.is_text_input(parent)
                || self.is_text_editing(parent)
                || !self.eligibility(parent).is_painted()
            {
                return None;
            }
            if scope.is_none() && self.is_text_selection_scope(parent) {
                scope = Some(parent);
            }
        }
        scope
    }

    fn route_pointer_inner<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        mut filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        use PointerPhase::*;
        let PointerInput {
            id,
            point,
            phase,
            pen,
        } = event;
        let device = filters.pointer.device.unwrap_or_default();
        let seat = self.event_seat();
        let key = HoverKey { root, device, id };
        let keyed_scroll =
            matches!(phase, Wheel(..) | TrackpadScroll(..)) && self.routing_scroll_sample();
        if !keyed_scroll && self.pointer_owned_elsewhere_for(root, device, id) {
            return InputResponse::default();
        }
        let press_key = match phase {
            Down(button) => {
                let held = self.dispatched_press_key(root, device, id, button);
                if filters.press.is_some() && held.is_some() {
                    return InputResponse::routed(None, true)
                        .with_verdict(RoutingVerdict::CleanupOnly);
                }
                let Some(key) = filters
                    .press
                    .or(held)
                    .or_else(|| self.synthetic_press_key(device, id, button))
                else {
                    return InputResponse::routed(None, true)
                        .with_verdict(RoutingVerdict::CleanupOnly);
                };
                Some(key)
            }
            _ => None,
        };
        let previous = self
            .input
            .pointer_positions
            .iter()
            .find(|p| p.key() == key)
            .copied();
        let from = previous.map(|p| p.point);
        let track_position = !keyed_scroll
            && match filters.hover {
                HoverTracking::Surface => true,
                HoverTracking::Candidate => {
                    self.capture_for(device, id).is_some()
                        || self.pointer_transfer_for(device, id).is_some()
                }
                HoverTracking::Preserve => false,
            };
        if track_position {
            self.remember_pointer(key, point, filters.hit.is_some());
        }
        if !keyed_scroll
            && let Some((gesture, transfer)) = self.pointer_transfer_for(device, id)
            && !transfer.session.is_live()
        {
            self.cancel_transfer(gesture);
        }
        if matches!(phase, Down(button) if button != PointerButton::Primary) {
            self.break_pointer_clicks(root, device, id, None);
        }
        if matches!(phase, Move(_)) {
            let slop = self.tap_slop(id);
            self.input.outside_presses.retain(|press| {
                press.device != device
                    || press.pointer != id
                    || press.surface != root
                    || !matches!(press.kind, PointerPressKind::Middle { start, released, .. }
                        if released || !within_pointer_slop(start, point, slop))
            });
        } else if matches!(phase, Down(PointerButton::Middle)) {
            self.take_middle_press(root, device, id);
        }
        let outside_press = match phase {
            Down(button) | Up(button) => take_by(&mut self.input.outside_presses, |press| {
                press.pointer == id
                    && press.device == device
                    && press.surface == root
                    && press.button == button
                    && matches!(press.kind, PointerPressKind::Dismiss(_))
            }),
            _ => None,
        };
        let suppressed = self.track_button_for(
            root,
            device,
            id,
            phase,
            press_key.map(|press| press.sequence),
        );
        if suppressed && outside_press.is_none() {
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        if matches!(phase, Down(PointerButton::Secondary))
            && self.cancel_secondary_gesture(root, device, id)
        {
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        let passthrough = match phase {
            Wheel(..) | TrackpadScroll(..) | Pinch(..) | Rotate(..) | DoubleTap => true,
            Down(button) | Up(button) => button != PointerButton::Primary,
            Move(_) => false,
        };
        let wheel_event = matches!(phase, Wheel(..) | TrackpadScroll(..));
        let hover_wheel = wheel_event && !control_wheel(phase);
        let stored = (!keyed_scroll)
            .then(|| self.capture_for(device, id))
            .flatten();
        let capture = stored
            .filter(|c| {
                !hover_wheel
                    && (!passthrough
                        || c.press.is_none()
                            && !matches!(c.touch_scroll, Some(TouchScroll::Pending)))
            })
            .map(|c| c.spec);
        let drag = (!keyed_scroll)
            .then(|| self.pointer_transfer_for(device, id))
            .flatten();
        let held = drag
            .map(|(_, transfer)| transfer.session.pointer_sequence().button)
            .or(stored.map(|c| c.spec.button));
        let releases = matches!(phase, Up(button) if held.is_none_or(|held| held == button));
        if !hover_wheel
            && let Some(capture) = stored.filter(|&capture| !self.capture_available(capture))
        {
            if TRACE {
                self.trace_gesture_owner(capture.spec.target);
                self.trace_decision(RoutingReason::Ineligible, Some(capture.spec.target), None);
            }
            self.cancel_pointer_for(device, id, ChangeReason::CaptureLost);
            if let Up(button) = phase
                && releases
            {
                take_by(&mut self.input.buttons, |p| {
                    p.device == device && p.key == (id, button)
                });
            }
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        if drag.is_some()
            && let Some(response) = self.route_drag(root, event, &filters)
        {
            return response;
        }
        if let Some(capture) = stored.filter(|capture| capture.touch_scroll.is_some()) {
            if TRACE {
                self.trace_gesture_owner(capture.spec.target);
            }
            if releases {
                self.set_capture_for(device, id, None);
                return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
            }
            if matches!(phase, Move(_)) {
                let events = self.advance_capture_gesture(event, capture, None);
                return self
                    .route_touch_scroll(root, event, capture, &events)
                    .unwrap_or_else(|| InputResponse::routed(None, true));
            }
        }
        let wheel = wheel_delta(phase);
        let smooth = matches!(phase, TrackpadScroll(..)) && !control_wheel(phase);
        let corridor_hit = wheel
            .filter(|_| capture.is_none() && previous.is_some_and(|p| p.corridor.is_some()))
            .map(|_| self.dispatch_hit::<TRACE>(root, point, filters.hit));
        if let Some((None, Some(menu))) = corridor_hit
            && let Some((anchor, layer)) = self.menu_corridor_gap_at(key, point, menu)
        {
            if smooth {
                let _ = self.take_wheel_origin(root, id);
                self.set_wheel_origin(root, id, None, Some(layer));
            }
            if filters.hover != HoverTracking::Preserve {
                if !track_position {
                    self.remember_pointer(key, point, filters.hit.is_some());
                }
                self.hover_at_for(key, point, Some(anchor));
            }
            if TRACE {
                self.trace_decision(RoutingReason::OverlayBoundary, Some(layer), None);
            }
            return InputResponse::routed(None, true);
        }
        if smooth
            && let Some(delta) = wheel
            && let Some(route) = self.smooth_wheel_route(root, seat, id, delta)
        {
            if filters.hover == HoverTracking::Candidate && !track_position {
                self.remember_pointer(key, point, filters.hit.is_some());
            }
            if filters.hover != HoverTracking::Preserve && from != Some(point) {
                self.invalidate_pointer_geometry();
            }
            let (WheelRoute::Locked(target)
            | WheelRoute::Exhausted(target)
            | WheelRoute::Number(target)) = route;
            let policy = self.input_route_policy_for_seat(root, seat, target);
            if !policy.allows_ui() {
                return self.pass_engine_pointer(root, device, event);
            }
            if TRACE {
                if corridor_hit.is_none() {
                    self.dispatch_hit::<TRACE>(root, point, filters.hit);
                }
                self.trace_gesture_owner(target);
            }
            self.route(root, target, path);
            if let Some(intercepted) =
                self.capture_route(path, CaptureIntercept::WHEEL, id.source())
            {
                if TRACE {
                    self.trace_decision(
                        RoutingReason::Capture,
                        Some(intercepted),
                        Some(intercepted),
                    );
                }
                self.refresh_smooth_wheel(root, id);
                return InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture);
            }
            let consumed = match route {
                WheelRoute::Number(_) => {
                    if matches!(
                        phase,
                        TrackpadScroll(_, _, ScrollPhase::Started | ScrollPhase::Moved)
                    ) {
                        self.deliver_number_wheel(root, seat, id, target);
                    }
                    if TRACE {
                        self.trace_decision(RoutingReason::WheelHandler, None, Some(target));
                    }
                    true
                }
                WheelRoute::Locked(_) => {
                    self.chain_smooth_wheel::<TRACE>(root, id, target, delta, true);
                    true
                }
                WheelRoute::Exhausted(_) => {
                    if TRACE {
                        let axes = self.styles.flags[target].scroll_axes();
                        self.trace_scroll_candidate(
                            target,
                            target,
                            std::array::from_fn(|axis| {
                                (axes[axis] && delta[axis] != 0.0)
                                    .then_some(ScrollDecision::Chained)
                            }),
                        );
                    }
                    self.route_wheel::<TRACE>(root, event, &path[1..], delta)
                        || self.overlay_wheel_boundary(Some(target), None).is_some()
                }
            };
            return InputResponse::routed(Some(target), consumed).with_route_policy(policy);
        }
        if let PointerPhase::Pinch(_, pinch_phase) = phase
            && let Some(response) = self.route_locked_pinch::<TRACE>(
                root,
                seat,
                device,
                id,
                pinch_phase,
                event,
                path,
                filters.hit,
            )
        {
            return response;
        }
        let source = id.source();
        let (mut hit, mut shield) =
            corridor_hit.unwrap_or_else(|| self.dispatch_hit::<TRACE>(root, point, filters.hit));
        if matches!(phase, Move(_))
            && let Some(stored) = stored
        {
            let inside = stored.press.is_none_or(|press| {
                let click = self.owns_activation(press.owner)
                    || self.has_node_event(press.owner, &EventKind::Click)
                    || self.has_node_event(press.owner, &EventKind::DoubleClick);
                if !click || self.selection_edit(press.owner).is_some() {
                    return true;
                }
                hit.is_some_and(|hit| {
                    if !self.can_interact_for_seat(root, seat, hit, Interaction::Pointer) {
                        return false;
                    }
                    self.route(root, hit, path);
                    self.stop_pointer_bubble(path);
                    let same = self.activation_owner(path) == Some(press.owner);
                    path.clear();
                    same
                })
            });
            if let Some(capture) = self
                .input
                .captures
                .iter_mut()
                .map(|entry| &mut entry.route)
                .find(|c| c.device == device && c.spec.id == id)
            {
                capture.point = (inside && point.into_iter().all(f32::is_finite)).then_some(point);
            }
            self.refresh_press_path(stored);
        }
        if let TrackpadScroll(_, _, phase) = phase
            && smooth
        {
            let (origin, boundary) = self.take_wheel_origin(root, id);
            if let Some(retired) =
                self.consume_retired_wheel(root, id, point, raw_trackpad_delta(event.phase), phase)
            {
                if TRACE {
                    self.trace_decision(RoutingReason::SwallowingUntilEnded, Some(retired), None);
                }
                return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
            }
            if let Some(origin) = origin.filter(|&node| {
                !self.claims_wheel(node)
                    || self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
                        && shield.is_none_or(|layer| self.is_within(node, layer))
                        && self
                            .overlay_wheel_boundary(hit, shield)
                            .is_none_or(|layer| self.is_within(node, layer))
            }) {
                hit = Some(origin);
                shield = boundary;
            } else if let Some(boundary) = boundary
                && !hit.is_some_and(|hit| self.is_within(hit, boundary))
            {
                self.refresh_smooth_wheel(root, id);
                if TRACE {
                    self.trace_decision(RoutingReason::OverlayBoundary, Some(boundary), None);
                }
                return InputResponse::routed(None, true);
            }
        }
        let routed = capture.map(|capture| capture.target).or(hit);
        if (routed.is_some() || shield.is_none())
            && !self
                .pointer_route_policy_at(root, seat, routed, point)
                .allows_ui()
        {
            if track_position {
                self.hover_at_for(key, point, None);
            }
            return self.pass_engine_pointer(root, device, event);
        }
        let safe_hover = if matches!(phase, Move(_)) && capture.is_none() {
            self.safe_corridor_hover(key, previous, point, hit, filters.hit)
        } else {
            None
        };
        if let Some(safe) = safe_hover {
            hit = Some(safe);
        }
        let underlay = if hit.is_none()
            && (outside_press.is_some()
                || capture.is_none() && (wheel_event || matches!(phase, Down(_)))
                || matches!(phase, Up(PointerButton::Primary)))
        {
            shield.and_then(|menu| self.hit_below_menu(root, seat, menu, point, filters.hit))
        } else {
            None
        };
        let dismissal_hit = hit.or(underlay);
        let mut through_press = None;
        let mut wheel_requested_dismissal = false;
        if let Up(_) = phase
            && let Some(PointerPress {
                surface,
                kind: PointerPressKind::Dismiss(press),
                ..
            }) = outside_press
        {
            if !press.issued
                && surface == root
                && self.layer_dismissal_revision(press.root) == Some(press.revision)
                && let Some(layer) =
                    self.outside_dismissal_layer(root, dismissal_hit, shield, point, false)
                && layer.root == press.root
                && self.dismiss_layer(
                    layer,
                    layer.outside_dismiss_reason(),
                    source,
                    self.event_seat(),
                )
            {
                (hit, shield) = self.dispatch_hit::<TRACE>(root, point, filters.hit);
                through_press = press.through.and_then(|(owner, press)| {
                    (owner.is_live_in(self)
                        && self.can_interact_for_seat(root, seat, owner.node, Interaction::Pointer))
                    .then_some(press)
                });
            }
            if press.blocked || suppressed {
                if TRACE && press.blocked {
                    self.trace_decision(RoutingReason::OverlayBoundary, Some(press.root), None);
                }
                return InputResponse::routed(None, true);
            }
        } else if let Down(button) = phase
            && capture.is_none()
            && let Some(layer) =
                self.outside_dismissal_layer(root, dismissal_hit, shield, point, false)
            && (button == PointerButton::Primary
                || layer.kind != crate::behaviors::LayerKind::Modal)
            && (!matches!(id, PointerId::Touch(_))
                || !self.input.buttons.iter().any(|press| {
                    press.surface == Some(root)
                        && press.key.0 != id
                        && matches!(press.key.0, PointerId::Touch(_))
                }))
        {
            // Secondary and middle presses have no primary activation to qualify
            // on release. A context invoker must see the dismissal on this down.
            let intentional =
                button == PointerButton::Primary && !layer.outside_press.dismisses_on_down(id);
            self.break_pointer_clicks(root, device, id, Some(button));
            if intentional {
                let blocked = Self::blocks_outside_press(root, layer, dismissal_hit, shield);
                if let Some(revision) = self.layer_dismissal_revision(layer.root) {
                    let through = underlay
                        .filter(|_| !blocked && button == PointerButton::Primary)
                        .and_then(|target| {
                            self.route(root, target, path);
                            self.stop_pointer_bubble(path);
                            let owner = self.activation_owner(path).unwrap_or(target);
                            Some((
                                self.occupant_id(target)?,
                                self.new_press(root, device, id, button, owner, point),
                            ))
                        });
                    self.input.outside_presses.push(PointerPress {
                        device,
                        pointer: id,
                        button,
                        surface: root,
                        kind: PointerPressKind::Dismiss(DismissPress {
                            root: layer.root,
                            revision,
                            issued: false,
                            blocked,
                            through,
                        }),
                    });
                    if underlay.is_some() && !blocked {
                        return InputResponse::routed(underlay, true);
                    }
                }
                if blocked {
                    if TRACE {
                        self.trace_decision(RoutingReason::OverlayBoundary, Some(layer.root), None);
                    }
                    self.suppress_for(device, id, button);
                    return InputResponse::routed(None, true);
                }
            } else {
                if let Some(revision) = self.layer_dismissal_revision(layer.root)
                    && self.dismiss_layer(
                        layer,
                        layer.outside_dismiss_reason(),
                        source,
                        self.event_seat(),
                    )
                    && self.layer_dismissal_revision(layer.root) == Some(revision)
                {
                    self.input.outside_presses.push(PointerPress {
                        device,
                        pointer: id,
                        button,
                        surface: root,
                        kind: PointerPressKind::Dismiss(DismissPress {
                            root: layer.root,
                            revision,
                            issued: true,
                            blocked: false,
                            through: None,
                        }),
                    });
                }
                (hit, shield) = self.dispatch_hit::<TRACE>(root, point, filters.hit);
                if Self::blocks_outside_press(root, layer, hit, shield) {
                    if TRACE {
                        self.trace_decision(RoutingReason::OverlayBoundary, Some(layer.root), None);
                    }
                    self.suppress_for(device, id, button);
                    return InputResponse::routed(None, true);
                }
            }
        } else if wheel_event
            && !control_wheel(phase)
            && capture.is_none()
            && !self.wheel_hits_modal_scrim(hit, shield)
            && let Some(layer) =
                self.outside_dismissal_layer(root, dismissal_hit, shield, point, true)
        {
            wheel_requested_dismissal =
                self.dismiss_layer(layer, DismissReason::Wheel, source, self.event_seat());
            (hit, shield) = self.dispatch_hit::<TRACE>(root, point, filters.hit);
        }
        let menu_opener_toggle = matches!(
            phase,
            Down(PointerButton::Primary) | Up(PointerButton::Primary)
        )
        .then(|| {
            if hit.is_some() || outside_press.is_some() {
                return None;
            }
            let menu = shield?;
            underlay.filter(|&target| self.is_menu_toggle_opener(menu, target))
        })
        .flatten();
        if let Some(opener) = menu_opener_toggle {
            hit = Some(opener);
        }
        let wheel_boundary = if wheel_event {
            self.overlay_wheel_boundary(hit, shield)
        } else {
            None
        };
        if smooth && wheel_boundary.is_some() {
            self.set_wheel_origin(root, id, None, wheel_boundary);
        }
        let capture = capture.filter(|capture| {
            wheel_boundary.is_none_or(|boundary| self.is_within(capture.target, boundary))
        });
        if capture.is_none() && hit.is_none() && shield.is_some() {
            if TRACE {
                let reason = if wheel_event {
                    RoutingReason::OverlayBoundary
                } else if self.active_modal(root).is_some() {
                    RoutingReason::ModalTrap
                } else {
                    RoutingReason::OverlayBoundary
                };
                self.trace_decision(reason, shield, None);
            }
            if let Down(button) = phase {
                self.break_pointer_clicks(root, device, id, Some(button));
                self.suppress_for(device, id, button);
            }
            if matches!(phase, Move(_)) && filters.hover != HoverTracking::Preserve {
                if !track_position {
                    self.remember_pointer(key, point, filters.hit.is_some());
                }
                self.hover_at_for(key, point, None);
            }
            return InputResponse::routed(None, true);
        }
        let shield = shield.is_some();
        let target = capture.map(|c| c.target).or(hit);
        if TRACE && let Some(capture) = capture {
            self.trace_gesture_owner(capture.target);
        }
        let policy = self.pointer_route_policy_at(root, seat, target, point);
        if !policy.allows_ui() {
            if track_position {
                self.hover_at_for(key, point, None);
            }
            return self.pass_engine_pointer(root, device, event);
        }
        if matches!(phase, Down(PointerButton::Primary)) {
            self.clear_document_selection(seat);
        }
        if matches!(phase, Down(PointerButton::Primary))
            && (hit.is_none() || shield && capture.is_some())
        {
            self.break_pointer_clicks(root, device, id, Some(PointerButton::Primary));
        }
        let mut response = InputResponse::routed(target, shield);
        if passthrough {
            response.consumed = shield || capture.is_some();
        }
        if wheel_boundary.is_some() {
            response.consumed = true;
            if TRACE {
                self.trace_decision(RoutingReason::OverlayBoundary, wheel_boundary, None);
            }
        }
        response = response.with_route_policy(policy);
        let released = releases
            .then(|| self.set_capture_for(device, id, None))
            .flatten();
        response.released_capture = released.map(|capture| ReleasedPointerCapture {
            spec: capture.spec,
            token: capture.token,
            gesture: self.input.arena.active_id(capture.sequence_key()),
        });
        let press = released.and_then(|capture| capture.press).or(through_press);
        let touch = matches!(id, PointerId::Touch(_));
        let accepted_candidate = filters.hover == HoverTracking::Candidate && response.consumed;
        if accepted_candidate && !track_position {
            self.remember_pointer(key, point, filters.hit.is_some());
        }
        if (track_position || accepted_candidate)
            && (!touch || matches!(phase, Move(_)) || releases)
        {
            let hover = if releases {
                hit.filter(|_| !touch)
            } else {
                target
            };
            self.hover_at_for(key, point, hover);
        }
        let Some(target) = target else {
            if !shield && matches!(phase, Down(PointerButton::Primary)) {
                self.blur_pointer_focus(root, None);
            }
            return response;
        };
        self.route(root, target, path);
        let disabled = self.disabled_in(path);
        if !wheel_event
            && let Some(stop) = path
                .iter()
                .position(|&id| self.styles.flags[id].stops_passive_pointer())
        {
            if TRACE {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[stop]), None);
            }
            path.truncate(stop + 1);
            response.consumed = true;
        }
        if let Some(disabled) = disabled {
            let scroll_passthrough = self.eligibility(target).is_scroll_passthrough();
            let wheel_passthrough = wheel.filter(|_| scroll_passthrough);
            if TRACE && wheel_passthrough.is_none() {
                self.trace_decision(RoutingReason::Ineligible, Some(disabled), None);
            }
            if let Some(delta) = wheel_passthrough {
                let enabled = path
                    .iter()
                    .rposition(|id| self.locally_disabled(*id))
                    .map_or(0, |i| i + 1);
                if let Some(intercepted) =
                    self.capture_route(&path[enabled..], CaptureIntercept::WHEEL, source)
                {
                    if TRACE {
                        self.trace_decision(
                            RoutingReason::Capture,
                            Some(intercepted),
                            Some(intercepted),
                        );
                    }
                    return InputResponse::routed(Some(intercepted), true)
                        .with_verdict(RoutingVerdict::Capture);
                }
                response.consumed |=
                    self.route_wheel::<TRACE>(root, event, &path[enabled..], delta);
            } else if matches!(phase, Down(PointerButton::Primary)) {
                self.break_pointer_clicks(root, device, id, Some(PointerButton::Primary));
                let _ = self.emit_cue(disabled, CueTrigger::Disabled, source, seat, point);
                if touch
                    && scroll_passthrough
                    && capture.is_none()
                    && let Some(press_key) = press_key
                    && let Some(scroll) = path.iter().copied().find(|&node| {
                        self.styles.flags[node].scrolls()
                            && self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
                    })
                {
                    self.stop_inertial_scroll_at(scroll);
                    self.hover_at_for(key, point, None);
                    let capture = Capture {
                        spec: PointerCapture {
                            id,
                            button: PointerButton::Primary,
                            target: scroll,
                            pointer_lock: false,
                            cancel_on_escape: false,
                        },
                        device,
                        sequence: press_key.sequence,
                        seat: self.seat_stamp(seat),
                        surface: root,
                        press: None,
                        visual_press: None,
                        touch_scroll: Some(TouchScroll::Pending),
                        mode: CaptureMode::Pointer,
                        lock_cursor: PointerLockCursor::Hidden,
                        point: Some(point),
                        token: None,
                        edge_scroll: None,
                    };
                    self.install_pointer_gestures(capture, point, None);
                }
            }
            return response;
        }
        let viewport = self.interactive_viewport(target);
        if !self.can_interact_for_seat(root, seat, target, Interaction::Pointer) {
            if TRACE {
                self.trace_decision(RoutingReason::Ineligible, Some(target), None);
            }
            return InputResponse::routed(safe_hover, shield).with_route_policy(policy);
        }
        if hover_wheel
            || !stored.is_some_and(|capture| {
                capture.press.is_none()
                    && !matches!(capture.touch_scroll, Some(TouchScroll::Pending))
            })
        {
            let event = if wheel_event {
                CaptureIntercept::WHEEL
            } else {
                CaptureIntercept::POINTER
            };
            if let Some(intercepted) = self.capture_route(path, event, source) {
                if TRACE {
                    self.trace_decision(
                        RoutingReason::Capture,
                        Some(intercepted),
                        Some(intercepted),
                    );
                }
                if let Down(button) = phase {
                    self.break_pointer_clicks(root, device, id, Some(button));
                    self.suppress_for(device, id, button);
                }
                return InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture);
            }
        }
        if wheel_event
            && !control_wheel(phase)
            && let Some(index) = self.wheel_claim(path, true)
        {
            let child = path[index];
            let delta = wheel.unwrap_or_default();
            if smooth {
                self.set_wheel_origin(root, id, Some(path[0]), wheel_boundary);
            }
            let remaining =
                self.scroll_before_controller::<TRACE>(root, &path[..index], event, delta);
            response.consumed |= remaining != delta;
            if index > 0 && remaining == [0.; 2] {
                response.target = Some(path[0]);
                return response;
            }
            response.controller_delta = Some(remaining);
            self.defer_controller_sample(root, child);
            response.target = Some(child);
            return response.with_verdict(RoutingVerdict::ControlDefault);
        }
        if capture.is_none()
            && !wheel_requested_dismissal
            && matches!(
                phase,
                Wheel(..) | TrackpadScroll(_, _, ScrollPhase::Started | ScrollPhase::Moved)
            )
            && let Some(number) = self.claim_number_wheel(root, seat, id, smooth, path)
        {
            if TRACE {
                self.trace_decision(RoutingReason::WheelHandler, None, Some(number));
            }
            return InputResponse::routed(Some(number), true);
        }
        if let Some(capture) = stored {
            let events = self.advance_capture_gesture(event, capture, hit);
            if let Some(response) = self.route_touch_scroll(root, event, capture, &events) {
                return response;
            }
            if matches!(phase, Move(_))
                && let Some(response) = self.route_drag(root, event, &filters)
            {
                return response;
            }
            if events.iter().any(|event| {
                matches!(event.delivery, GestureDelivery::Begin { .. })
                    && event.spec != GestureSpec::Tap
            }) {
                return InputResponse::routed(Some(capture.spec.target), true)
                    .with_verdict(RoutingVerdict::Capture);
            }
        }
        if !wheel_event {
            if TRACE
                && let Some(&blocked) = path
                    .iter()
                    .find(|&&id| self.styles.flags[id].stop_propagation())
            {
                self.trace_decision(RoutingReason::PointerFilter, Some(blocked), None);
            }
            self.stop_pointer_bubble(path);
        }
        let viewport_owner = viewport.then_some(target).or_else(|| {
            let index = path.iter().position(|&id| self.interactive_viewport(id))?;
            self.activation_owner(&path[..index])
                .is_none()
                .then_some(path[index])
        });
        if let Some(viewport) = viewport_owner
            && let Some([x, y]) = self.layout_point(viewport, point)
            && let Some(bounds) = self.bounds(viewport)
            && let Some(rect) = self.viewport_fit_rect(viewport, bounds)
        {
            response.viewport_hit = (bounds.contains(x, y) && rect.contains(x, y))
                .then_some((viewport, [x - rect.x, y - rect.y]));
        }
        if id == PointerId::Mouse
            && matches!(phase, Down(PointerButton::Middle))
            && stored.is_none()
            && viewport_owner.is_none()
            && self.prepare_primary_paste(root, target, point)
        {
            self.suppress_for(device, id, PointerButton::Middle);
            response.primary_paste = Some(target);
            response.consumed = true;
            return response;
        }
        if matches!(phase, Down(PointerButton::Middle))
            && let Some(target) = self.occupant_id(target)
        {
            self.input.outside_presses.push(PointerPress {
                device,
                pointer: id,
                button: PointerButton::Middle,
                surface: root,
                kind: PointerPressKind::Middle {
                    target,
                    start: point,
                    released: false,
                },
            });
        } else if matches!(phase, Up(PointerButton::Middle))
            && let Some(mut press) = self.take_middle_press(root, device, id)
            && let PointerPressKind::Middle {
                target,
                start,
                released,
            } = &mut press.kind
            && self.middle_target_live(root, device, *target)
            && within_pointer_slop(*start, point, self.tap_slop(id))
        {
            *released = true;
            self.input.outside_presses.push(press);
        }
        if let Some(press_key) = press_key.filter(|key| key.button == PointerButton::Primary) {
            let old_focus = self.focused_for_seat(seat);
            let text_focus = if menu_opener_toggle.is_some() {
                None
            } else {
                self.apply_pointer_focus(root, path, viewport_owner)
            };
            if capture.is_none() && (viewport_owner.is_none() || self.drag_source(target).is_some())
            {
                if touch {
                    for &id in path.iter() {
                        self.stop_inertial_scroll_at(id);
                    }
                }
                let spec = PointerCapture {
                    id,
                    button: PointerButton::Primary,
                    target,
                    pointer_lock: false,
                    cancel_on_escape: false,
                };
                let owner = self.activation_owner(path).unwrap_or(target);
                let press = self.new_press(root, device, id, PointerButton::Primary, owner, point);
                let next_capture = Capture {
                    spec,
                    device,
                    sequence: press_key.sequence,
                    seat: self.seat_stamp(seat),
                    surface: root,
                    press: Some(press),
                    visual_press: None,
                    touch_scroll: None,
                    mode: CaptureMode::Pointer,
                    lock_cursor: PointerLockCursor::Hidden,
                    point: Some(point),
                    token: None,
                    edge_scroll: None,
                };
                if !self.install_pointer_gestures(
                    next_capture,
                    point,
                    filters.pointer.collect_gestures.take(),
                ) {
                    self.suppress_for(device, id, PointerButton::Primary);
                    return InputResponse::routed(Some(target), true);
                }
                if let Some(focus) = text_focus
                    && self
                        .capture_for(device, id)
                        .is_some_and(|capture| capture.press.is_some())
                {
                    self.start_text_selection(
                        root,
                        (device, id),
                        focus,
                        point,
                        (
                            press.count,
                            press.modifiers.shift,
                            old_focus != self.focused_for_seat(seat),
                        ),
                    );
                }
            }
        }
        if matches!(phase, Move(_)) && stored.is_some_and(|c| c.press.is_some()) {
            self.extend_text_selection(
                root,
                (device, id),
                self.focused_for_seat(seat)
                    .filter(|&id| path.contains(&id))
                    .unwrap_or(target),
                point,
                hit,
            );
        }
        response.consumed |= match phase {
            Wheel(..) | TrackpadScroll(..) => {
                self.route_wheel::<TRACE>(root, event, path, wheel.unwrap_or_default())
            }
            Pinch(_, ScrollPhase::Started) => {
                self.record_pinch_session(root, device, id, seat, target);
                self.bubble::<TRACE>(path, &phase.event(), source, pen)
            }
            Down(PointerButton::Secondary) => {
                let menu = path.iter().copied().find(|&node| {
                    self.trigger_routed_context_menu(node, target, source, Some(point), pen)
                });
                if TRACE && let Some(menu) = menu {
                    self.trace_handler(menu);
                }
                menu.is_some() || self.bubble::<TRACE>(path, &phase.event(), source, pen)
            }
            _ => self.bubble::<TRACE>(path, &phase.event(), source, pen),
        };
        if !response.consumed {
            response.verdict = RoutingVerdict::ControlDefault;
        }
        if let Some((press, hit)) = press.zip(hit)
            && (!matches!(id, PointerId::Pen(_))
                || within_pointer_slop(press.point, point, PEN_TAP_SLOP))
            && self.can_interact_for_seat(root, seat, hit, Interaction::Pointer)
            && self.input_route_policy_for_seat(root, seat, hit) != InputRoutePolicy::EngineOnly
        {
            path.clear();
            self.route(root, hit, path);
            self.stop_pointer_bubble(path);
            if self.activation_owner(path).unwrap_or(hit) == press.owner {
                if let Some(gesture) =
                    stored.and_then(|capture| self.input.arena.active_id(capture.sequence_key()))
                {
                    self.observe_pen_excursion(event, gesture);
                    let _ = self.release_gesture(gesture, point, self.input_time_ns(), true);
                    if self.input.arena.sequence(gesture).is_some_and(|sequence| {
                        sequence.phase == SequencePhase::Cancelled
                            || sequence.click_suppressed
                            || sequence.winner.is_none()
                    }) {
                        return response;
                    }
                }
                let activated = self.activate(root, path, source, self.event_seat(), point, pen);
                if TRACE && activated {
                    self.trace_handler(press.owner);
                }
                if self.finish_click(root, device, id, PointerButton::Primary, press, point) {
                    response.consumed |=
                        self.bubble::<TRACE>(path, &EventKind::DoubleClick, source, pen);
                }
            }
        }
        response
    }

    fn pass_engine_pointer(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        event: PointerInput<'_>,
    ) -> InputResponse {
        let PointerInput { id, phase, .. } = event;
        if matches!(phase, PointerPhase::Move(_))
            && let Some(position) = self
                .input
                .pointer_positions
                .iter_mut()
                .find(|position| position.key() == (HoverKey { root, device, id }))
        {
            position.corridor = None;
        }
        if let PointerPhase::Down(button) | PointerPhase::Up(button) = phase {
            take_by(&mut self.input.buttons, |press| {
                press.device == device && press.key == (id, button) && press.surface == Some(root)
            });
            self.break_pointer_clicks(root, device, id, Some(button));
        }
        // Started installed a provisional session for this sample. The caller tracks any
        // ownership released by beginning the new phase separately.
        if let PointerPhase::TrackpadScroll(_, _, scroll_phase) = phase
            && self.cancel_scroll_phase(root, id)
            && scroll_phase != ScrollPhase::Started
        {
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        InputResponse::default()
    }

    fn blocks_outside_press(
        root: NodeId,
        layer: Layer,
        hit: Option<NodeId>,
        shield: Option<NodeId>,
    ) -> bool {
        layer.needs_dismiss_receipt()
            && (layer.kind != crate::behaviors::LayerKind::Popover
                || hit.is_none_or(|hit| hit == root))
            || !layer.click_through_dismiss
            || hit.is_none() && shield.is_some()
    }

    fn overlay_wheel_boundary(
        &self,
        hit: Option<NodeId>,
        shield: Option<NodeId>,
    ) -> Option<NodeId> {
        let contains_wheel = |root| {
            self.layer_scope_policy(root)
                .is_some_and(|policy| policy.wheel)
        };
        hit.map(|id| self.routed_root(id))
            .filter(|&root| contains_wheel(root))
            .or_else(|| shield.filter(|&root| contains_wheel(root)))
    }

    fn wheel_hits_modal_scrim(&self, hit: Option<NodeId>, shield: Option<NodeId>) -> bool {
        hit.is_none() && shield.is_some_and(|root| self.is_modal_container(root))
    }

    /// Sanitize and normalize logical wheel axes once, including Shift scrolling.
    pub fn normalize_wheel_delta(event: &InputEvent) -> Option<[f32; 2]> {
        wheel_delta(event.pointer()?.phase)
    }
    fn wheel_claim(&self, path: &[NodeId], includes_hit: bool) -> Option<usize> {
        for (index, &node) in path.iter().enumerate() {
            if (includes_hit && index == 0 && self.claims_wheel(node))
                || self.claims_descendant_wheel(node)
            {
                return Some(index);
            }
            if self.styles.flags[node].stops_scroll_bubble() {
                break;
            }
        }
        None
    }
    // A controller is a suspension point. Before it, normal nodes may consume
    // part of either axis, but must never start a chain beyond that controller.
    fn scroll_before_controller<const TRACE: bool>(
        &mut self,
        root: NodeId,
        path: &[NodeId],
        event: PointerInput<'_>,
        mut delta: [f32; 2],
    ) -> [f32; 2] {
        for &hit in path {
            let id = self.wheel_scroll_target(hit);
            let axes = self.styles.flags[id].scroll_axes();
            let attempted = std::array::from_fn(|axis| axes[axis] && delta[axis] != 0.);
            let mut moved = false;
            if attempted.contains(&true) {
                let (changed, rest, contained) =
                    if matches!(event.phase, PointerPhase::TrackpadScroll(..)) {
                        self.step_smooth_before_controller::<TRACE>(root, event.id, id, delta)
                    } else {
                        self.step_wheel::<TRACE>(hit, id, delta, attempted)
                    };
                moved = changed || contained;
                delta = rest;
            }
            if delta == [0.; 2]
                || (!moved && self.trigger(hit, &EventKind::Wheel, event.id.source()))
            {
                return [0.; 2];
            }
        }
        delta
    }
    /// Resume retained scrolling above a custom child using its already normalized remainder.
    pub fn bubble_wheel_after(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        event: &InputEvent,
        child: NodeId,
        residual: [f32; 2],
    ) -> WheelBubbleOutcome {
        let Some(pointer) = event.pointer() else {
            return WheelBubbleOutcome::Settled { consumed: false };
        };
        if !matches!(
            pointer.phase,
            PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
        ) || control_wheel(pointer.phase)
            || !self.claims_wheel(child)
            || !self.can_interact_for_seat(
                root,
                self.seat_for_input(event, device),
                child,
                Interaction::Pointer,
            )
        {
            return WheelBubbleOutcome::Settled { consumed: false };
        }
        let seat = self.seat_for_input(event, device);
        let revision = self.scroll_revision();
        let sample = self.resume_controller_sample(root, child, device, pointer.id);
        let previous = self.set_wheel_device(device);
        let result = self.with_pointer_input_origin(root, seat, device, pointer.id, |tree| {
            let flags = tree.styles.flags[child];
            let mut residual = residual.map(|d| if d.is_finite() { d } else { 0. });
            let contained = tree.contained_scroll_axes(child, residual);
            for (d, trap) in residual.iter_mut().zip(contained) {
                if trap {
                    *d = 0.;
                }
            }
            let mut consumed = flags.blocks_scroll() || contained.contains(&true);
            let cancelled = matches!(
                pointer.phase,
                PointerPhase::TrackpadScroll(_, _, ScrollPhase::Cancelled)
            );
            if !cancelled && !flags.stops_scroll_bubble() && residual != [0.; 2] {
                let mut path = std::mem::take(&mut tree.input.ancestor_path);
                path.clear();
                path.extend(tree.routed_ancestors(root, child).skip(1));
                if let Some(index) = tree.wheel_claim(&path, false) {
                    let remaining = tree.scroll_before_controller::<false>(
                        root,
                        &path[..index],
                        pointer,
                        residual,
                    );
                    if remaining != [0.; 2] {
                        let node = path[index];
                        tree.input.ancestor_path = path;
                        tree.defer_controller_sample(root, node);
                        return WheelBubbleOutcome::Controller { node, remaining };
                    }
                    consumed = true;
                } else {
                    consumed |= tree.route_wheel::<false>(root, pointer, &path, residual);
                }
                tree.input.ancestor_path = path;
            }
            if let PointerPhase::TrackpadScroll(_, _, phase) = pointer.phase {
                match phase {
                    ScrollPhase::Ended => {
                        consumed |= tree.finish_smooth_wheel(root, pointer.id, true)
                    }
                    ScrollPhase::Cancelled => {
                        consumed |= tree.cancel_scroll_phase(root, pointer.id)
                    }
                    // The deepest controller owns the next sample even when
                    // an outer controller finished this one.
                    _ => {}
                }
            }
            WheelBubbleOutcome::Settled { consumed }
        });
        self.restore_scroll_sample(sample);
        self.set_wheel_device(previous);
        self.refresh_held_text_selection_after_scroll(root, revision);
        result
    }

    fn route_wheel<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &[NodeId],
        mut delta: [f32; 2],
    ) -> bool {
        let PointerInput {
            id: pointer, phase, ..
        } = event;
        let blocked = path
            .iter()
            .position(|&id| self.styles.flags[id].stops_scroll_bubble());
        let claims_scroll =
            blocked.is_some_and(|index| self.styles.flags[path[index]].blocks_scroll());
        let path = &path[..blocked.map_or(path.len(), |index| index + 1)];
        if control_wheel(phase) {
            for &hit in path {
                if self.trigger(hit, &EventKind::Wheel, pointer.source()) {
                    if TRACE {
                        self.trace_decision(RoutingReason::CtrlWheel, None, Some(hit));
                    }
                    return true;
                }
            }
            if TRACE {
                self.trace_decision(
                    RoutingReason::CtrlWheel,
                    blocked.map(|index| path[index]),
                    None,
                );
            }
            return claims_scroll;
        }
        if matches!(phase, PointerPhase::TrackpadScroll(..)) {
            if TRACE && let Some(index) = blocked {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[index]), None);
            }
            return self.route_smooth_wheel::<TRACE>(root, pointer, path, delta) || claims_scroll;
        }
        let fold_axis = match (phase, delta) {
            (PointerPhase::Wheel(_, modifiers), [0.0, y]) if !modifiers.shift && y != 0.0 => {
                Some(0)
            }
            (PointerPhase::Wheel(_, modifiers), [x, 0.0]) if !modifiers.shift && x != 0.0 => {
                Some(1)
            }
            _ => None,
        };
        let mut fold_from = None;
        let mut containment = None;
        let mut consumed = false;
        for (index, &hit) in path.iter().enumerate() {
            let id = self.wheel_scroll_target(hit);
            let axes = self.styles.flags[id].scroll_axes();
            if fold_axis.is_some_and(|axis| axes[axis] && !axes[1 - axis]) {
                fold_from.get_or_insert(index);
            }
            let attempted = std::array::from_fn(|axis| axes[axis] && delta[axis] != 0.0);
            let scrolled = if attempted.contains(&true) {
                let (scrolled, residual, contained) =
                    self.step_wheel::<TRACE>(hit, id, delta, attempted);
                delta = residual;
                if contained {
                    if TRACE {
                        containment.get_or_insert(id);
                    }
                    consumed = true;
                }
                scrolled
            } else {
                false
            };
            if !scrolled && self.trigger(hit, &EventKind::Wheel, pointer.source()) {
                if TRACE {
                    self.trace_decision(RoutingReason::WheelHandler, None, Some(hit));
                }
                return true;
            }
            consumed |= scrolled;
            if consumed && delta.into_iter().all(|step| step.abs() < 0.01) {
                break;
            }
        }
        if !consumed && let (Some(axis), Some(start)) = (fold_axis, fold_from) {
            delta.swap(0, 1);
            let (folded, residual) = self.fold_wheel::<TRACE>(&path[start..], axis, delta);
            consumed = folded;
            delta = residual;
        }
        if TRACE {
            if let Some(blocker) = containment {
                self.trace_decision(RoutingReason::Contained, Some(blocker), None);
            } else if let Some(index) = blocked
                && (!consumed || delta.iter().any(|step| step.abs() >= 0.01))
            {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[index]), None);
            }
        }
        consumed || claims_scroll
    }

    fn fold_wheel<const TRACE: bool>(
        &mut self,
        path: &[NodeId],
        axis: usize,
        mut delta: [f32; 2],
    ) -> (bool, [f32; 2]) {
        let attempted = std::array::from_fn(|index| index == axis);
        let mut consumed = false;
        // The original axis and wheel handlers had first refusal. Only one-axis views
        // participate in the fallback, with the same residual and containment rules.
        for &hit in path {
            let id = self.wheel_scroll_target(hit);
            if self.styles.flags[id].scroll_axes() != attempted {
                continue;
            }
            let orientation = if axis == 0 {
                Orientation::Horizontal
            } else {
                Orientation::Vertical
            };
            let sign = drag_sign(orientation, self.layout.direction(id).is_rtl());
            let mut physical = delta;
            physical[axis] *= sign;
            if self.scroll_can_move(id, axis, physical[axis]) || self.scroll_contains(id, physical)
            {
                let (changed, residual, contained) =
                    self.step_wheel::<TRACE>(hit, id, physical, attempted);
                delta[axis] = residual[axis] * sign;
                consumed |= changed || contained;
                if delta[axis].abs() < 0.01 {
                    break;
                }
            } else if TRACE {
                self.trace_scroll_candidate(
                    hit,
                    id,
                    attempted.map(|axis| axis.then_some(ScrollDecision::Chained)),
                );
            }
        }
        (consumed, delta)
    }

    fn step_wheel<const TRACE: bool>(
        &mut self,
        hit: NodeId,
        id: NodeId,
        delta: [f32; 2],
        attempted: [bool; 2],
    ) -> (bool, [f32; 2], bool) {
        let before = if TRACE {
            self.scroll_offset(id)
        } else {
            [0.0; 2]
        };
        let (scrolled, residual, contained) = self.step_scroll(id, delta);
        let blocked = contained.contains(&true);
        if TRACE {
            let after = self.scroll_offset(id);
            let decisions = std::array::from_fn(|axis| {
                attempted[axis].then_some(if before[axis] != after[axis] {
                    ScrollDecision::Scrolled
                } else if contained[axis] {
                    ScrollDecision::Contained
                } else {
                    ScrollDecision::Chained
                })
            });
            self.trace_scroll_candidate(hit, id, decisions);
            if blocked {
                self.trace_decision(RoutingReason::Contained, Some(id), Some(id));
            } else if scrolled {
                self.trace_decision(RoutingReason::Scrolled, None, Some(id));
            }
        }
        (scrolled, residual, blocked)
    }

    pub(super) fn stop_pointer_bubble(&self, path: &mut InputPath) {
        if let Some(index) = path
            .iter()
            .position(|&id| self.styles.flags[id].stop_propagation())
        {
            path.truncate(index + 1);
        }
    }
    pub(super) fn accepts_pointer_sequence(
        &self,
        root: NodeId,
        event: &InputEvent,
        key: PointerSequenceKey,
    ) -> bool {
        if event.pointer_id() != Some(key.pointer) {
            return false;
        }
        let held = self
            .input
            .buttons
            .iter()
            .find(|press| press.device == key.device && press.key == (key.pointer, key.button));
        let matches = held.is_some_and(|press| {
            press.sequence == Some(key.sequence) && press.surface == Some(root)
        });
        match event.pointer().map(|pointer| pointer.phase) {
            Some(PointerPhase::Down(button)) => {
                button == key.button
                    && !key.sequence.is_synthetic()
                    && !matches
                    && self.input.arena.active_id(key).is_none()
            }
            Some(PointerPhase::Up(button)) => button == key.button && matches,
            Some(PointerPhase::Move(_)) => {
                matches || held.is_none() && self.capture_for(key.device, key.pointer).is_none()
            }
            None => match *event {
                InputEvent::PointerCancel { .. } => matches,
                InputEvent::PointerLeave { .. } => {
                    matches || held.is_none() && self.capture_for(key.device, key.pointer).is_none()
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn dispatched_press_key(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<PointerSequenceKey> {
        let press = self.input.buttons.iter().find(|press| {
            press.device == device
                && press.key == (pointer, button)
                && press.surface == Some(surface)
                && press.state == ButtonState::Held
        })?;
        Some(PointerSequenceKey {
            device,
            pointer,
            button,
            sequence: press.sequence?,
        })
    }

    /// Only unmount and layer dismissal may leave a one-shot handoff on a physical press.
    pub(crate) fn retire_unmounted_captures(&mut self, root: NodeId) {
        loop {
            let Some((capture, token)) = self.captures().find_map(|capture| {
                let token = capture.token?;
                self.is_within(capture.spec.target, root)
                    .then_some((capture, token))
            }) else {
                break;
            };
            let key = capture.sequence_key();
            self.cancel_pointer_for(key.device, key.pointer, ChangeReason::Programmatic);
            if let Some(press) = self.input.buttons.iter_mut().find(|press| {
                press.device == key.device
                    && press.key == (key.pointer, key.button)
                    && press.surface == Some(capture.surface)
                    && press.sequence == Some(key.sequence)
                    && press.state == ButtonState::Suppressed
            }) {
                press.state = ButtonState::Reclaimable {
                    token,
                    visual_press: capture.visual_press,
                };
            }
        }
    }

    pub(super) fn reclaim_pointer_capture(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        spec: PointerCapture,
        token: super::TransactionId,
        sequence: PhysicalSequenceId,
        preserve_visual_press: bool,
    ) -> Option<super::TransactionId> {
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

    pub(super) fn is_dispatched_sequence(&self, sequence: &super::arena::PointerSequence) -> bool {
        let key = sequence.key;
        self.dispatched_press_key(sequence.surface, key.device, key.pointer, key.button)
            == Some(key)
    }

    fn synthetic_press_key(
        &self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<PointerSequenceKey> {
        loop {
            let key = PointerSequenceKey {
                device,
                pointer,
                button,
                sequence: PhysicalSequenceId(
                    crate::tree::next_identity()
                        .checked_add(PhysicalSequenceId::SYNTHETIC_START)?,
                ),
            };
            if self.input.arena.active_id(key).is_none()
                && !self.input.buttons.iter().any(|press| {
                    press.device == device
                        && press.key == (pointer, button)
                        && press.sequence == Some(key.sequence)
                })
            {
                return Some(key);
            }
        }
    }

    pub(super) fn track_button_for(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        id: PointerId,
        phase: PointerPhase,
        sequence: Option<PhysicalSequenceId>,
    ) -> bool {
        use PointerPhase::{Down, Move, Up};
        let seat = self.pointer_device_seat(device);
        match phase {
            Down(button) | Up(button) => {
                let press = (id, button);
                let buttons = &mut self.input.buttons;
                let old = take_by(buttons, |p| p.device == device && p.key == press);
                if matches!(phase, Up(_)) {
                    if old.is_none()
                        && matches!(id, PointerId::Touch(_))
                        && self
                            .capture_for(device, id)
                            .is_none_or(|capture| capture.spec.button != button)
                    {
                        return true;
                    }
                    return old.is_some_and(|p| p.state != ButtonState::Held);
                }
                buttons.push(ButtonPress {
                    key: press,
                    device,
                    sequence,
                    state: ButtonState::Held,
                    surface: Some(root),
                });
                self.switch_device(seat, id.device());
            }
            _ if self.input.buttons.iter().any(|p| {
                p.device == device
                    && p.key.0 == id
                    && matches!(
                        p.state,
                        ButtonState::Suppressed | ButtonState::Reclaimable { .. }
                    )
            }) =>
            {
                return true;
            }
            Move(delta) if id == PointerId::Mouse => {
                let active = self.active_input_device_for_seat(seat);
                let now = self.input_clock().now();
                if active == id.device()
                    || self
                        .input
                        .pointer_drift
                        .entry(seat)
                        .or_default()
                        .intentional(now, delta, active == ActiveInputDevice::Gamepad)
                {
                    self.switch_device_with_focus(seat, id.device(), true);
                }
            }
            Move(_) if matches!(id, PointerId::Touch(_)) => {}
            Move(delta)
                if id.device() != self.active_input_device_for_seat(seat)
                    || delta
                        .into_iter()
                        .any(|value| value.is_finite() && value != 0.0) =>
            {
                self.switch_device_with_focus(seat, id.device(), true);
            }
            _ => {}
        }
        false
    }
}

/// Mouse displacement decays in the injected clock domain; intentional clicks and
/// gamepad actions reset it. Passive stick/mouse noise cannot keep accumulating.
#[derive(Debug, Default)]
pub(super) struct PointerDrift {
    displacement: [f32; 2],
    last_sample: Option<u64>,
    pub(super) last_switch: Option<u64>,
}

impl PointerDrift {
    pub(super) fn reset(&mut self, now: u64) {
        self.displacement = [0.0; 2];
        self.last_sample = Some(now);
        self.last_switch = Some(now);
    }

    fn intentional(&mut self, now: u64, delta: [f32; 2], from_gamepad: bool) -> bool {
        let elapsed = self.last_sample.map_or(0, |last| now.saturating_sub(last));
        self.last_sample = Some(now);
        let decay = (-((elapsed as f64) / 60_000_000.0)).exp() as f32;
        let [dx, dy] = delta.map(|axis| if axis.is_finite() { axis } else { 0.0 });
        let length = dx.hypot(dy);
        let motion = if length > 1.0 { [dx, dy] } else { [0.0; 2] };
        for (total, change) in self.displacement.iter_mut().zip(motion) {
            *total = (*total * decay + change).clamp(-64.0, 64.0);
        }
        let [x, y] = self.displacement;
        let distance = x.hypot(y);
        let debounced = self
            .last_switch
            .is_none_or(|last| now.saturating_sub(last) >= 120_000_000);
        if from_gamepad {
            distance >= 16.0 || debounced && distance > 7.0
        } else {
            distance > 4.0
        }
    }
}

impl UiTree {
    /// Associates a physical pointer device with its input seat. Each device has one owner.
    pub fn set_pointer_device_seat(&mut self, device: InputDeviceId, seat: SeatId) {
        let previous = self.pointer_device_seat(device);
        if previous == seat {
            return;
        }
        self.retire_device_drag_sources(device);
        self.clear_pointer_device_hover(device);
        self.cancel_captures(
            |_, capture| capture.device == device,
            ChangeReason::CaptureLost,
        );
        self.cancel_transfers_where(|_, transfer| {
            transfer.session.pointer_sequence().device == device
        });
        self.cancel_sequences_where(|_, _, sequence| sequence.key.device == device);
        self.input
            .outside_presses
            .retain(|press| press.device != device);
        for session in &mut self.input.pinch_sessions {
            if session.device == device {
                session.target = None;
            }
        }
        self.retire_device_scroll(device);
        self.input.buttons.retain_mut(|press| {
            if press.device != device {
                return true;
            }
            press.state = ButtonState::AwaitRelease;
            !matches!(press.key.0, PointerId::Touch(_))
        });
        let modifiers_changed = self.input.gestures.forget_device_modifiers(device);
        if seat == SeatId::PRIMARY {
            self.input.pointer_seats.remove(&device);
        } else {
            self.input.pointer_seats.insert(device, seat);
        }
        if modifiers_changed {
            self.refresh_drag_effect(None, previous);
        }
    }

    /// Resolves the seat assigned to a physical pointer device. Unassigned devices use the primary seat.
    pub fn pointer_device_seat(&self, device: InputDeviceId) -> SeatId {
        self.input
            .pointer_seats
            .get(&device)
            .copied()
            .unwrap_or(SeatId::PRIMARY)
    }
}

fn within_pointer_slop(start: [f32; 2], point: [f32; 2], slop: f32) -> bool {
    (point[0] - start[0]).hypot(point[1] - start[1]) <= slop
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ActionId, DispatchOptions, InputDeviceId, NodeKind, NodeStyle, PhysicalSequenceId,
        behaviors::LayerKind,
        input::arena::{GestureAdmissionError, GestureArena, PointerSequenceKey},
    };
    use fret_render::Rect;

    #[test]
    fn removing_one_subtree_prunes_only_its_strict_tap_registrations() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let removed = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let leaf = tree
            .spawn_child(removed, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let unrelated = (0..128)
            .map(|_| {
                tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for node in [root, removed, leaf]
            .into_iter()
            .chain(unrelated.iter().copied())
        {
            tree.set_strict_pointer_tap(node, true);
        }
        assert!(tree.remove_subtree(removed));
        assert!(!tree.input.arena.strict_taps.contains_key(removed));
        assert!(!tree.input.arena.strict_taps.contains_key(leaf));
        assert_eq!(tree.input.arena.strict_taps.len(), unrelated.len() + 1);
        assert!(tree.input.arena.strict_taps.contains_key(root));
        assert!(
            unrelated
                .iter()
                .all(|&node| tree.input.arena.strict_taps.contains_key(node))
        );
    }

    fn physical_press(serial: u64) -> PointerSequenceKey {
        PointerSequenceKey {
            device: InputDeviceId(1),
            pointer: PointerId::Touch(serial),
            button: PointerButton::Primary,
            sequence: PhysicalSequenceId(serial),
        }
    }

    #[test]
    fn world_and_context_dispatch_keep_a_sequence_per_pressed_button() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_bounds(surface, Rect::new(0.0, 0.0, 100.0, 100.0));
        let pointer = PointerId::Mouse;
        let device = InputDeviceId::DEFAULT;
        let primary = PointerButton::Primary;
        let middle = PointerButton::Middle;
        let point = [10.0; 2];
        assert!(
            !tree
                .dispatch_surface_pointer(
                    surface,
                    PointerPhase::Down(primary).at(pointer, point),
                    DispatchOptions {
                        hit_filter: Some(&|_, _| false),
                        ..Default::default()
                    },
                )
                .consumed
        );
        assert!(tree.capture_for(device, pointer).is_none());
        assert!(tree.gesture_arena().active_sequences().next().is_none());
        assert!(tree.input.buttons.is_empty());

        tree.set_event_actions(surface, &[(EventKind::PointerDown, ActionId(1))]);
        let mut previous = 0;
        for world in [false, true] {
            let dispatch = |tree: &mut UiTree, phase: PointerPhase| {
                let event = phase.at(pointer, point);
                if world {
                    tree.dispatch_surface_pointer(surface, event, Default::default())
                } else {
                    let context = tree.input_context(surface, &event, device, None);
                    tree.dispatch_input_with_context(context, event.into(), None, None, None)
                }
            };
            assert!(dispatch(&mut tree, PointerPhase::Down(primary)).consumed);
            let primary_key = tree.dispatched_press_key(surface, device, pointer, primary);
            let captured = tree.capture_for(device, pointer).unwrap().sequence_key();
            assert_eq!(primary_key, Some(captured));
            assert!(captured.sequence.0 > previous);
            let gesture = tree.pointer_gesture(surface, pointer, primary).unwrap();
            assert_eq!(
                tree.gesture_arena().sequence(gesture).unwrap().key,
                captured
            );

            assert!(dispatch(&mut tree, PointerPhase::Down(middle)).consumed);
            let middle_key = tree.dispatched_press_key(surface, device, pointer, middle);
            previous = middle_key.unwrap().sequence.0;
            assert!(previous > captured.sequence.0);
            assert!(dispatch(&mut tree, PointerPhase::Down(middle)).consumed);
            assert_eq!(
                tree.dispatched_press_key(surface, device, pointer, middle),
                middle_key
            );
            let _ = dispatch(&mut tree, PointerPhase::Up(middle));
            assert!(
                tree.dispatched_press_key(surface, device, pointer, middle)
                    .is_none()
            );
            assert_eq!(
                tree.capture_for(device, pointer).unwrap().sequence_key(),
                captured
            );
            let _ = dispatch(&mut tree, PointerPhase::Up(primary));
            assert!(tree.capture_for(device, pointer).is_none());
            assert!(tree.gesture_arena().active_id(captured).is_none());
        }

        let key = PointerSequenceKey {
            device,
            pointer,
            button: primary,
            sequence: PhysicalSequenceId(1),
        };
        for phase in [PointerPhase::Down(primary), PointerPhase::Up(primary)] {
            let event = phase.at(pointer, point);
            let context = tree.input_context(surface, &event, device, None);
            let _ = tree.dispatch_input_with_context(context, event.into(), None, None, Some(key));
            if matches!(phase, PointerPhase::Down(_)) {
                assert_eq!(
                    tree.capture_for(device, pointer).unwrap().sequence_key(),
                    key
                );
                assert!(tree.gesture_arena().active_id(key).is_some());
            }
        }
        assert!(tree.input.buttons.is_empty());
    }

    #[test]
    fn adapter_cannot_admit_a_synthetic_serial_under_another_button() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_bounds(root, Rect::new(0.0, 0.0, 100.0, 100.0));
        tree.set_click_action(root, Some(ActionId(1)));
        let device = InputDeviceId::DEFAULT;
        let pointer = PointerId::Mouse;
        let event = |phase: PointerPhase| phase.at(pointer, [10.0; 2]);
        assert!(
            tree.dispatch(
                root,
                event(PointerPhase::Down(PointerButton::Primary)),
                Default::default()
            )
            .consumed
        );
        let minted = tree.capture_for(device, pointer).unwrap().sequence_key();
        assert!(minted.sequence.is_synthetic());
        let forged = PointerSequenceKey {
            button: PointerButton::Middle,
            ..minted
        };
        let mut arena = GestureArena::default();
        assert_eq!(
            arena.begin(forged, SeatId::PRIMARY, root, [10.0; 2], 0, 4.0),
            Err(GestureAdmissionError::Unavailable)
        );
        assert_eq!(
            tree.begin_pointer_sequence(root, SeatId::PRIMARY, forged, [10.0; 2], 0),
            Err(GestureAdmissionError::Unavailable)
        );
        let down = event(PointerPhase::Down(forged.button));
        let context = tree.input_context(root, &down, device, None);
        let _ = tree.dispatch_input_with_context(context, down.into(), None, None, Some(forged));
        assert!(
            tree.dispatched_press_key(root, device, pointer, forged.button)
                .is_none()
        );
        assert!(tree.gesture_arena().active_id(forged).is_none());
        let up = event(PointerPhase::Up(minted.button));
        let context = tree.input_context(root, &up, device, None);
        let _ = tree.dispatch_input_with_context(context, up.into(), None, None, Some(minted));
        assert!(tree.capture_for(device, pointer).is_none());
        assert!(tree.gesture_arena().active_id(minted).is_none());
        assert_eq!(tree.drain_actions().count(), 1);
    }

    #[test]
    fn a_full_arena_preserves_the_modal_dismissal_press_and_release() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_bounds(surface, Rect::new(0.0, 0.0, 100.0, 100.0));
        tree.set_click_action(surface, Some(ActionId(1)));
        let dialog = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_bounds(dialog, Rect::new(30.0, 30.0, 60.0, 60.0));
        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(dialog, LayerKind::Modal).with(|layer| layer.dismiss_on_backdrop = true),
        ))
        .unwrap();
        for serial in 0..GestureArena::MAX_SEQUENCES as u64 {
            let key = physical_press(serial);
            tree.begin_pointer_sequence(surface, SeatId::PRIMARY, key, [40.0; 2], 0)
                .unwrap();
        }
        assert_eq!(
            tree.begin_pointer_sequence(surface, SeatId::PRIMARY, physical_press(99), [0.0; 2], 0),
            Err(GestureAdmissionError::Full)
        );

        let press = PointerButton::Primary;
        for phase in [PointerPhase::Down(press), PointerPhase::Up(press)] {
            assert!(
                tree.dispatch(
                    surface,
                    phase.at(PointerId::Mouse, [10.0; 2]),
                    Default::default()
                )
                .consumed
            );
        }
        let attempt = tree.drain_dismiss_attempts().next().unwrap();
        assert_eq!(attempt.root, dialog);
        assert_eq!(attempt.reason, DismissReason::Backdrop);
        for serial in 0..GestureArena::MAX_SEQUENCES as u64 {
            assert!(
                tree.gesture_arena()
                    .active_id(physical_press(serial))
                    .is_some()
            );
        }
        assert!(tree.resolve_dismiss_attempt(attempt, true));
        assert!(!tree.layers().contains(dialog));
        assert!(tree.drain_actions().next().is_none());
    }
}
