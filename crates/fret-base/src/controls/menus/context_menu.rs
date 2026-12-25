use fret_core::{
    OccupantId, PointerId, SeatStamp, WakeReason,
    input::{ArenaCandidateId, CandidateState, GestureCollector, OwnerStamp},
};

use crate::{DismissAttempt, DismissReason, controls::pointer_lease::PointerLease};
use fret_core::behaviors::OpeningId;

use super::*;

const CONTEXT_HOLD_DELAY: Duration = Duration::from_millis(500);

impl Menus {
    pub(in crate::runtime) fn configure_context_anchor(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        value: Option<UiValue>,
        authored_focus: bool,
    ) {
        if self.kind == ControlKind::ContextMenu {
            self.context_authored_focus = authored_focus;
            self.context_anchor = value.as_ref().and_then(UiValue::as_str).map(|name| {
                let key = name.strip_prefix('#')?;
                tree.find_by_key(root, key)
                    .or_else(|| tree.find_by_key(tree.interaction_root(root), key))
            });
        }
    }
}

// The host owns the attempt until approval. Collection and layer writes carry
// that same attempt in PendingDismiss until their authoritative close settles.
#[derive(Debug)]
pub(super) struct ContextSwitch {
    pub(super) attempt: DismissAttempt,
    opening: OpeningId,
    pub(super) invocation: ContextInvocation,
    ready: bool,
}

impl MenuRuntime {
    fn queue_context(
        &mut self,
        tree: &UiTree,
        attempt: DismissAttempt,
        invocation: Option<ContextInvocation>,
    ) {
        self.context_switches
            .retain(|switch| switch.attempt.root != attempt.root);
        if let Some(invocation) = invocation
            && let Some(opening) = tree.opening_id(attempt.root)
        {
            self.context_switches.push(ContextSwitch {
                attempt,
                opening,
                invocation,
                ready: false,
            });
        }
    }

    pub(super) fn take_menu_context(
        &mut self,
        tree: &UiTree,
        attempt: DismissAttempt,
    ) -> Option<ContextInvocation> {
        let index = self
            .context_switches
            .iter()
            .position(|switch| switch.attempt == attempt)?;
        let switch = self.context_switches.remove(index);
        (tree.opening_id(attempt.root) == Some(switch.opening)
            && switch.invocation.is_current(tree))
        .then_some(switch.invocation)
    }

    pub(in crate::runtime) fn popup_dismissed(&mut self, attempt: DismissAttempt) {
        if let Some(switch) = self
            .context_switches
            .iter_mut()
            .find(|switch| switch.attempt == attempt)
        {
            switch.ready = true;
        }
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn stage_popup_context(
        &mut self,
        input: &mut RoutedInput<'_>,
        point: [f32; 2],
    ) {
        let attempt = input.tree.queued_dismiss_attempts().rfind(|attempt| {
            attempt.surface == input.surface
                && attempt.seat == input.seat
                && attempt.reason == DismissReason::PointerDownOutside
                && self.part_owner(attempt.root).is_some_and(|owner| {
                    matches!(
                        self.controls[owner.control].behavior,
                        Behavior::Layers(_) | Behavior::Collection(_)
                    )
                })
        });
        let Some(attempt) = attempt else {
            return;
        };
        // Core may swallow the event target. Repeat the pick under the original
        // filter while the pointer sample and filter are still available.
        let invocation = input.hit_at(point).and_then(|target| {
            let menu = self.context_menu_at(input.tree, target)?;
            ContextInvocation::new(
                input.tree,
                menu,
                EditOrigin {
                    target,
                    surface: input.surface,
                    seat: input.seat,
                    source: input.source(),
                },
                Some(point),
            )
        });
        self.menus.queue_context(input.tree, attempt, invocation);
        input.target = None;
    }

    pub(in crate::runtime) fn resume_popup_contexts(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        let mut ready = SmallVec::<[_; 1]>::new();
        self.menus.context_switches.retain(|switch| {
            let attempt = switch.attempt;
            if switch.ready {
                if tree.opening_id(attempt.root).is_none()
                    || (tree.opening_id(attempt.root) == Some(switch.opening)
                        && tree.pseudo_state(attempt.root).contains(P::EXITING))
                {
                    ready.push(switch.invocation);
                }
                return false;
            }
            tree.opening_id(attempt.root) == Some(switch.opening)
                && (tree.is_current_dismiss_attempt(attempt)
                    || self.owners.get(&attempt.root).is_some_and(|owner| {
                        match &self.controls[owner.control].behavior {
                            Behavior::Collection(collection) => {
                                collection.pending_popup_dismissal() == Some(attempt)
                            }
                            Behavior::Layers(layers) => {
                                layers.pending_popup_dismissal() == Some(attempt)
                            }
                            _ => false,
                        }
                    }))
        });
        for invocation in ready {
            if invocation.is_current(tree)
                && self.context_menu_at(tree, invocation.origin.target) == Some(invocation.menu)
            {
                self.invoke_context_menu(tree, store, invocation.origin, invocation.point);
            }
        }
    }

    pub(in crate::runtime) fn context_menu_at(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<ControlId> {
        std::iter::successors(Some(target), |&node| tree.parent(node)).find_map(|node| {
            if let Some(owner) = self.part_owner(node)
                && owner.part == TRIGGER
                && self.controls[owner.control].spec.kind == ControlKind::ContextMenu
            {
                return Some(owner.control);
            }
            let id = self.control(node)?;
            let control = &self.controls[id];
            (control.spec.kind == ControlKind::ContextMenu && control.part(TRIGGER).is_none())
                .then_some(id)
        })
    }

    /// Routes a current accessibility ShowContextMenu request to the same path as pointer and keyboard input.
    pub fn show_context_menu(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: fret_core::semantics::SemanticActionRequest,
    ) -> bool {
        request.action == A::SHOW_CONTEXT_MENU
            && request.semantics_id == tree.semantics_id(request.target)
            && self.invoke_context_menu(
                tree,
                store,
                EditOrigin {
                    target: request.target,
                    surface,
                    seat,
                    source: ChangeSource::Programmatic,
                },
                None,
            )
    }

    pub(super) fn route_context_switch(
        &mut self,
        input: &mut RoutedInput<'_>,
        point: [f32; 2],
    ) -> bool {
        let Some(contact) = input.pointer_contact() else {
            return false;
        };
        let source = input.source();
        let context = input.context();
        let tree = &mut *input.tree;
        let surface = input.surface;
        let seat = input.seat;
        let Some(top) = tree
            .surface_layers(surface)
            .rfind(|layer| {
                layer.occlude
                    && tree.eligibility(layer.root).is_focus_eligible()
                    && tree.layer_applies_at(layer.root, point)
            })
            .filter(|layer| layer.kind == LayerKind::Menu)
        else {
            return false;
        };
        let Some(previous) = self
            .part_owner(top.root)
            .and_then(|owner| self.top_menu(tree, owner.control))
        else {
            return false;
        };
        if !matches!(
            self.controls[previous].spec.kind,
            ControlKind::Menu | ControlKind::ContextMenu
        ) {
            return false;
        }
        if tree.surface_layers(surface).any(|layer| {
            layer.kind == LayerKind::Menu
                && self
                    .part_owner(layer.root)
                    .and_then(|owner| self.top_menu(tree, owner.control))
                    == Some(previous)
                && fret_core::input::InputContext {
                    surface: layer.root,
                    ..context
                }
                .hit_at(tree, point)
                .is_some()
        }) {
            return true;
        }
        let next = tree
            .menu_bar_hit_test_in(context, top.root, contact.1, point)
            .and_then(|target| {
                let menu = self.context_menu_at(tree, target)?;
                (self.controls[menu].can_write(input.store)
                    && self.menu_trigger_enabled(tree, menu, target)
                    && tree
                        .overlay_anchor_bounds(surface, target)
                        .is_some_and(|bounds| bounds.contains(point[0], point[1])))
                .then_some((menu, target))
            })
            .and_then(|(menu, target)| {
                ContextInvocation::new(
                    tree,
                    menu,
                    EditOrigin {
                        surface,
                        seat,
                        source,
                        target,
                    },
                    Some(point),
                )
            });
        if self.retarget_context_close(tree, surface, seat, previous, next) {
            return true;
        }
        if let Some(invocation) = next.filter(|invocation| invocation.menu == previous) {
            // Reinvoking the same context menu moves its current opening. Retire
            // only the outside request for this press before repositioning it.
            for attempt in tree.take_matching_dismiss_attempts(|attempt| {
                attempt.surface == surface
                    && attempt.seat == seat
                    && attempt.root == top.root
                    && attempt.reason == fret_core::behaviors::DismissReason::PointerDownOutside
            }) {
                let _ = tree.resolve_dismiss_attempt(attempt, false);
            }
            return self.invoke_context_menu(
                tree,
                input.store,
                invocation.origin,
                invocation.point,
            );
        }
        let attempt = tree.queued_dismiss_attempts().rfind(|attempt| {
            attempt.surface == surface
                && attempt.seat == seat
                && attempt.root == top.root
                && attempt.reason == DismissReason::PointerDownOutside
        });
        if let Some(attempt) = attempt {
            self.menus.queue_context(tree, attempt, next);
        }
        true
    }

    fn retarget_context_close(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        previous: ControlId,
        invocation: Option<ContextInvocation>,
    ) -> bool {
        for id in self.active_edits.iter().copied() {
            let control = &mut self.controls[id];
            if control.waiting_for_receipt()
                && let Some(edit) = control.edit_key()
                && let Behavior::Menus(menu) = &mut control.behavior
                && let Some((key, close)) = &mut menu.completion
                && *key == edit
                && close.surface == surface
                && close.seat == seat
                && close.steps.last().is_some_and(|step| {
                    step.id == previous && tree.opening_id(step.root) == Some(step.opening)
                })
                && (invocation.is_some()
                    || matches!(close.after, Some(MenuAfter::Context(_)))
                    || close.reason == ChangeReason::OutsidePress)
            {
                close.after = invocation.map(MenuAfter::Context);
                return true;
            }
        }
        false
    }

    pub(super) fn invoke_context_menu(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
        point: Option<[f32; 2]>,
    ) -> bool {
        let EditOrigin {
            surface,
            seat,
            source,
            target,
        } = origin;
        let Some(id) = self.context_menu_at(tree, target) else {
            return false;
        };
        let open = self.open_menu_content(tree, id);
        if !self.owns(tree, store)
            || !(tree.can_interact_for_seat(surface, seat, target, Interaction::Activate)
                || open.is_some_and(|content| tree.layer_surface(content) == Some(surface))
                    && tree.can_interact_for_seat(surface, seat, target, Interaction::Restore)
                    && !tree
                        .semantic_flags(target)
                        .contains(fret_core::semantics::SemanticsFlags::DISABLED))
        {
            return false;
        }
        if !self.controls[id].can_write(store) || !self.menu_trigger_enabled(tree, id, target) {
            return false;
        }
        let anchor_target = if is_display_contents(tree, target) {
            self.resolve_menu_layout_anchor(tree, target, self.menu_trigger(id), None)
        } else {
            target
        };
        let Some(placement_point) = point
            .filter(|point| point.iter().all(|value| value.is_finite()))
            .or_else(|| tree.resolve_context_anchor(surface, anchor_target))
        else {
            return false;
        };
        if open.is_some() {
            let Some(invocation) = ContextInvocation::new(tree, id, origin, point) else {
                return false;
            };
            if self.retarget_context_close(tree, surface, seat, id, Some(invocation)) {
                return true;
            }
            if let Some(child) = self.open_child_menu(tree, surface, id) {
                if !self.retarget_context_close(tree, surface, seat, child, Some(invocation)) {
                    self.close_menu(
                        tree,
                        store,
                        child,
                        MenuClose {
                            surface,
                            seat,
                            source,
                            reason: ChangeReason::TriggerToggle,
                            after: Some(MenuAfter::Context(invocation)),
                            ..MenuClose::default()
                        },
                    );
                }
                return true;
            }
            let opening = MenuOpening {
                surface,
                seat: tree.capture_presentation_seat(seat),
                target,
                anchor_source: Some(crate::AnchorSource::Point(placement_point)),
                context: tree
                    .capture_command_context(surface, seat, Some(target))
                    .map(Arc::new),
                focus: MenuInitialFocus::FirstEnabled,
                instant: false,
                hovered: false,
            };
            return self.reposition_context_menu(tree, id, opening);
        }
        self.open_menu(
            tree,
            store,
            id,
            MenuIntent {
                surface,
                target,
                seat,
                source,
                point: Some(placement_point),
                open: true,
                completion: None,
                hover: None,
                focus: MenuInitialFocus::FirstEnabled,
                instant: false,
            },
        )
        .is_some()
    }

    fn reposition_context_menu(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        mut opening: MenuOpening,
    ) -> bool {
        let Some(content) = self.open_menu_content(tree, id) else {
            return false;
        };
        if tree.layer_surface(content) != Some(opening.surface)
            || !(tree.can_interact_for_seat(
                opening.surface,
                opening.seat.seat(),
                opening.target,
                Interaction::Activate,
            ) || tree.can_interact_for_seat(
                opening.surface,
                opening.seat.seat(),
                opening.target,
                Interaction::Restore,
            ))
        {
            return false;
        }
        let Behavior::Menus(menu) = &mut self.controls[id].behavior else {
            return false;
        };
        if menu.closing {
            return false;
        }
        menu.typeahead.clear();
        if opening.context.is_none() {
            opening.context = tree
                .capture_command_context(opening.surface, opening.seat.seat(), Some(opening.target))
                .map(Arc::new);
        }
        let surface = opening.surface;
        let seat = opening.seat.seat();
        let focus = opening.focus;
        menu.opening = Some(opening);
        self.project(tree, id);
        let presented = self.open_menu_content(tree, id).is_some();
        if presented {
            focus.apply(tree, surface, seat, &self.menu_items(tree, id));
        }
        presented
    }

    pub(in crate::runtime) fn collect_context_hold(
        &mut self,
        collector: &mut GestureCollector<'_>,
        store: &DataStore,
    ) {
        let tree = collector.tree();
        let gesture = collector.gesture();
        let target = collector.target();
        let Some(sequence) = tree.gesture_arena().sequence(gesture).copied() else {
            return;
        };
        if !matches!(sequence.key.pointer, PointerId::Touch(_)) {
            return;
        }
        let Some(id) = self.context_menu_at(tree, target) else {
            return;
        };
        let control = &self.controls[id];
        let Behavior::Menus(menu) = &control.behavior else {
            return;
        };
        if menu.context_hold.is_some_and(|hold| hold.is_live(tree))
            || !control.can_write(store)
            || !self.menu_trigger_enabled(tree, id, target)
            || !tree.can_interact_for_seat(
                sequence.surface,
                sequence.seat,
                target,
                Interaction::Activate,
            )
            || self.timed.iter().any(|id| {
                matches!(&self.controls[*id].behavior, Behavior::Menus(menu)
                    if menu.context_hold.is_some_and(|hold| hold.is_live(tree)
                        && hold.lease.surface() == sequence.surface
                        && hold.lease.device() == sequence.key.device
                        && tree.same_interaction_mount(hold.lease.owner().node, target)))
            })
        {
            return;
        }
        let Some(lease) = PointerLease::observe_press(tree, gesture, target) else {
            return;
        };
        let trigger = control.part(TRIGGER).unwrap_or(control.root);
        let Some(occupant) = tree.occupant_epoch(trigger) else {
            return;
        };
        let depth = std::iter::successors(Some(trigger), |&node| tree.parent(node))
            .take_while(|&node| node != sequence.surface)
            .count()
            + 1;
        let owner = OwnerStamp {
            node: trigger,
            occupant,
            registration_gen: control.generation,
        };
        let excursion = tree.gesture_slop(sequence.key.pointer);
        let deadline = self.timed.now(tree).saturating_add(CONTEXT_HOLD_DELAY);
        let previous_deadline = menu.next_deadline();
        let wake_deadline = previous_deadline.map_or(deadline, |current| current.min(deadline));
        // A hold can suppress tap as soon as it is registered. Admit its timer first.
        if !self.timed.schedule_deadline(
            tree,
            id,
            control.root,
            WakeReason::Controller,
            wake_deadline,
        ) {
            return;
        }
        let Ok(candidate) = collector.register_controller_hold(
            owner,
            depth,
            CONTEXT_HOLD_DELAY.as_millis() as u64,
            excursion,
            false,
        ) else {
            if let Some(deadline) = previous_deadline {
                self.timed.update_deadline(id, deadline);
            } else {
                self.timed.remove(&id);
            }
            return;
        };
        let Behavior::Menus(menu) = &mut self.controls[id].behavior else {
            return;
        };
        menu.context_hold = Some(ContextHold {
            lease,
            candidate,
            point: sequence.down,
            deadline,
            due_ns: sequence
                .time_ns
                .saturating_add(CONTEXT_HOLD_DELAY.as_nanos() as u64),
        });
    }

    pub(super) fn route_context_hold(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let touch = matches!(input.event.pointer_id(), Some(PointerId::Touch(_)));
        if !touch
            && !matches!(
                input.event,
                InputEvent::WindowFocus(false) | InputEvent::Cancel { .. }
            )
            && !matches!(input.event, InputEvent::KeyDown { stroke, .. } if stroke.key == KeyCode::Escape)
        {
            return false;
        }
        let settled: SmallVec<[_; 4]> = self
            .timed
            .iter()
            .copied()
            .filter_map(|id| {
                let Behavior::Menus(menu) = &self.controls[id].behavior else {
                    return None;
                };
                let hold = menu.context_hold?;
                if hold.lease.surface() != input.surface {
                    return None;
                }
                if hold.won_release(input) {
                    return Some((id, true));
                }
                let route = input.pointer_route();
                if !hold.is_live(input.tree)
                    || !hold.lease.is_stale_termination(input.tree, route)
                        && hold.lease.matches_cancel(route)
                {
                    return Some((id, false));
                }
                (matches!(input.event, InputEvent::PointerDown { .. })
                    && input.pointer_device == hold.lease.device()
                    && !hold.lease.matches_input(input.pointer_route())
                    && input.target.is_some_and(|target| {
                        input
                            .tree
                            .same_interaction_mount(hold.lease.owner().node, target)
                    }))
                .then_some((id, false))
            })
            .collect();
        let mut opened = false;
        for (id, won) in settled {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior
                && let Some(hold) = menu.context_hold.take()
            {
                if won {
                    opened |= self.invoke_context_menu(
                        input.tree,
                        input.store,
                        hold.origin(),
                        Some(hold.point),
                    );
                } else {
                    hold.cancel(input.tree);
                }
            }
            self.sync_menu_deadline(input.tree, id);
        }
        opened
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ContextHold {
    lease: PointerLease,
    candidate: ArenaCandidateId,
    due_ns: u64,
    pub(super) point: [f32; 2],
    pub(super) deadline: Duration,
}

impl ContextHold {
    fn won_release(self, input: &RoutedInput<'_>) -> bool {
        matches!(input.event, InputEvent::PointerUp { button, .. } if *button == self.lease.button())
            && self.lease.matches_input(input.pointer_route())
            && input.gesture_before == self.lease.gesture()
            && self.lease.is_pointer_live(input.tree)
            && self.lease.ended_as_winner(input.tree, self.candidate)
    }

    pub(super) fn origin(self) -> EditOrigin {
        EditOrigin {
            target: self.lease.owner().node,
            surface: self.lease.surface(),
            seat: self.lease.seat(),
            source: self.lease.pointer().source(),
        }
    }

    pub(super) fn is_live(self, tree: &UiTree) -> bool {
        self.lease.is_pointer_live(tree)
            && self.lease.has_capture(tree)
            && matches!(
                self.lease.candidate_state(tree, self.candidate),
                Some(CandidateState::Pending | CandidateState::Claimed)
            )
    }

    pub(super) fn cancel(self, tree: &mut UiTree) {
        self.lease.cancel_candidate(tree, self.candidate);
    }

    pub(super) fn settle(self, tree: &mut UiTree) -> bool {
        if !self.is_live(tree) {
            self.cancel(tree);
            return false;
        }
        let _ = tree.advance_gestures(self.due_ns);
        self.lease
            .gesture()
            .is_some_and(|gesture| tree.consume_gesture_hold(gesture, self.candidate))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ContextInvocation {
    pub(super) menu: ControlId,
    pub(super) origin: EditOrigin,
    pub(super) point: Option<[f32; 2]>,
    target: OccupantId,
    seat: SeatStamp,
    focus_intent_revision: u64,
}

impl ContextInvocation {
    fn new(
        tree: &UiTree,
        menu: ControlId,
        origin: EditOrigin,
        point: Option<[f32; 2]>,
    ) -> Option<Self> {
        Some(Self {
            menu,
            origin,
            point,
            target: tree.occupant_id(origin.target)?,
            seat: tree.seat_stamp(origin.seat),
            focus_intent_revision: tree.focus_intent_revision_for_seat(origin.seat),
        })
    }

    pub(super) fn is_current(self, tree: &UiTree) -> bool {
        self.target.is_live_in(tree)
            && tree.is_seat_stamp_live(self.seat)
            && tree.focus_intent_revision_for_seat(self.origin.seat) == self.focus_intent_revision
            && tree
                .overlay_anchor_bounds(self.origin.surface, self.origin.target)
                .is_some_and(|bounds| {
                    self.point
                        .is_none_or(|point| bounds.contains(point[0], point[1]))
                })
    }
}
