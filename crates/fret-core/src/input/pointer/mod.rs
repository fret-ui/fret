mod capture;
mod overlay;
mod pinch;
mod reconcile;
mod route;
#[cfg(test)]
mod tests;
mod wheel;

pub use capture::{CaptureKind, CaptureRequest};
pub use wheel::WheelBubbleOutcome;

pub(super) use PointerPress as OutsidePress;
pub(super) use pinch::PinchSession;

use crate::{
    ActiveInputDevice, InputRoutePolicy, NodeId, OccupantId, RoutingVerdict, SeatId, SeatStamp,
    UiTree,
    behaviors::{FocusCause, Interaction},
    input::{
        ButtonPress, ButtonState, ChangeReason, ChangeSource, HoverKey, InputDeviceId, InputEvent,
        InputOrigin, InputPath, InputResponse, PhysicalSequenceId, PointerButton, PointerId,
        PointerInput, PointerPhase, PointerSequenceKey, Press, ScrollPhase, arena::PointerSequence,
        take_by,
    },
    tree::NodeCapabilities as Caps,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct PointerPress {
    pub(super) device: InputDeviceId,
    pub(super) pointer: PointerId,
    pub(super) button: PointerButton,
    pub(super) surface: NodeId,
    pub(super) kind: PointerPressKind,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PointerPressKind {
    Dismiss(DismissPress),
    Middle {
        target: OccupantId,
        start: [f32; 2],
        released: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DismissPress {
    pub(super) root: NodeId,
    pub(super) revision: u64,
    pub(super) issued: bool,
    pub(super) blocked: bool,
    pub(super) through: Option<(OccupantId, Press)>,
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

    pub(super) fn intentional(&mut self, now: u64, delta: [f32; 2], from_gamepad: bool) -> bool {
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

/// Lightweight per-dispatch context threaded through pointer routing stage helpers.
#[derive(Clone, Copy)]
pub(super) struct PointerRouteCtx {
    pub(super) root: NodeId,
    pub(super) device: InputDeviceId,
    pub(super) seat: SeatId,
    pub(super) id: PointerId,
    pub(super) point: [f32; 2],
    pub(super) phase: PointerPhase,
    pub(super) key: HoverKey,
    pub(super) keyed_scroll: bool,
    pub(super) passthrough: bool,
    pub(super) wheel_event: bool,
    pub(super) hover_wheel: bool,
    pub(super) smooth: bool,
    pub(super) wheel: Option<[f32; 2]>,
    pub(super) touch: bool,
    pub(super) source: ChangeSource,
}

pub(super) fn within_pointer_slop(start: [f32; 2], point: [f32; 2], slop: f32) -> bool {
    (point[0] - start[0]).hypot(point[1] - start[1]) <= slop
}

impl UiTree {
    /// Unified live-target eligibility predicate shared across pointer captures,
    /// visual press tracking, and locked pinch gesture sessions.
    pub(super) fn pointer_target_eligible(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        seat: SeatStamp,
        target: NodeId,
        require_ui_policy: bool,
        require_edit: bool,
    ) -> bool {
        self.is_seat_stamp_live(seat)
            && self.pointer_device_seat(device) == seat.seat
            && self.can_interact_for_seat(surface, seat.seat, target, Interaction::Pointer)
            && (!require_ui_policy
                || self
                    .input_route_policy_for_seat(surface, seat.seat, target)
                    .allows_ui())
            && (!require_edit
                || self.can_interact_for_seat(surface, seat.seat, target, Interaction::Edit))
    }

    pub(super) fn pointer_route_policy_at(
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

    pub(in crate::input) fn pointer_owned_elsewhere_for(
        &self,
        root: NodeId,
        device: InputDeviceId,
        id: PointerId,
    ) -> bool {
        self.capture_for(device, id)
            .is_some_and(|capture| capture.surface != root)
            || self
                .pointer_transfer_for(device, id)
                .is_some_and(|(_, transfer)| transfer.root != root)
    }

    pub(in crate::input) fn stop_pointer_bubble(&self, path: &mut InputPath) {
        if let Some(index) = path
            .iter()
            .position(|&id| self.styles.flags[id].stop_propagation())
        {
            path.truncate(index + 1);
        }
    }

    pub(super) fn pass_engine_pointer(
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

    pub(in crate::input) fn suppress_emulated_input(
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

    pub(super) fn apply_pointer_focus(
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
        self.retain_outside_presses(|_, press| press.device != device);
        let _ = self.tombstone_pinch_sessions_where(|_, session| session.device == device);
        self.retire_device_scroll(device);
        self.demote_buttons_where(false, |press| press.device == device);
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

    pub(in crate::input) fn accepts_pointer_sequence(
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

    pub(in crate::input) fn dispatched_press_key(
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

    pub(in crate::input) fn is_dispatched_sequence(&self, sequence: &PointerSequence) -> bool {
        let key = sequence.key;
        self.dispatched_press_key(sequence.surface, key.device, key.pointer, key.button)
            == Some(key)
    }

    pub(super) fn synthetic_press_key(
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

    pub(in crate::input) fn track_button_for(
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
