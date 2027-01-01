use crate::controls::ControlAdmission;
use std::f32::consts::TAU;

use fret_core::{
    ActiveInputDevice, InputRoutePolicy, SeatStamp,
    input::{GamepadAxis, GestureSpec},
};

use crate::controls::pointer_lease::PointerLease;

use super::*;

const SNAP_BACK_LOCKOUT_NS: u64 = 80_000_000;
const STICK_HIGH_DEFLECTION: f32 = 0.65;
const STICK_SNAP_OPPOSITE_DOT: f32 = -0.45;
const STICK_DEFAULT_DEADZONE: f32 = 0.25;
const TRIGGER_PRESS: f32 = 0.5;
const TRIGGER_RELEASE: f32 = 0.25;

impl RadialOutputs {
    pub(in crate::runtime) fn value(&self, name: &str) -> UiValue {
        let Some((_, index)) = self.selected else {
            return UiValue::Null;
        };
        match name {
            SELECTED_ITEM => self.keys.get(index).cloned().unwrap_or(UiValue::Null),
            SELECTED_INDEX => UiValue::I64(index as i64),
            _ => UiValue::Null,
        }
    }
}

impl Menus {
    pub(in crate::runtime) fn sync_radial_outputs(
        &mut self,
        tree: &UiTree,
        subscriptions: (bool, bool),
        parts_dirty: bool,
        parts: &[crate::PartBinding],
        keys: &crate::runtime::PartKeys,
    ) {
        // A rebound part cannot regain an old aim by restoring the previous key.
        for aim in &mut self.aims {
            if let Some(node) = aim.node
                && (!tree.is_available(node)
                    || tree.semantics_id(node) != aim.identity
                    || keys.get(&node).and_then(crate::RowKey::as_str) != Some(aim.key.as_str()))
            {
                aim.node = None;
            }
        }
        let (item, index) = subscriptions;
        if !item && !index {
            self.radial_outputs = None;
            return;
        }
        let outputs = self.radial_outputs.get_or_insert_with(Default::default);
        if item && (!outputs.item || parts_dirty) {
            outputs.keys.clear();
            outputs.keys.extend(
                parts
                    .iter()
                    .filter(|part| part.owner.part == ITEM)
                    .map(|part| {
                        keys.get(&part.node)
                            .map_or(UiValue::Null, crate::RowKey::to_value)
                    }),
            );
        } else if !item {
            outputs.keys.clear();
        }
        outputs.item = item;
        outputs.index = index;
    }

    pub(in crate::runtime) fn primary_radial_aim<'a>(
        &self,
        tree: &UiTree,
        control: &'a ControlState,
    ) -> Option<(NodeId, &'a str)> {
        let node = self.radial_target(
            tree,
            control,
            tree.interaction_root(control.root),
            self.owner_seat,
        )?;
        Some((node, control.part_key(node)?))
    }

    pub(super) fn radial_target(
        &self,
        tree: &UiTree,
        control: &ControlState,
        surface: NodeId,
        seat: SeatId,
    ) -> Option<NodeId> {
        let aim = self.radial_aim_entry(tree, surface, seat)?;
        let node = aim.node?;
        (tree.semantics_id(node) == aim.identity
            && control.part_key(node) == Some(aim.key.as_str())
            && radial_route_allowed(tree, surface, seat, node)
            && ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Activate))
        .then_some(node)
    }

    fn aim_sector(
        &self,
        tree: &UiTree,
        control: &ControlState,
        surface: NodeId,
        seat: SeatId,
        vector: [f32; 2],
        deadzone: f32,
    ) -> Option<NodeId> {
        let items = control.parts.iter().filter(|part| part.owner.part == ITEM);
        let previous = self.radial_target(tree, control, surface, seat);
        let previous = previous.and_then(|node| items.clone().position(|part| part.node == node));
        let index = radial_index(
            vector[1].atan2(vector[0]),
            self.start_angle,
            vector[0].hypot(vector[1]),
            deadzone,
            items.clone().count(),
            previous,
        )?;
        Some(items.into_iter().nth(index)?.node)
    }

    pub(super) fn set_radial_target(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        target: Option<RadialAim>,
    ) {
        self.aims
            .retain(|aim| (aim.surface, aim.seat_stamp.seat) != (surface, seat));
        self.aims.extend(target);
    }

    fn radial_aim_entry(&self, tree: &UiTree, surface: NodeId, seat: SeatId) -> Option<&RadialAim> {
        self.aims.iter().find(|aim| {
            (aim.surface, aim.seat_stamp.seat) == (surface, seat)
                && tree.is_seat_stamp_live(aim.seat_stamp)
        })
    }
}

impl BaseRuntime {
    pub(super) fn sync_radial_selection(&mut self, tree: &UiTree, id: ControlId) {
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        let Some(outputs) = &menu.radial_outputs else {
            return;
        };
        let surface = tree.interaction_root(control.root);
        let selected = menu
            .radial_target(tree, control, surface, menu.owner_seat)
            .and_then(|node| {
                let index = control
                    .parts
                    .iter()
                    .filter(|part| part.owner.part == ITEM)
                    .position(|part| part.node == node)?;
                Some((node, index))
            });
        if outputs.selected != selected
            && let Behavior::Menus(menu) = &mut self.controls[id].behavior
            && let Some(outputs) = menu.radial_outputs.as_mut()
        {
            outputs.selected = selected;
            outputs.pending = true;
            self.queue_value_output(id);
        }
    }

    pub(super) fn route_radial(&mut self, input: &mut RoutedInput<'_>) -> Option<bool> {
        let contact = input.pointer_contact();
        let mut lost = SmallVec::<[_; 2]>::new();
        self.menus.radials.retain(|&contact, &mut id| {
            let Some(control) = self.controls.get(id) else {
                return false;
            };
            let Behavior::Menus(menu) = &control.behavior else {
                return false;
            };
            let Some(session) = menu.pointer.filter(|session| session.contact() == contact) else {
                return false;
            };
            let route = input.pointer_route();
            let cancelled =
                !session.is_stale_termination(input.tree, route) && session.matches_cancel(route);
            let keep = !cancelled
                && session.is_live(input.tree)
                && (session.accepts_release(
                    input.pointer_route(),
                    input.capture_before,
                    control.root,
                ) || session.has_capture(input.tree));
            if !keep {
                lost.push((id, session));
            }
            keep
        });
        let lost_current = lost
            .iter()
            .any(|(_, session)| session.matches_input(input.pointer_route()));
        let cancelled_drag = lost
            .iter()
            .any(|(_, session)| session.surface() == input.surface && session.seat() == input.seat);
        for (id, session) in lost {
            let control = &mut self.controls[id];
            if let Behavior::Menus(menu) = &mut control.behavior {
                menu.pointer = None;
            }
            session.release(input.tree, control.root);
            self.clear_radial_aim(input.tree, id, session.surface(), session.seat());
        }
        let raw_east = matches!(
            input.event,
            InputEvent::GamepadButton {
                button: KeyCode::GamepadEast,
                pressed: true,
                repeat: false,
                ..
            }
        );
        let cancel = matches!(input.event, InputEvent::Cancel { .. });
        let escape = matches!(input.event, InputEvent::KeyDown {stroke,repeat:false}
            if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut());
        if !input.composing && (cancel || raw_east || escape) {
            let seat = input.seat;
            let focused = input
                .before
                .and_then(|node| self.target(input.tree, node))
                .map(|(id, _)| id)
                .filter(|&id| self.controls[id].spec.kind == ControlKind::RadialMenu);
            let aimed = self
                .menus
                .radial_aims
                .get(&(input.surface, seat))
                .and_then(|ids| ids.iter().next().copied());
            if cancel {
                self.clear_radial_surface(input.tree, input.surface, Some(seat));
            }
            if let Some(id) = focused.or(aimed.filter(|_| cancel || raw_east)) {
                let released = self.clear_radial_seat(input.tree, id, input.surface, seat);
                // Core publishes the pointer owner's Cancel on capture release.
                // Escape and normalized Cancel also route through the focused branch.
                if !released && (raw_east || focused.is_none()) && !input.cleanup_only {
                    let origin = EditOrigin {
                        target: self.controls[id].root,
                        surface: input.surface,
                        seat,
                        source: input.source(),
                    };
                    self.emit_control_action(input.tree, id, origin, "cancel", None);
                }
                return Some(true);
            }
            if cancel {
                return cancelled_drag.then_some(true);
            }
        }
        match *input.event {
            InputEvent::WindowFocus(false) => return None,
            _ if lost_current && !matches!(input.event, InputEvent::PointerDown { .. }) => {
                return Some(true);
            }
            _ if input.cleanup_only => return None,
            _ => {}
        }
        let Some(contact @ (_, pointer)) = contact else {
            if let Some((id, _)) = input.before.and_then(|node| self.target(input.tree, node))
                && self.controls[id].spec.kind == ControlKind::RadialMenu
            {
                let seat = input.seat;
                let confirm = match input.event {
                    InputEvent::GamepadAxis {
                        axis:
                            axis @ (GamepadAxis::LeftStickX
                            | GamepadAxis::LeftStickY
                            | GamepadAxis::RightStickX
                            | GamepadAxis::RightStickY),
                        ..
                    } => {
                        let right =
                            matches!(axis, GamepadAxis::RightStickX | GamepadAxis::RightStickY);
                        let vector = if right {
                            [
                                input.tree.gamepad_axis(seat, GamepadAxis::RightStickX),
                                input.tree.gamepad_axis(seat, GamepadAxis::RightStickY),
                            ]
                        } else {
                            [
                                input.tree.gamepad_axis(seat, GamepadAxis::LeftStickX),
                                input.tree.gamepad_axis(seat, GamepadAxis::LeftStickY),
                            ]
                        };
                        let _ = self.aim_radial_stick(input.tree, input.surface, seat, id, vector);
                        return Some(true);
                    }
                    InputEvent::Navigate { direction, .. } => {
                        if self.step_radial_ring(input.tree, input.surface, seat, id, *direction) {
                            return Some(true);
                        }
                        None
                    }
                    InputEvent::Confirm { device, .. } => Some(device.source()),
                    _ => None,
                };
                let control = &self.controls[id];
                if let Some(source) = confirm
                    && let Behavior::Menus(menu) = &control.behavior
                    && let Some(target) =
                        menu.radial_target(input.tree, control, input.surface, seat)
                {
                    let _ = self.activate_menus(
                        input.tree,
                        input.store,
                        input.surface,
                        id,
                        target,
                        seat,
                        source,
                        false,
                    );
                    return Some(true);
                }
                if let Some(KeyCode::Arrow(direction)) = input.key()
                    && input.tree.input_control_key() == Some(control.root)
                    && !input.composing
                {
                    return Some(self.step_radial_ring(
                        input.tree,
                        input.surface,
                        seat,
                        id,
                        direction,
                    ));
                }
            }
            return None;
        };
        let id = self.menus.radials.get(&contact).copied().or_else(|| {
            let (id, _) = self.target(input.tree, input.target?)?;
            (self.controls.get(id)?.spec.kind == ControlKind::RadialMenu).then_some(id)
        })?;
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        let root = control.root;
        let surface = input.surface;
        let seat = input.seat;
        let release = matches!(
            input.event,
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
        );
        let session = menu
            .pointer
            .filter(|session| session.matches_input(input.pointer_route()));
        let point = match input.event {
            InputEvent::PointerDown {
                button: PointerButton::Primary,
                point,
                ..
            } if menu.pointer.is_none() => {
                let mut lease = PointerLease::new(input.tree, input.pointer_route(), root)?;
                let candidate = if menu.confirm_radius.is_some() {
                    Some(
                        self.register_control_gesture(
                            input.tree,
                            lease.gesture()?,
                            id,
                            root,
                            GestureSpec::FreeDrag { slop: 0.0 },
                            true,
                        )
                        .ok()?,
                    )
                } else {
                    None
                };
                if !lease.claim(input.tree, candidate) {
                    if let Some(candidate) = candidate {
                        lease.cancel_candidate(input.tree, candidate);
                    }
                    return None;
                }
                if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                    menu.pointer = Some(RadialPointer(lease));
                }
                self.menus.radials.insert(contact, id);
                *point
            }
            InputEvent::PointerMove { point, .. } if session.is_some() => *point,
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                point,
                ..
            } if session.is_some_and(|session| {
                session.accepts_release(input.pointer_route(), input.capture_before, root)
            }) =>
            {
                *point
            }
            _ => return None,
        };
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        let vector = input.tree.bounds(root).map(|bounds| {
            let point = input.tree.layout_point(root, point).unwrap_or(point);
            [
                point[0] - (bounds.x + bounds.width * 0.5),
                point[1] - (bounds.y + bounds.height * 0.5),
            ]
        });
        let sector_at = |filter: Option<&HitFilter<'_>>| {
            let context = fret_core::input::InputContext {
                hit_filter: filter,
                ..input.context()
            };
            std::iter::successors(context.hit_at(input.tree, point), |&node| {
                input.tree.parent(node)
            })
            .take_while(|&node| node != root)
            .find(|node| control.keys.contains_key(node))
        };
        let explicit = release.then(|| sector_at(input.hit_filter)).flatten();
        let filtered_sector = release
            && input.hit_filter.is_some()
            && explicit.is_none()
            && sector_at(None).is_some();
        let chosen = explicit
            .or_else(|| {
                if filtered_sector {
                    return None;
                }
                vector.and_then(|vector| {
                    menu.aim_sector(input.tree, control, surface, seat, vector, menu.deadzone)
                })
            })
            .filter(|&target| {
                (!release || release_allows_target(input.tree, point, target, input.hit_filter))
                    && ControlAdmission::Routed(surface, seat).allows(
                        input.tree,
                        target,
                        Interaction::Activate,
                    )
            });
        let confirmed = input.physical_pointer
            && matches!(input.event, InputEvent::PointerMove { .. })
            && menu
                .confirm_radius
                .zip(vector)
                .is_some_and(|(radius, [x, y])| x.hypot(y) > radius)
            && session
                .and_then(|session| session.gesture())
                .and_then(|gesture| input.tree.gesture_arena().sequence(gesture))
                .is_some_and(|sequence| sequence.max_excursion > 0.0)
            && chosen.is_some_and(|target| {
                release_allows_target(input.tree, point, target, input.hit_filter)
                    && ControlAdmission::Routed(surface, seat).allows(
                        input.tree,
                        target,
                        Interaction::Edit,
                    )
            })
            && control.can_write(input.store);
        let terminal = release || confirmed;
        let active = chosen
            .filter(|_| !terminal)
            .and_then(|node| radial_aim(input.tree, &control.keys, surface, seat, node));
        if terminal
            && let Behavior::Menus(menu) = &mut self.controls[id].behavior
            && let Some(session) = menu.pointer.take()
        {
            self.menus.radials.remove(&contact);
            session.release(input.tree, root);
        }
        self.set_radial_aim(input.tree, id, surface, seat, active);
        if terminal && let Some(target) = chosen {
            let _ = self.activate_menus(
                input.tree,
                input.store,
                input.surface,
                id,
                target,
                seat,
                pointer.source(),
                false,
            );
        }
        Some(true)
    }

    pub(in crate::runtime) fn route_radial_trigger_sample(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        event: &InputEvent,
        response: &mut fret_core::input::InputResponse,
    ) {
        let seat = response.seat;
        self.reconcile_radial_routing(tree);
        for (&(owner_seat, axis), press) in &mut self.menus.radial_triggers {
            if press.owner.as_ref().is_some_and(|owner| {
                owner.surface == surface
                    && owner_seat == seat
                    && match event {
                        InputEvent::PointerDown { .. } | InputEvent::Cancel { .. } => true,
                        // Core resets the held axis when motion changes the active device.
                        InputEvent::PointerMove { .. } => {
                            tree.active_input_device_for_seat(seat) != ActiveInputDevice::Gamepad
                                || tree.gamepad_axis(seat, axis) < TRIGGER_RELEASE
                        }
                        _ => false,
                    }
            }) {
                press.owner = None;
            }
        }
        let InputEvent::GamepadAxis {
            axis: axis @ (GamepadAxis::L2 | GamepadAxis::R2),
            value,
            ..
        } = *event
        else {
            return;
        };
        let key = (seat, axis);
        let seat_stamp = tree.seat_stamp(seat);
        if self
            .menus
            .radial_triggers
            .get(&key)
            .is_some_and(|press| press.seat != seat_stamp)
        {
            self.menus.radial_triggers.remove(&key);
        }
        if value >= TRIGGER_PRESS && !self.menus.radial_triggers.contains_key(&key) {
            let owner = tree.focused_for_seat(seat).and_then(|node| {
                let (id, _) = self.target(tree, node)?;
                let control = &self.controls[id];
                (control.spec.kind == ControlKind::RadialMenu
                    && radial_route_allowed(tree, surface, seat, node)
                    && radial_route_allowed(tree, surface, seat, control.root)
                    && ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        control.root,
                        Interaction::Activate,
                    ))
                .then(|| RadialTriggerOwner {
                    id,
                    surface,
                    focus_revision: tree.focus_revision_for_seat(seat),
                })
            });
            self.menus.radial_triggers.insert(
                key,
                RadialTriggerPress {
                    seat: seat_stamp,
                    owner,
                },
            );
        } else if value < TRIGGER_RELEASE
            && let Some(owner) = self
                .menus
                .radial_triggers
                .remove(&key)
                .and_then(|press| press.owner)
            && owner.surface == surface
            && owner.focus_revision == tree.focus_revision_for_seat(seat)
            && let Some(control) = self.controls.get(owner.id)
            && radial_control_route_allowed(tree, control, surface, seat)
            && let Behavior::Menus(menu) = &control.behavior
            && let Some(target) = menu.radial_target(tree, control, surface, seat)
        {
            let _ = self.activate_menus(
                tree,
                store,
                surface,
                owner.id,
                target,
                seat,
                ChangeSource::Gamepad,
                false,
            );
            response.consumed = true;
            response.verdict = fret_core::input::InputRoutingVerdict::ControlDefault;
        }
    }

    pub(in crate::runtime) fn radial_bindings_pending(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
    ) -> bool {
        // A child mount's presentation surface need not own its input route.
        self.menus
            .radial_aims
            .iter()
            .any(|(&(surface, seat), active)| {
                active.iter().any(|&id| {
                    let Some(control) = self.controls.get(id) else {
                        return false;
                    };
                    let Behavior::Menus(menu) = &control.behavior else {
                        return false;
                    };
                    if control.mount_instance != Some(mount.root_instance())
                        || seat != menu.owner_seat
                        || surface != tree.interaction_root(control.root)
                        || menu.radial_outputs.is_none()
                    {
                        return false;
                    }
                    let Some(target) = menu
                        .radial_aim_entry(tree, surface, seat)
                        .and_then(|aim| aim.node)
                    else {
                        return false;
                    };
                    let mut dirty = false;
                    mount.visit_pending_control_bindings(
                        store,
                        |node, property| match property {
                            "item-key" | "key" => node == target,
                            "disabled" | "display" => {
                                std::iter::successors(Some(target), |&id| tree.parent(id))
                                    .any(|id| id == node)
                            }
                            _ => false,
                        },
                        |_| dirty = true,
                    );
                    dirty
                })
            })
    }

    pub(in crate::runtime) fn reconcile_radial_routing(&mut self, tree: &mut UiTree) {
        self.menus.retire_missing_surfaces(tree);
        for (&(seat, _), press) in &mut self.menus.radial_triggers {
            if press.owner.as_ref().is_some_and(|owner| {
                self.controls.get(owner.id).is_none_or(|control| {
                    !radial_control_route_allowed(tree, control, owner.surface, seat)
                })
            }) {
                press.owner = None;
            }
        }
        let mut reproject = SmallVec::<[ControlId; 4]>::new();
        let revoked: SmallVec<[_; 4]> = self
            .menus
            .radial_aims
            .iter()
            .flat_map(|(&(surface, seat), active)| {
                active.iter().map(move |&id| (surface, seat, id))
            })
            .filter(|&(surface, seat, id)| {
                let Some(control) = self.controls.get(id) else {
                    return true;
                };
                let Behavior::Menus(menu) = &control.behavior else {
                    return true;
                };
                let Some(aim) = menu.radial_aim_entry(tree, surface, seat) else {
                    return true;
                };
                if !radial_control_route_allowed(tree, control, surface, seat)
                    || aim.node.is_some_and(|node| {
                        !tree.is_available(node)
                            || tree.semantics_id(node) != aim.identity
                            || control.part_key(node) != Some(aim.key.as_str())
                            || !radial_route_allowed(tree, surface, seat, node)
                    })
                {
                    return true;
                }
                // A temporary focus trap suspends projection without retiring the aim.
                if seat == menu.owner_seat
                    && let Some(outputs) = &menu.radial_outputs
                    && outputs.selected.map(|(node, _)| node)
                        != menu.radial_target(tree, control, surface, seat)
                {
                    reproject.push(id);
                }
                false
            })
            .collect();
        for id in reproject {
            self.project(tree, id);
        }
        for (surface, seat, id) in revoked {
            self.clear_radial_seat(tree, id, surface, seat);
        }
    }

    /// Updates a radial menu from a caller-supplied stick direction and magnitude.
    pub fn aim_radial_menu(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        id: ControlId,
        direction: [f32; 2],
        deadzone: f32,
    ) -> Option<NodeId> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        if menu.kind != ControlKind::RadialMenu
            || !radial_control_route_allowed(tree, control, surface, seat)
            || !ControlAdmission::Routed(surface, seat).allows(
                tree,
                control.root,
                Interaction::Activate,
            )
        {
            return None;
        }
        let active = menu
            .aim_sector(tree, control, surface, seat, direction, deadzone.max(0.0))
            .filter(|&node| {
                radial_route_allowed(tree, surface, seat, node)
                    && ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        node,
                        Interaction::Activate,
                    )
            });
        let aim = active.and_then(|node| radial_aim(tree, &control.keys, surface, seat, node));
        self.set_radial_aim(tree, id, surface, seat, aim);
        active
    }

    /// Updates a radial menu from a normalized analog stick vector with snap-back lockout protection.
    ///
    /// When a thumbstick returns rapidly from high deflection into the deadzone, an 80 ms lockout
    /// suppresses opposite-hemisphere recoil samples so releasing the stick never misfires the
    /// opposite sector.
    pub fn aim_radial_stick(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        id: ControlId,
        direction: [f32; 2],
    ) -> Option<NodeId> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        if menu.kind != ControlKind::RadialMenu
            || !radial_control_route_allowed(tree, control, surface, seat)
            || !ControlAdmission::Routed(surface, seat).allows(
                tree,
                control.root,
                Interaction::Activate,
            )
        {
            return None;
        }
        let now_ns = (tree.input_time() * 1e9) as u64;
        let stick_deadzone =
            menu.stick_deadzone
                .unwrap_or(if menu.deadzone > 0.0 && menu.deadzone < 1.0 {
                    menu.deadzone
                } else {
                    STICK_DEFAULT_DEADZONE
                });
        let mag = direction[0].hypot(direction[1]);
        let prev = menu.radial_aim_entry(tree, surface, seat).cloned();
        let prev_dir = prev.as_ref().and_then(|entry| entry.stick_dir);
        let prev_mag = prev.as_ref().map_or(0.0, |entry| entry.peak_mag);
        let prev_lockout = prev.as_ref().map_or(0, |entry| entry.snap_lockout_until_ns);

        if mag <= stick_deadzone || !mag.is_finite() {
            // Keep the recoil guard but clear the release target when centering a held trigger.
            let held = self.menus.radial_triggers.values().any(|press| {
                press.seat == tree.seat_stamp(seat)
                    && press
                        .owner
                        .as_ref()
                        .is_some_and(|owner| owner.id == id && owner.surface == surface)
            });
            let lockout = if prev_mag >= STICK_HIGH_DEFLECTION {
                now_ns.saturating_add(SNAP_BACK_LOCKOUT_NS)
            } else {
                prev_lockout
            };
            if let Some(mut entry) = prev {
                if held {
                    entry.node = None;
                }
                entry.peak_mag = 0.0;
                entry.snap_lockout_until_ns = lockout;
                self.set_radial_aim(tree, id, surface, seat, Some(entry));
            } else if menu
                .aims
                .iter()
                .any(|aim| (aim.surface, aim.seat_stamp.seat) == (surface, seat))
            {
                self.clear_radial_aim(tree, id, surface, seat);
            }
            return self
                .controls
                .get(id)
                .and_then(|control| match &control.behavior {
                    Behavior::Menus(menu) => menu.radial_target(tree, control, surface, seat),
                    _ => None,
                });
        }

        let unit = [direction[0] / mag, direction[1] / mag];
        if now_ns < prev_lockout
            && let Some(old_dir) = prev_dir
            && (unit[0] * old_dir[0] + unit[1] * old_dir[1]) < STICK_SNAP_OPPOSITE_DOT
        {
            // Ignore opposite-hemisphere recoil spike during snap-back lockout window.
            return menu.radial_target(tree, control, surface, seat);
        }

        let active = menu
            .aim_sector(tree, control, surface, seat, direction, stick_deadzone)
            .filter(|&node| {
                radial_route_allowed(tree, surface, seat, node)
                    && ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        node,
                        Interaction::Activate,
                    )
            });
        let aim = active.and_then(|node| {
            let mut entry = radial_aim(tree, &control.keys, surface, seat, node)?;
            entry.stick_dir = Some(unit);
            entry.peak_mag = mag.max(prev_mag);
            entry.snap_lockout_until_ns = 0;
            Some(entry)
        });
        self.set_radial_aim(tree, id, surface, seat, aim);
        active
    }

    /// Steps one sector clockwise (`Right`/`Down`) or counter-clockwise (`Left`/`Up`) around the ring.
    pub fn step_radial_ring(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        id: ControlId,
        direction: NavDirection,
    ) -> bool {
        let step: isize = match direction {
            NavDirection::Right | NavDirection::Down => 1,
            NavDirection::Left | NavDirection::Up => -1,
            _ => return false,
        };
        let next = {
            let Some(control) = self.controls.get(id) else {
                return false;
            };
            let Behavior::Menus(menu) = &control.behavior else {
                return false;
            };
            if menu.kind != ControlKind::RadialMenu
                || !radial_control_route_allowed(tree, control, surface, seat)
            {
                return false;
            }
            let mut items = control
                .parts
                .iter()
                .filter(|part| {
                    part.owner.part == ITEM
                        && radial_route_allowed(tree, surface, seat, part.node)
                        && ControlAdmission::Routed(surface, seat).allows(
                            tree,
                            part.node,
                            Interaction::Activate,
                        )
                })
                .map(|part| part.node);
            let len = items.clone().count();
            if len == 0 {
                return false;
            }
            let current = menu
                .radial_target(tree, control, surface, seat)
                .and_then(|node| items.clone().position(|item| item == node));
            let target_index = match current {
                Some(idx) => {
                    let len = len as isize;
                    ((idx as isize + step).rem_euclid(len)) as usize
                }
                None if step > 0 => 0,
                None => len - 1,
            };
            let target_node = items
                .nth(target_index)
                .expect("index wraps within eligible items");
            radial_aim(tree, &control.keys, surface, seat, target_node)
        };
        if next.is_some() {
            self.set_radial_aim(tree, id, surface, seat, next);
            true
        } else {
            false
        }
    }

    /// Clears one seat's aim without affecting another seat's selection.
    pub fn clear_radial_aim(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
    ) {
        self.set_radial_aim(tree, id, surface, seat, None);
    }

    /// Clears all seats' aims on this radial menu's surface.
    pub fn clear_radial_aims(&mut self, tree: &mut UiTree, id: ControlId, surface: NodeId) {
        let seats: SmallVec<[_; 2]> = self
            .controls
            .get(id)
            .into_iter()
            .flat_map(|control| match &control.behavior {
                Behavior::Menus(menu) => menu.aims.as_slice(),
                _ => &[],
            })
            .filter_map(|aim| (aim.surface == surface).then_some(aim.seat_stamp.seat))
            .collect();
        for seat in seats {
            self.clear_radial_aim(tree, id, surface, seat);
        }
    }

    fn clear_radial_surface(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: Option<SeatId>,
    ) -> bool {
        let keys: SmallVec<[_; 2]> = self
            .menus
            .radial_aims
            .keys()
            .copied()
            .filter(|&(root, owner)| root == surface && seat.is_none_or(|seat| seat == owner))
            .collect();
        for &key @ (_, seat) in &keys {
            for id in self.menus.radial_aims.remove(&key).unwrap_or_default() {
                self.clear_radial_seat(tree, id, surface, seat);
            }
        }
        !keys.is_empty()
    }

    fn clear_radial_seat(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
    ) -> bool {
        for press in self.menus.radial_triggers.values_mut().filter(|press| {
            press.seat.seat == seat
                && press
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.id == id && owner.surface == surface)
        }) {
            press.owner = None;
        }
        self.clear_radial_aim(tree, id, surface, seat);
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Menus(menu) = &mut control.behavior
            && let Some(session) = menu
                .pointer
                .take_if(|session| session.surface() == surface && session.seat() == seat)
        {
            self.menus.radials.remove(&session.contact());
            session.release(tree, control.root);
            return true;
        }
        false
    }

    fn set_radial_aim(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        seat: SeatId,
        aim: Option<RadialAim>,
    ) {
        if self.owner.is_some_and(|owner| owner.0 == tree.id())
            && let Some(control) = self.controls.get_mut(id)
            && let Behavior::Menus(menu) = &mut control.behavior
        {
            menu.set_radial_target(surface, seat, aim);
            self.project(tree, id);
        }
        self.track_radial_seat(id, surface, seat);
    }

    fn track_radial_seat(&mut self, id: ControlId, surface: NodeId, seat: SeatId) {
        let key = (surface, seat);
        let aimed = self.controls.get(id).is_some_and(|control| {
            matches!(&control.behavior, Behavior::Menus(menu) if menu.aims.iter()
                .any(|aim| (aim.surface, aim.seat_stamp.seat) == key))
        });
        if aimed {
            let active = self.menus.radial_aims.entry(key).or_default();
            if !active.contains(&id) {
                active.push(id);
            }
        } else if let Some(active) = self.menus.radial_aims.get_mut(&key) {
            active.retain(|owner| *owner != id);
            if active.is_empty() {
                self.menus.radial_aims.remove(&key);
            }
        }
    }
}

fn radial_route_allowed(tree: &UiTree, surface: NodeId, seat: SeatId, target: NodeId) -> bool {
    tree.window_has_focus(surface)
        && tree.input_route_policy_for_seat(surface, seat, target) != InputRoutePolicy::EngineOnly
}

fn radial_control_route_allowed(
    tree: &UiTree,
    control: &ControlState,
    surface: NodeId,
    seat: SeatId,
) -> bool {
    radial_route_allowed(tree, surface, seat, control.root)
        && tree.focused_for_seat(seat).is_none_or(|target| {
            tree.interaction_root(target) != surface
                || radial_route_allowed(tree, surface, seat, target)
        })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RadialPointer(PointerLease);

impl std::ops::Deref for RadialPointer {
    type Target = PointerLease;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl RadialPointer {
    pub(super) fn release(self, tree: &mut UiTree, root: NodeId) {
        if self.owner().node() == root {
            self.0.release(tree);
        }
    }
}

#[derive(Debug)]
pub(in crate::runtime) struct RadialTriggerPress {
    seat: SeatStamp,
    owner: Option<RadialTriggerOwner>,
}

impl RadialTriggerPress {
    pub(super) fn is_live(&self, tree: &UiTree) -> bool {
        tree.is_seat_stamp_live(self.seat)
    }

    pub(super) fn retire_owner(&mut self, id: ControlId) {
        self.owner.take_if(|owner| owner.id == id);
    }

    pub(super) fn retire_surface_owner(&mut self, surface: NodeId) {
        self.owner.take_if(|owner| owner.surface == surface);
    }
}

#[derive(Debug)]
struct RadialTriggerOwner {
    id: ControlId,
    surface: NodeId,
    focus_revision: u64,
}

#[derive(Debug, Clone)]
pub(super) struct RadialAim {
    pub(super) surface: NodeId,
    pub(super) seat_stamp: SeatStamp,
    node: Option<NodeId>,
    identity: u64,
    key: SmolStr,
    stick_dir: Option<[f32; 2]>,
    peak_mag: f32,
    snap_lockout_until_ns: u64,
}

fn radial_aim(
    tree: &UiTree,
    keys: &crate::runtime::PartKeys,
    surface: NodeId,
    seat: SeatId,
    node: NodeId,
) -> Option<RadialAim> {
    Some(RadialAim {
        surface,
        seat_stamp: tree.seat_stamp(seat),
        node: Some(node),
        identity: tree.semantics_id(node),
        key: match keys.get(&node)? {
            crate::RowKey::String(key) => key.clone(),
            _ => return None,
        },
        stick_dir: None,
        peak_mag: 0.0,
        snap_lockout_until_ns: 0,
    })
}

fn radial_index(
    angle: f32,
    start: f32,
    distance: f32,
    deadzone: f32,
    count: usize,
    previous: Option<usize>,
) -> Option<usize> {
    if count == 0 || distance <= deadzone || !distance.is_finite() || !angle.is_finite() {
        return None;
    }
    let width = TAU / count as f32;
    let angle = (angle - start).rem_euclid(TAU);
    let hysteresis = 4.0_f32.to_radians().min(width * 0.25);
    if let Some(previous) = previous {
        let offset = (angle - previous as f32 * width).abs();
        if offset.min(TAU - offset) <= width * 0.5 + hysteresis {
            return Some(previous);
        }
    }
    Some(((angle / width + 0.5).floor() as usize) % count)
}
