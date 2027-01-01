use crate::controls::ControlAdmission;
use fret_core::{SeatStamp, WakeReason, input::InputContext};

use crate::{hover::HoverEntry, runtime::within};

use super::*;

const SUBMENU_DELAY: Duration = Duration::from_millis(160);

impl Menus {
    pub(super) fn next_deadline(&self) -> Option<Duration> {
        [
            self.hover.map(|hover| hover.deadline),
            self.hover_leave.map(|leave| leave.deadline),
            self.context_hold.map(|hold| hold.deadline),
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn hover_switch_menu(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        context: InputContext<'_>,
        event: &InputEvent,
    ) {
        let surface = context.surface();
        let seat = context.seat();
        let device = context.device();
        let filter = context.hit_filter();
        let contact = event.pointer_id().map(|id| (device, id));
        if let InputEvent::PointerMove { point, .. } = *event
            && let Some(contact) = contact
            && let Some(press) = self.menus.menu_bar_presses.get_mut(&(surface, contact))
            && press.holds_capture(tree, &self.controls)
        {
            let was_armed = press.armed;
            press.armed |= press.moved(point);
            if !was_armed && press.armed {
                press.lease.clear_visual_press(tree);
            }
        }
        if matches!(
            event,
            InputEvent::Wheel { .. } | InputEvent::TrackpadScroll { .. }
        ) && self
            .menus
            .menu_pointer_focus
            .0
            .iter()
            .any(|focus| focus.on(surface, seat))
        {
            if filter.is_some() {
                tree.reconcile_pointer_hover_with_hit_filter(surface, filter);
            }
            self.reconcile_menu_pointer_focus_entries(tree, Some((surface, seat)));
        }
        if matches!(
            event,
            InputEvent::KeyDown { .. } | InputEvent::Navigate { .. } | InputEvent::TextCommit(_)
        ) {
            self.menus
                .menu_pointer_focus
                .0
                .retain(|focus| !focus.on(surface, seat));
        }
        let invalid: SmallVec<[_; 4]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&id| {
                let Behavior::Menus(menu) = &self.controls[id].behavior else {
                    return false;
                };
                let Some(pending) = menu.pending_open.get() else {
                    return false;
                };
                if !pending.is_live(tree) {
                    return true;
                }
                let Some(hover) = pending.payload.hover else {
                    return false;
                };
                if hover.surface != surface {
                    return contact == Some(hover.contact)
                        && matches!(event, InputEvent::PointerMove { .. });
                }
                match *event {
                    InputEvent::WindowFocus(false) => true,
                    InputEvent::PointerLeave { .. }
                    | InputEvent::PointerCancel { .. }
                    | InputEvent::PointerDown { .. } => contact == Some(hover.contact),
                    InputEvent::PointerMove { .. } if contact == Some(hover.contact) => {
                        !self.valid_menu_hover(tree, hover)
                            || hover.parent.is_none()
                                && tree
                                    .pointer_hit_in_for_device(surface, device, hover.contact.1)
                                    .and_then(|hit| self.menu_target(tree, hit))
                                    != Some((id, hover.target))
                    }
                    _ => false,
                }
            })
            .collect();
        for id in invalid {
            self.cancel(tree, id, true);
            self.project(tree, id);
        }
        let motion = match *event {
            InputEvent::PointerMove { id, point, .. }
                if tree.pointer_hover_eligible_for_device(device, id)
                    && (tree.pointer_capture_for_device(device, id).is_none()
                        || self.menu_bar_press(tree, surface, (device, id)).is_some()) =>
            {
                Some((id, point))
            }
            _ => None,
        };
        if matches!(
            event,
            InputEvent::PointerMove { .. }
                | InputEvent::PointerLeave { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::WindowFocus(false)
        ) {
            self.sync_menu_branch_hovers(tree, surface);
        }
        if let Some((id, point)) = motion {
            let hit = if tree.pointer_capture_for_device(device, id).is_none() {
                tree.pointer_hit_in_for_device(surface, device, id)
            } else {
                context.hit_at(tree, point)
            };
            self.update_menu_hover(tree, surface, (device, id), hit);
        } else if matches!(
            event,
            InputEvent::PointerMove { .. }
                | InputEvent::PointerDown { .. }
                | InputEvent::PointerLeave { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::WindowFocus(false)
        ) {
            self.cancel_menu_hover(tree, surface, contact, None);
            if matches!(
                event,
                InputEvent::PointerLeave { .. } | InputEvent::PointerCancel { .. }
            ) && let Some(contact) = contact
            {
                self.update_menu_hover(tree, surface, contact, None);
            }
        }
        if !matches!(
            event,
            InputEvent::PointerMove { .. }
                | InputEvent::PointerLeave { .. }
                | InputEvent::PointerCancel { .. }
                | InputEvent::WindowFocus(false)
        ) {
            return;
        }
        let hovered =
            motion.and_then(|(id, point)| self.hovered_menu_switch(tree, context, id, point));
        self.apply_hovered_menu_switch(tree, store, surface, contact, hovered, motion.is_some());
    }

    fn apply_hovered_menu_switch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        contact: Option<PointerContact>,
        mut hovered: Option<(ControlId, MenuTarget)>,
        moving: bool,
    ) {
        for id in self.active.edits.iter().copied() {
            let control = &mut self.controls[id];
            if control.waiting_for_receipt()
                && let Some(pending_key) = control
                    .draft
                    .as_ref()
                    .filter(|draft| draft.surface.root() == surface)
                    .map(|draft| draft.key)
                && let Behavior::Menus(menu) = &mut control.behavior
                && let Some((
                    key,
                    MenuClose {
                        after:
                            Some(MenuAfter::Switch {
                                target,
                                contact: Some(pending_contact),
                            }),
                        steps,
                        ..
                    },
                )) = &mut menu.completion
                && *key == pending_key
                && contact.is_none_or(|contact| *pending_contact == contact)
            {
                // Keep the close transaction and replace its continuation with the current hit.
                *target = if hovered.as_ref().is_some_and(|(previous, _)| {
                    steps.last().is_some_and(|step| *previous == step.id)
                }) {
                    hovered.take().map(|(_, switch)| switch)
                } else if target
                    .as_ref()
                    .and_then(|target| target.hover)
                    .is_some_and(|hover| {
                        let (device, pointer) = hover.contact;
                        moving
                            && contact == Some(hover.contact)
                            && tree.pointer_hovers_for_device(device, pointer, hover.target)
                            && tree.pointer_capture_for_device(device, pointer).is_none()
                    })
                {
                    target.take()
                } else {
                    None
                };
            }
        }
        if let Some((previous, switch)) = hovered {
            self.close_for_menu_switch(tree, store, previous, switch, contact);
        }
    }

    fn cancel_menu_hover(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        contact: Option<PointerContact>,
        retained: Option<(ControlId, NodeId)>,
    ) {
        let cancelled: SmallVec<[_; 4]> = self
            .timed
            .iter()
            .copied()
            .filter(|&id| {
                matches!(&self.controls[id].behavior, Behavior::Menus(menu)
                if menu.hover.is_some_and(|hover| {
                    hover.surface == surface
                        && contact.is_none_or(|contact| contact == hover.contact)
                        && retained != Some((id, hover.target))
                }))
            })
            .collect();
        for id in cancelled {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.hover = None;
            }
            self.sync_menu_deadline(tree, id);
        }
    }

    pub(in crate::runtime) fn rebase_menu_control(
        &mut self,
        id: ControlId,
        previous: Duration,
        now: Duration,
    ) {
        if !self.timed.contains(&id) {
            return;
        }
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let Behavior::Menus(menu) = &mut control.behavior else {
            return;
        };
        if let Some(hover) = &mut menu.hover {
            hover.deadline = now.saturating_add(hover.deadline.saturating_sub(previous));
        }
        if let Some(leave) = &mut menu.hover_leave {
            leave.deadline = now.saturating_add(leave.deadline.saturating_sub(previous));
        }
        if let Some(hold) = &mut menu.context_hold {
            hold.deadline = now.saturating_add(hold.deadline.saturating_sub(previous));
        }
        if let Some(deadline) = menu.next_deadline() {
            self.timed.update_deadline(id, deadline);
        }
    }

    pub(super) fn sync_menu_deadline(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let Behavior::Menus(menu) = &mut control.behavior else {
            return;
        };
        if let Some(deadline) = menu.next_deadline() {
            if !self.timed.schedule_deadline(
                tree,
                id,
                control.root,
                WakeReason::Controller,
                deadline,
            ) {
                menu.hover = None;
                menu.hover_leave = None;
                menu.branch_hovers.clear();
                if let Some(hold) = menu.context_hold.take() {
                    hold.cancel(tree);
                }
            }
        } else {
            self.timed.remove(&id);
        }
    }

    pub(super) fn current_menu_item(
        &self,
        tree: &UiTree,
        hit: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        let (id, mut target) = self.menu_target(tree, hit)?;
        let control = self.controls.get(id)?;
        let Behavior::Menus(menu) = &control.behavior else {
            return None;
        };
        if menu.checkable() || menu.kind == ControlKind::MenuItem {
            target = control.root;
        }
        let entry = if menu.popup() && self.menu_trigger(id) != Some(target)
            || menu.kind == ControlKind::MenuBar
            || control
                .parts
                .iter()
                .any(|part| part.node == target && matches!(part.owner.part, ITEM | ENTRY))
        {
            id
        } else {
            self.enclosing_menu(tree, control.root)?
        };
        (self.open_menu_content(tree, entry).is_some()
            && self.menu_contains_item(tree, entry, target))
        .then_some((entry, target))
    }

    fn update_menu_hover(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        contact: PointerContact,
        hit: Option<NodeId>,
    ) {
        let (device, pointer) = contact;
        let seat = tree.pointer_device_seat(device);
        self.menus.menu_pointer_focus.0.retain(|owner| {
            !(owner.on(surface, seat) && (hit.is_some() || owner.contact == contact))
        });
        let raw_hit = hit;
        let hit = hit.and_then(|hit| self.current_menu_item(tree, hit));
        self.cancel_menu_hover(tree, surface, Some(contact), hit);
        let Some((parent, target)) = hit else {
            return;
        };
        let child = self.open_child_menu(tree, surface, parent);
        let next = self.submenu_hover_target(tree, surface, parent, target);
        if next != child && child.is_some_and(|child| self.submenu_hover_is_held(child)) {
            return;
        }
        let protected = next.is_none()
            && child
                .and_then(|child| self.menu_trigger(child))
                .is_some_and(|anchor| {
                    anchor != target && tree.pointer_hovers_for_device(device, pointer, anchor)
                });
        if protected {
            return;
        }
        if (child.is_none() || next.is_some()) && tree.set_focus_for_seat(surface, seat, target) {
            self.menus.menu_pointer_focus.0.push(MenuPointerFocus {
                surface,
                contact,
                seat: tree.seat_stamp(seat),
                hit: raw_hit,
                focus_revision: tree.focus_revision_for_seat(seat),
            });
        }
        if next == child {
            return;
        }
        let Some(parent_layer) = self.menu_layer(tree, parent) else {
            return;
        };
        let control = &mut self.controls[parent];
        let Behavior::Menus(menu) = &mut control.behavior else {
            return;
        };
        if menu.closing || menu.hover.is_some() {
            return;
        }
        menu.hover = Some(MenuHover {
            surface,
            contact,
            target,
            identity: tree.semantics_id(target),
            parent: Some(parent_layer),
            deadline: self.timed.now(tree).saturating_add(SUBMENU_DELAY),
        });
        self.sync_menu_deadline(tree, parent);
    }

    fn sync_menu_branch_hovers(&mut self, tree: &mut UiTree, surface: NodeId) {
        let mut panels = std::mem::take(&mut self.menus.branch_hover_scratch);
        panels.clear();
        panels.extend(
            tree.surface_layers(surface)
                .filter(|layer| {
                    layer.kind == LayerKind::Menu
                        && layer.parent_layer.is_some()
                        && !tree.pseudo_state(layer.root).contains(P::EXITING)
                })
                .filter_map(|layer| {
                    self.part_owner(layer.root)
                        .map(|owner| (owner.control, layer.root))
                }),
        );
        for &(id, panel) in &panels {
            self.sync_submenu_hover(tree, id, surface, panel);
        }
        panels.clear();
        self.menus.branch_hover_scratch = panels;
    }

    pub(super) fn sync_submenu_hover(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        surface: NodeId,
        panel: NodeId,
    ) {
        let trigger = self.menu_trigger(id);
        let control = &mut self.controls[id];
        let Behavior::Menus(menu) = &mut control.behavior else {
            return;
        };
        if !menu.opening.as_ref().is_some_and(|opening| opening.hovered) || menu.closing {
            return;
        }
        let focused = tree.window_has_focus(surface);
        // A departing contact can still own the leave after Core drops its position.
        let previous = menu
            .branch_hovers
            .iter()
            .copied()
            .filter(|entry| entry.surface.node() == surface && entry.is_eligible_in(tree))
            .last();
        if !focused {
            menu.branch_hovers.clear_surface(surface);
        } else {
            let in_branch = |contact @ (device, pointer)| {
                let hit = tree.pointer_hit_in_for_device(surface, device, pointer);
                tree.opening_id(panel).is_some_and(|opening| {
                    tree.floating_hover_held(opening, contact)
                        || hit.is_some_and(|hit| tree.opening_contains(opening, hit))
                }) || hit
                    .is_some_and(|hit| trigger.is_some_and(|trigger| within(tree, hit, trigger)))
            };
            menu.branch_hovers.retain_live(tree, |entry, _| {
                entry.surface.node() == surface && in_branch(entry.contact)
            });
            for contact in tree
                .pointer_contacts_in(surface)
                .filter(|&contact| in_branch(contact))
            {
                if !menu.branch_hovers.contains(contact) {
                    menu.branch_hovers.insert(tree, surface, contact, ());
                }
            }
        }
        if menu.branch_hovers.is_hovered() || !focused {
            if menu.hover_leave.take().is_some() {
                self.sync_menu_deadline(tree, id);
            }
        } else if let Some(hover) = previous
            && menu.hover_leave.is_none()
            && let Some(opening) = self.floating.opening(tree, panel)
        {
            menu.hover_leave = Some(MenuLeave {
                hover,
                opening,
                deadline: self.timed.now(tree).saturating_add(SUBMENU_DELAY),
            });
            self.sync_menu_deadline(tree, id);
        }
    }

    fn submenu_hover_is_held(&self, id: ControlId) -> bool {
        matches!(&self.controls[id].behavior, Behavior::Menus(menu) if menu.branch_hovers.is_hovered())
    }

    pub(super) fn submenu_hover_target(
        &self,
        tree: &UiTree,
        surface: NodeId,
        parent: ControlId,
        target: NodeId,
    ) -> Option<ControlId> {
        let panel = self.open_menu_content(tree, parent)?;
        let id = self.menu_trigger_owner(tree, target)?;
        (self.controls[id].spec.kind == ControlKind::Menu
            && self.enclosing_menu(tree, self.controls[id].root) == Some(parent)
            && tree.layer_surface(panel) == Some(surface)
            && menu_scope_eligible(tree, target, panel)
            && self.menu_trigger_enabled(tree, id, target))
        .then_some(id)
    }

    pub(super) fn valid_menu_hover(&self, tree: &UiTree, hover: MenuHover) -> bool {
        let (device, pointer) = hover.contact;
        tree.semantics_id(hover.target) == hover.identity
            && tree.window_has_focus(hover.surface)
            && tree.pointer_hover_eligible_for_device(device, pointer)
            && tree.pointer_capture_for_device(device, pointer).is_none()
            && hover.parent.map_or_else(
                || {
                    ControlAdmission::Routed(hover.surface, tree.pointer_device_seat(device))
                        .allows(tree, hover.target, Interaction::Activate)
                },
                |parent| {
                    self.valid_menu_parent(tree, hover.surface, parent)
                        && tree
                            .pointer_hit_in_for_device(hover.surface, device, pointer)
                            .and_then(|hit| self.current_menu_item(tree, hit))
                            == Some((parent.id, hover.target))
                },
            )
    }

    pub(in crate::runtime) fn reconcile_menu_pointer_focus(&mut self, tree: &mut UiTree) {
        self.reconcile_popup_presses(tree);
        self.reconcile_pending_menu_opens(tree);
        self.sync_open_menus(tree, None);
        self.reconcile_menu_pointer_focus_entries(tree, None);
    }

    fn reconcile_popup_presses(&mut self, tree: &mut UiTree) {
        self.reconcile_menu_bar_presses(tree);
        self.reconcile_select_presses(tree);
    }

    fn reconcile_pending_menu_opens(&mut self, tree: &mut UiTree) {
        let stale: SmallVec<[_; 4]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&id| {
                matches!(&self.controls[id].behavior, Behavior::Menus(menu)
                if menu.pending_open.get().is_some_and(|intent| !intent.is_live(tree)))
            })
            .collect();
        for id in stale {
            self.retire_stale_edit(tree, id);
        }
    }

    fn reconcile_menu_pointer_focus_entries(
        &mut self,
        tree: &mut UiTree,
        scope: Option<(NodeId, SeatId)>,
    ) {
        let mut changed = SmallVec::<[_; 2]>::new();
        self.menus.menu_pointer_focus.0.retain(|owner| {
            if scope.is_some_and(|(surface, seat)| !owner.on(surface, seat)) {
                return true;
            }
            let (device, pointer) = owner.contact;
            if !tree.is_seat_stamp_live(owner.seat)
                || tree.pointer_device_seat(device) != owner.seat.seat
                || tree.focus_revision_for_seat(owner.seat.seat) != owner.focus_revision
                || tree.kind(owner.surface).is_none()
                || !tree.window_has_focus(owner.surface)
                || !tree.pointer_hover_eligible_for_device(device, pointer)
                || tree.pointer_capture_for_device(device, pointer).is_some()
            {
                return false;
            }
            let hit = tree.pointer_hit_in_for_device(owner.surface, device, pointer);
            if hit == owner.hit {
                return true;
            }
            changed.push((*owner, hit));
            false
        });
        for (owner, hit) in changed {
            self.update_menu_hover(tree, owner.surface, owner.contact, hit);
        }
    }

    pub(in crate::runtime) fn settle_floating_hover(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        self.reconcile_popup_presses(tree);
        self.menus
            .menu_pointer_focus
            .0
            .retain(|owner| tree.is_seat_stamp_live(owner.seat));
        let mut settled = false;
        while let Some(rest) = tree.take_rested_floating_hover() {
            settled = true;
            let (surface, contact) = (rest.surface(), rest.contact());
            if !tree
                .presentation_layer(rest.opening())
                .is_some_and(|layer| layer.kind == LayerKind::Menu)
            {
                continue;
            }
            self.sync_menu_branch_hovers(tree, surface);
            self.update_menu_hover(tree, surface, contact, rest.hit());
            let Some(hit) = rest.underlay() else {
                continue;
            };
            let seat = tree.pointer_device_seat(contact.0);
            let hovered = self
                .menu_switch_at(
                    tree,
                    (surface, seat, contact),
                    rest.opening().root().node(),
                    hit,
                )
                .filter(|(_, target)| matches!(target.scope, MenuSwitchScope::Bar(_)));
            self.apply_hovered_menu_switch(tree, store, surface, Some(contact), hovered, true);
        }
        self.reconcile_pending_layer_hover(tree, settled);
    }

    pub(in crate::runtime) fn advance_menus(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        _elapsed: Duration,
    ) {
        let now = self.timed.now(tree);
        if let Some(panel) = self.open_menu_content(tree, id)
            && let Some(surface) = tree.layer_surface(panel)
        {
            self.sync_submenu_hover(tree, id, surface, panel);
        }
        let Behavior::Menus(menu) = &mut self.controls[id].behavior else {
            return;
        };
        let hold = menu
            .context_hold
            .take_if(|hold| hold.deadline <= now || !hold.is_live(tree));
        let leave = menu.hover_leave.take_if(|leave| leave.deadline <= now);
        let hover = menu.hover.take_if(|hover| hover.deadline <= now);
        self.sync_menu_deadline(tree, id);

        if let Some(hold) = hold
            && hold.settle(tree)
        {
            self.invoke_context_menu(tree, store, hold.origin(), Some(hold.point));
            return;
        }
        if let Some(leave) = leave
            && self.open_menu_content(tree, id).is_some()
            && matches!(&self.controls[id].behavior, Behavior::Menus(menu)
                if !menu.closing && menu.branch_hovers.is_empty())
            && self.floating.opening(tree, leave.opening.root().node()) == Some(leave.opening)
            && leave.hover.is_eligible_in(tree)
        {
            self.close_menu(
                tree,
                store,
                id,
                MenuClose {
                    surface: leave.hover.surface.node(),
                    seat: leave.hover.seat.seat,
                    source: leave.hover.contact.1.source(),
                    reason: ChangeReason::Blur,
                    ..MenuClose::default()
                },
            );
        }
        let Some(hover) = hover.filter(|&hover| self.valid_menu_hover(tree, hover)) else {
            return;
        };
        let surface = hover.surface;
        let target = hover.target;
        let next = self.submenu_hover_target(tree, surface, id, target);
        let child = self.open_child_menu(tree, surface, id);
        if let Some(child) = child
            && let Some(panel) = self.open_menu_content(tree, child)
        {
            self.sync_submenu_hover(tree, child, surface, panel);
            if self.submenu_hover_is_held(child) {
                return;
            }
        }
        let seat = tree.pointer_device_seat(hover.contact.0);
        let source = hover.contact.1.source();
        if let Some(next) = next {
            let _ = self.open_menu(
                tree,
                store,
                next,
                MenuIntent {
                    surface,
                    target,
                    seat,
                    source,
                    point: None,
                    open: true,
                    completion: None,
                    hover: Some(hover),
                    focus: MenuInitialFocus::FirstEnabled,
                    instant: false,
                },
            );
        } else if let Some(child) = child
            && self.menu_trigger(child) != Some(target)
        {
            self.close_menu(
                tree,
                store,
                child,
                MenuClose {
                    surface,
                    seat,
                    source,
                    reason: ChangeReason::Blur,
                    after: Some(MenuAfter::FocusHovered(hover)),
                    ..MenuClose::default()
                },
            );
        }
    }

    fn hovered_menu_switch(
        &self,
        tree: &UiTree,
        context: InputContext<'_>,
        pointer: fret_core::PointerId,
        point: [f32; 2],
    ) -> Option<(ControlId, MenuTarget)> {
        let surface = context.surface();
        let seat = context.seat();
        let device = context.device();
        let contact = (device, pointer);
        let top = tree.surface_layers(surface).rfind(|layer| {
            layer.kind == LayerKind::Menu
                && tree.eligibility(layer.root).is_focus_eligible()
                && tree.layer_applies_at(layer.root, point)
        })?;
        // Find the top-level popup even when one of its submenus is active.
        let mut active = top;
        while let Some(parent) = active.parent_layer.and_then(|parent| {
            tree.layers()
                .paint_order_in(surface)
                .find(|layer| layer.root == parent && layer.kind == LayerKind::Menu)
        }) {
            active = parent;
        }
        if let Some(anchor) = active.anchor
            && tree
                .pointer_hit_in_for_device(surface, device, pointer)
                .is_some_and(|hit| {
                    std::iter::successors(Some(hit), |&node| tree.parent(node))
                        .any(|node| node == anchor)
                })
        {
            return None;
        }
        if self
            .menus
            .menu_bar_presses
            .get(&(surface, contact))
            .is_some_and(|press| {
                press.bar.is_some() && !press.armed && press.holds_capture(tree, &self.controls)
            })
        {
            return None;
        }
        let hit = tree.menu_bar_hit_test_in(context, top.root, pointer, point)?;
        self.menu_switch_at(tree, (surface, seat, contact), active.root, hit)
    }

    fn menu_switch_at(
        &self,
        tree: &UiTree,
        (surface, seat, contact): (NodeId, SeatId, PointerContact),
        active: NodeId,
        hit: NodeId,
    ) -> Option<(ControlId, MenuTarget)> {
        let previous = self.part_owner(active)?.control;
        let (device, pointer) = contact;
        let (next, trigger) = self.menu_target(tree, hit)?;
        if previous == next
            || self.menu_trigger(next) != Some(trigger)
            || !tree.eligibility(trigger).is_focus_eligible()
            || !self.menu_trigger_enabled(tree, next, trigger)
            || !self.controls[next].writable()
            || self.controls[next].secret
        {
            return None;
        }
        let scope = if let Some(bar) = self.enclosing_menu(tree, self.controls[next].root)
            && self.controls[bar].spec.kind == ControlKind::MenuBar
            && self.menu_contains_item(tree, bar, trigger)
            && self.enclosing_menu(tree, self.controls[previous].root) == Some(bar)
        {
            MenuSwitchScope::Bar(bar)
        } else if self.same_menu_group(tree, previous, next) {
            MenuSwitchScope::Group { previous, next }
        } else {
            return None;
        };
        Some((
            previous,
            MenuTarget {
                scope,
                trigger,
                trigger_identity: tree.semantics_id(trigger),
                surface,
                seat,
                source: contact.1.source(),
                hover: tree
                    .pointer_capture_for_device(device, pointer)
                    .is_none()
                    .then(|| MenuHover {
                        surface,
                        contact,
                        target: trigger,
                        identity: tree.semantics_id(trigger),
                        parent: None,
                        deadline: self.timed.now(tree),
                    }),
                focus: MenuInitialFocus::FirstEnabled,
                point: None,
            },
        ))
    }

    pub(super) fn same_menu_group(
        &self,
        tree: &UiTree,
        previous: ControlId,
        next: ControlId,
    ) -> bool {
        let (Some(previous), Some(next)) = (self.controls.get(previous), self.controls.get(next))
        else {
            return false;
        };
        let (Behavior::Menus(active), Behavior::Menus(candidate)) =
            (&previous.behavior, &next.behavior)
        else {
            return false;
        };
        active.popup()
            && candidate.popup()
            && !active.group.is_empty()
            && active.group == candidate.group
            && tree.parent(previous.root) == tree.parent(next.root)
            && self.enclosing_menu(tree, previous.root).is_none()
    }

    pub(super) fn cancel_blurred_menu_intents(&mut self, tree: &mut UiTree, surface: NodeId) {
        let pending: SmallVec<[_; 4]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&id| {
                let control = &self.controls[id];
                matches!(&control.behavior, Behavior::Menus(menu)
                if menu.pending_open.get().is_some_and(|pending| pending.is_on_surface(surface)))
                    && control.draft.as_ref().is_some_and(|draft| {
                        matches!(
                            draft.source,
                            ChangeSource::Mouse
                                | ChangeSource::Touch
                                | ChangeSource::Pen
                                | ChangeSource::Ray3D
                        )
                    })
            })
            .collect();
        for id in pending {
            self.cancel(tree, id, true);
            self.project(tree, id);
        }
        let passive: SmallVec<[_; 4]> = tree
            .surface_layers(surface)
            .filter(|layer| layer.kind == LayerKind::Menu && !layer.occlude)
            .filter_map(|layer| self.part_owner(layer.root).map(|owner| owner.control))
            .collect();
        for id in passive {
            if let Behavior::Menus(menu) = &mut self.controls[id].behavior {
                menu.detached = true;
                self.project(tree, id);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MenuHover {
    pub(super) surface: NodeId,
    pub(super) contact: PointerContact,
    pub(super) target: NodeId,
    identity: u64,
    pub(super) parent: Option<MenuLayer>,
    deadline: Duration,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MenuLeave {
    hover: HoverEntry<()>,
    opening: fret_core::behaviors::OpeningId,
    deadline: Duration,
}

#[derive(Default, Debug)]
pub(in crate::runtime) struct MenuPointerFocusTable(SmallVec<[MenuPointerFocus; 2]>);

impl MenuPointerFocusTable {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn cleanup_surface(&mut self, surface: NodeId) {
        self.0.retain(|focus| focus.surface != surface);
    }

    pub(super) fn retire_control(&mut self, control: &ControlState) {
        self.0.retain(|focus| {
            focus.hit.is_none_or(|hit| {
                hit != control.root && !control.parts.iter().any(|part| part.node == hit)
            })
        });
    }
}

#[derive(Clone, Copy, Debug)]
struct MenuPointerFocus {
    surface: NodeId,
    contact: PointerContact,
    seat: SeatStamp,
    hit: Option<NodeId>,
    focus_revision: u64,
}

impl MenuPointerFocus {
    fn on(self, surface: NodeId, seat: SeatId) -> bool {
        self.surface == surface && self.seat.seat == seat
    }
}

pub(super) fn menu_scope_eligible(tree: &UiTree, target: NodeId, scope: NodeId) -> bool {
    for node in std::iter::successors(Some(target), |&node| tree.parent(node)) {
        let eligible = if node != target && node != scope && is_display_contents(tree, node) {
            tree.eligibility(node).is_painted()
                && !tree.pseudo_state(node).contains(P::EXITING)
                && !tree
                    .semantic_flags(node)
                    .contains(fret_core::semantics::SemanticsFlags::HIDDEN)
        } else {
            tree.eligibility(node).is_focus_eligible()
        };
        if !eligible {
            return false;
        }
        if node == scope {
            return true;
        }
    }
    false
}
