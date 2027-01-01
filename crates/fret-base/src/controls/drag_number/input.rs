use crate::controls::ControlAdmission;
use std::time::Duration;

use fret_core::{
    ChangeReason, EditPhase, InputEvent, NavDirection, NodeId, PointerId, ScrollPhase, SeatId,
    SequencePhase, TransactionId, UiTree, WakeReason,
    behaviors::Interaction,
    input::{
        CandidateState, DragAxis, GestureSpec, InputContext, KeyCode, Modifiers, PointerButton,
        PointerLockCursor, arena::PointerSequence,
    },
};
use fret_data::{DataStore, WriterAuthority};
use rustc_hash::FxHashMap;
use smallvec::{SmallVec, smallvec};
use smol_str::SmolStr;

use crate::{
    BaseRuntime, ControlId, DraftPhase, EditOrigin, EditProposal, EffectOp, ValuePort, WriteIssue,
    WriteRejection,
    controls::{Behavior, pointer_lease::PointerLease},
    registry::{DECREASE, HANDLE, INCREASE, INPUT},
    runtime::{
        ControlState, PointerContact, RoutedInput,
        input::{input_source, pointer_segment_crossing},
        timers::TimedControls,
        transaction::PendingScrubGroup,
        within,
    },
};

use super::{self as drag_number, INVALID_NUMBER, committed_text};

#[derive(Debug, Default)]
pub(in crate::runtime) struct NumberRuntime {
    number_step_holds: FxHashMap<ControlId, NumberStepHold>,
    pub(in crate::runtime) scrubs: FxHashMap<PointerContact, ControlId>,
    scrub_groups: FxHashMap<PointerContact, ScrubGroup>,
    pub(in crate::runtime) pending_scrub_groups: FxHashMap<TransactionId, PendingScrubGroup>,
}

#[derive(Debug)]
struct ScrubGroup {
    name: SmolStr,
    parent: NodeId,
    last: [f32; 2],
    members: SmallVec<[ControlId; 4]>,
}

const NUMBER_REPEAT_DELAY: Duration = Duration::from_millis(400);
const NUMBER_REPEAT_INTERVAL: Duration = Duration::from_millis(60);

#[derive(Debug, Clone, Copy)]
struct NumberStepHold {
    lease: PointerLease,
    deadline: Duration,
}

impl NumberRuntime {
    fn stop_step_hold(&mut self, tree: &mut UiTree, timed: &mut TimedControls, id: ControlId) {
        if let Some(hold) = self.number_step_holds.remove(&id) {
            timed.remove(&id);
            hold.lease.release(tree);
        }
    }

    fn take_scrub_group(&mut self, contact: PointerContact) -> Option<ScrubGroup> {
        let group = self.scrub_groups.remove(&contact)?;
        self.scrubs.remove(&contact);
        Some(group)
    }

    fn retire_control(
        &mut self,
        tree: &mut UiTree,
        timed: &mut TimedControls,
        id: ControlId,
        press: Option<drag_number::Pressed>,
    ) -> (Option<ScrubGroup>, Option<PendingScrubGroup>) {
        self.stop_step_hold(tree, timed, id);
        if let Some(press) = press {
            press.cancel(tree);
        }
        self.scrubs.retain(|_, owner| *owner != id);
        let contact = self
            .scrub_groups
            .iter()
            .find_map(|(&contact, group)| group.members.contains(&id).then_some(contact));
        let pending = self
            .pending_scrub_groups
            .iter()
            .find_map(|(&tx, group)| group.contains_control(id).then_some(tx));
        (
            contact.and_then(|contact| self.take_scrub_group(contact)),
            pending.and_then(|tx| self.pending_scrub_groups.remove(&tx)),
        )
    }

    fn cleanup_surface(
        &mut self,
        tree: &mut UiTree,
        timed: &mut TimedControls,
        controls: &slotmap::SlotMap<ControlId, ControlState>,
        surface: NodeId,
    ) -> SmallVec<[PointerContact; 2]> {
        self.number_step_holds.retain(|id, hold| {
            if hold.lease.surface() != surface {
                return true;
            }
            timed.remove(id);
            hold.lease.release(tree);
            false
        });
        // Awaiting-receipt groups have finished their pointer interactions.
        self.scrubs
            .iter()
            .filter_map(|(&contact, &id)| {
                let control = controls.get(id)?;
                let Behavior::DragNumber(number) = &control.behavior else {
                    return None;
                };
                let press = number
                    .pressed
                    .or_else(|| Some(control.draft.as_ref()?.scrub?.press))?;
                (press.lease.surface() == surface).then_some(contact)
            })
            .collect()
    }

    #[cfg(test)]
    pub(in crate::runtime) fn is_empty(&self) -> bool {
        self.scrubs.is_empty()
            && self.scrub_groups.is_empty()
            && self.pending_scrub_groups.is_empty()
            && self.number_step_holds.is_empty()
    }
}

pub(in crate::runtime) enum NumberTextOutcome {
    Edited,
    Committed,
    AwaitingReceipt,
    Rejected,
    Cancelled,
}

impl BaseRuntime {
    /// Configures a mounted numeric control. The setting survives property refreshes.
    /// Existing edit text is retained until the current draft settles.
    pub fn set_number_format(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        format: super::NumberFormatOptions,
    ) -> bool {
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let ime = control
            .part(INPUT)
            .filter(|&node| tree.text_commit_is_ime(node))
            .and_then(|node| tree.text_ime_epoch(node));
        let Behavior::DragNumber(number) = &mut control.behavior else {
            return false;
        };
        if let Some(epoch) = ime
            && !matches!(number.ime_syntax,Some((saved,_)) if saved == epoch)
        {
            number.ime_syntax = Some((epoch, number.format.syntax()));
        }
        number.format = format;
        self.project(tree, id);
        true
    }

    pub(in crate::runtime) fn retire_number_input(&mut self, tree: &mut UiTree, id: ControlId) {
        let Behavior::DragNumber(number) = &mut self.controls[id].behavior else {
            return;
        };
        // A press may still be waiting for the arena before it has a draft to cancel.
        let (active, pending) =
            self.numbers
                .retire_control(tree, &mut self.timed, id, number.pressed.take());
        if let Some(group) = active {
            self.cancel_scrub_group(tree, group, id, ChangeReason::CaptureLost);
        }
        if let Some(group) = pending {
            self.cancel_pending_scrub_group(tree, group, None, ChangeReason::CaptureLost);
        }
    }

    pub(in crate::runtime) fn cleanup_number_surface(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
    ) {
        for contact in self
            .numbers
            .cleanup_surface(tree, &mut self.timed, &self.controls, surface)
        {
            self.finish_scrub(tree, store, contact, false, ChangeReason::CaptureLost);
        }
    }

    pub(in crate::runtime) fn number_input(&self, node: NodeId) -> Option<(ControlId, NodeId)> {
        let owner = self.part_owner(node)?;
        (owner.part == INPUT
            && matches!(
                self.controls[owner.control].behavior,
                Behavior::DragNumber(_)
            ))
        .then_some((owner.control, node))
    }

    pub(in crate::runtime) fn update_number_text(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
        submit: bool,
        reason: ChangeReason,
    ) -> Option<NumberTextOutcome> {
        let node = origin.target;
        let (id, _) = self.number_input(node)?;
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        if !control.can_write(store)
            || !number.valid()
            || tree.marked_range_utf16(node).is_some()
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                node,
                Interaction::Edit,
            )
            || number.scrub_active(control)
            || control.draft.is_some() && control.draft_phase() != Some(DraftPhase::Editing)
        {
            return None;
        }
        let text = committed_text(tree, node, control.draft.as_ref())?;
        if control.draft.is_none() && text == number.label(&control.accepted) {
            return None;
        }
        if reason == ChangeReason::Blur
            && matches!(control.issue(), Some(WriteIssue::Rejected(_)))
            && control.draft_text() == Some(text.as_str())
        {
            return Some(NumberTextOutcome::Rejected);
        }
        let phase = if submit {
            EditPhase::Commit
        } else {
            EditPhase::Live
        };
        let syntax = control
            .draft
            .as_ref()
            .and_then(|draft| number.text_edit.filter(|edit| edit.tx == draft.key.tx()))
            .map(|edit| edit.syntax)
            .or_else(|| {
                number
                    .ime_syntax
                    .filter(|(epoch, _)| tree.text_ime_epoch(node) == Some(*epoch))
                    .map(|(_, syntax)| syntax)
            })
            .unwrap_or_else(|| number.format.syntax());
        let partial = syntax.partial(number.strip_unit(&text));
        let value = drag_number::step(
            number,
            drag_number::Event::Text {
                syntax,
                text: &text,
                phase,
                reason,
            },
            control.read_view(),
        )
        .proposal
        .filter(|_| !partial);
        let authored = matches!(control.port(), ValuePort::AuthoredControlled { .. });
        let authored_live = authored && !submit;
        let publish_live = authored_live
            && value
                .as_ref()
                .is_some_and(|proposal| control.draft_value() != Some(&proposal.value));
        self.begin_edit(tree, id, origin, reason)?;
        let control = &mut self.controls[id];
        let draft = control.value_state.draft.as_mut()?;
        if draft.reason != ChangeReason::ImeCommit || !submit {
            draft.reason = reason;
        }
        if let Behavior::DragNumber(number) = &mut control.behavior {
            number.text_edit = Some(super::NumericEdit {
                tx: draft.key.tx(),
                syntax,
                partial,
            });
            number.ime_syntax = None;
        }
        if partial && !submit {
            draft.text = Some(text);
            control.value_state.issue = None;
            self.project(tree, id);
            return Some(NumberTextOutcome::Edited);
        }
        let valid = value.is_some();
        if let Some(proposal) = &value {
            let changed = draft.text.as_ref() != Some(&text);
            if matches!(&control.value_state.issue, Some(WriteIssue::Rejected(rejection)) if rejection.code == INVALID_NUMBER || changed)
            {
                control.value_state.issue = None;
            }
            if !authored_live {
                control.value_state.set_draft_proposal(proposal);
            }
        } else {
            control.value_state.issue = Some(WriteIssue::Rejected(WriteRejection {
                code: INVALID_NUMBER.into(),
                message: "Enter a finite number".into(),
            }));
        }
        if let Some(proposal) = value.filter(|_| publish_live) {
            if self.controls[id]
                .draft
                .as_ref()
                .is_some_and(|draft| !draft.authored_begin)
            {
                self.preview_edit(
                    tree,
                    id,
                    EditProposal::absolute(proposal.value.clone(), EditPhase::Begin, reason),
                );
                self.start_host_edit(tree, store, id);
            }
            self.preview_edit(tree, id, proposal);
        } else if !authored || valid {
            self.start_host_edit(tree, store, id);
        }
        self.controls[id].draft.as_mut()?.text = Some(text);
        if !valid || !submit {
            self.project(tree, id);
            return Some(if valid {
                NumberTextOutcome::Edited
            } else {
                NumberTextOutcome::Rejected
            });
        }
        if self.submit(tree, store, id).is_none() {
            return Some(NumberTextOutcome::Cancelled);
        }
        let control = &self.controls[id];
        Some(if control.waiting_for_receipt() {
            NumberTextOutcome::AwaitingReceipt
        } else if control.issue().is_some() {
            NumberTextOutcome::Rejected
        } else {
            NumberTextOutcome::Committed
        })
    }

    pub(in crate::runtime) fn route_number_pointer(&mut self, input: &mut RoutedInput<'_>) -> bool {
        if let InputEvent::PointerUp {
            id,
            button: PointerButton::Primary,
            ..
        } = *input.event
        {
            let contact = (input.pointer_device, id);
            let submit = self.released_scrub(input, contact);
            return self.finish_scrub(
                input.tree,
                input.store,
                contact,
                submit,
                ChangeReason::CaptureLost,
            );
        }
        let route = input.pointer_route();
        let context = input.context();
        let RoutedInput {
            tree,
            store,
            surface,
            event,
            seat,
            ..
        } = input;
        let (surface, seat, device) = (*surface, *seat, route.device());
        match **event {
            InputEvent::PointerDown {
                id: pointer,
                button: PointerButton::Primary,
                ..
            } => {
                let identity = (device, pointer);
                if self.numbers.scrubs.contains_key(&identity)
                    && self.captured_scrub(tree, identity).is_none()
                {
                    self.finish_scrub(tree, store, identity, false, ChangeReason::CaptureLost);
                }
                let Some(hit) = route.target() else {
                    return false;
                };
                let Some((id, target)) = self.target(tree, hit) else {
                    return false;
                };
                let control = &self.controls[id];
                let Behavior::DragNumber(number) = &control.behavior else {
                    return false;
                };
                let shared = number.scrub_input && control.part(INPUT) == Some(target);
                if !(control.part(HANDLE) == Some(target) || shared)
                    || number.pressed.is_some()
                    || self.numbers.scrubs.contains_key(&identity)
                    || control.draft.is_some() && !self.can_replace_rejected_draft(id, seat)
                    || !control.can_write(store)
                    || !ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        target,
                        Interaction::Edit,
                    )
                    || control
                        .part(INPUT)
                        .is_some_and(|input| tree.marked_range_utf16(input).is_some())
                {
                    return false;
                }
                if number.scrub_baseline(&control.accepted).is_none() {
                    let mods = tree.input_modifiers_for_seat(surface, seat);
                    if seat == SeatId::PRIMARY
                        && mods.ctrl
                        && !mods.alt
                        && !mods.meta
                        && let Some(input) = control.part(INPUT)
                        && ControlAdmission::Routed(surface, SeatId::PRIMARY).allows(
                            tree,
                            input,
                            Interaction::Edit,
                        )
                        && tree.set_focus_for_seat(surface, SeatId::PRIMARY, input)
                    {
                        tree.set_text_editing(input, true);
                        if let Some(edit) = tree.text_edit(input) {
                            let end = edit.draft().encode_utf16().count();
                            let _ = tree.set_text_selection_utf16(input, [0, end]);
                        }
                        return true;
                    }
                    return false;
                }
                let (Some(mut lease), Some(hit)) = (
                    PointerLease::new(tree, route, target),
                    tree.occupant_id(hit),
                ) else {
                    return false;
                };
                let Some(gesture) = lease.gesture().filter(|_| lease.has_capture_at(tree, hit))
                else {
                    return false;
                };
                let Ok(candidate) = self.register_control_gesture(
                    tree,
                    gesture,
                    id,
                    target,
                    GestureSpec::AxisDrag {
                        axis: if number.scrub_group.is_empty() {
                            DragAxis::Horizontal
                        } else {
                            DragAxis::Both
                        },
                        slop: tree.gesture_slop(pointer),
                    },
                    false,
                ) else {
                    return false;
                };
                let touch = matches!(pointer, PointerId::Touch(_));
                if !touch && !lease.claim_pressed(tree, Some(candidate)) {
                    lease.cancel_candidate(tree, candidate);
                    return false;
                }
                self.set_number_press(
                    id,
                    Some(drag_number::Pressed {
                        lease,
                        hit,
                        candidate,
                    }),
                );
                self.numbers.scrubs.insert(identity, id);
                !touch
            }
            InputEvent::PointerMove { id: pointer, .. } => {
                let identity = (device, pointer);
                if self.captured_scrub(tree, identity).is_none() {
                    return self.finish_scrub(
                        tree,
                        store,
                        identity,
                        false,
                        ChangeReason::CaptureLost,
                    );
                }
                let Some(&id) = self.numbers.scrubs.get(&identity) else {
                    return false;
                };
                let press = self.number_press(identity);
                let active = press.or_else(|| Some(self.controls[id].draft.as_ref()?.scrub?.press));
                let Some(active) = active else {
                    return false;
                };
                let Some(gesture) = active.lease.gesture() else {
                    return false;
                };
                let arena = tree.gesture_arena();
                if press.is_some()
                    && active.lease.candidate_state(tree, active.candidate)
                        == Some(CandidateState::Pending)
                {
                    return !matches!(pointer, PointerId::Touch(_));
                }
                let Some([delta, _]) = arena
                    .last_sample(gesture)
                    .filter(|sample| sample.candidate() == active.candidate)
                    .and_then(|sample| sample.local_delta())
                else {
                    return false;
                };
                let sequence = arena.sequence(gesture).copied();
                if press.is_some() && !self.start_scrub(tree, store, id, active, None) {
                    return self.finish_scrub(
                        tree,
                        store,
                        identity,
                        false,
                        ChangeReason::CaptureLost,
                    );
                }
                if let Some(sequence) = sequence {
                    if press.is_some()
                        && let Behavior::DragNumber(number) = &self.controls[id].behavior
                        && !number.scrub_group.is_empty()
                        && let Some(parent) = tree.parent(self.controls[id].root)
                    {
                        self.numbers.scrub_groups.insert(
                            identity,
                            ScrubGroup {
                                name: number.scrub_group.clone(),
                                parent,
                                last: sequence.down,
                                members: smallvec![id],
                            },
                        );
                    }
                    if self.numbers.scrub_groups.contains_key(&identity) {
                        return self.move_scrub_group(
                            tree,
                            store,
                            active,
                            (sequence, delta),
                            context,
                            press.is_some(),
                        );
                    }
                }
                self.move_number_scrub(
                    tree,
                    id,
                    delta,
                    tree.input_modifiers_for_seat(surface, seat),
                );
                true
            }
            InputEvent::PointerCancel { id } => {
                self.finish_scrub(tree, store, (device, id), false, ChangeReason::CaptureLost)
            }
            _ => {
                self.cancel_lost_scrubs(tree, store, event);
                false
            }
        }
    }

    pub(in crate::runtime) fn route_number_step_hold(
        &mut self,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        let route = input.pointer_route();
        let ending: SmallVec<[ControlId; 2]> = self
            .numbers
            .number_step_holds
            .iter()
            .filter_map(|(&id, hold)| {
                let lease = hold.lease;
                if lease.is_stale_termination(input.tree, route) {
                    return None;
                }
                let contact = lease.matches_input(route);
                let ended = lease.matches_cancel(route)
                    || contact
                        && match *input.event {
                            InputEvent::PointerUp { button, .. } => button == lease.button(),
                            InputEvent::PointerLeave { .. } => true,
                            InputEvent::PointerMove { point, .. } => {
                                input.cleanup_only
                                    || input.hit_at(point).is_none_or(|hit| {
                                        !within(input.tree, hit, lease.owner().node())
                                    })
                            }
                            _ => false,
                        };
                ended.then_some(id)
            })
            .collect();
        for id in ending {
            self.stop_number_step_hold(input.tree, id);
        }

        if input.cleanup_only
            || !input.physical_pointer
            || !matches!(
                input.event,
                InputEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            )
        {
            return false;
        }
        let Some(hit) = input.target else {
            return false;
        };
        let Some((id, target)) = self.target(input.tree, hit) else {
            return false;
        };
        if !matches!(self.controls[id].behavior, Behavior::DragNumber(_))
            || !self
                .part_owner(target)
                .is_some_and(|part| part.control == id && matches!(part.part, INCREASE | DECREASE))
            || self.numbers.number_step_holds.contains_key(&id)
        {
            return false;
        }
        let Some(mut lease) = PointerLease::new(input.tree, input.pointer_route(), target) else {
            return false;
        };
        if !input
            .tree
            .pointer_capture_for_device(lease.device(), lease.pointer())
            .is_some_and(|capture| capture.target() == hit && capture.button() == lease.button())
            || lease
                .gesture()
                .and_then(|gesture| input.tree.gesture_arena().sequence(gesture))
                .is_none_or(|sequence| sequence.winner.is_some())
            || !lease.claim_pressed(input.tree, None)
        {
            return false;
        }

        // Controller capture replaces the implicit tap, including when this step ends the hold.
        self.numbers.number_step_holds.insert(
            id,
            NumberStepHold {
                lease,
                deadline: self.timed.now(input.tree),
            },
        );
        self.run_number_step(input.tree, input.store, id, NUMBER_REPEAT_DELAY);
        true
    }

    fn number_button_step(&self, id: ControlId, target: NodeId) -> Option<EditProposal> {
        let control = self.controls.get(id)?;
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        let owner = self
            .part_owner(target)
            .filter(|owner| owner.control == id)?;
        number.button_step(control, owner.part)
    }

    pub(in crate::runtime) fn commit_number_step(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        proposal: EditProposal,
    ) -> Option<crate::EditKey> {
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        if !number.can_step(control) {
            return None;
        }
        let retry = number.rejected_step(control);
        if retry
            && control.draft.as_ref().is_some_and(|draft| {
                draft.source != origin.source || draft.key.seat() != origin.seat
            })
        {
            return None;
        }
        let reason = proposal.reason;
        let mut peers = SmallVec::<[_; 3]>::new();
        // A zero leader has no finite scale. Step it independently until it has a baseline.
        if number.proportional
            && !number.scrub_group.is_empty()
            && let Some(parent) = tree.parent(control.root)
            && let Some(baseline) = number
                .scrub_baseline(&control.accepted)
                .filter(|v| *v != 0.0)
        {
            let ratio = super::scalar(&proposal.value)? / baseline;
            if !ratio.is_finite() {
                return None;
            }
            for &root in tree.children(parent) {
                let Some(peer) = self.control(root).filter(|peer| *peer != id) else {
                    continue;
                };
                let sibling = &self.controls[peer];
                let Behavior::DragNumber(axis) = &sibling.behavior else {
                    continue;
                };
                if axis.scrub_group != number.scrub_group {
                    continue;
                }
                let target = sibling.part(INPUT)?;
                let peer_origin = EditOrigin { target, ..origin };
                let value = axis.value(axis.scrub_baseline(&sibling.accepted)? * ratio);
                if sibling.draft.is_some()
                    || !axis.can_step(sibling)
                    || tree.interaction_root(root) != origin.surface
                    || !self.value_edit_allowed(tree, store, peer, peer_origin, Some(&value))
                {
                    return None;
                }
                peers.push((
                    peer,
                    peer_origin,
                    EditProposal::absolute(value, EditPhase::Commit, reason),
                ));
            }
        }
        if retry {
            self.cancel_edit(tree, id, false, reason);
        }
        if peers.is_empty() {
            return self.commit_atomic_edit_with(
                tree,
                store,
                id,
                origin,
                proposal,
                |_, _, _, _| {},
            );
        }
        let key = self.begin_edit(tree, id, origin, reason)?;
        let mut ids: SmallVec<[ControlId; 4]> = smallvec![id];
        let staged = self.preview_edit(tree, id, proposal).is_some()
            && peers.into_iter().all(|(peer, origin, proposal)| {
                if self
                    .begin_edit_in(
                        tree,
                        peer,
                        origin,
                        proposal.reason,
                        Some(TransactionId(key.tx())),
                    )
                    .is_none()
                {
                    return false;
                }
                ids.push(peer);
                self.preview_edit(tree, peer, proposal).is_some()
            });
        if staged && self.submit_scrub_group(tree, store, &ids) {
            return Some(key);
        }
        for member in ids {
            self.cancel_edit(tree, member, false, reason);
            self.project(tree, member);
        }
        None
    }

    fn run_number_step(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        delay: Duration,
    ) {
        let Some(hold) = self.numbers.number_step_holds.get(&id).copied() else {
            return;
        };
        let lease = hold.lease;
        let target = lease.owner().node();
        let origin = EditOrigin {
            target,
            surface: lease.surface(),
            seat: lease.seat(),
            source: lease.pointer().source(),
        };
        if self.controls[id].writer_authority(store) == WriterAuthority::ReadOnly
            || self
                .number_button_step(id, target)
                .and_then(|proposal| self.commit_atomic_edit(tree, store, id, origin, proposal))
                .is_none()
        {
            self.stop_number_step_hold(tree, id);
            return;
        }
        self.sync_number_step_hold(tree, id);
        self.schedule_number_step_hold(tree, id, delay);
    }

    fn schedule_number_step_hold(&mut self, tree: &mut UiTree, id: ControlId, delay: Duration) {
        if let Some(hold) = self.numbers.number_step_holds.get_mut(&id) {
            hold.deadline = self.timed.now(tree).saturating_add(delay);
            if !self.timed.schedule_deadline(
                tree,
                id,
                hold.lease.owner().node(),
                WakeReason::Controller,
                hold.deadline,
            ) {
                self.stop_number_step_hold(tree, id);
            }
        }
    }

    pub(in crate::runtime) fn stop_number_step_hold(&mut self, tree: &mut UiTree, id: ControlId) {
        self.numbers.stop_step_hold(tree, &mut self.timed, id);
    }

    fn sync_number_step_hold(&mut self, tree: &mut UiTree, id: ControlId) {
        if let Some(hold) = self.numbers.number_step_holds.get(&id)
            && !(hold.lease.is_live(tree)
                && hold.lease.has_capture(tree)
                && self.controls.get(id).is_some_and(|control| {
                    let Behavior::DragNumber(number) = &control.behavior else {
                        return false;
                    };
                    control.issue().is_none()
                        && self
                            .part_owner(hold.lease.owner().node())
                            .is_some_and(|part| {
                                part.control == id
                                    && (number.button_step(control, part.part).is_some()
                                        || number.button_step_pending(control, part.part))
                            })
                }))
        {
            self.stop_number_step_hold(tree, id);
        }
    }

    pub(in crate::runtime) fn reconcile_number_step_holds(&mut self, tree: &mut UiTree) {
        let active: SmallVec<[ControlId; 2]> =
            self.numbers.number_step_holds.keys().copied().collect();
        for id in active {
            self.sync_number_step_hold(tree, id);
        }
    }

    pub(in crate::runtime) fn advance_number_step_hold(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) {
        self.sync_number_step_hold(tree, id);
        if self
            .numbers
            .number_step_holds
            .get(&id)
            .is_some_and(|hold| hold.deadline <= self.timed.now(tree))
        {
            if self.controls[id].waiting_for_receipt() {
                self.schedule_number_step_hold(tree, id, NUMBER_REPEAT_INTERVAL);
            } else {
                self.run_number_step(tree, store, id, NUMBER_REPEAT_INTERVAL);
            }
        }
    }

    pub(in crate::runtime) fn rebase_number_step_hold(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        old: Duration,
        now: Duration,
    ) {
        if let Some(hold) = self.numbers.number_step_holds.get_mut(&id) {
            hold.deadline = now.saturating_add(hold.deadline.saturating_sub(old));
            self.timed.schedule_deadline(
                tree,
                id,
                hold.lease.owner().node(),
                WakeReason::Controller,
                hold.deadline,
            );
        }
    }

    fn move_number_scrub(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        delta: f32,
        modifiers: Modifiers,
    ) {
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return;
        };
        let Some(scrub) = control.draft.as_ref().and_then(|draft| draft.scrub) else {
            return;
        };
        let step = drag_number::step(
            number,
            drag_number::Event::Move {
                scrub,
                delta: f64::from(delta),
                modifiers,
            },
            control.read_view(),
        );
        if let Some(proposal) = step.proposal
            && self.preview_edit(tree, id, proposal).is_some()
            && let Some(draft) = self.controls[id].draft.as_mut()
        {
            draft.scrub = step.changes;
            self.project(tree, id);
        }
    }

    fn move_scrub_group(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        press: drag_number::Pressed,
        (sequence, delta): (PointerSequence, f32),
        context: InputContext<'_>,
        starting: bool,
    ) -> bool {
        let surface = sequence.surface;
        let point = sequence.last;
        let identity = press.lease.contact();
        let group = &self.numbers.scrub_groups[&identity];
        if !self.valid_scrub_group(tree, surface, group) {
            return self.finish_scrub(tree, store, identity, false, ChangeReason::CaptureLost);
        }
        let Some(draft) = self.controls[group.members[0]].draft.as_ref() else {
            return false;
        };
        let Some(leader) = draft.scrub else {
            return false;
        };
        let seat = draft.key.seat();
        let tx = TransactionId(draft.key.tx());
        let modifiers = tree.input_modifiers_for_seat(surface, seat);
        let linked = leader.scale_speed.is_some();
        let mut crossed = SmallVec::<[_; 4]>::new();
        if if linked {
            starting
        } else {
            point[1] != group.last[1]
        } {
            for &root in tree.children(group.parent) {
                let Some(id) = self.control(root).filter(|id| !group.members.contains(id)) else {
                    continue;
                };
                let control = &self.controls[id];
                let Behavior::DragNumber(number) = &control.behavior else {
                    continue;
                };
                if number.scrub_group != group.name || tree.interaction_root(root) != surface {
                    continue;
                }
                let Some(target) = control.part(HANDLE).or_else(|| control.part(INPUT)) else {
                    continue;
                };
                if number.pressed.is_some()
                    || control.draft.is_some() && !self.can_replace_rejected_draft(id, seat)
                    || control.writer_authority(store) == WriterAuthority::ReadOnly
                    || !ControlAdmission::Routed(surface, seat).allows(
                        tree,
                        target,
                        Interaction::Edit,
                    )
                    || control.part(INPUT).is_some_and(|input| {
                        tree.marked_range_utf16(input).is_some()
                            || !ControlAdmission::Routed(surface, seat).allows(
                                tree,
                                input,
                                Interaction::Edit,
                            )
                    })
                {
                    continue;
                }
                if linked {
                    crossed.push((0.0, id, target));
                } else if let Some(bounds) = tree.visual_bounds(root)
                    && let Some(start) = tree.visual_bounds(self.controls[group.members[0]].root)
                    && (bounds.y + bounds.height <= start.y || start.y + start.height <= bounds.y)
                    && let Some((entry, inside)) =
                        pointer_segment_crossing(bounds, group.last, point)
                    && context
                        .hit_at(tree, inside)
                        .and_then(|hit| self.target(tree, hit))
                        .is_some_and(|(owner, _)| owner == id)
                {
                    crossed.push((entry, id, target));
                }
            }
        }
        if !linked {
            crossed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        }
        for (_, id, target) in crossed {
            let Some(lease) = press.lease.for_owner(tree, target) else {
                continue;
            };
            let member = drag_number::Pressed { lease, ..press };
            if self.start_scrub(tree, store, id, member, Some((tx, leader))) {
                self.numbers
                    .scrub_groups
                    .get_mut(&identity)
                    .expect("active scrub group")
                    .members
                    .push(id);
            }
        }
        // Copy IDs one by one so projecting a member can retire the gesture in place.
        self.numbers
            .scrub_groups
            .get_mut(&identity)
            .expect("active scrub group")
            .last = point;
        let mut index = 0;
        while let Some(&id) = self
            .numbers
            .scrub_groups
            .get(&identity)
            .and_then(|group| group.members.get(index))
        {
            self.move_number_scrub(tree, id, delta, modifiers);
            index += 1;
        }
        true
    }

    fn valid_scrub_group(&self, tree: &UiTree, surface: NodeId, group: &ScrubGroup) -> bool {
        group.members.iter().all(|&id| self.controls.get(id).is_some_and(|control| {
            matches!(&control.behavior, Behavior::DragNumber(number) if number.scrub_group == group.name)
                && tree.parent(control.root) == Some(group.parent)
                && tree.interaction_root(control.root) == surface
                && control.writable()
                && control.draft.as_ref().is_some_and(|draft| {
                    draft.matches_nodes(tree, control.root)
                        && ControlAdmission::Routed(surface, draft.key.seat()).allows(tree, draft.target, Interaction::Edit)
                })
        }))
    }

    pub(in crate::runtime) fn cancel_lost_scrubs(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        event: &InputEvent,
    ) {
        let lost: smallvec::SmallVec<[_; 2]> = self
            .numbers
            .scrubs
            .keys()
            .copied()
            .filter(|&id| self.captured_scrub(tree, id).is_none())
            .collect();
        if lost.is_empty() {
            return;
        }
        let reason = match event {
            InputEvent::Cancel { .. } => ChangeReason::Escape,
            InputEvent::KeyDown { stroke, .. }
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut() =>
            {
                ChangeReason::Escape
            }
            InputEvent::PointerDown {
                button: PointerButton::Secondary,
                ..
            } => ChangeReason::Programmatic,
            _ => ChangeReason::CaptureLost,
        };
        for pointer in lost {
            self.finish_scrub(tree, store, pointer, false, reason);
        }
    }

    fn number_press(&self, identity: PointerContact) -> Option<drag_number::Pressed> {
        let control = self.controls.get(*self.numbers.scrubs.get(&identity)?)?;
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        number
            .pressed
            .filter(|press| press.lease.contact() == identity)
    }

    fn set_number_press(&mut self, id: ControlId, press: Option<drag_number::Pressed>) {
        if let Behavior::DragNumber(number) = &mut self.controls[id].behavior {
            number.pressed = press;
        }
    }

    fn start_scrub(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        press: drag_number::Pressed,
        join: Option<(TransactionId, drag_number::Scrub)>,
    ) -> bool {
        if !press.lease.is_live(tree) {
            return false;
        }
        let seat = press.lease.seat();
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return false;
        };
        let step = drag_number::step(
            number,
            drag_number::Event::Press {
                press,
                group_scale_speed: join.and_then(|(_, leader)| leader.scale_speed),
            },
            control.read_view(),
        );
        let (Some(mut scrub), Some(proposal), [EffectOp::Capture(capture)]) =
            (step.changes, step.proposal, step.effects.as_slice())
        else {
            return false;
        };
        let cursor = if number.hide_scrub_cursor {
            PointerLockCursor::Hidden
        } else {
            PointerLockCursor::Visible
        };
        if join.is_none()
            && !scrub.press.lease.claim_with_options_pressed(
                tree,
                Some(press.candidate),
                capture.pointer_lock(),
                capture.cancel_on_escape(),
                cursor,
            )
        {
            return false;
        }
        if self.can_replace_rejected_draft(id, seat) {
            self.cancel_edit(tree, id, false, ChangeReason::Drag);
        }
        if self
            .begin_edit_in(
                tree,
                id,
                EditOrigin {
                    target: press.lease.owner().node(),
                    surface: press.lease.surface(),
                    seat,
                    source: press.lease.pointer().source(),
                },
                proposal.reason,
                join.map(|(tx, _)| tx),
            )
            .is_none()
        {
            if join.is_none() {
                scrub.press.cancel(tree);
            }
            return false;
        }
        if let Some((_, leader)) = join {
            scrub.inherit_travel(
                leader,
                tree.input_modifiers_for_seat(press.lease.surface(), seat),
            );
        }
        self.preview_edit(tree, id, proposal);
        let control = &mut self.controls[id];
        if let Behavior::DragNumber(number) = &mut control.behavior {
            number.pressed = None;
        }
        if let Some(draft) = control.value_state.draft.as_mut() {
            draft.scrub = Some(scrub);
        }
        self.start_host_edit(tree, store, id);
        true
    }

    fn captured_scrub(&self, tree: &UiTree, identity: PointerContact) -> Option<NodeId> {
        let &id = self.numbers.scrubs.get(&identity)?;
        let control = self.controls.get(id)?;
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        let press = number
            .pressed
            .or_else(|| Some(control.draft.as_ref()?.scrub?.press))?;
        let lease = press.lease;
        let capture = press.capture_owner();
        let target = lease.owner().node();
        if lease.contact() != identity
            || !lease.is_live(tree)
            || !lease.has_capture_at(tree, capture)
            || !matches!(
                lease.candidate_state(tree, press.candidate),
                Some(CandidateState::Pending | CandidateState::Claimed)
            )
            || self.target(tree, capture.node()) != Some((id, target))
        {
            return None;
        }
        let owner = self.part_owner(target)?;
        (owner.control == id && (owner.part == HANDLE || number.scrub_input && owner.part == INPUT))
            .then_some(capture.node())
    }

    fn released_scrub(&self, input: &RoutedInput<'_>, contact: PointerContact) -> bool {
        let Some(&id) = self.numbers.scrubs.get(&contact) else {
            return false;
        };
        let pending = self.number_press(contact);
        let Some(press) =
            pending.or_else(|| Some(self.controls.get(id)?.draft.as_ref()?.scrub?.press))
        else {
            return false;
        };
        let lease = press.lease;
        let tree = &*input.tree;
        let capture = press.capture_owner();
        let Some(gesture) = lease.gesture() else {
            return false;
        };
        if input.gesture_before != Some(gesture)
            || !lease.is_live(tree)
            || !capture.is_live_in(tree)
            || !lease.accepts_release(input.pointer_route(), input.capture_before, capture.node())
            || self.target(tree, capture.node()) != Some((id, lease.owner().node()))
        {
            return false;
        }
        let arena = tree.gesture_arena();
        let Some(sequence) = arena.sequence(gesture) else {
            return false;
        };
        sequence.phase == SequencePhase::Ended
            && if pending.is_some() {
                arena
                    .winner_registration(gesture)
                    .is_some_and(|winner| winner.spec() == GestureSpec::Tap)
            } else {
                sequence.winner == Some(press.candidate)
            }
    }

    pub(in crate::runtime) fn route_number_key(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let (key, modifiers) = match input.event {
            InputEvent::KeyDown { stroke, .. } => (&stroke.key, stroke.modifiers),
            InputEvent::Navigate {
                direction: NavDirection::Up,
                ..
            } => (&KeyCode::Arrow(NavDirection::Up), Default::default()),
            InputEvent::Navigate {
                direction: NavDirection::Down,
                ..
            } => (&KeyCode::Arrow(NavDirection::Down), Default::default()),
            _ => return false,
        };
        if input.composing || modifiers.meta {
            return false;
        }
        let Some((id, target)) = input
            .tree
            .input_control_key()
            .and_then(|node| self.number_input(node))
        else {
            return false;
        };
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return false;
        };
        if !number.can_step(control) {
            return false;
        }
        let scale = drag_number::step_factor(modifiers);
        let step = |steps| drag_number::Event::Step {
            steps,
            snap: modifiers.ctrl,
        };
        let event = match key {
            KeyCode::Arrow(NavDirection::Up) => step(scale),
            KeyCode::Arrow(NavDirection::Down) => step(-scale),
            KeyCode::PageUp => step(10.0 * scale),
            KeyCode::PageDown => step(-10.0 * scale),
            KeyCode::Home => drag_number::Event::Endpoint(false),
            KeyCode::End => drag_number::Event::Endpoint(true),
            _ => return false,
        };
        let Some(proposal) = drag_number::step(number, event, number.step_view(control)).proposal
        else {
            return false;
        };
        self.commit_atomic_edit(
            input.tree,
            input.store,
            id,
            EditOrigin {
                target,
                surface: input.surface,
                source: input.source(),
                seat: input.seat,
            },
            proposal,
        )
        .is_some()
    }

    pub(in crate::runtime) fn offer_number_wheel(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
    ) {
        let surface = context.surface();
        let seat = context.seat();
        let point = match *event {
            InputEvent::Wheel { point, .. }
            | InputEvent::TrackpadScroll {
                point,
                phase: ScrollPhase::Started | ScrollPhase::Moved,
                ..
            } => point,
            _ => return,
        };
        let candidate = if self.index.drag_number_count != 0
            && self.owns(tree, store)
            && event.scroll_delta().is_some()
        {
            context
                .hit_at(tree, point)
                .and_then(|hit| self.target(tree, hit))
                .map(|(_, target)| target)
                .filter(|&target| {
                    self.number_wheel_proposal(tree, store, surface, seat, event, target)
                        .is_some()
                })
        } else {
            None
        };
        tree.set_number_wheel_candidate(surface, candidate);
    }

    fn number_wheel_proposal(
        &self,
        tree: &UiTree,
        store: &DataStore,
        surface: NodeId,
        seat: SeatId,
        event: &InputEvent,
        target: NodeId,
    ) -> Option<(ControlId, EditProposal)> {
        let modifiers = match *event {
            InputEvent::Wheel { modifiers, .. } | InputEvent::TrackpadScroll { modifiers, .. } => {
                modifiers
            }
            _ => return None,
        };
        let [horizontal, vertical] = event.scroll_delta()?;
        if modifiers.ctrl
            || vertical.abs() <= horizontal.abs()
            || matches!(event, InputEvent::TrackpadScroll { .. }) && modifiers.shift
        {
            return None;
        }
        let id = self
            .control(target)
            .or_else(|| Some(self.part_owner(target)?.control))?;
        let control = &self.controls[id];
        let Behavior::DragNumber(number) = &control.behavior else {
            return None;
        };
        let input = control.part(INPUT)?;
        if !number.wheel_adjust
            || number.wheel_focus_required && tree.focused_for_seat(seat) != Some(input)
            || control.draft_phase().is_some()
            || number.pressed.is_some()
            || !control.can_write(store)
            || tree.marked_range_utf16(input).is_some()
            || !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Edit)
        {
            return None;
        }
        let wheel = drag_number::Event::Wheel {
            steps: -f64::from(vertical.signum()),
            modifiers,
        };
        drag_number::step(number, wheel, control.read_view())
            .proposal
            .filter(|proposal| control.accepts_edit(&proposal.value))
            .map(|proposal| (id, proposal))
    }

    pub(in crate::runtime) fn commit_number_wheel(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        event: &InputEvent,
        target: NodeId,
    ) {
        let Some((id, proposal)) =
            self.number_wheel_proposal(tree, store, surface, seat, event, target)
        else {
            return;
        };
        let source = input_source(tree, seat, event);
        self.commit_atomic_edit(
            tree,
            store,
            id,
            EditOrigin {
                target,
                surface,
                source,
                seat,
            },
            proposal,
        );
    }

    fn finish_scrub(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        identity: PointerContact,
        submit: bool,
        reason: ChangeReason,
    ) -> bool {
        let Some(id) = self.numbers.scrubs.remove(&identity) else {
            return false;
        };
        if let Some(group) = self.numbers.scrub_groups.remove(&identity) {
            let submit = submit
                && self.controls.get(id).is_some_and(|control| {
                    self.valid_scrub_group(tree, tree.interaction_root(control.root), &group)
                });
            self.release_scrub_group(tree, &group);
            if !submit || !self.submit_scrub_group(tree, store, &group.members) {
                for id in group.members {
                    if self.controls.contains_key(id) {
                        self.cancel_edit(tree, id, false, reason);
                        self.project(tree, id);
                    }
                }
            }
            return true;
        }
        if !self.controls.contains_key(id) {
            return false;
        }
        if let Behavior::DragNumber(number) = &mut self.controls[id].behavior
            && let Some(press) = number.pressed.take()
        {
            press.cancel(tree);
            if submit
                && press.lease.seat() == SeatId::PRIMARY
                && let Some(input) = self.controls[id].part(INPUT)
                && tree.set_focus_for_seat(tree.interaction_root(input), SeatId::PRIMARY, input)
            {
                tree.set_text_editing(input, true);
                if self.controls[id].part(HANDLE) == Some(press.lease.owner().node())
                    && let Some(edit) = tree.text_edit(input)
                {
                    let end = edit.draft().encode_utf16().count();
                    let _ = tree.set_text_selection_utf16(input, [0, end]);
                }
            }
            return submit || !matches!(identity.1, PointerId::Touch(_));
        }
        if let Some(draft) = self.controls[id].draft.as_mut()
            && let Some(scrub) = draft.scrub.take()
        {
            scrub.press.cancel(tree);
        }
        let submitted = submit && self.submit(tree, store, id).is_some();
        if !submitted {
            self.cancel_edit(
                tree,
                id,
                false,
                if submit {
                    ChangeReason::Programmatic
                } else {
                    reason
                },
            );
            self.project(tree, id);
        }
        true
    }

    fn release_scrub_group(&mut self, tree: &mut UiTree, group: &ScrubGroup) {
        for &id in &group.members {
            if let Some(draft) = self
                .controls
                .get_mut(id)
                .and_then(|state| state.draft.as_mut())
            {
                if id == group.members[0]
                    && let Some(scrub) = draft.scrub
                {
                    scrub.press.cancel(tree);
                }
                draft.scrub = None;
            }
        }
    }

    pub(in crate::runtime) fn cancel_scrub_group_for(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        reason: ChangeReason,
    ) {
        let identity = self.controls.get(id).and_then(|control| {
            let press = control.draft.as_ref()?.scrub?.press;
            Some(press.lease.contact())
        });
        let Some(identity) = identity else {
            return;
        };
        let Some(group) = self.numbers.take_scrub_group(identity) else {
            return;
        };
        self.cancel_scrub_group(tree, group, id, reason);
    }

    fn cancel_scrub_group(
        &mut self,
        tree: &mut UiTree,
        group: ScrubGroup,
        id: ControlId,
        reason: ChangeReason,
    ) {
        self.release_scrub_group(tree, &group);
        for peer in group.members.into_iter().filter(|&peer| peer != id) {
            if self.controls.contains_key(peer) {
                self.cancel_edit(tree, peer, false, reason);
                self.project(tree, peer);
            }
        }
    }

    pub(in crate::runtime) fn number_text_pending(&self, id: ControlId, seat: SeatId) -> bool {
        self.controls[id].draft.as_ref().is_some_and(|draft| {
            draft.key.seat() == seat
                && draft.scrub.is_none()
                && draft.text.is_some()
                && draft.phase == DraftPhase::Editing
        })
    }

    pub(in crate::runtime) fn end_blurred_number_edit(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        seat: SeatId,
    ) {
        if self.number_text_pending(id, seat) {
            let issue = self.controls[id].value_state.issue.take();
            self.cancel_edit(tree, id, false, ChangeReason::Blur);
            self.controls[id].value_state.issue = issue;
            self.project(tree, id);
        }
    }

    pub(in crate::runtime) fn sync_number_edit(&mut self, tree: &mut UiTree, id: ControlId) {
        self.sync_number_step_hold(tree, id);
        let control = &self.controls[id];
        if let Behavior::DragNumber(number) = &control.behavior {
            let press = number.pressed;
            let pointers: smallvec::SmallVec<[_; 2]> = self
                .numbers
                .scrubs
                .iter()
                .filter_map(|(&pointer, &owner)| {
                    (owner == id
                        && control
                            .draft
                            .as_ref()
                            .and_then(|draft| draft.scrub)
                            .is_none())
                    .then_some(pointer)
                })
                .filter(|&pointer| {
                    press.is_none()
                        || !control.writable()
                        || self.captured_scrub(tree, pointer).is_none()
                })
                .collect();
            for pointer in pointers {
                self.numbers.scrubs.remove(&pointer);
                if let Some(press) = press.filter(|press| press.lease.contact() == pointer) {
                    press.cancel(tree);
                }
                if let Behavior::DragNumber(number) = &mut self.controls[id].behavior {
                    number.pressed = None;
                }
            }
        }
        let control = &self.controls[id];
        let editor = control.part(INPUT);
        let Some(draft) = control
            .draft
            .as_ref()
            .filter(|draft| draft.phase == DraftPhase::Editing)
        else {
            return;
        };
        let surface = tree.interaction_root(editor.unwrap_or(control.root));
        let seat = draft.key.seat();
        let text_blurred = editor.is_some_and(|editor| {
            self.number_text_pending(id, seat)
                && (tree.focused_for_seat(seat) != Some(editor) || !tree.window_has_focus(surface))
        });
        let editor_blocked = editor.is_some_and(|editor| {
            !ControlAdmission::Routed(surface, seat).allows(tree, editor, Interaction::Edit)
        });
        if text_blurred && matches!(control.issue(), Some(WriteIssue::Rejected(_))) {
            self.end_blurred_number_edit(tree, id, seat);
        } else if !control.writable()
            || editor_blocked
            || draft.scrub.is_some_and(|scrub| {
                self.captured_scrub(tree, scrub.press.lease.contact())
                    .is_none()
                    || !scrub.press.lease.is_live(tree)
            })
            || text_blurred
        {
            self.cancel_edit(tree, id, false, ChangeReason::CaptureLost);
            self.project(tree, id);
        }
    }
}
