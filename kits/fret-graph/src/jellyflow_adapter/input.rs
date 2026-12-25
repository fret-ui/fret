use fret_core::{
    EventKind, InputEvent, InputResponse, InputRoutingVerdict, KeyCode, Modifiers, NavDirection,
    NodeId, PointerButton, SeatId, UiTree,
    input::{ControlKeys, PointerLease, PointerRoute, ScrollPhase, ShortcutPlatform},
};
use jellyflow::{
    CanvasEffects, CanvasInput, EndEditFocusPolicy, FocusEffect, GesturePhase, InputContext,
    KeySample, LogicalKey, ModifiersState, PinchSample, PointerButton as CanvasButton,
    PointerSample, TabNavigationPolicy, ViewDelta, ViewPoint, ViewSize, WheelSample, WheelSource,
};

use super::JellyflowFretBridge;

pub(super) fn claim_canvas_keys(tree: &mut UiTree, pane: NodeId, policy: TabNavigationPolicy) {
    let mut keys = ControlKeys::SELF_ONLY
        | ControlKeys::HORIZONTAL
        | ControlKeys::VERTICAL
        | ControlKeys::SPACE
        | ControlKeys::DELETE
        | ControlKeys::BACKSPACE
        | ControlKeys::ENTER
        | ControlKeys::F2
        | ControlKeys::SELECT_ALL
        | ControlKeys::ALT_UP
        | ControlKeys::ALT_DOWN
        | ControlKeys::KEYBOARD_ONLY;
    keys.set(ControlKeys::TAB, policy != TabNavigationPolicy::Host);
    tree.set_control_keys(pane, keys);
}

impl<N: Clone, E: Clone + Default, P: Clone> JellyflowFretBridge<N, E, P> {
    /// Ends an external edit. Supply its retained editor for conditional focus
    /// restoration. Preserve focus when a different editor owns composition.
    pub fn end_edit_with_policy(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        editor: NodeId,
        policy: EndEditFocusPolicy,
    ) -> CanvasEffects {
        if !self.is_live(tree) || !self.engine.is_external_text_editing() {
            return CanvasEffects::default();
        }
        let mut effects = self.engine.set_external_text_editing(false);
        let restore = policy == EndEditFocusPolicy::RequestCanvas
            || (policy == EndEditFocusPolicy::RestoreIfOwned
                && tree.focused_for_seat(seat) == Some(editor));
        if restore
            && tree.window_has_focus(self.surface)
            && tree.set_focus_for_seat(self.surface, seat, self.pane.node)
        {
            self.focus = Some(seat);
            effects.focus = FocusEffect::RequestCanvas;
        }
        self.accept_effects(tree, &effects);
        effects
    }

    /// Delivers a Fret event after Core/Base has routed it. Pass the original response so a
    /// terminal event can prove it belongs to the captured press. Set `is_text_editing` when an
    /// external editor owns keyboard input. Fret editors and IME ownership are also respected.
    pub fn handle_input(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        event: &InputEvent,
        response: &InputResponse,
        now_ns: u64,
        is_text_editing: bool,
    ) -> CanvasEffects {
        if surface != self.surface {
            return CanvasEffects::default();
        }
        let Some(mut result) = self.reconcile(tree, now_ns) else {
            return CanvasEffects::default();
        };
        let route = PointerRoute::from_response(surface, event, response);
        let editing = is_text_editing
            || route.is_composing()
            || tree
                .focused_for_seat(route.seat())
                .is_some_and(|node| tree.is_text_editing(node));
        if editing != self.engine.is_external_text_editing() {
            let mut effects = self.engine.set_external_text_editing(editing);
            effects.consumed = false;
            self.accept_effects(tree, &effects);
            result.merge(effects);
        }
        let mut context = InputContext::default();
        context.has_keyboard_focus = self.has_focus(tree, route.seat())
            && self
                .capture
                .is_none_or(|lease| lease.seat() == route.seat());
        if context.has_keyboard_focus {
            self.focus = Some(route.seat());
        }
        if matches!(event, InputEvent::WindowFocus(false)) {
            let effects = self.window_blur(tree);
            result.merge(effects);
            return result;
        }

        let captured = self.capture.is_some_and(|lease| lease.matches_input(route));
        if let Some(lease) = self.capture {
            if lease.is_stale_termination(tree, route) {
                return result;
            }
            let terminal = captured
                && matches!(event, InputEvent::PointerUp { button, .. } if *button == lease.button());
            if !lease.is_pointer_live(tree)
                || (lease.matches_cancel(route)
                    && !matches!(
                        event,
                        InputEvent::KeyDown { .. } | InputEvent::Cancel { .. }
                    ))
                || (terminal
                    && !lease.accepts_release(
                        route,
                        response.released_pointer_capture(),
                        self.pane.node,
                    ))
                || (!terminal && !lease.has_capture(tree))
            {
                self.cancel_pointer(tree, &mut result);
                return result;
            }
        }

        let targets_pane = route.target() == Some(self.pane.node)
            || self
                .minimap_hit
                .is_some_and(|hit| hit.is_live_in(tree) && route.target() == Some(hit.node));
        let keyboard = context.has_keyboard_focus && !editing && !route.is_cleanup_only();
        let modifiers = tree.input_modifiers_for_seat(surface, route.seat());
        let size = ViewSize::new(self.bounds.width, self.bounds.height);
        let origin = [self.bounds.x, self.bounds.y];
        let local = |[x, y]: [f32; 2]| ViewPoint::new(x - origin[0], y - origin[1]);
        let inside = |[x, y]: [f32; 2]| {
            super::paint::valid_bounds(self.bounds) && self.bounds.contains(x, y)
        };
        let timestamp = self.now_ns as f64 * 1e-9;
        let platform = tree.shortcut_platform();
        let sample = |point, button, modifiers, clicks| {
            PointerSample::new(
                local(point),
                button,
                canvas_modifiers(platform, modifiers),
                size,
                timestamp,
                clicks,
            )
        };

        let claimed_tab = matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Tab)
            && tree.input_control_key() == Some(self.pane.node)
            && keyboard;
        let input = match *event {
            InputEvent::PointerDown { id, point, button }
                if self.capture.is_none()
                    && targets_pane
                    && inside(point)
                    && !route.is_cleanup_only() =>
            {
                let Some(canvas_button) = canvas_button(button) else {
                    return result;
                };
                let Some(mut lease) =
                    PointerLease::new_pointer_with_button(tree, route, self.pane.node, button)
                else {
                    return result;
                };
                let modifiers = tree
                    .pointer_press_modifiers_for_device(route.device(), id)
                    .unwrap_or(modifiers);
                let count = tree
                    .pointer_press_count_for_device(route.device(), id)
                    .unwrap_or(0);
                if !lease.claim_pointer(tree, true) {
                    return result;
                }
                self.capture = Some(lease);
                CanvasInput::PointerDown(sample(point, canvas_button, modifiers, count))
            }
            InputEvent::PointerMove { point, .. } if !route.is_cleanup_only() => {
                if captured || (self.capture.is_none() && targets_pane && inside(point)) {
                    self.hover = route.pointer_contact();
                    CanvasInput::PointerMove(sample(
                        point,
                        self.engine.captured_button().unwrap_or(CanvasButton::Left),
                        modifiers,
                        0,
                    ))
                } else if self.capture.is_none() && self.hover == route.pointer_contact() {
                    self.hover = None;
                    CanvasInput::PointerLeave
                } else {
                    return result;
                }
            }
            InputEvent::PointerUp { point, button, .. } if captured => {
                let Some(button) = canvas_button(button)
                    .filter(|button| self.engine.captured_button() == Some(*button))
                else {
                    return result;
                };
                CanvasInput::PointerUp(sample(point, button, modifiers, 0))
            }
            InputEvent::PointerLeave { .. } | InputEvent::PointerCancel { .. }
                if self.capture.is_none() && self.hover == route.pointer_contact() =>
            {
                self.hover = None;
                CanvasInput::PointerLeave
            }
            InputEvent::Wheel {
                id,
                point,
                delta,
                modifiers,
            } if targets_pane
                && inside(point)
                && !response.consumed
                && !route.is_cleanup_only()
                && self.capture.is_none()
                && tree
                    .pointer_capture_for_device(route.device(), id)
                    .is_none() =>
            {
                CanvasInput::Wheel(
                    wheel_sample(
                        local(point),
                        delta,
                        canvas_modifiers(platform, modifiers),
                        size,
                    )
                    .with_source(WheelSource::MouseWheel),
                )
            }
            InputEvent::TrackpadScroll {
                id,
                point,
                delta,
                modifiers,
                phase,
            } => {
                if !self.scroll_admitted(tree, route, response, id, point, phase) {
                    return result;
                }
                context.allow_wheel = targets_pane && inside(point) && !response.consumed;
                let delta = if phase == ScrollPhase::Cancelled {
                    [0.0; 2]
                } else {
                    delta
                };
                CanvasInput::Wheel(
                    wheel_sample(
                        local(point),
                        delta,
                        canvas_modifiers(platform, modifiers),
                        size,
                    )
                    .with_source(WheelSource::Precision)
                    .with_phase(gesture_phase(phase)),
                )
            }
            InputEvent::Pinch {
                pointer,
                position,
                delta,
                phase,
            } => {
                let contact = (route.device(), pointer);
                let terminal = matches!(phase, ScrollPhase::Ended | ScrollPhase::Cancelled);
                // A passive opaque hit can consume the route without handling Pinch.
                let admitted = targets_pane
                    && inside(position)
                    && !route.is_cleanup_only()
                    && self.capture.is_none()
                    && tree
                        .pointer_capture_for_device(route.device(), pointer)
                        .is_none()
                    && response.verdict != InputRoutingVerdict::Capture
                    && (!response.consumed || passive_pinch_stop(tree, self.pane.node));
                if terminal {
                    if self.pinch != Some(contact) {
                        return result;
                    }
                    self.pinch = None;
                } else if admitted
                    && (phase == ScrollPhase::Started
                        || self.pinch.is_none_or(|owner| owner == contact))
                {
                    self.pinch = Some(contact);
                } else {
                    return result;
                }
                context.allow_pinch = admitted;
                let factor = if phase == ScrollPhase::Cancelled || !admitted {
                    1.0
                } else {
                    fret_core::input::pinch_magnification_factor(delta) as f32
                };
                CanvasInput::Pinch(
                    PinchSample::new(local(position), factor, size)
                        .with_phase(gesture_phase(phase)),
                )
            }
            InputEvent::KeyDown { ref stroke, repeat }
                if keyboard
                    && (!response.consumed || tree.input_control_key() == Some(self.pane.node)) =>
            {
                let mods = canvas_modifiers(platform, stroke.modifiers);
                if let Some(key) = logical_key(&stroke.key) {
                    CanvasInput::Key(KeySample::new(key, mods).with_repeat(repeat))
                } else if stroke.key == KeyCode::Modifier {
                    CanvasInput::ModifiersChanged(mods)
                } else {
                    return result;
                }
            }
            InputEvent::KeyUp { ref stroke } if keyboard => {
                let mods = canvas_modifiers(platform, stroke.modifiers);
                if let Some(key) = logical_key(&stroke.key) {
                    CanvasInput::Key(KeySample::new(key, mods).with_pressed(false))
                } else if stroke.key == KeyCode::Modifier {
                    CanvasInput::ModifiersChanged(mods)
                } else {
                    return result;
                }
            }
            InputEvent::Cancel { .. } if keyboard && !response.cancel_claimed => CanvasInput::Key(
                KeySample::new(LogicalKey::Escape, ModifiersState::default()),
            ),
            _ => return result,
        };

        let mut effects = self.dispatch(tree, input, context);
        if claimed_tab
            && !effects.consumed
            && let InputEvent::KeyDown { stroke, .. } = event
        {
            effects.consumed =
                tree.tab_focus_for_seat(surface, route.seat(), stroke.modifiers.shift);
            if !self.has_focus(tree, route.seat()) {
                self.focus = None;
                effects.merge(self.dispatch(tree, CanvasInput::FocusLost, InputContext::default()));
            }
        }
        if self.engine.captured_button().is_none() {
            self.release_capture(tree);
        }
        if effects.focus == FocusEffect::RequestCanvas
            && !editing
            && tree.set_focus_for_seat(surface, route.seat(), self.pane.node)
        {
            self.focus = Some(route.seat());
        }
        result.merge(effects);
        result
    }

    pub(super) fn cancel_pointer(&mut self, tree: &mut UiTree, result: &mut CanvasEffects) {
        self.hover = None;
        let cancel = self.dispatch(tree, CanvasInput::PointerCancel, InputContext::default());
        self.release_capture(tree);
        result.merge(cancel);
    }

    fn scroll_admitted(
        &self,
        tree: &UiTree,
        route: PointerRoute<'_>,
        response: &InputResponse,
        id: fret_core::PointerId,
        point: [f32; 2],
        phase: ScrollPhase,
    ) -> bool {
        self.capture.is_none()
            && tree
                .pointer_capture_for_device(route.device(), id)
                .is_none()
            && if matches!(phase, ScrollPhase::Started | ScrollPhase::Moved) {
                !route.is_cleanup_only()
                    && !response.consumed
                    && (route.target() == Some(self.pane.node)
                        || self.bounds.contains(point[0], point[1]))
            } else {
                !response.suppressed
            }
    }
}

// Mirror the bubble boundary. A listener above an opaque pane never saw the event.
fn passive_pinch_stop(tree: &UiTree, pane: NodeId) -> bool {
    for id in std::iter::successors(Some(pane), |&id| tree.parent(id)) {
        if tree.has_node_event(id, &EventKind::Pinch) {
            return false;
        }
        if tree.style(id).is_some_and(|style| {
            style.stop_propagation || style.pointer_filter == fret_core::PointerFilter::Stop
        }) {
            return true;
        }
    }
    false
}

fn canvas_button(button: PointerButton) -> Option<CanvasButton> {
    match button {
        PointerButton::Primary => Some(CanvasButton::Left),
        PointerButton::Middle => Some(CanvasButton::Middle),
        PointerButton::Secondary => Some(CanvasButton::Right),
        _ => None,
    }
}

fn canvas_modifiers(platform: ShortcutPlatform, mods: Modifiers) -> ModifiersState {
    let secondary = match platform {
        ShortcutPlatform::MacOs => mods.meta,
        ShortcutPlatform::Control => mods.ctrl,
    };
    ModifiersState::new(mods.shift, mods.alt, mods.ctrl, mods.meta, secondary)
}

fn gesture_phase(phase: ScrollPhase) -> GesturePhase {
    match phase {
        ScrollPhase::Started => GesturePhase::Start,
        ScrollPhase::Moved => GesturePhase::Update,
        ScrollPhase::Ended | ScrollPhase::Cancelled => GesturePhase::End,
    }
}

fn wheel_sample(
    point: ViewPoint,
    delta: [f32; 2],
    modifiers: ModifiersState,
    size: ViewSize,
) -> WheelSample {
    // Fret reports content scroll displacement. Jellyflow pans by camera translation.
    WheelSample::new(point, ViewDelta::new(-delta[0], -delta[1]), modifiers, size)
}

fn logical_key(key: &KeyCode) -> Option<LogicalKey> {
    Some(match key {
        KeyCode::Escape => LogicalKey::Escape,
        KeyCode::Delete => LogicalKey::Delete,
        KeyCode::Backspace => LogicalKey::Backspace,
        KeyCode::Tab => LogicalKey::Tab,
        KeyCode::Enter | KeyCode::NumpadEnter => LogicalKey::Enter,
        KeyCode::Function(2) => LogicalKey::F2,
        KeyCode::Arrow(NavDirection::Up) => LogicalKey::ArrowUp,
        KeyCode::Arrow(NavDirection::Down) => LogicalKey::ArrowDown,
        KeyCode::Arrow(NavDirection::Left) => LogicalKey::ArrowLeft,
        KeyCode::Arrow(NavDirection::Right) => LogicalKey::ArrowRight,
        KeyCode::Space => LogicalKey::Space,
        KeyCode::NumpadAdd => LogicalKey::Plus,
        KeyCode::NumpadSubtract => LogicalKey::Minus,
        KeyCode::Numpad0 => LogicalKey::Zero,
        KeyCode::Character(value) => {
            let mut chars = value.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            match ch {
                '+' | '=' => LogicalKey::Plus,
                '-' => LogicalKey::Minus,
                '0' => LogicalKey::Zero,
                ch => LogicalKey::Char(ch),
            }
        }
        _ => return None,
    })
}
