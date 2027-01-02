use super::*;

#[derive(Debug, Default)]
pub(in crate::runtime) struct SpacePressTable(pub(super) SmallVec<[SpacePress; 2]>);

#[cfg(test)]
impl SpacePressTable {
    pub(in crate::runtime) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug)]
pub(super) struct SpacePress {
    pub(super) control: ControlId,
    pub(super) lease: KeyPressLease,
    pub(super) generation: u32,
    pub(super) binding: SpaceBinding,
}

#[derive(Debug)]
pub(super) enum SpaceBinding {
    Button {
        action: Option<(NodeId, fret_data::patch::EventRoute)>,
        version: u64,
        delegate: Option<WrappedDelegateStamp>,
    },
    Disclosure {
        wrapper: OccupantId,
        key_hash: u64,
    },
    ToggleItem {
        wrapper: OccupantId,
        key_hash: u64,
    },
}

impl SpacePress {
    pub(super) fn is_for(&self, surface: NodeId, seat: SeatId) -> bool {
        self.lease.surface() == surface && self.lease.seat() == seat
    }

    pub(super) fn matches_wrapper(&self, controller: ControlId, wrapper: NodeId) -> bool {
        if self.lease.owner().node() == wrapper {
            return true;
        }
        match &self.binding {
            SpaceBinding::Button { delegate, .. } => delegate.is_some_and(|stamp| {
                stamp.controller == controller && stamp.wrapper.node() == wrapper
            }),
            SpaceBinding::Disclosure { wrapper: w, .. }
            | SpaceBinding::ToggleItem { wrapper: w, .. } => {
                self.control == controller && w.node() == wrapper
            }
        }
    }

    pub(super) fn held(
        &self,
        runtime: &BaseRuntime,
        tree: &UiTree,
        control: &ControlState,
    ) -> bool {
        tree.control_space_pressed_for_seat(self.lease.seat(), self.lease.owner().node())
            && self.live(runtime, tree, control)
    }

    pub(super) fn live(
        &self,
        runtime: &BaseRuntime,
        tree: &UiTree,
        control: &ControlState,
    ) -> bool {
        let target = self.lease.owner().node();
        let bound = match (&self.binding, &control.behavior) {
            (
                SpaceBinding::Button {
                    action,
                    version,
                    delegate,
                },
                Behavior::Choices(choices),
            ) => {
                !choices.loading
                    && *version == choices.press_binding.version
                    && button_trigger(control) == target
                    && control.action_route(target, PRESS) == *action
                    && runtime.wrapped_delegate_stamp(tree, target) == *delegate
            }
            (SpaceBinding::Disclosure { wrapper, key_hash }, Behavior::Disclosure(disclosure)) => {
                control.writable()
                    && wrapper.is_live_in(tree)
                    && row_key_hash(control.keys.get(&wrapper.node())) == *key_hash
                    && if wrapper.node() == target {
                        disclosure.is_owned_trigger(tree, control, target)
                    } else {
                        runtime.wrapped_disclosure_owner(tree, target)
                            == Some((self.control, wrapper.node()))
                    }
            }
            (SpaceBinding::ToggleItem { wrapper, key_hash }, Behavior::Choices(choices)) => {
                choices.kind == ControlKind::ToggleGroup
                    && control.writable()
                    && !control.waiting_for_receipt()
                    && wrapper.is_live_in(tree)
                    && row_key_hash(control.keys.get(&wrapper.node())) == *key_hash
                    && if wrapper.node() == target {
                        choices.is_owned_item(tree, control, target)
                            && !choices.duplicates.contains(&target)
                    } else {
                        runtime.wrapped_toggle_item_owner(tree, target)
                            == Some((self.control, wrapper.node()))
                    }
            }
            _ => false,
        };
        bound
            && self.generation == control.generation
            && self.lease.is_live(tree)
            && tree.input_route_policy_for_seat(self.lease.surface(), self.lease.seat(), target)
                != InputRoutePolicy::EngineOnly
    }

    pub(super) fn cancel(&self, tree: &mut UiTree) {
        if tree.is_seat_stamp_live(self.lease.seat_stamp()) && self.lease.owner().is_live_in(tree) {
            tree.cancel_control_space_press_for_seat(self.lease.seat(), self.lease.owner().node());
        }
    }
}

impl BaseRuntime {
    #[expect(
        clippy::too_many_arguments,
        reason = "Controller activation signature shared with the runtime input router"
    )]
    pub(in crate::runtime) fn activate_choices(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        if choices.loading
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate)
        {
            return None;
        }
        if choices.kind == ControlKind::Button && button_trigger(control) == target {
            if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit) {
                return None;
            }
            let origin = EditOrigin {
                target,
                surface,
                seat,
                source,
            };
            let pressed = self.emit_control_action_unscoped(tree, id, origin, PRESS, None);
            let wrapped = self
                .activate_wrapped_disclosure_trigger(tree, store, origin)
                .or_else(|| self.activate_wrapped_toggle_item(tree, store, origin));
            return wrapped.or(pressed);
        }
        if choices.kind == ControlKind::HoldButton
            && matches!(source, ChangeSource::Programmatic | ChangeSource::Agent)
        {
            return self
                .confirm_hold(tree, store, id, surface, target, seat, source)
                .1;
        }
        self.commit_choice(
            tree,
            store,
            id,
            EditOrigin {
                target,
                surface,
                source,
                seat,
            },
            ChangeReason::TriggerToggle,
        )
    }

    pub(in crate::runtime) fn wrapped_button_trigger_eligible(
        &self,
        tree: &UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        choices.kind == ControlKind::Button
            && !choices.loading
            && button_trigger(control) == target
            && ControlAdmission::Routed(surface, seat).allows_wrapped_activation(tree, target)
    }

    pub(in crate::runtime) fn activate_wrapped_button_press(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        if !self.wrapped_button_trigger_eligible(tree, surface, id, target, seat) {
            return None;
        }
        self.emit_control_action_unscoped(
            tree,
            id,
            EditOrigin {
                target,
                surface,
                seat,
                source,
            },
            PRESS,
            None,
        )
    }

    pub(in crate::runtime) fn cancel_space_press_on_node(
        &mut self,
        tree: &mut UiTree,
        target: NodeId,
    ) {
        self.active.space_presses.0.retain(|press| {
            if press.lease.owner().node() == target {
                press.cancel(tree);
                false
            } else {
                true
            }
        });
    }

    pub(super) fn commit_choice(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        let Behavior::Choices(choices) = &control.behavior else {
            return None;
        };
        let effective_origin = if choices.kind == ControlKind::ToggleGroup
            && Choices::is_display_contents(tree, origin.target)
        {
            if tree
                .semantic_flags(control.root)
                .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED)
                || tree
                    .semantic_flags(origin.target)
                    .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED)
                || tree.pseudo_state(origin.target).contains(P::DISABLED)
            {
                return None;
            }
            EditOrigin {
                target: choices.effective_item(tree, origin.target),
                ..origin
            }
        } else {
            origin
        };
        if !self.value_edit_allowed(tree, store, id, effective_origin, None) {
            return None;
        }
        let value = choices.selection(tree, control, origin.surface, origin.seat, origin.target)?;
        if !control.accepts_edit(&value) {
            return None;
        }
        let proposal = EditProposal::absolute(value, EditPhase::Commit, reason);
        self.commit_atomic_edit_with(tree, store, id, effective_origin, proposal, |_, _, _, _| {})
    }

    pub(super) fn activate_focused_choice(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) {
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        if !self.value_edit_allowed(tree, store, id, origin, None)
            || choices.duplicates.contains(&origin.target)
        {
            return;
        }
        if let Some(pending) = control.edit_key().filter(|_| control.waiting_for_receipt()) {
            if let Some(key) = item_key(choices, tree, control, origin.target).cloned()
                && let Behavior::Choices(choices) = &mut self.controls[id].behavior
            {
                choices.queued_activations.queue(tree, pending, origin, key);
            }
        } else {
            self.commit_choice(tree, store, id, origin, ChangeReason::StepKey);
        }
    }

    pub(in crate::runtime) fn settle_choice_activation(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        settled: EditKey,
        outcome: SettlementOutcome,
    ) {
        let Some(control) = self.controls.get_mut(settled.control()) else {
            return;
        };
        let Behavior::Choices(choices) = &mut control.behavior else {
            return;
        };
        let may_resume = choices.kind == ControlKind::RadioGroup
            && !choices.manual
            && matches!(
                outcome,
                SettlementOutcome::Applied { .. } | SettlementOutcome::Rejected
            );
        let root = control.root;
        let parts = &control.parts;
        let kind = choices.kind;
        let next = choices
            .queued_activations
            .settle(tree, settled, |target, key| {
                may_resume
                    && !choices.duplicates.contains(&target)
                    && control.keys.get(&target) == Some(key)
                    && !(matches!(kind, ControlKind::RadioGroup | ControlKind::ToggleGroup)
                        && is_inside_choice_item(tree, root, target, parts))
                    && parts
                        .iter()
                        .any(|part| part.node == target && part.owner.part == ITEM)
            });
        if let Some(origin) = next {
            if control.draft_phase() == Some(DraftPhase::Editing)
                && outcome == SettlementOutcome::Rejected
            {
                self.cancel_edit(tree, settled.control(), false, ChangeReason::StepKey);
            }
            self.commit_choice(
                tree,
                store,
                settled.control(),
                origin,
                ChangeReason::StepKey,
            );
        }
    }

    pub(in crate::runtime) fn clear_choice_activation(&mut self, id: ControlId) {
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Choices(choices) = &mut control.behavior
        {
            choices.queued_activations.clear();
        }
    }

    pub(in crate::runtime) fn retire_space_presses(&mut self, tree: &mut UiTree, id: ControlId) {
        self.active.space_presses.0.retain(|press| {
            if press.control == id {
                press.cancel(tree);
                return false;
            }
            true
        });
    }

    /// Settles an intercepted primary-seat key release without running its activation route.
    pub fn cancel_intercepted_key_release(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        stroke: &KeyStroke,
    ) {
        self.cancel_intercepted_key_release_for_seat(tree, surface, SeatId::PRIMARY, stroke);
    }

    /// Settles an intercepted key release for the given seat without running its activation route.
    pub fn cancel_intercepted_key_release_for_seat(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        stroke: &KeyStroke,
    ) {
        let stamp = tree.seat_stamp(seat);
        self.cancel_intercepted_key_release_for_device(
            tree,
            surface,
            stamp,
            InputDeviceId::DEFAULT,
            stroke,
        );
    }

    /// Retires an intercepted keyboard release with its original seat and device.
    pub fn cancel_intercepted_key_release_for_device(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatStamp,
        device: InputDeviceId,
        stroke: &KeyStroke,
    ) {
        if !tree.is_seat_stamp_live(seat) {
            return;
        }
        if tree.cancel_control_space_on_key_up_for_seat(surface, seat.seat, stroke) {
            self.active
                .space_presses
                .0
                .retain(|press| !press.is_for(surface, seat.seat));
        }
        self.cancel_captured_key_release_for_cleanup(surface, seat, device, stroke);
        self.retire_holds(tree, |hold| {
            hold.surface == surface
                && hold.seat_stamp == seat
                && hold.matches_key_release(stroke, device)
        });
    }

    /// Retires keyboard state when a host moves keyboard focus away while pointer input remains live.
    pub fn retire_keyboard_interactions(&mut self, tree: &mut UiTree, surface: NodeId) {
        tree.retire_surface_keyboard_input(surface);
        self.active
            .space_presses
            .0
            .retain(|press| press.lease.surface() != surface);
        self.retire_keyboard_captures(surface);
        self.retire_holds(tree, |hold| {
            hold.surface == surface && matches!(hold.input, HoldInput::Key { .. })
        });
    }

    pub(in crate::runtime) fn route_choices(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let event = input.event;
        let seat = input.seat;
        let tree = &mut *input.tree;
        let surface = input.surface;
        let source = tree.active_input_device_for_seat(seat).source();
        if let InputEvent::PointerDown {
            id: pointer,
            button: PointerButton::Primary,
            ..
        } = *event
            && let Some((id, target)) = input.target.and_then(|node| self.target(tree, node))
            && let control = &self.controls[id]
            && matches!(&control.behavior, Behavior::Choices(choices) if choices.loading)
            && button_trigger(control) == target
        {
            if let Some(capture) = tree.pointer_capture_for_device(input.pointer_device, pointer)
                && within(tree, capture.target(), target)
            {
                let _ = tree.release_pointer_capture_for_device(
                    input.pointer_device,
                    pointer,
                    capture.target(),
                );
            }
            return true;
        }
        let consumed_cancel = self.cleanup_choices(input);
        if input.composing {
            return consumed_cancel;
        }
        let space = self.route_control_space(input);
        let tree = &mut *input.tree;
        let discrete_hold = if matches!(event, InputEvent::Confirm { .. }) {
            tree.input_activation()
                .and_then(|node| self.target(tree, node))
                .is_some_and(|(id, target)| {
                    self.confirm_hold(tree, input.store, id, surface, target, seat, source)
                        .0
                })
        } else {
            false
        };
        let started = self.start_hold(input, source);
        let navigated = self.navigate_choices(input, source);
        let switched = self.finish_switch_drag(input);
        space || discrete_hold || started || navigated || switched || consumed_cancel
    }

    pub(in crate::runtime) fn cleanup_choices(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let context = input.context();
        let event = input.event;
        let seat = input.seat;
        let device = input.pointer_device;
        let tree = &mut *input.tree;
        let surface = input.surface;
        let escape = matches!(event, InputEvent::Cancel { .. })
            || matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut());
        let mut consumed_cancel = false;
        let mut space_presses = std::mem::take(&mut self.active.space_presses.0);
        space_presses.retain(|press| {
            if press.lease.surface() != surface {
                return true;
            }
            let Some(control) = self.controls.get(press.control) else {
                press.cancel(tree);
                return false;
            };
            let same_seat = press.lease.seat() == seat;
            let pointer_takeover = same_seat
                && matches!(press.binding, SpaceBinding::Disclosure { .. })
                && matches!(
                    event,
                    InputEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    }
                );
            let explicit = escape
                && same_seat
                && input
                    .before
                    .is_none_or(|focus| tree.same_interaction_mount(focus, control.root));
            let releasing = !input.cleanup_only
                && same_seat
                && matches!(event, InputEvent::KeyUp { .. })
                && tree.input_control_key() == Some(press.lease.owner().node());
            if explicit
                || pointer_takeover
                || same_seat && input.composing
                || !(press.held(self, tree, control)
                    || releasing && press.live(self, tree, control))
            {
                consumed_cancel |= explicit;
                press.cancel(tree);
                return false;
            }
            true
        });
        self.active.space_presses.0 = space_presses;
        let mut decaying: SmallVec<[ControlId; 2]> = SmallVec::new();
        let cancelled: SmallVec<[_; 2]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                let Some(control) = self.controls.get(id) else {
                    return false;
                };
                let Behavior::Choices(choices) = &control.behavior else {
                    return false;
                };
                let hold = choices.hold.filter(|hold| hold.surface == surface);
                if hold.is_some_and(|hold| !tree.is_seat_stamp_live(hold.seat_stamp)) {
                    return true;
                }
                let outside_mount = escape
                    && input
                        .before
                        .is_some_and(|focus| !tree.same_interaction_mount(focus, control.root));
                if !outside_mount
                    && choices.decay_rate > 0.0
                    && let Some(hold) = hold
                    && hold.elapsed < hold.duration
                    && hold.released_early_by(event, seat, device)
                {
                    consumed_cancel = true;
                    decaying.push(id);
                    return false;
                }
                let explicit = !outside_mount
                    && hold.is_some_and(|hold| hold.cancelled_by(tree, event, context));
                consumed_cancel |= explicit;
                explicit || hold.is_some_and(|hold| !self.hold_is_live(tree, id, hold))
            })
            .collect();
        for &id in &decaying {
            if let Behavior::Choices(choices) = &mut self.controls[id].behavior
                && let Some(hold) = &mut choices.hold
            {
                hold.decaying = true;
            }
            self.project(tree, id);
        }
        for &id in &cancelled {
            self.end_hold(tree, id);
            self.project(tree, id);
        }
        consumed_cancel
    }

    pub(super) fn route_control_space(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let tree = &mut *input.tree;
        let surface = input.surface;
        let seat = input.seat;
        let (stroke, down, repeat) = match input.event {
            InputEvent::KeyDown { stroke, repeat } if stroke.key == KeyCode::Space => {
                (stroke, true, *repeat)
            }
            InputEvent::KeyUp { stroke } => (stroke, false, false),
            _ => return false,
        };
        let Some(target) = tree.input_control_key() else {
            return false;
        };
        let wrapped_disclosure = self.wrapped_disclosure_owner(tree, target);
        let wrapped_toggle = self.wrapped_toggle_item_owner(tree, target);
        let Some(id) = self
            .control(target)
            .or_else(|| self.part_owner(target).map(|owner| owner.control))
            .or_else(|| wrapped_disclosure.map(|(id, _)| id))
            .or_else(|| wrapped_toggle.map(|(id, _)| id))
        else {
            return false;
        };
        let control = &self.controls[id];
        let button = match &control.behavior {
            Behavior::Choices(choices) if choices.kind == ControlKind::Button => {
                if button_trigger(control) != target
                    || tree
                        .control_semantics(target)
                        .is_some_and(|node| node.role == Role::Link)
                {
                    return false;
                }
                if choices.loading {
                    return true;
                }
                Some(choices)
            }
            Behavior::Disclosure(_)
                if self
                    .part_owner(target)
                    .is_some_and(|owner| owner.part == TRIGGER)
                    || wrapped_disclosure.is_some() =>
            {
                None
            }
            Behavior::Choices(choices)
                if matches!(choices.kind, ControlKind::HoldButton | ControlKind::Toolbar) =>
            {
                return false;
            }
            Behavior::Choices(_) | Behavior::Toggle(_) => None,
            _ => return false,
        };
        if repeat || button.is_none() && !control.writable() {
            return true;
        }
        let is_toggle_group = matches!(
            &control.behavior,
            Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup
        );
        let track_binding = button.is_some()
            || matches!(control.behavior, Behavior::Disclosure(_))
            || is_toggle_group;
        if down {
            if tree.begin_control_space_press_for_seat(surface, seat, target, stroke)
                && track_binding
                && let Some(lease) = KeyPressLease::new(tree, surface, seat, target)
            {
                let binding = match button {
                    Some(choices) => Some(SpaceBinding::Button {
                        action: control.action_route(target, PRESS),
                        version: choices.press_binding.version,
                        delegate: self.wrapped_delegate_stamp(tree, target),
                    }),
                    None => match &control.behavior {
                        Behavior::Disclosure(_) => {
                            let wrapper_node =
                                wrapped_disclosure.map(|(_, node)| node).unwrap_or(target);
                            tree.occupant_id(wrapper_node)
                                .map(|wrapper| SpaceBinding::Disclosure {
                                    wrapper,
                                    key_hash: row_key_hash(control.keys.get(&wrapper_node)),
                                })
                        }
                        Behavior::Choices(choices) if choices.kind == ControlKind::ToggleGroup => {
                            let wrapper_node =
                                wrapped_toggle.map(|(_, node)| node).unwrap_or(target);
                            tree.occupant_id(wrapper_node)
                                .map(|wrapper| SpaceBinding::ToggleItem {
                                    wrapper,
                                    key_hash: row_key_hash(control.keys.get(&wrapper_node)),
                                })
                        }
                        _ => None,
                    },
                };
                if let Some(binding) = binding {
                    let generation = control.generation;
                    self.active
                        .space_presses
                        .0
                        .retain(|press| !press.is_for(surface, seat));
                    self.active.space_presses.0.push(SpacePress {
                        control: id,
                        lease,
                        generation,
                        binding,
                    });
                }
            }
            return true;
        }
        if track_binding {
            let Some(index) = self.active.space_presses.0.iter().position(|press| {
                press.control == id
                    && press.lease.owner().node() == target
                    && press.is_for(surface, seat)
            }) else {
                return true;
            };
            let press = self.active.space_presses.0.remove(index);
            if !press.live(self, tree, &self.controls[id]) {
                return true;
            }
        }
        let source = ChangeSource::Keyboard;
        keyboard_click(tree, surface, seat, target);
        self.handle_with_reason(
            tree,
            input.store,
            surface,
            ControlInput::new(target, source, seat, ControlEvent::Activate),
            ChangeReason::TriggerToggle,
        );
        true
    }

    pub(super) fn navigate_choices(
        &mut self,
        input: &mut RoutedInput<'_>,
        source: ChangeSource,
    ) -> bool {
        let tree = &mut *input.tree;
        let surface = input.surface;
        let seat = input.seat;
        let Some(id) = tree
            .input_control_key()
            .and_then(|owner| self.control(owner))
        else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        let key = match input.event {
            InputEvent::KeyDown { stroke, .. } => &stroke.key,
            InputEvent::Navigate { direction, .. } => &KeyCode::Arrow(*direction),
            _ => return false,
        };
        let radio = choices.kind == ControlKind::RadioGroup;
        let automatic = radio && !choices.manual;
        let orientation = match (radio, key) {
            (true, KeyCode::Arrow(NavDirection::Left | NavDirection::Right)) => {
                Orientation::Horizontal
            }
            (true, KeyCode::Arrow(NavDirection::Up | NavDirection::Down)) => Orientation::Vertical,
            _ => choices.orientation,
        };
        let focused = tree.focused_for_seat(seat);
        let next = next_roving(
            tree,
            surface,
            seat,
            choices.focus_order.iter().copied(),
            focused,
            key,
            orientation,
        );
        if let Some(next) = next.filter(|node| Some(*node) != focused)
            && tree.navigate_focus_for_seat(surface, seat, next)
            && automatic
        {
            self.activate_focused_choice(
                tree,
                input.store,
                id,
                EditOrigin {
                    target: next,
                    surface,
                    source,
                    seat,
                },
            );
        }
        true
    }

    pub(in crate::runtime) fn collect_choice_gesture(
        &mut self,
        collect: &mut GestureCollector<'_>,
        store: &DataStore,
    ) {
        let tree = collect.tree();
        let Some((id, target)) = self.target(tree, collect.target()) else {
            return;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return;
        };
        let gesture = collect.gesture();
        let Some(sequence) = tree.gesture_arena().sequence(gesture).copied() else {
            return;
        };
        let surface = sequence.surface;
        let seat = sequence.seat;
        let pointer = sequence.key.pointer;
        if control.part(TRIGGER) != Some(target)
            || choices.loading
            || !tree.window_has_focus(surface)
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
        {
            return;
        }
        let Some(occupant) = tree.occupant_epoch(target) else {
            return;
        };
        let owner = OwnerStamp {
            node: target,
            occupant,
            registration_gen: control.generation,
        };
        match choices.kind {
            ControlKind::Switch if control.can_write(store) => {
                let spec = GestureSpec::AxisDrag {
                    axis: DragAxis::Horizontal,
                    slop: tree.gesture_slop(pointer),
                };
                let _ = collect.register_controller(owner, spec, false);
            }
            ControlKind::HoldButton
                if choices.hold.is_none_or(|hold| {
                    hold.can_resume(
                        tree,
                        surface,
                        seat,
                        target,
                        self.wrapped_menu_credential(tree, target),
                    ) && self.wrapped_delegate_stamp(tree, target) == hold.delegate
                }) =>
            {
                let action = control.action_route(target, PRESS);
                let delegated_menu = self.wrapped_menu_credential(tree, target);
                let has_menu_action =
                    delegated_menu.is_some() && self.has_wrapped_menu_trigger_action(tree, target);
                if action.is_none()
                    && !self.has_wrapped_layer_action(tree, target)
                    && !self.has_wrapped_disclosure_action(tree, target)
                    && !self.has_wrapped_toggle_item_action(tree, target)
                    && !has_menu_action
                {
                    return;
                }
                let Some(pressed) = tree.occupant_id(collect.target()) else {
                    return;
                };
                let delegate = self.wrapped_delegate_stamp(tree, target);
                let resumed = choices
                    .hold
                    .filter(|hold| {
                        hold.can_resume(tree, surface, seat, target, delegated_menu)
                            && hold.delegate == delegate
                    })
                    .map_or(Duration::ZERO, |hold| hold.elapsed);
                let seat_stamp = tree.seat_stamp(seat);
                let identity = tree.semantics_id(target);
                let focused = tree.focused_for_seat(seat) == Some(target);
                let duration = choices.hold_duration;
                let remaining = duration.saturating_sub(resumed);
                let millis =
                    u64::try_from(remaining.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX);
                let Ok(candidate) =
                    collect.register_controller_hold(owner, millis, choices.cancel_threshold, true)
                else {
                    return;
                };
                let hold = Hold {
                    surface,
                    target,
                    seat_stamp,
                    source: pointer.source(),
                    generation: control.generation,
                    identity,
                    action,
                    binding_version: choices.press_binding.version,
                    delegate,
                    delegated_menu,
                    focused,
                    input: HoldInput::Pointer {
                        contact: (sequence.key.device, pointer),
                        pressed,
                        gesture,
                        candidate,
                        started_ns: sequence.time_ns,
                        resumed,
                    },
                    duration,
                    elapsed: resumed,
                    fractional_decay_ns: 0.0,
                    decaying: false,
                };
                if let Behavior::Choices(choices) = &mut self.controls[id].behavior {
                    choices.hold = Some(hold);
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish_switch_drag(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let InputEvent::PointerUp {
            button: PointerButton::Primary,
            ..
        } = input.event
        else {
            return false;
        };
        let Some(gesture) = input.gesture_before else {
            return false;
        };
        let tree = &mut *input.tree;
        let arena = tree.gesture_arena();
        let Some(sequence) = arena.sequence(gesture) else {
            return false;
        };
        let Some(winner) = arena.winner_registration(gesture) else {
            return false;
        };
        let target = winner.owner().node;
        let Some((id, _)) = self.target(tree, target) else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::Choices(choices) = &control.behavior else {
            return false;
        };
        if sequence.phase != SequencePhase::Ended
            || sequence.surface != input.surface
            || !matches!(
                winner.spec(),
                GestureSpec::AxisDrag {
                    axis: DragAxis::Horizontal,
                    ..
                }
            )
            || choices.kind != ControlKind::Switch
            || control.part(TRIGGER) != Some(target)
            || winner.owner().registration_gen != control.generation
            || tree.occupant_epoch(target) != Some(winner.owner().occupant)
            || input.target.is_none_or(|hit| !within(tree, hit, target))
        {
            return false;
        }
        let Some(([start, _], [end, _])) = tree
            .layout_point(target, sequence.down)
            .zip(tree.layout_point(target, sequence.last))
        else {
            return true;
        };
        let checked =
            (end - start) * drag_sign(Orientation::Horizontal, is_rtl(tree, target)) > 0.0;
        if start != end && checked != control.accepted.as_bool().unwrap_or(choices.last_switch) {
            self.handle_with_reason(
                tree,
                input.store,
                input.surface,
                ControlInput::new(
                    target,
                    sequence.key.pointer.source(),
                    sequence.seat,
                    ControlEvent::Commit(UiValue::Bool(checked)),
                ),
                ChangeReason::Drag,
            );
        }
        true
    }
}
