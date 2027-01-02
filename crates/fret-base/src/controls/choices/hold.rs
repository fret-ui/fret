use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldBinding {
    Char(char),
    Trigger(GamepadAxis),
}

impl HoldBinding {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("l2") {
            return Some(Self::Trigger(GamepadAxis::L2));
        }
        if trimmed.eq_ignore_ascii_case("r2") {
            return Some(Self::Trigger(GamepadAxis::R2));
        }
        let mut chars = trimmed.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Some(Self::Char(ch.to_ascii_lowercase()))
    }
}

#[derive(Debug, Default)]
pub(super) struct PressBinding {
    pub(super) root_arg: Option<UiValue>,
    pub(super) trigger_arg: Option<UiValue>,
    pub(super) version: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Hold {
    pub(super) surface: NodeId,
    pub(super) target: NodeId,
    pub(super) seat_stamp: SeatStamp,
    pub(super) source: ChangeSource,
    pub(super) generation: u32,
    pub(super) identity: u64,
    pub(super) action: Option<(NodeId, fret_data::patch::EventRoute)>,
    pub(super) binding_version: u64,
    pub(super) delegate: Option<WrappedDelegateStamp>,
    pub(super) delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
    pub(super) focused: bool,
    pub(super) input: HoldInput,
    pub(super) duration: Duration,
    pub(super) elapsed: Duration,
    pub(super) fractional_decay_ns: f64,
    pub(super) decaying: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum HoldInput {
    Pointer {
        contact: PointerContact,
        pressed: OccupantId,
        gesture: GestureId,
        candidate: ArenaCandidateId,
        started_ns: u64,
        resumed: Duration,
    },
    Key {
        logical: HoldKey,
        physical: Option<PhysicalKey>,
        device: InputDeviceId,
    },
    GamepadSouth,
    GamepadTrigger(GamepadAxis),
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldKey {
    Enter,
    NumpadEnter,
    Space,
    GamepadSouth,
    Char(char),
}

impl HoldKey {
    pub(super) fn from_key(key: &KeyCode) -> Option<Self> {
        Some(match key {
            KeyCode::Enter => Self::Enter,
            KeyCode::NumpadEnter => Self::NumpadEnter,
            KeyCode::Space => Self::Space,
            KeyCode::GamepadSouth => Self::GamepadSouth,
            _ => return None,
        })
    }

    pub(super) fn from_key_with_binding(
        key: &KeyCode,
        binding: Option<HoldBinding>,
    ) -> Option<Self> {
        let logical = Self::from_logical_key(key)?;
        match logical {
            Self::Char(ch) => (binding == Some(HoldBinding::Char(ch))).then_some(logical),
            _ => Some(logical),
        }
    }

    pub(super) fn from_logical_key(key: &KeyCode) -> Option<Self> {
        Self::from_key(key).or_else(|| {
            let KeyCode::Character(text) = key else {
                return None;
            };
            let mut chars = text.chars();
            let ch = chars.next()?.to_ascii_lowercase();
            chars.next().is_none().then_some(Self::Char(ch))
        })
    }
}

impl Hold {
    pub(super) fn decay(&mut self, step: Duration, rate: f64) {
        let nanos = step.as_nanos() as f64 * rate + self.fractional_decay_ns;
        let whole_nanos = nanos as u128;
        if whole_nanos >= self.elapsed.as_nanos() {
            self.elapsed = Duration::ZERO;
            self.fractional_decay_ns = 0.0;
        } else {
            self.elapsed -= Duration::new(
                (whole_nanos / 1_000_000_000) as u64,
                (whole_nanos % 1_000_000_000) as u32,
            );
            self.fractional_decay_ns = nanos.fract();
        }
    }

    pub(super) fn seat(self) -> SeatId {
        self.seat_stamp.seat
    }

    pub(super) fn can_resume(
        self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        target: NodeId,
        delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
    ) -> bool {
        self.decaying
            && self.surface == surface
            && self.target == target
            && self.seat_stamp == tree.seat_stamp(seat)
            && self.delegated_menu == delegated_menu
    }

    pub(super) fn has_pointer_capture(self, tree: &UiTree) -> bool {
        let HoldInput::Pointer {
            contact: (device, pointer),
            pressed,
            gesture,
            ..
        } = self.input
        else {
            return false;
        };
        let button = PointerButton::Primary;
        pressed.is_live_in(tree)
            && tree.pointer_gesture_for_device(self.surface, device, pointer, button)
                == Some(gesture)
            && tree
                .gesture_arena()
                .sequence(gesture)
                .is_some_and(|sequence| sequence.seat == self.seat())
            && tree
                .controller_capture_token_for_device(device, pointer)
                .is_none()
            && tree
                .pointer_capture_for_device(device, pointer)
                .is_some_and(|capture| {
                    capture.target() == pressed.node() && capture.button() == button
                })
    }

    pub(super) fn live(
        self,
        tree: &UiTree,
        control: &ControlState,
        delegated_menu: Option<crate::runtime::menus::WrappedMenuCredential>,
        menu_action_ok: bool,
    ) -> bool {
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        !choices.loading
            && tree.is_seat_stamp_live(self.seat_stamp)
            && self.generation == control.generation
            && self.binding_version == choices.press_binding.version
            && self.delegated_menu == delegated_menu
            && (self.delegated_menu.is_none() || menu_action_ok)
            && self.duration == choices.hold_duration
            && self.identity == tree.semantics_id(self.target)
            && control.part(TRIGGER) == Some(self.target)
            && control.action_route(self.target, PRESS) == self.action
            && tree.window_has_focus(self.surface)
            && tree.input_route_policy_for_seat(self.surface, self.seat(), self.target)
                != InputRoutePolicy::EngineOnly
            && ControlAdmission::Routed(self.surface, self.seat()).allows(
                tree,
                self.target,
                Interaction::Edit,
            )
            && (!self.focused
                || self.decaying
                || tree.focused_for_seat(self.seat()) == Some(self.target))
            && match self.input {
                HoldInput::Pointer { .. } if self.decaying => true,
                HoldInput::Pointer {
                    contact,
                    gesture,
                    candidate,
                    ..
                } => {
                    tree.pointer_device_seat(contact.0) == self.seat()
                        && self.has_pointer_capture(tree)
                        && matches!(
                            tree.gesture_arena().candidate_state(gesture, candidate),
                            Some(CandidateState::Pending | CandidateState::Claimed)
                        )
                }
                HoldInput::Key { .. }
                | HoldInput::GamepadSouth
                | HoldInput::GamepadTrigger(_)
                | HoldInput::Confirm => true,
            }
    }

    pub(super) fn released_early_by(
        self,
        event: &InputEvent,
        seat: SeatId,
        device: InputDeviceId,
    ) -> bool {
        if seat != self.seat() || self.decaying {
            return false;
        }
        self.released_key(event, device)
            || matches!((event, self.input), (
                InputEvent::PointerUp { id, button: PointerButton::Primary, .. },
                HoldInput::Pointer { contact, .. },
            ) if contact == (device, *id))
    }

    pub(super) fn matches_key_release(
        self,
        stroke: &KeyStroke,
        released_device: InputDeviceId,
    ) -> bool {
        let HoldInput::Key {
            logical,
            physical,
            device,
        } = self.input
        else {
            return false;
        };
        device == released_device
            && match (physical, stroke.physical_key) {
                (Some(pressed), Some(released)) => pressed == released,
                _ => HoldKey::from_logical_key(&stroke.key) == Some(logical),
            }
    }

    pub(super) fn released_key(self, event: &InputEvent, device: InputDeviceId) -> bool {
        match (event, self.input) {
            (InputEvent::KeyUp { stroke }, _) => self.matches_key_release(stroke, device),
            (
                InputEvent::GamepadButton {
                    button: KeyCode::GamepadSouth,
                    pressed: false,
                    ..
                },
                HoldInput::GamepadSouth,
            ) => true,
            (InputEvent::GamepadAxis { axis, value, .. }, HoldInput::GamepadTrigger(held_axis)) => {
                *axis == held_axis && *value < 0.25
            }
            _ => false,
        }
    }

    pub(super) fn cancelled_by(
        self,
        tree: &UiTree,
        event: &InputEvent,
        context: fret_core::input::InputContext<'_>,
    ) -> bool {
        let seat = context.seat();
        let device = context.device();
        if seat != self.seat() {
            return false;
        }
        match (event, self.input) {
            (InputEvent::KeyDown { stroke, .. }, _)
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut() =>
            {
                true
            }
            (InputEvent::Cancel { seat, .. }, _) => *seat == self.seat(),
            (
                InputEvent::PointerLeave { id } | InputEvent::PointerCancel { id },
                HoldInput::Pointer { contact, .. },
            ) if contact == (device, *id) && !self.decaying => true,
            (InputEvent::PointerMove { id, point, .. }, HoldInput::Pointer { contact, .. })
                if contact == (device, *id) && !self.decaying =>
            {
                context
                    .hit_at(tree, *point)
                    .is_none_or(|hit| !within(tree, hit, self.target))
            }
            _ => self.released_key(event, device),
        }
    }
}

impl BaseRuntime {
    pub(super) fn hold_is_live(&self, tree: &UiTree, id: ControlId, hold: Hold) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let delegated_menu = self.wrapped_menu_credential(tree, hold.target);
        let menu_action_ok =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, hold.target);
        hold.live(tree, control, delegated_menu, menu_action_ok)
            && self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate
            && (hold.action.is_some()
                || self.has_wrapped_layer_action(tree, hold.target)
                || self.has_wrapped_disclosure_action(tree, hold.target)
                || self.has_wrapped_toggle_item_action(tree, hold.target)
                || menu_action_ok)
    }

    pub(in crate::runtime) fn cancel_hold_on_node(&mut self, tree: &mut UiTree, target: NodeId) {
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
            .filter(|&id| {
                matches!(
                    &self.controls[id].behavior,
                    Behavior::Choices(choices)
                        if choices.kind == ControlKind::HoldButton && choices.hold.is_some()
                )
            })
        else {
            return;
        };
        self.end_hold(tree, id);
        self.project_synced_control(tree, id);
    }

    pub(super) fn retire_holds(&mut self, tree: &mut UiTree, matches: impl Fn(Hold) -> bool) {
        let released: SmallVec<[ControlId; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let Behavior::Choices(choices) = &self.controls[id].behavior else {
                    return false;
                };
                choices.hold.is_some_and(&matches)
            })
            .collect();
        for id in released {
            self.end_hold(tree, id);
            self.project(tree, id);
        }
    }

    pub(super) fn start_hold(&mut self, input: &mut RoutedInput<'_>, source: ChangeSource) -> bool {
        let tree = &mut *input.tree;
        let event = input.event;
        let surface = input.surface;
        let seat = input.seat;
        let (node, key) = match event {
            InputEvent::PointerDown {
                id: pointer,
                button: PointerButton::Primary,
                ..
            }
            | InputEvent::PointerMove { id: pointer, .. } => {
                let Some((id, _)) = input.target.and_then(|node| self.target(tree, node)) else {
                    return false;
                };
                let Behavior::Choices(choices) = &self.controls[id].behavior else {
                    return false;
                };
                let Some(mut hold) = choices.hold.filter(|hold| {
                    hold.seat() == seat
                        && matches!(hold.input, HoldInput::Pointer { contact, .. }
                            if contact == (input.pointer_device, *pointer))
                }) else {
                    return false;
                };
                if matches!(event, InputEvent::PointerDown { .. }) {
                    hold.focused = tree.focused_for_seat(seat) == Some(hold.target);
                    self.begin_hold(tree, id, hold);
                } else {
                    self.advance_pointer_hold(tree, input.store, id, hold, Duration::ZERO);
                }
                return true;
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if !stroke.modifiers.shortcut() => {
                let target = tree
                    .input_control_key()
                    .or_else(|| tree.input_activation())
                    .or_else(|| tree.focused_for_seat(seat));
                let Some(target) = target else {
                    return false;
                };
                let Some((id, _)) = self.target(tree, target) else {
                    return false;
                };
                let binding = match &self.controls[id].behavior {
                    Behavior::Choices(choices) => choices.hold_binding,
                    _ => None,
                };
                let Some(key) = HoldKey::from_key_with_binding(&stroke.key, binding) else {
                    return false;
                };
                (
                    target,
                    HoldInput::Key {
                        logical: key,
                        physical: stroke.physical_key,
                        device: input.pointer_device,
                    },
                )
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            } => {
                let Some(target) = tree.input_activation() else {
                    return false;
                };
                (target, HoldInput::GamepadSouth)
            }
            InputEvent::GamepadAxis {
                seat,
                axis: axis @ (GamepadAxis::L2 | GamepadAxis::R2),
                value,
            } if *value >= 0.5 => {
                let Some(target) = tree.focused_for_seat(*seat) else {
                    return false;
                };
                let Some((id, _)) = self.target(tree, target) else {
                    return false;
                };
                let matches_binding = matches!(
                    &self.controls[id].behavior,
                    Behavior::Choices(choices)
                        if choices.kind == ControlKind::HoldButton
                            && choices.hold_binding == Some(HoldBinding::Trigger(*axis))
                );
                if !matches_binding {
                    return false;
                }
                (target, HoldInput::GamepadTrigger(*axis))
            }
            _ => return false,
        };
        let Some((id, target)) = self.target(tree, node) else {
            return false;
        };
        let delegate = self.wrapped_delegate_stamp(tree, target);
        let delegated_menu = self.wrapped_menu_credential(tree, target);
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        let resumed_elapsed = choices
            .hold
            .filter(|hold| {
                hold.can_resume(tree, surface, seat, target, delegated_menu)
                    && hold.delegate == delegate
            })
            .map(|hold| hold.elapsed);
        if choices.kind != ControlKind::HoldButton
            || choices.loading
            || (choices.hold.is_some() && resumed_elapsed.is_none())
            || control.part(TRIGGER) != Some(target)
            || !tree.window_has_focus(surface)
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
            || tree.focused_for_seat(seat) != Some(target)
        {
            return false;
        }
        let action = self.control_action_route(id, target, PRESS);
        let has_menu_action =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
        if action.is_none()
            && !self.has_wrapped_layer_action(tree, target)
            && !self.has_wrapped_disclosure_action(tree, target)
            && !self.has_wrapped_toggle_item_action(tree, target)
            && !has_menu_action
        {
            return false;
        }
        let hold = Hold {
            surface,
            target,
            seat_stamp: tree.seat_stamp(seat),
            source: if matches!(key, HoldInput::GamepadSouth) {
                ChangeSource::Gamepad
            } else {
                source
            },
            generation: control.generation,
            identity: tree.semantics_id(target),
            action,
            binding_version: choices.press_binding.version,
            delegate,
            delegated_menu,
            focused: tree.focused_for_seat(seat) == Some(target),
            input: key,
            duration: choices.hold_duration,
            elapsed: resumed_elapsed.unwrap_or(Duration::ZERO),
            fractional_decay_ns: 0.0,
            decaying: false,
        };
        self.begin_hold(tree, id, hold);
        true
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Hold confirmation shares target, surface, seat, and source routing credentials"
    )]
    pub(crate) fn confirm_hold(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        surface: NodeId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> (bool, Option<EditKey>) {
        let delegate = self.wrapped_delegate_stamp(tree, target);
        let delegated_menu = self.wrapped_menu_credential(tree, target);
        let has_menu_action =
            delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return (false, None);
        };
        if choices.kind != ControlKind::HoldButton || control.part(TRIGGER) != Some(target) {
            return (false, None);
        }
        if choices.loading {
            return (true, None);
        }
        let action = self.control_action_route(id, target, PRESS);
        if action.is_none()
            && !self.has_wrapped_layer_action(tree, target)
            && !self.has_wrapped_disclosure_action(tree, target)
            && !self.has_wrapped_toggle_item_action(tree, target)
            && !has_menu_action
        {
            return (true, None);
        }
        if !tree.window_has_focus(surface)
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
        {
            return (true, None);
        }
        let mut resumed_elapsed = Duration::ZERO;
        if let Some(hold) = choices.hold {
            if hold.can_resume(tree, surface, seat, target, delegated_menu)
                && hold.delegate == delegate
            {
                resumed_elapsed = hold.elapsed;
            } else if self.hold_is_live(tree, id, hold) {
                if !matches!(hold.input, HoldInput::Confirm)
                    || hold.seat() != seat
                    || hold.source != source
                    || hold.surface != surface
                    || hold.elapsed < hold.duration
                {
                    return (true, None);
                }
                let origin = EditOrigin {
                    target,
                    surface,
                    seat,
                    source,
                };
                let emitted = self.emit_control_action_unscoped(tree, id, origin, PRESS, None);
                self.end_hold(tree, id);
                self.project(tree, id);
                let (layer_handled, activated) =
                    self.activate_wrapped_layer_part_detailed(tree, store, origin);
                let wrapped = activated.or_else(|| {
                    if layer_handled {
                        return None;
                    }
                    let menu_edit = hold
                        .delegated_menu
                        .is_some()
                        .then(|| self.activate_wrapped_menu_trigger(tree, store, origin))
                        .flatten();
                    menu_edit.or_else(|| {
                        (self.wrapped_delegate_stamp(tree, target) == hold.delegate).then(|| {
                            self.activate_wrapped_disclosure_trigger(tree, store, origin)
                                .or_else(|| self.activate_wrapped_toggle_item(tree, store, origin))
                        })?
                    })
                });
                return (true, wrapped.or(emitted));
            } else {
                self.end_hold(tree, id);
            }
        }
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return (true, None);
        };
        if tree.focused_for_seat(seat) != Some(target)
            && (!tree.set_focus_for_seat(surface, seat, target)
                || tree.focused_for_seat(seat) != Some(target))
        {
            return (true, None);
        }
        let hold = Hold {
            surface,
            target,
            seat_stamp: tree.seat_stamp(seat),
            source,
            generation: control.generation,
            identity: tree.semantics_id(target),
            action,
            binding_version: choices.press_binding.version,
            delegate,
            delegated_menu,
            focused: true,
            input: HoldInput::Confirm,
            duration: choices.hold_duration,
            elapsed: resumed_elapsed,
            fractional_decay_ns: 0.0,
            decaying: false,
        };
        self.begin_hold(tree, id, hold);
        (true, None)
    }

    pub(super) fn begin_hold(&mut self, tree: &mut UiTree, id: ControlId, hold: Hold) {
        // The timed controller's wake lease drives progress and decay on the host clock.
        if !self.timed.insert(tree, id, self.controls[id].root) {
            self.end_hold(tree, id);
            return;
        }
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.hold = Some(hold);
        }
        self.project(tree, id);
    }

    pub(super) fn end_hold(&mut self, tree: &mut UiTree, id: ControlId) {
        self.timed.remove(&id);
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior
            && let Some(
                hold @ Hold {
                    input:
                        HoldInput::Pointer {
                            contact: (device, pointer),
                            pressed,
                            gesture,
                            candidate,
                            ..
                        },
                    ..
                },
            ) = choices.hold.take()
        {
            if hold.has_pointer_capture(tree)
                && tree
                    .gesture_arena()
                    .sequence(gesture)
                    .is_some_and(|sequence| {
                        sequence.winner == Some(candidate)
                            || sequence.winner.is_none() && !matches!(pointer, PointerId::Touch(_))
                    })
            {
                let _ = tree.release_pointer_capture_for_device(device, pointer, pressed.node());
            }
            tree.cancel_gesture_candidate(gesture, candidate);
        }
    }

    pub(super) fn advance_pointer_hold(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mut hold: Hold,
        elapsed: Duration,
    ) {
        let HoldInput::Pointer {
            gesture,
            candidate,
            started_ns,
            resumed,
            ..
        } = hold.input
        else {
            return;
        };
        if hold.elapsed == hold.duration {
            return;
        }
        let elapsed = hold
            .elapsed
            .saturating_add(elapsed.min(Duration::from_millis(50)));
        let since_start = elapsed.saturating_sub(resumed);
        let since_start_ns = u64::try_from(since_start.as_nanos()).unwrap_or(u64::MAX);
        let now = started_ns
            .saturating_add(since_start_ns)
            .max((tree.input_time() * 1e9) as u64);
        if tree
            .next_gesture_deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            let _ = tree.advance_gestures(now);
        }
        let was_holding = self.hold_progress_projected(tree, id);
        if !self.hold_is_live(tree, id, hold) {
            self.end_hold(tree, id);
            self.project(tree, id);
            return;
        }
        let claimed = tree.gesture_arena().candidate_state(gesture, candidate)
            == Some(CandidateState::Claimed);
        hold.elapsed = if claimed {
            hold.duration
        } else {
            let sampled =
                resumed.saturating_add(Duration::from_nanos(now.saturating_sub(started_ns)));
            sampled.min(hold.duration.saturating_sub(Duration::from_nanos(1)))
        };
        if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
            choices.hold = Some(hold);
        }
        if claimed {
            self.emit_control_action_unscoped(
                tree,
                id,
                EditOrigin {
                    target: hold.target,
                    surface: hold.surface,
                    seat: hold.seat(),
                    source: hold.source,
                },
                PRESS,
                None,
            );
            let origin = EditOrigin {
                target: hold.target,
                surface: hold.surface,
                seat: hold.seat(),
                source: hold.source,
            };
            let (layer_handled, _) = self.activate_wrapped_layer_part_detailed(tree, store, origin);
            if !layer_handled {
                if hold.delegated_menu.is_some() {
                    let _ = self.activate_wrapped_menu_trigger(tree, store, origin);
                }
                if self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate {
                    let _ = self.activate_wrapped_disclosure_trigger(tree, store, origin);
                    let _ = self.activate_wrapped_toggle_item(tree, store, origin);
                }
            }
            self.project(tree, id);
        } else if was_holding {
            self.project_hold_progress(tree, id);
        } else {
            self.project(tree, id);
        }
    }

    pub(super) fn hold_progress_projected(&self, tree: &UiTree, id: ControlId) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let trigger = control.part(TRIGGER).unwrap_or(control.root);
        tree.state_attr(control.root, "data-state") == Some("holding")
            && tree.state_attr(trigger, "data-state") == Some("holding")
    }

    pub(super) fn project_hold_progress(&self, tree: &mut UiTree, id: ControlId) {
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let (progress, _) = choices.hold_sample();
        if let Some(projector) = &self.projector {
            let value = smol_str::format_smolstr!("{progress}");
            let channel = projector.channel();
            tree.set_state_attr(control.root, channel, "data-progress", Some(value.as_str()));
            if let Some(trigger) = control.part(TRIGGER)
                && trigger != control.root
            {
                tree.set_state_attr(trigger, channel, "data-progress", Some(value.as_str()));
            }
        }
        if let Some(fill) = control.part(HOLD_FILL) {
            BaseRuntime::project_hold_fill(tree, fill, progress as f32);
        }
    }

    pub(in crate::runtime) fn advance_choices(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        elapsed: Duration,
    ) {
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let Some(mut hold) = choices.hold else {
            self.end_hold(tree, id);
            return;
        };
        let decay_rate = choices.decay_rate;
        let was_holding = self.hold_progress_projected(tree, id);
        if hold.decaying {
            if !self.hold_is_live(tree, id, hold) || decay_rate <= 0.0 {
                self.end_hold(tree, id);
                self.project(tree, id);
                return;
            }
            hold.decay(elapsed.min(Duration::from_millis(50)), decay_rate);
            if hold.elapsed.is_zero() {
                self.end_hold(tree, id);
                self.project(tree, id);
            } else {
                if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                    choices.hold = Some(hold);
                }
                if was_holding {
                    self.project_hold_progress(tree, id);
                } else {
                    self.project(tree, id);
                }
            }
            return;
        }
        if matches!(hold.input, HoldInput::Pointer { .. }) && self.hold_is_live(tree, id, hold) {
            self.advance_pointer_hold(tree, store, id, hold, elapsed);
            return;
        }
        if !self.hold_is_live(tree, id, hold) {
            self.end_hold(tree, id);
            self.project(tree, id);
        } else if hold.elapsed < hold.duration {
            hold.elapsed = hold
                .elapsed
                .saturating_add(elapsed.min(Duration::from_millis(50)))
                .min(hold.duration);
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                choices.hold = Some(hold);
            }
            if hold.elapsed == hold.duration {
                if !matches!(hold.input, HoldInput::Confirm) {
                    self.emit_control_action_unscoped(
                        tree,
                        id,
                        EditOrigin {
                            target: hold.target,
                            surface: hold.surface,
                            seat: hold.seat(),
                            source: hold.source,
                        },
                        PRESS,
                        None,
                    );
                    let origin = EditOrigin {
                        target: hold.target,
                        surface: hold.surface,
                        seat: hold.seat(),
                        source: hold.source,
                    };
                    let (layer_handled, _) =
                        self.activate_wrapped_layer_part_detailed(tree, store, origin);
                    if !layer_handled {
                        if hold.delegated_menu.is_some() {
                            let _ = self.activate_wrapped_menu_trigger(tree, store, origin);
                        }
                        if self.wrapped_delegate_stamp(tree, hold.target) == hold.delegate {
                            let _ = self.activate_wrapped_disclosure_trigger(tree, store, origin);
                            let _ = self.activate_wrapped_toggle_item(tree, store, origin);
                        }
                    }
                }
                self.project(tree, id);
            } else if was_holding {
                self.project_hold_progress(tree, id);
            } else {
                self.project(tree, id);
            }
        }
    }
}
