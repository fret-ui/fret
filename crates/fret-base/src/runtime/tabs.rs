use crate::controls::ControlAdmission;
use std::{iter::successors, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, CollectionTopology, EditMode, EditPhase, InputEvent,
    ItemEligibility, KeyCode, NavDirection, NodeId, PointerButton, PointerId, PseudoState, SeatId,
    UiTree, WakeReason,
    behaviors::{Interaction, KeepLifecycle, selection::LinearNavDelegate},
    input::{InputDeviceId, TransactionId},
    semantics::Orientation,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, PathId, PathOrigin, UiValue, WriterAuthority,
    expr::VectorChannel,
    frame::SettlementOutcome,
    patch::{ControllerCandidate, ControllerProjections, MountDelta, SubtreeBindings},
    runtime::MountedBundle,
};
use smallvec::SmallVec;

use super::{BaseRuntime, PointerContact, RoutedInput, within};
use crate::{
    ControlId, ControlState, DraftPhase, EditKey, EditOrigin, EditProposal, ReadPort, RowKey,
    ValuePort,
    controls::{
        Behavior,
        pointer_lease::PointerLease,
        tabs::{FallbackRequest, TabTopology, Tabs, nearby_tabs, sync_panel_focus},
    },
    logical_axis::{is_inline_forward, is_rtl},
    port::WriteRoute,
    registry::{CLOSE, INDICATOR, PANEL, STRIP, TAB, TRIGGER},
};

struct HeaderTopology<'nodes, I> {
    tree: &'nodes UiTree,
    surface: NodeId,
    seat: SeatId,
    order: I,
}

#[derive(Debug)]
pub(super) struct MiddleTabPress {
    pub(super) control: ControlId,
    pub(super) header: NodeId,
    pub(super) key: RowKey,
    lease: PointerLease,
}

#[derive(Debug, Default)]
pub(super) struct TabRuntime {
    pub(super) tabs_count: usize,
    tab_close_width_locks: rustc_hash::FxHashMap<ControlId, InputDeviceId>,
    pub(super) tab_close_presses: rustc_hash::FxHashMap<(NodeId, PointerContact), MiddleTabPress>,
}

impl TabRuntime {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.tabs_count == 0
            && self.tab_close_width_locks.is_empty()
            && self.tab_close_presses.is_empty()
    }

    pub(super) fn retire_control(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        tabs: &mut Tabs,
        mode: super::LifecycleRetire,
    ) {
        let unmount = mode == super::LifecycleRetire::Unmount;
        tabs.release_close_widths(tree);
        self.tab_close_width_locks.remove(&id);
        self.tab_close_presses
            .retain(|_, press| press.control != id);
        if unmount {
            self.tabs_count -= 1;
        }
    }

    pub(super) fn cleanup_surface(
        &mut self,
        tree: &mut UiTree,
        controls: &mut slotmap::SlotMap<ControlId, ControlState>,
        surface: NodeId,
    ) {
        self.tab_close_presses
            .retain(|&(root, _), _| root != surface);
        self.tab_close_width_locks.retain(|&id, _| {
            let Some(control) = controls.get_mut(id) else {
                return false;
            };
            let Behavior::Tabs(tabs) = &mut control.behavior else {
                return false;
            };
            let Some(widths) = &tabs.close_widths else {
                return false;
            };
            if widths.surface.node() != surface {
                return true;
            }
            tabs.release_close_widths(tree);
            false
        });
    }
}

impl<'nodes, I> CollectionTopology<NodeId> for HeaderTopology<'nodes, I>
where
    I: DoubleEndedIterator<Item = &'nodes NodeId> + Clone,
{
    fn eligibility(&self, key: &NodeId) -> ItemEligibility {
        if ControlAdmission::Routed(self.surface, self.seat).allows(
            self.tree,
            *key,
            Interaction::Focus,
        ) {
            ItemEligibility::EXISTS | ItemEligibility::VISIBLE | ItemEligibility::FOCUSABLE
        } else {
            ItemEligibility::empty()
        }
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a NodeId>
    where
        NodeId: 'a,
    {
        self.order.clone().map(|node| -> &'a NodeId { node })
    }
}

pub(super) fn navigate_headers<'nodes>(
    tree: &'nodes UiTree,
    surface: NodeId,
    seat: SeatId,
    order: impl DoubleEndedIterator<Item = &'nodes NodeId> + Clone,
    current: NodeId,
    key: &KeyCode,
    orientation: Orientation,
) -> Option<NodeId> {
    let key = match key {
        KeyCode::Arrow(direction @ (NavDirection::Left | NavDirection::Right)) => {
            if is_inline_forward(*direction, is_rtl(tree, current)) {
                &KeyCode::Arrow(NavDirection::Right)
            } else {
                &KeyCode::Arrow(NavDirection::Left)
            }
        }
        KeyCode::Arrow(_) | KeyCode::Home | KeyCode::End => key,
        _ => return None,
    };
    let topology = HeaderTopology {
        tree,
        surface,
        seat,
        order,
    };
    LinearNavDelegate::new(orientation, true, 1)
        .navigate_key(&topology, Some(&current), key)
        .copied()
}

impl Tabs {
    pub(super) fn navigate(
        &self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        target: NodeId,
        key: &KeyCode,
    ) -> Option<NodeId> {
        if tree.focused_for_seat(seat) != Some(target) {
            return None;
        }
        navigate_headers(
            tree,
            surface,
            seat,
            self.tabs.iter().map(|tab| &tab.header),
            target,
            key,
            self.orientation,
        )
    }
}

impl BaseRuntime {
    pub(super) fn route_tabs_input(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let (down, point) = match *input.event {
            InputEvent::PointerDown {
                point,
                button: PointerButton::Middle,
                ..
            } => (true, point),
            InputEvent::PointerUp {
                point,
                button: PointerButton::Middle,
                ..
            } => (false, point),
            InputEvent::PointerLeave { .. } | InputEvent::PointerCancel { .. } => {
                self.cleanup_tab_presses(input);
                return false;
            }
            _ => return self.route_tabs_close(input),
        };
        self.update_tab_close_widths(input);
        let Some((device, pointer)) = input.pointer_contact() else {
            return false;
        };
        let surface = input.surface;
        let contact = (surface, (device, pointer));
        let previous = self.tabs.tab_close_presses.remove(&contact);
        let source = input.source();
        let seat = input.seat;
        if !down
            && input
                .tree
                .take_middle_click_for_device(surface, device, pointer)
                .is_none()
        {
            return false;
        }
        if !input.physical_pointer || input.composing || input.confirmed_field_edit {
            return false;
        }
        let route = input.pointer_route();
        let tree = &*input.tree;
        if input
            .capture_before
            .is_some_and(|capture| capture.button() == PointerButton::Primary)
            && tree
                .pointer_press_count_for_device(device, pointer)
                .is_none()
        {
            return false;
        }
        let Some((id, target)) =
            successors(input.target, |&node| tree.parent(node)).find_map(|node| {
                let owner = self.part_owner(node)?;
                matches!(owner.part, TAB | CLOSE).then_some((owner.control, node))
            })
        else {
            return false;
        };
        let Some(tab) = self.closable_tab(tree, surface, id, target, seat) else {
            return false;
        };
        let header = tab.header;
        if down {
            let Some(lease) =
                PointerLease::new_pointer_with_button(tree, route, header, PointerButton::Middle)
            else {
                return false;
            };
            self.tabs.tab_close_presses.insert(
                contact,
                MiddleTabPress {
                    control: id,
                    header,
                    key: tab.row_key.clone(),
                    lease,
                },
            );
            return false;
        }
        let closed = previous.is_some_and(|previous| {
            previous.control == id
                && previous.header == header
                && previous.lease.matches_input(route)
                && previous.lease.is_pointer_live(tree)
                && previous.key == tab.row_key
        }) && self
            .request_tab_close(input.tree, surface, id, target, seat, source)
            .is_some();
        if closed && input.tree.pointer_hover_eligible(pointer) {
            self.lock_tab_close_widths(input.tree, id, header, device, pointer, point);
        }
        closed
    }

    fn lock_tab_close_widths(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        closed_header: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        point: [f32; 2],
    ) {
        let control = &mut self.controls[id];
        let strip = control.part(STRIP).unwrap_or(control.root);
        if let Behavior::Tabs(tabs) = &mut control.behavior
            && tabs.lock_close_width
        {
            tabs.lock_remaining_widths(tree, strip, closed_header, pointer, point);
            if tabs.close_widths.is_some() {
                self.tabs.tab_close_width_locks.entry(id).or_insert(device);
            }
        }
    }

    pub(super) fn route_tabs_close(&mut self, input: &mut RoutedInput<'_>) -> bool {
        self.update_tab_close_widths(input);
        let seat = input.seat;
        if let InputEvent::PointerUp {
            id: pointer,
            point,
            button: PointerButton::Primary,
        } = *input.event
            && input.physical_pointer
            && !input.composing
            && !input.confirmed_field_edit
            && input.tree.pointer_hover_eligible(pointer)
            && let Some(target) = input.tree.input_activation()
            && let Some(owner) = self.part_owner(target).filter(|owner| owner.part == CLOSE)
            && matches!(&self.controls[owner.control].behavior, Behavior::Tabs(tabs) if tabs.lock_close_width)
        {
            let source = input.source();
            if self
                .request_tab_close(
                    input.tree,
                    input.surface,
                    owner.control,
                    target,
                    seat,
                    source,
                )
                .is_some()
            {
                let header = if let Behavior::Tabs(tabs) = &self.controls[owner.control].behavior {
                    tabs.tabs
                        .iter()
                        .find(|tab| tab.close == Some(target))
                        .map(|tab| tab.header)
                } else {
                    None
                };
                if let Some(header) = header {
                    let _ = input
                        .tree
                        .navigate_focus_for_seat(input.surface, seat, header);
                    self.lock_tab_close_widths(
                        input.tree,
                        owner.control,
                        header,
                        input.pointer_device,
                        pointer,
                        point,
                    );
                }
                return true;
            }
        }
        if let InputEvent::KeyDown {
            stroke,
            repeat: false,
        } = input.event
            && !input.composing
            && !input.tree.input_keymap_claimed()
            && stroke.primary_letter_for(input.tree.shortcut_platform(), b'w')
            && let Some(focus) = input.target
            && input.tree.focused_for_seat(seat) == Some(focus)
            && let Some((id, target)) = self.tab_close_shortcut_target(input.tree, focus)
        {
            let source = input.source();
            return self
                .request_tab_close(input.tree, input.surface, id, target, seat, source)
                .is_some();
        }
        if let InputEvent::KeyDown {
            stroke,
            repeat: false,
        } = input.event
            && stroke.key == KeyCode::Delete
            && let Some(target) = input.tree.input_control_key()
            && let Some(owner) = self.part_owner(target)
            && matches!(owner.part, TAB | CLOSE)
        {
            let source = input.source();
            return self
                .request_tab_close(
                    input.tree,
                    input.surface,
                    owner.control,
                    target,
                    seat,
                    source,
                )
                .is_some();
        }
        let focus = input.tree.focused_for_seat(seat);
        if focus != input.before {
            let tab_owner = |node| self.part_owner(node).filter(|part| part.part == TAB);
            let before = input.before.and_then(tab_owner);
            let after = focus.and_then(tab_owner);
            if let Some(owner) = before.filter(|owner| Some(*owner) != after) {
                self.project(input.tree, owner.control);
            }
            if let Some(owner) = after {
                self.project(input.tree, owner.control);
            }
        }
        if let Some(target) = input.tree.input_control_key()
            && let Some(owner) = self.part_owner(target).filter(|part| part.part == TAB)
            && let Behavior::Tabs(tabs) = &self.controls[owner.control].behavior
            && let Some(key) = input.key()
            && let Some(next) = tabs.navigate(input.tree, input.surface, seat, target, &key)
        {
            if tabs
                .tabs
                .iter()
                .any(|tab| tab.header == next && tab.navigable)
                && input
                    .tree
                    .navigate_focus_for_seat(input.surface, seat, next)
                && input.tree.focused_for_seat(seat) == Some(next)
            {
                if let Behavior::Tabs(tabs) = &mut self.controls[owner.control].behavior {
                    tabs.roving = Some(next);
                }
                let source = input.source();
                self.select_focused_tab(
                    input.tree,
                    input.store,
                    owner.control,
                    EditOrigin {
                        target: next,
                        surface: input.surface,
                        seat,
                        source,
                    },
                    ChangeReason::StepKey,
                );
                self.project(input.tree, owner.control);
            }
            return true;
        }
        false
    }

    pub(super) fn cleanup_tab_presses(&mut self, input: &mut RoutedInput<'_>) {
        self.update_tab_close_widths(input);
        if let InputEvent::PointerCancel { id }
        | InputEvent::PointerLeave { id }
        | InputEvent::PointerUp {
            id,
            button: fret_core::PointerButton::Middle,
            ..
        } = *input.event
        {
            self.tabs
                .tab_close_presses
                .remove(&(input.surface, (input.pointer_device, id)));
            input
                .tree
                .take_middle_click_for_device(input.surface, input.pointer_device, id);
        }
    }

    fn update_tab_close_widths(&mut self, input: &mut RoutedInput<'_>) {
        if matches!(input.event, InputEvent::WindowFocus(false)) {
            return;
        }
        self.tabs.tab_close_width_locks.retain(|&id, device| {
            let Some(control) = self.controls.get_mut(id) else {
                return false;
            };
            let Behavior::Tabs(tabs) = &mut control.behavior else {
                return false;
            };
            let Some(widths) = &mut tabs.close_widths else {
                return false;
            };
            if widths.surface.node() != input.surface {
                return true;
            }
            let owns_pointer = *device == input.pointer_device;
            let keep = match *input.event {
                InputEvent::PointerLeave { id } | InputEvent::PointerCancel { id } => {
                    !owns_pointer || id != widths.pointer
                }
                InputEvent::PointerMove { id, point, .. }
                | InputEvent::PointerDown { id, point, .. }
                | InputEvent::PointerUp { id, point, .. }
                    if owns_pointer && id == widths.pointer && input.physical_pointer =>
                {
                    widths.point = point;
                    widths.contains(input.tree, point)
                }
                _ => true,
            };
            if !keep {
                tabs.release_close_widths(input.tree);
            }
            keep
        });
    }

    pub(super) fn release_tab_close_widths(&mut self, tree: &mut UiTree, id: ControlId) {
        self.tabs.tab_close_width_locks.remove(&id);
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Tabs(tabs) = &mut control.behavior
        {
            tabs.release_close_widths(tree);
        }
    }

    pub(super) fn release_mount_tab_close_widths(
        &mut self,
        tree: &mut UiTree,
        mount: &MountedBundle,
    ) {
        let Some(controls) = self.mount_controls.get(&mount.root_instance()) else {
            return;
        };
        let locked: SmallVec<[_; 4]> = self
            .tabs
            .tab_close_width_locks
            .keys()
            .copied()
            .filter(|id| controls.ids.contains(id))
            .collect();
        for id in locked {
            self.release_tab_close_widths(tree, id);
        }
    }

    fn reconcile_tab_close_widths(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let strip = control.part(STRIP).unwrap_or(control.root);
        let Behavior::Tabs(tabs) = &mut control.behavior else {
            return;
        };
        tabs.sync_close_widths(tree, strip, &control.keys, |node| {
            self.owners
                .get(&node)
                .is_some_and(|owner| owner.control == id && owner.part == TAB)
        });
        if tabs.close_widths.is_none() {
            self.tabs.tab_close_width_locks.remove(&id);
        }
    }

    fn tab_close_shortcut_target(
        &self,
        tree: &UiTree,
        focus: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        successors(Some(focus), |&node| tree.parent(node)).find_map(|node| {
            let owner = self.part_owner(node)?;
            let Behavior::Tabs(tabs) = &self.controls[owner.control].behavior else {
                return None;
            };
            let target = match owner.part {
                TAB | CLOSE => node,
                PANEL => {
                    let selected = tabs.selected_tab()?;
                    (selected.panel == Some(node)).then_some(selected.header)?
                }
                _ => return None,
            };
            Some((owner.control, target))
        })
    }

    pub(super) fn select_focused_tab(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let value = self.focused_tab_value(tree, id, origin)?;
        self.cancel_edit_for_changed_target(tree, id, origin.target, reason);
        self.commit_atomic_edit(
            tree,
            store,
            id,
            origin,
            EditProposal::absolute(value, EditPhase::Commit, reason),
        )
    }

    fn focused_tab_value(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<UiValue> {
        let control = &mut self.controls[id];
        if !control.writable()
            || tree.focused_for_seat(origin.seat) != Some(origin.target)
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                origin.target,
                Interaction::Edit,
            )
        {
            return None;
        }
        let pending = control.edit_key().filter(|_| control.waiting_for_receipt());
        let accepted = control.value_state.controlled_value().accepted;
        let Behavior::Tabs(tabs) = &mut control.behavior else {
            return None;
        };
        if !tabs.automatic {
            return None;
        }
        let tab = tabs.tabs.iter().find(|tab| tab.header == origin.target)?;
        if let Some(after) = pending {
            tabs.queued_activations
                .queue(tree, after, origin, tab.row_key.clone());
            return None;
        }
        let value = tab.row_key.to_value();
        (&value != accepted).then_some(value)
    }

    pub(super) fn settle_tab_activation(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        settled: EditKey,
        outcome: SettlementOutcome,
    ) {
        let Some(control) = self.controls.get_mut(settled.control()) else {
            return;
        };
        let Behavior::Tabs(tabs) = &mut control.behavior else {
            return;
        };
        let may_resume = tabs.automatic
            && matches!(
                outcome,
                SettlementOutcome::Applied { .. } | SettlementOutcome::Rejected
            );
        let activation = tabs
            .queued_activations
            .settle(tree, settled, |target, key| {
                may_resume
                    && tabs
                        .tabs
                        .iter()
                        .any(|tab| tab.header == target && &tab.row_key == key)
            });
        let fallback_waiting = tabs
            .fallback_request
            .as_ref()
            .is_some_and(|fallback| fallback.requested.is_none());
        if (activation.is_some() || fallback_waiting)
            && control.draft_phase() == Some(DraftPhase::Editing)
            && matches!(
                outcome,
                SettlementOutcome::Rejected | SettlementOutcome::Superseded
            )
        {
            self.cancel_edit(tree, settled.control(), false, ChangeReason::StepKey);
        }
        if let Some(origin) = activation {
            self.select_focused_tab(
                tree,
                store,
                settled.control(),
                origin,
                ChangeReason::StepKey,
            );
        }
    }

    pub(super) fn clear_tab_activation(&mut self, id: ControlId) {
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Tabs(tabs) = &mut control.behavior
        {
            tabs.queued_activations.clear();
        }
    }

    fn closable_tab(
        &self,
        tree: &UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
    ) -> Option<&crate::controls::tabs::Tab> {
        let Behavior::Tabs(tabs) = &self.controls[id].behavior else {
            return None;
        };
        let tab = tabs
            .tabs
            .iter()
            .find(|tab| tab.header == target || tab.close == Some(target))?;
        (tab.closable
            && ControlAdmission::Routed(surface, seat).allows(
                tree,
                tab.header,
                Interaction::Activate,
            )
            && ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate))
        .then_some(tab)
    }

    pub(super) fn request_tab_close(
        &self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let tab = self.closable_tab(tree, surface, id, target, seat)?;
        let key = tab.row_key.to_value();
        let payload = UiValue::Object(std::sync::Arc::new(
            [("key".into(), key)].into_iter().collect(),
        ));
        self.emit_control_action(
            tree,
            id,
            crate::EditOrigin {
                target,
                surface,
                seat,
                source,
            },
            "close",
            Some(payload),
        )
    }

    pub(super) fn sync_tabs(&mut self, tree: &mut UiTree, id: ControlId) {
        if self.tabs.tab_close_width_locks.contains_key(&id) {
            self.reconcile_tab_close_widths(tree, id);
        }
        let Behavior::Tabs(tabs) = &mut self.controls[id].behavior else {
            return;
        };
        let exited = std::mem::take(&mut tabs.exited_panels);
        for old in exited {
            if !old.is_live_in(tree) {
                continue;
            }
            let still_owned_here = self
                .owners
                .get(&old.node())
                .is_some_and(|owner| owner.control == id && owner.part == PANEL)
                && self.control(old.node()).is_none();
            if !still_owned_here {
                continue;
            }
            if let Some(projector) = &self.projector {
                projector.clear(tree, old.node());
            }
            tree.set_panel_presence(old, fret_core::behaviors::PanelPresence::InFlowReveal);
            tree.set_control_hidden(old.node(), false);
            tree.clear_logical_focus_item(old.node());
            tree.set_control_focus_mode(old.node(), None);
            if let Behavior::Tabs(tabs) = &mut self.controls[id].behavior
                && !tabs.retired_panel_bindings.contains(&old.node())
            {
                tabs.retired_panel_bindings.push(old.node());
            }
        }
        let control = &mut self.controls[id];
        let Behavior::Tabs(tabs) = &mut control.behavior else {
            return;
        };
        let group_disabled = tree
            .pseudo_state(control.root)
            .contains(PseudoState::DISABLED);
        let was_disabled = std::mem::replace(&mut tabs.group_disabled, group_disabled);
        let previous_panel = tabs.active_panel();
        let topology = TabTopology::new(tree, &tabs.tabs, group_disabled);
        let available = |key: &RowKey| topology.selectable(key);
        let accepted = RowKey::from_value(control.value_state.controlled_value().accepted);
        let removed = accepted
            .as_ref()
            .filter(|key| !tabs.tabs.iter().any(|tab| &tab.row_key == *key));
        if tabs
            .fallback_request
            .as_ref()
            .is_some_and(|fallback| Some(&fallback.stale) != removed)
        {
            tabs.fallback_request = None;
        }
        if let Some(key) = removed
            && tabs.fallback_request.is_none()
            && tabs.previous_order.iter().any(|tab| &tab.row_key == key)
        {
            tabs.fallback_request = Some(FallbackRequest {
                stale: key.clone(),
                order: nearby_tabs(&tabs.previous_order, key)
                    .map(|tab| tab.row_key.clone())
                    .collect(),
                requested: None,
            });
        }
        let selection = accepted
            .as_ref()
            .and_then(available)
            .or_else(|| {
                tabs.fallback_selection(
                    accepted.as_ref(),
                    removed,
                    &tabs.previous_order,
                    tabs.recent_fallback,
                    available,
                )
            })
            .or_else(|| topology.first_selectable());
        let header = selection.map(|entry| entry.header);
        let selected = selection.map(|entry| entry.row_key.clone());
        let previous = tabs.selected_key().cloned();
        let surface = tree.interaction_root(control.root);
        let repairs: smallvec::SmallVec<[_; 2]> = tree
            .focused_seats()
            .filter_map(|(seat, node)| {
                let old = tabs
                    .previous_order
                    .iter()
                    .find(|tab| tab.owns_focus(tree, node))
                    .or_else(|| tabs.tabs.iter().find(|tab| tab.owns_focus(tree, node)))?;
                let target = if available(&old.row_key).is_none() {
                    tabs.adjacent(&old.row_key, &topology)
                        .map(|tab| tab.header)
                        .or(header)
                } else if previous.as_ref() == Some(&old.row_key)
                    && previous != selected
                    && old.panel.is_some_and(|panel| within(tree, node, panel))
                {
                    header
                } else {
                    None
                }?;
                Some((seat, target))
            })
            .collect();
        tabs.set_selected(tree, selected.as_ref());
        if was_disabled
            && !group_disabled
            && let Some(panel) = tabs
                .active_panel()
                .filter(|panel| Some(*panel) == previous_panel)
        {
            sync_panel_focus(tree, panel);
        }
        for (seat, target) in repairs {
            let _ = tree.set_focus_for_seat(surface, seat, target);
        }
        if previous != selected {
            tabs.roving = tree
                .focused()
                .filter(|&node| tabs.tabs.iter().any(|tab| tab.header == node))
                .or(header);
            if let Some(key) = selected.as_ref() {
                tabs.recent.retain(|recent| recent != key);
                tabs.recent.insert(0, key.clone());
            }
        }
        tabs.recent
            .retain(|key| tabs.tabs.iter().any(|tab| &tab.row_key == key));
        let actual = selected.as_ref().map_or(UiValue::Null, RowKey::to_value);
        let request = tabs.fallback_request.as_ref().is_some_and(|fallback| {
            fallback
                .requested
                .as_ref()
                .is_none_or(|(value, _, target)| *value != actual || !target.is_live_in(tree))
        });
        let previous_request = tabs
            .fallback_request
            .as_ref()
            .and_then(|fallback| fallback.requested.as_ref().map(|(_, key, _)| *key));
        let fallback = control.initialized
            && matches!(control.port, crate::ValuePort::Local(_))
            && control.accepted != actual;
        let revision = control.revision.wrapping_add(1);
        let indicator = control.part(INDICATOR).is_some();
        if fallback {
            self.publish_value(id, actual.clone(), revision, ChangeSource::Programmatic);
        } else if request {
            if previous_request.is_some() && self.controls[id].edit_key() == previous_request {
                self.cancel_edit(tree, id, false, ChangeReason::Programmatic);
            }
            if let Some(target) = tree.occupant_id(header.unwrap_or(self.controls[id].root))
                && let Some(key) = self.propose_tabs_value(
                    tree,
                    id,
                    EditOrigin {
                        target: target.node(),
                        surface,
                        seat: SeatId::PRIMARY,
                        source: ChangeSource::Programmatic,
                    },
                    &actual,
                    ChangeReason::Programmatic,
                )
                && let Behavior::Tabs(tabs) = &mut self.controls[id].behavior
                && let Some(fallback) = &mut tabs.fallback_request
            {
                fallback.requested = Some((actual, key, target));
            }
        }
        if indicator {
            self.index.indicators.insert(id);
        } else {
            if let Behavior::Tabs(tabs) = &mut self.controls[id].behavior {
                tabs.indicator.clear(tree);
            }
            self.index.indicators.remove(&id);
            self.timed.remove(&id);
        }
        self.active.pending_bindings.insert(id);
    }

    fn propose_tabs_value(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
        value: &UiValue,
        reason: ChangeReason,
    ) -> Option<EditKey> {
        let control = &self.controls[id];
        let Behavior::Tabs(tabs) = &control.behavior else {
            return None;
        };
        if control.edit_key().is_some() {
            return None;
        }
        let writer = tabs.path_writer;
        let authority = if control.port.request_route().is_some() {
            WriterAuthority::ControlledRequest
        } else {
            writer.map_or(WriterAuthority::ReadOnly, |writer| {
                writer.authority(control.port())
            })
        };
        self.submit_queued_commit(
            tree,
            id,
            origin,
            EditProposal::absolute(value.clone(), EditPhase::Commit, reason),
            authority,
            writer.and_then(|writer| writer.vector),
        )
    }

    /// Stages a discrete commit for Data or Host to settle at the publication boundary.
    pub(super) fn submit_queued_commit(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
        proposal: EditProposal,
        authority: WriterAuthority,
        vector: Option<(PathId, VectorChannel)>,
    ) -> Option<EditKey> {
        let control = &self.controls[id];
        let route = control.port.route_for(authority)?;
        if !control.writable()
            || !control.accepts_edit(proposal.value())
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                origin.target,
                Interaction::Edit,
            )
        {
            return None;
        }
        self.cancel_edit_for_changed_target(tree, id, origin.target, proposal.reason);
        self.commit_atomic_edit_using(
            tree,
            id,
            origin,
            proposal,
            |_, _, _, _| {},
            |runtime, tree, key| {
                let control = &mut runtime.controls[id];
                let root = control.root;
                let revision = control.observed_revision;
                let value = control.draft_value()?.clone();
                let draft = control.draft.as_mut()?;
                draft.writer = Some(authority);
                let mode = draft.edit_mode(&value);
                let submitted = match route {
                    WriteRoute::LocalPath(path) | WriteRoute::HostPath(path) => {
                        let (path, channel) =
                            vector.map_or((path, None), |(base, channel)| (base, Some(channel)));
                        let needs_lease = matches!(authority, WriterAuthority::MountedLocalPath(_));
                        if needs_lease && draft.host_target.is_none() {
                            draft.address_revision = revision;
                            let baseline = draft.session.baseline().cloned().unwrap_or_default();
                            let begin = draft.proposal(
                                tree,
                                EditPhase::Begin,
                                EditMode::Absolute(baseline),
                            );
                            if tree.queue_path_proposal(
                                draft.control_occupant,
                                path,
                                channel,
                                origin.source,
                                begin,
                                false,
                            ) {
                                draft.host_target = Some((path, channel));
                            }
                        }
                        (!needs_lease || draft.host_target == Some((path, channel)))
                            && tree.queue_path_proposal(
                                draft.control_occupant,
                                path,
                                channel,
                                origin.source,
                                draft.proposal(tree, EditPhase::Commit, mode),
                                draft.host_target.is_some(),
                            )
                    }
                    _ => route.dispatch_proposal(
                        tree,
                        root,
                        fret_core::input::AuthoredEventInput::new(
                            origin.source,
                            origin.seat,
                            draft.surface,
                            TransactionId(key.tx()),
                        )
                        .with_payload(Some(value)),
                        draft.proposal(tree, EditPhase::Commit, mode),
                    ),
                };
                if !submitted {
                    return None;
                }
                runtime.mark_submitted(tree, id)
            },
        )
    }

    pub(super) fn stage_tabs_candidate<
        'candidate,
        I: Iterator<Item = ControllerCandidate<'candidate>>,
    >(
        &self,
        store: &mut DataStore,
        instance: fret_data::patch::InstanceId,
        candidate: &ControllerCandidate<'_>,
        parts: impl FnOnce() -> I,
        edits: &mut ControllerProjections<'_>,
    ) {
        let previous = candidate.previous();
        if let Some(owner) = previous.and_then(|node| self.part_owner(node))
            && owner.part == PANEL
            && self.control_owned_by(owner.control, instance)
            && matches!(&self.controls[owner.control].behavior, Behavior::Tabs(tabs)
                if tabs.lifecycle == KeepLifecycle::Destroy)
        {
            edits.children_mounted_if_unset(true);
        }
        if candidate.tag() != crate::controls::tabs::SPEC.tag {
            return;
        }
        let control = previous
            .and_then(|node| self.mount_control(instance, node))
            .and_then(|id| self.controls.get(id))
            .filter(|control| control.spec.kind == crate::ControlKind::Tabs);
        let tabs = control.and_then(|control| {
            let Behavior::Tabs(tabs) = &control.behavior else {
                return None;
            };
            Some(tabs.as_ref())
        });
        let destroy = candidate
            .property(store, "keep-lifecycle")
            .and_then(|value| value.as_str().map(|lifecycle| lifecycle == "destroy"))
            .unwrap_or_default();
        if !destroy && tabs.is_none_or(|tabs| tabs.lifecycle != KeepLifecycle::Destroy) {
            return;
        }
        let mut panels = SmallVec::<[_; 4]>::new();
        let mut headers = SmallVec::<[(RowKey, bool); 4]>::new();
        for part in parts() {
            if part.is_part(PANEL.0) {
                if candidate_tab_key(store, &part).is_some()
                    && !part.has_ancestor_part_within(candidate, PANEL.0)
                {
                    panels.push(part);
                }
            } else if destroy
                && part.is_part(TAB.0)
                && let Some(key) = candidate_tab_key(store, &part)
                && !headers.iter().any(|(seen, _)| *seen == key)
            {
                let enabled =
                    !matches!(part.property(store, "disabled"), Some(UiValue::Bool(true)))
                        && !matches!(
                            part.property(store, "aria-hidden"),
                            Some(UiValue::Bool(true))
                        )
                        && !part.property(store, "display").is_some_and(|display| {
                            matches!(display.as_str(), Some("none" | "contents"))
                        });
                headers.push((key, enabled));
            }
        }
        if !destroy {
            for panel in &panels {
                edits.children_mounted_for(panel, true);
            }
            return;
        }
        let value = candidate_tabs_value(store, candidate, control);
        let accepted = RowKey::from_value(&value);
        let available = |key: &RowKey| {
            headers
                .iter()
                .find_map(|(header, enabled)| (header == key && *enabled).then_some(header))
        };
        let recent_fallback = candidate
            .property(store, "selection-fallback")
            .is_some_and(|value| value.as_str() == Some("recent"));
        let selected = accepted
            .as_ref()
            .and_then(available)
            .or_else(|| {
                let tabs = tabs?;
                let removed = accepted
                    .as_ref()
                    .filter(|key| !headers.iter().any(|(header, _)| header == *key));
                tabs.fallback_selection(
                    accepted.as_ref(),
                    removed,
                    &tabs.tabs,
                    recent_fallback,
                    available,
                )
            })
            .or_else(|| {
                headers
                    .iter()
                    .find_map(|(key, enabled)| enabled.then_some(key))
            });
        let mut selected_panel = false;
        for panel in &panels {
            let active = !selected_panel
                && selected
                    .is_some_and(|key| candidate_tab_key(store, panel).as_ref() == Some(key));
            selected_panel |= active;
            edits.children_mounted_for(panel, active);
        }
    }

    pub(super) fn sync_tabs_mount(
        &mut self,
        mount: &fret_data::runtime::MountedBundle,
        store: &mut DataStore,
        structure_published: bool,
    ) {
        let mut pending = std::mem::take(&mut self.active.pending_bindings);
        pending.retain(|&id| {
            let Some(control) = self.controls.get_mut(id) else {
                return false;
            };
            if control.mount_instance != Some(mount.root_instance()) {
                return true;
            }
            let root = control.root;
            let trigger = control.part(TRIGGER);
            if let Behavior::Choices(choices) = &mut control.behavior {
                choices.sync_press_binding(
                    mount.active_prop(store, root, "arg"),
                    trigger.and_then(|node| mount.active_prop(store, node, "arg")),
                );
                return false;
            }
            let Behavior::Tabs(tabs) = &mut control.behavior else {
                return false;
            };
            let active = tabs.active_panel();
            for node in tabs.retired_panel_bindings.drain(..) {
                if self.owners.get(&node).is_some_and(|owner| {
                    owner.control == id && owner.part == crate::registry::PANEL
                }) {
                    mount.set_subtree_bindings(store, node, SubtreeBindings::FollowVisibility);
                }
            }
            for &panel in &tabs.managed_panels {
                let selected = Some(panel.node()) == active;
                let bindings = match tabs.lifecycle {
                    KeepLifecycle::Keep => SubtreeBindings::KeepActive,
                    KeepLifecycle::Release if !selected => SubtreeBindings::Suspend,
                    _ => SubtreeBindings::FollowVisibility,
                };
                mount.set_subtree_bindings(store, panel.node(), bindings);
            }
            !structure_published && tabs.lifecycle == KeepLifecycle::Destroy
        });
        self.active.pending_bindings = pending;
    }

    pub(super) fn sync_changed_tab_panels(
        &self,
        tree: &mut UiTree,
        delta: &MountDelta,
        spawned: &[NodeId],
    ) {
        if self.tabs.tabs_count == 0 {
            return;
        }
        let mut panels = rustc_hash::FxHashSet::default();
        for &node in spawned
            .iter()
            .chain(&delta.props_changed)
            .chain(&delta.reordered)
            .chain(&delta.dirty_parents)
        {
            for ancestor in successors(Some(node), |&node| tree.parent(node)) {
                let Some(owner) = self
                    .part_owner(ancestor)
                    .filter(|owner| owner.part == PANEL)
                else {
                    continue;
                };
                if let Behavior::Tabs(tabs) = &self.controls[owner.control].behavior
                    && tabs.active_panel() == Some(ancestor)
                {
                    panels.insert(ancestor);
                }
            }
        }
        for panel in panels {
            sync_panel_focus(tree, panel);
        }
    }

    /// Reconciles controller geometry after the caller completes layout.
    pub fn sync_layout(&mut self, tree: &mut UiTree) {
        self.sync_control_layout(tree, None);
    }

    /// Reconciles controller geometry with the text cache used for layout.
    /// Use this after text layout to include elided text in tooltip overflow checks.
    pub fn sync_layout_with_text(&mut self, tree: &mut UiTree, text: &mut TextLayoutCache) {
        self.sync_control_layout(tree, Some(text));
    }

    fn sync_control_layout(&mut self, tree: &mut UiTree, text: Option<&mut TextLayoutCache>) {
        self.sync_control_geometry(tree, text);
        self.sync_control_hover_after_layout(tree);
    }

    pub(crate) fn sync_control_geometry(
        &mut self,
        tree: &mut UiTree,
        text: Option<&mut TextLayoutCache>,
    ) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        self.sync_range_layout(tree);
        self.sync_disclosure_layout(tree);
        self.sync_toast_grid_layout(tree);
        self.sync_choice_credentials(tree);
        self.reconcile_number_step_holds(tree);
        self.reconcile_exiting_collections(tree);
        self.sync_tree_view_focus(tree);
        self.sync_tooltip_truncation(tree, text);
        super::carousel::Carousel::sync_all_tracks(self, tree);
        super::sortable::Sortable::sync_all_active_layout(self, tree);
        let active_transfers: SmallVec<[ControlId; 2]> =
            self.active.picked_transfers.iter().copied().collect();
        for id in active_transfers {
            super::slot_transfer::SlotTransfer::sync_overlay_transform(self, tree, id);
        }
        self.floating.refresh(tree);
        self.sync_overlay_anchors(tree, None);
        let locked: SmallVec<[_; 4]> = self.tabs.tab_close_width_locks.keys().copied().collect();
        for id in locked {
            if matches!(&self.controls[id].behavior, Behavior::Tabs(tabs)
                if tabs.close_widths.as_ref().is_some_and(|widths| widths.contains(tree, widths.point)))
            {
                self.reconcile_tab_close_widths(tree, id);
            } else {
                self.release_tab_close_widths(tree, id);
            }
        }
        for &id in &self.index.indicators {
            sync_indicator(&mut self.controls, &mut self.timed, tree, id);
        }
        if !self.defer_collection_reveals {
            let _ = self.sync_collection_reveals_on_layout(tree, true);
        }
    }

    pub(crate) fn sync_control_hover_after_layout(&mut self, tree: &mut UiTree) {
        if tree.pointer_hover_is_deferred() || self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        self.reconcile_rating_hover(tree);
        self.reconcile_menu_pointer_focus(tree);
        self.sync_paused_toasts(tree);
    }

    pub(super) fn refresh_tab_motion(&mut self, tree: &mut UiTree) {
        if tree.reduced_motion() {
            for &id in &self.index.indicators {
                if self.timed.contains(&id) {
                    sync_indicator(&mut self.controls, &mut self.timed, tree, id);
                }
            }
        }
    }

    pub(super) fn advance_tabs(&mut self, tree: &mut UiTree, id: ControlId, elapsed: Duration) {
        let control = &mut self.controls[id];
        let node = control.part(INDICATOR);
        let Behavior::Tabs(tabs) = &mut control.behavior else {
            return;
        };
        let Some(node) =
            node.filter(|&node| tabs.indicator.valid(tree, node) && tree.is_painted(node))
        else {
            tabs.indicator.clear(tree);
            self.timed.remove(&id);
            return;
        };
        // Only committed preferences may retire a live indicator.
        if tree.reduced_motion() {
            tabs.indicator.settle();
        } else {
            tabs.indicator.advance(elapsed);
        }
        tabs.indicator.apply_paint(tree, node);
        if !tabs.indicator.moving() {
            self.timed.remove(&id);
        }
    }
}

fn sync_indicator(
    controls: &mut slotmap::SlotMap<ControlId, ControlState>,
    timed: &mut super::timers::TimedControls,
    tree: &mut UiTree,
    id: ControlId,
) {
    let control = &mut controls[id];
    let Some(node) = control.part(INDICATOR) else {
        return;
    };
    let Behavior::Tabs(tabs) = &mut control.behavior else {
        return;
    };
    let header = tabs.selected_tab().map(|tab| tab.header);
    let valid = header
        .and_then(|header| {
            tabs.indicator
                .sync_target(tree, node, header, tabs.orientation)
        })
        .is_some();
    tree.set_control_hidden(node, !valid);
    if !valid {
        tabs.indicator.clear(tree);
    }
    tabs.indicator.apply_paint(tree, node);
    if tabs.indicator.moving() {
        if !timed.schedule_motion(tree, id, node, WakeReason::Animation) {
            tabs.indicator.settle();
            tabs.indicator.apply_paint(tree, node);
        }
    } else {
        timed.remove(&id);
    }
}

fn candidate_tab_key(store: &mut DataStore, part: &ControllerCandidate<'_>) -> Option<RowKey> {
    part.property(store, "item-key")
        .as_ref()
        .and_then(RowKey::from_value)
        .or_else(|| part.key().map(RowKey::from))
}

fn candidate_tabs_value(
    store: &mut DataStore,
    candidate: &ControllerCandidate<'_>,
    previous: Option<&ControlState>,
) -> UiValue {
    let write = candidate.write_binding("value");
    let read = candidate.read_binding("value");
    let bound = write
        .filter(|write| store.origin(write.path()) == Some(PathOrigin::Local))
        .map(|write| {
            store
                .public_value(write.path())
                .cloned()
                .unwrap_or_default()
        })
        .or_else(|| candidate.property(store, "value"));
    let local = bound.is_none();
    let authored = bound
        .or_else(|| candidate.property(store, "default-value"))
        .unwrap_or_default();
    let same_read = |port: &ReadPort| match port {
        ReadPort::Literal => read.is_none(),
        ReadPort::Binding(binding) => read == Some(*binding),
    };
    previous
        .filter(|control| match control.port() {
            ValuePort::Local(_) => local && (control.local_edited || control.observed == authored),
            ValuePort::Controlled { read, .. } | ValuePort::AuthoredControlled { read, .. } => {
                !local && write.is_none() && same_read(read) && control.observed == authored
            }
            ValuePort::TwoWay { read, write: prior } => {
                write == Some(*prior) && same_read(read) && control.observed == authored
            }
        })
        .map_or(authored, |control| control.accepted_value().clone())
}
