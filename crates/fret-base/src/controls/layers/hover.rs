use crate::controls::ControlAdmission;
use fret_core::{
    SeatStamp, WakeReason,
    text::{TextLayoutCache, TextOverflow, WhiteSpace},
};

use crate::{
    EditKey,
    hover::{HoverEntry, HoverTracker},
    overlay::AnchorSource,
    runtime::timers::TimedControls,
};

use super::{
    projection::{SubtreeVisit, find_in_subtree},
    *,
};

pub(super) const PATIENT_CLICK: Duration = Duration::from_millis(500);

const HOVER_JITTER: f32 = 5.0;

#[derive(Debug, Clone, Copy, Default)]
struct LayerHoverMeta {
    origin: [f32; 2],
    dwell: Option<Duration>,
    on_trigger: bool,
    on_content: bool,
}

#[derive(Debug, Default)]
pub(super) struct Hover {
    pointers: HoverTracker<LayerHoverMeta>,
    pub(super) lock: TooltipLock,
    pub(super) progress: f32,
    pub(super) focus: Option<SeatStamp>,
    pub(super) suppressed_focus: Option<(SeatStamp, u64)>,
    pub(super) warm_open: bool,
    pub(super) instant_close: bool,
    pub(super) pending_instant_close_key: Option<EditKey>,
    pub(super) pending_delegated_instant_close: bool,
    pub(super) waiting_for_group: bool,
    pub(super) waiting_for_parent_lock: bool,
    pub(super) waiting_for_sibling: bool,
    pub(super) patient_after: Option<Duration>,
    pub(super) automatic: bool,
    pub(super) suppressed: bool,
    pub(super) close_attempted: bool,
    pub(super) close_deadline: Option<Duration>,
    pub(super) unavailable_close: bool,
    pub(super) pending_drive: bool,
}

impl Hover {
    pub(super) fn hovering(&self, seat: SeatStamp, interactive: bool) -> bool {
        self.pointers.iter().any(|entry| {
            entry.seat == seat
                && (entry.metadata.on_trigger || interactive && entry.metadata.on_content)
        })
    }

    pub(super) fn clear_instant_close(&mut self) {
        self.instant_close = false;
        self.pending_instant_close_key = None;
        self.pending_delegated_instant_close = false;
    }

    pub(super) fn interested(&self) -> bool {
        self.focus.is_some() || !self.pointers.is_empty()
    }

    pub(super) fn clear_dwell(&mut self) {
        for entry in self.pointers.iter_mut() {
            entry.metadata.dwell = None;
        }
    }

    pub(super) fn has_dwell(&self) -> bool {
        self.dwell().is_some()
    }

    fn dwell(&self) -> Option<Duration> {
        self.pointers
            .iter()
            .filter_map(|entry| entry.metadata.dwell)
            .min()
    }

    pub(super) fn sample(&mut self, tree: &UiTree, surface: NodeId) {
        self.prune_focus(tree, surface);
        self.retain_eligible_pointers(tree, surface, |_| true);
    }

    pub(super) fn clear_close_timing(&mut self) {
        self.close_deadline = None;
    }

    pub(super) fn lose_trigger(&mut self) {
        self.lock = TooltipLock::default();
        self.pointers = HoverTracker::default();
        self.focus = None;
        self.suppressed_focus = None;
        self.suppressed = false;
        self.waiting_for_parent_lock = false;
        self.waiting_for_sibling = false;
        self.clear_close_timing();
        if self.automatic && !self.unavailable_close {
            self.unavailable_close = true;
            self.close_attempted = false;
        }
    }

    fn retain_eligible_pointers(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        mut retain: impl FnMut(&mut HoverEntry<LayerHoverMeta>) -> bool,
    ) -> bool {
        self.pointers.retain_mut(|entry| {
            entry.surface.node() == surface && entry.is_eligible_in(tree) && retain(entry)
        })
    }

    fn prune_focus(&mut self, tree: &UiTree, surface: NodeId) -> bool {
        self.suppressed_focus = self
            .suppressed_focus
            .filter(|&(stamp, _)| tree.is_seat_stamp_live(stamp));
        self.focus
            .take_if(|stamp| !tree.is_seat_stamp_live(*stamp) || !tree.window_has_focus(surface))
            .is_some()
    }

    fn prune_stale_interest(&mut self, tree: &UiTree, surface: NodeId) -> bool {
        let focus_changed = self.prune_focus(tree, surface);
        let pointer_changed = self.retain_eligible_pointers(tree, surface, |_| true);
        focus_changed || pointer_changed
    }

    pub(super) fn reconcile_interest(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        trigger: NodeId,
        content: NodeId,
        passthrough: bool,
    ) -> bool {
        let mut changed = self.prune_focus(tree, surface);
        let removed = self.retain_eligible_pointers(tree, surface, |entry| {
            let (device, id) = entry.contact;
            let pointer = entry.metadata;
            let hit = tree.pointer_hit_in_for_device(surface, device, id);
            let opening = tree.opening_id(content);
            let corridor =
                opening.is_some_and(|opening| tree.floating_hover_held(opening, entry.contact));
            let on_trigger = !corridor
                && hit.is_some_and(|hit| within(tree, hit, trigger))
                && ControlAdmission::Routed(surface, entry.seat.seat).allows(
                    tree,
                    trigger,
                    Interaction::Pointer,
                );
            let on_content = opening.is_some_and(|opening| {
                hit.is_some_and(|hit| tree.opening_contains(opening, hit))
                    || passthrough
                        && pointer.on_content
                        && entry.live_position(tree).is_some_and(|point| {
                            tree.visual_bounds(content)
                                .is_some_and(|bounds| bounds.contains(point[0], point[1]))
                        })
            });
            changed |= (pointer.on_trigger, pointer.on_content) != (on_trigger, on_content);
            if !on_trigger {
                entry.metadata.dwell = None;
            }
            entry.metadata.on_trigger = on_trigger;
            entry.metadata.on_content = on_content;
            on_trigger || on_content || corridor
        });
        changed || removed
    }

    pub(super) fn update_pointer(
        &mut self,
        input: &RoutedInput<'_>,
        (trigger, content): (NodeId, NodeId),
        nearest: bool,
        passthrough: bool,
        (now, delay): (Duration, Duration),
    ) {
        let device = input.pointer_device;
        let (id, point) = match *input.event {
            InputEvent::PointerMove { id, point, .. } => (id, point),
            InputEvent::PointerLeave { id } | InputEvent::PointerCancel { id } => {
                self.pointers.remove((device, id));
                return;
            }
            InputEvent::WindowFocus(false) => {
                self.pointers.clear_surface(input.surface);
                return;
            }
            _ => return,
        };
        let contact = (device, id);
        if !input.tree.window_has_focus(input.surface)
            || !input.tree.pointer_hover_eligible_for_device(device, id)
        {
            self.pointers.remove(contact);
            return;
        }
        if !point.into_iter().all(f32::is_finite) {
            return;
        }
        let seat = input.tree.pointer_device_seat(device);
        let opening = input.tree.opening_id(content);
        let corridor =
            opening.is_some_and(|opening| input.tree.floating_hover_held(opening, contact));
        let on_trigger = nearest
            && !corridor
            && input
                .target
                .is_some_and(|hit| within(input.tree, hit, trigger))
            && ControlAdmission::Routed(input.surface, seat).allows(
                input.tree,
                trigger,
                Interaction::Pointer,
            );
        let on_content = opening.is_some_and(|opening| {
            input
                .target
                .is_some_and(|hit| input.tree.opening_contains(opening, hit))
                || passthrough
                    && input
                        .tree
                        .visual_bounds(content)
                        .is_some_and(|bounds| bounds.contains(point[0], point[1]))
        });
        let previous = self.pointers.get(contact).map(|entry| entry.metadata);
        // Dwell and cursor following prefer the most recent contact.
        self.pointers.remove(contact);
        let stable = previous.filter(|pointer| {
            pointer.on_trigger
                && (point[0] - pointer.origin[0]).hypot(point[1] - pointer.origin[1])
                    <= HOVER_JITTER
        });
        if on_trigger || on_content || corridor {
            let dwell = if on_trigger && opening.is_none() && !self.suppressed {
                stable.map_or(Some(now.saturating_add(delay)), |pointer| pointer.dwell)
            } else {
                None
            };
            self.pointers
                .upsert_entry(input.tree, input.surface, contact, || LayerHoverMeta {
                    on_trigger,
                    on_content,
                    dwell,
                    origin: stable.map_or(point, |pointer| pointer.origin),
                });
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Truncation {
    measured: Option<TruncationSample>,
}

#[derive(Debug, Clone, Copy)]
struct TruncationSample {
    trigger: OccupantId,
    revision: u64,
    overflows: Option<bool>,
}

pub(super) fn nanos(time: Duration) -> u64 {
    time.as_nanos().try_into().unwrap_or(u64::MAX)
}

impl Layers {
    pub(in crate::runtime) fn hover_kind(&self) -> bool {
        matches!(self.kind, ControlKind::Tooltip | ControlKind::HoverCard)
    }

    pub(super) fn cursor_anchor(&self) -> Option<AnchorSource> {
        if !self.follow_cursor {
            return None;
        }
        let (device, pointer) = self
            .hover
            .pointers
            .iter()
            .filter(|entry| entry.metadata.on_trigger)
            .last()?
            .contact;
        Some(AnchorSource::Pointer { device, pointer })
    }

    pub(in crate::runtime) fn rebase_deadlines(&mut self, old: Duration, now: Duration) {
        let hover = &mut self.hover;
        hover.lock.rebase(nanos(old), nanos(now));
        let rebase = |deadline: Duration| now.saturating_add(deadline.saturating_sub(old));
        hover.patient_after = hover
            .patient_after
            .filter(|&deadline| deadline > old)
            .map(rebase);
        hover.close_deadline = hover.close_deadline.map(rebase);
        for entry in hover.pointers.iter_mut() {
            entry.metadata.dwell = entry.metadata.dwell.map(rebase);
        }
    }

    pub(super) fn schedule_hover(
        &self,
        timed: &mut TimedControls,
        tree: &UiTree,
        id: ControlId,
        owner: NodeId,
        now: Duration,
        draft_busy: bool,
    ) {
        let hover = &self.hover;
        if hover.lock.deadline_ns().is_some() {
            timed.schedule_motion(tree, id, owner, WakeReason::Tooltip);
            return;
        }
        let blocked =
            hover.waiting_for_group || hover.waiting_for_parent_lock || hover.waiting_for_sibling;
        let waiting_to_open = !self.requested_open && !draft_busy && !hover.suppressed && !blocked;
        let deadline = [
            self.hover_close_ready(tree, draft_busy)
                .then(|| hover.close_deadline.unwrap_or(now)),
            (hover.pending_drive && !blocked).then_some(now),
            hover.dwell().filter(|_| waiting_to_open),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(deadline) = deadline {
            timed.schedule_deadline(tree, id, owner, WakeReason::Tooltip, deadline);
        } else {
            timed.remove(&id);
        }
    }

    fn hover_close_ready(&self, tree: &UiTree, draft_busy: bool) -> bool {
        self.hover.automatic
            && !self.hover.lock.locked()
            && self.requested_open
            && !draft_busy
            && !self.hover.close_attempted
            && !self.hover.interested()
            && self
                .content
                .is_some_and(|content| !tree.layers().active_descendant_lock(content))
            && (self.hover.unavailable_close
                || self.presented(tree)
                || self.truncation_allows_presentation(
                    tree,
                    self.trigger.or(self.anchor).map(|id| id.node()),
                ) == Some(false))
    }

    pub(super) fn reconcile_hover_close_deadline(
        &mut self,
        tree: &UiTree,
        now: Duration,
        draft_busy: bool,
    ) {
        if self.hover.interested() {
            self.hover.close_attempted = false;
        }
        if !self.hover.unavailable_close
            && !self.close_delay.is_zero()
            && self.hover_close_ready(tree, draft_busy)
        {
            self.hover
                .close_deadline
                .get_or_insert_with(|| now.saturating_add(self.close_delay));
        } else {
            self.hover.close_deadline = None;
        }
    }

    fn truncation_overflows(
        &self,
        tree: &UiTree,
        trigger: NodeId,
        mut text: Option<&mut TextLayoutCache>,
    ) -> Option<bool> {
        if !Self::is_display_contents(tree, trigger) {
            return trigger_overflows(tree, trigger, text);
        }
        let mut needs_text = false;
        let wrapped = self
            .find_wrapped_trigger(tree, Some(trigger))
            .filter(|wrapped| Self::is_laid_out_node(tree, wrapped.node()));
        if let Some(wrapped) = wrapped {
            match trigger_overflows(tree, wrapped.node(), text.as_deref_mut()) {
                Some(true) => return Some(true),
                None => needs_text = true,
                Some(false) => {}
            }
        }
        let found = find_in_subtree(tree, trigger, |node| {
            if tree.layers().is_layer_root(node)
                || !tree.is_available(node)
                || !tree.eligibility(node).is_painted()
            {
                return SubtreeVisit::SkipChildren;
            }
            if wrapped.is_some_and(|w| w.node() == node) {
                return SubtreeVisit::SkipChildren;
            }
            if node_oversize(tree, node) {
                return SubtreeVisit::Found(true);
            }
            if tree.text_content(node).is_some() {
                match text_node_overflows(tree, node, text.as_deref_mut()) {
                    Some(true) => return SubtreeVisit::Found(true),
                    None => needs_text = true,
                    Some(false) => {}
                }
            }
            SubtreeVisit::Descend
        });
        if found == Some(true) {
            Some(true)
        } else if needs_text {
            None
        } else {
            Some(false)
        }
    }

    pub(super) fn truncation_allows_presentation(
        &self,
        tree: &UiTree,
        trigger: Option<NodeId>,
    ) -> Option<bool> {
        let Some(truncation) = &self.truncation else {
            return Some(true);
        };
        let Some(trigger) = trigger.and_then(|node| tree.occupant_id(node)) else {
            return Some(false);
        };
        truncation
            .measured
            .filter(|sample| {
                sample.trigger == trigger && sample.revision == tree.settled_layout_revision()
            })
            .map_or_else(
                || self.truncation_overflows(tree, trigger.node(), None),
                |sample| sample.overflows,
            )
    }
}

impl BaseRuntime {
    /// Sets the lock dwell for a mounted tooltip or hover card. A zero duration
    /// locks on open. Passing None restores ordinary hover dismissal. Reconfiguring
    /// the controller from authored properties replaces this setting.
    pub fn set_hover_lock_delay(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        delay: Option<Duration>,
    ) -> bool {
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &mut control.behavior else {
            return false;
        };
        if !layers.hover_kind() {
            return false;
        }
        let was_locked = layers.hover.lock.locked();
        layers.set_lock_delay(delay);
        self.project(tree, id);
        if !was_locked
            && let Some(control) = self.controls.get(id)
            && let Behavior::Layers(layers) = &control.behavior
            && layers.hover.lock.locked()
            && let Some(parent_content) = control.part(CONTENT)
        {
            let surface = self.floating.surface(tree, control.root, layers.content);
            self.wake_hover_children_for_locked_parent(tree, None, surface, parent_content);
        }
        true
    }

    pub(in crate::runtime) fn rebase_layer_control(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        old: Duration,
        now: Duration,
    ) {
        let timed = self.timed.contains(&id);
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let draft_busy = hover_draft_busy(control);
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        if let Some(swipe) = &mut layers.swipe {
            swipe.rebase_sample(old, now);
        }
        if !layers.hover_kind() {
            return;
        }
        if !timed {
            layers.rebase_deadlines(old, now);
            return;
        }
        layers.hover.prune_stale_interest(
            tree,
            self.floating.surface(tree, control.root, layers.content),
        );
        layers.rebase_deadlines(old, now);
        layers.schedule_hover(&mut self.timed, tree, id, control.root, now, draft_busy);
    }

    pub(in crate::runtime) fn reconcile_pending_layer_hover(
        &mut self,
        tree: &mut UiTree,
        settled: bool,
    ) {
        let refresh_geometry = settled || tree.has_pending_pointer_hover();
        if !self.index.anchored_overlays.is_empty() || !self.floating.collections.is_empty() {
            tree.reconcile_active_pointer_hover();
        }
        self.sync_layer_hover_interest(tree, None, refresh_geometry);
    }

    pub(super) fn sync_layer_hover_interest(
        &mut self,
        tree: &mut UiTree,
        surface: Option<NodeId>,
        refresh_geometry: bool,
    ) {
        let mut candidates = std::mem::take(&mut self.scratch.hover_sync);
        candidates.clear();
        candidates.extend(self.index.anchored_overlays.iter().copied());
        for (_, focused) in tree.focused_seats() {
            for ancestor in std::iter::successors(Some(focused), |&node| tree.parent(node)) {
                let owners = self
                    .part_owner(ancestor)
                    .filter(|owner| matches!(owner.part, TRIGGER | CONTENT))
                    .map(|owner| owner.control)
                    .into_iter()
                    .chain(self.part_decorators(ancestor).iter().copied());
                for id in owners {
                    if !candidates.contains(&id)
                        && self.controls.get(id).is_some_and(|control| {
                            matches!(&control.behavior, Behavior::Layers(layers) if layers.hover_kind())
                        })
                    {
                        candidates.push(id);
                    }
                }
            }
        }
        for &id in &candidates {
            let group_ready = self.controls.get(id).is_some_and(|control| {
                matches!(&control.behavior, Behavior::Layers(layers)
                    if layers.hover.waiting_for_group
                        && self.tooltip_group_peers(tree, self.floating.surface(tree, control.root, layers.content), id).is_empty())
            });
            let (parent_lock_ready, sibling_ready) =
                self.controls.get(id).map_or((false, false), |control| {
                    let Behavior::Layers(layers) = &control.behavior else {
                        return (false, false);
                    };
                    if !layers.hover.waiting_for_parent_lock && !layers.hover.waiting_for_sibling {
                        return (false, false);
                    }
                    let owner = self.floating.surface(tree, control.root, layers.content);
                    let parent = control
                        .part(TRIGGER)
                        .and_then(|trigger| tree.containing_opening(owner, trigger))
                        .map(|opening| opening.root().node());
                    let lock_ready = layers.hover.waiting_for_parent_lock
                        && parent.is_none_or(|parent| {
                            self.part_owner(parent).is_none_or(|parent_owner| {
                                !matches!(
                                    &self.controls[parent_owner.control].behavior,
                                    Behavior::Layers(parent_layers)
                                        if parent_layers.hover_kind()
                                            && parent_layers.lock_delay.is_some()
                                            && !parent_layers.hover.lock.locked()
                                )
                            })
                        });
                    let sib_ready = layers.hover.waiting_for_sibling
                        && parent.is_none_or(|parent| {
                            self.live_nested_sibling(tree, owner, parent, id).is_none()
                        });
                    (lock_ready, sib_ready)
                });
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let parts = control.part(TRIGGER).zip(control.part(CONTENT));
            let draft_busy = hover_draft_busy(control);
            let Behavior::Layers(layers) = &mut control.behavior else {
                continue;
            };
            if !layers.hover_kind() {
                continue;
            }
            let owner = self.floating.surface(tree, control.root, layers.content);
            if surface.is_some_and(|surface| surface != owner) {
                continue;
            }
            let presented = layers.presented(tree);
            let next_focus = parts.and_then(|(trigger, content)| {
                hover_focus(
                    tree,
                    owner,
                    trigger,
                    content,
                    layers.interactive && presented,
                    layers.hover.suppressed_focus,
                )
            });
            let focus_changed = layers.hover.focus != next_focus;
            if focus_changed {
                layers.hover.focus = next_focus;
            }
            if !(focus_changed
                || layers.hover.interested()
                || layers.hover.suppressed
                || layers.hover.suppressed_focus.is_some()
                || layers.hover.waiting_for_parent_lock
                || layers.hover.waiting_for_sibling
                || refresh_geometry && layers.requested_open)
            {
                continue;
            }
            let mut changed = if let Some((trigger, content)) = parts.filter(|_| refresh_geometry) {
                layers
                    .hover
                    .reconcile_interest(tree, owner, trigger, content, !layers.interactive)
            } else {
                // A seat can retire while hover is parked and the hit tests are current.
                layers.hover.prune_stale_interest(tree, owner)
            };
            if !layers.hover.interested() {
                if layers.hover.suppressed {
                    layers.hover.suppressed = false;
                    changed = true;
                }
                if layers.hover.waiting_for_parent_lock || layers.hover.waiting_for_sibling {
                    layers.hover.waiting_for_parent_lock = false;
                    layers.hover.waiting_for_sibling = false;
                    changed = true;
                }
            }
            if parent_lock_ready {
                layers.hover.waiting_for_parent_lock = false;
            }
            if sibling_ready {
                layers.hover.waiting_for_sibling = false;
            }
            let now = self.timed.now(tree);
            if !layers.close_delay.is_zero() {
                layers.reconcile_hover_close_deadline(tree, now, draft_busy);
            }
            if group_ready
                || parent_lock_ready
                || sibling_ready
                || focus_changed && (!layers.requested_open || layers.close_delay.is_zero())
            {
                layers.hover.pending_drive = true;
                self.timed
                    .schedule_deadline(tree, id, control.root, WakeReason::Tooltip, now);
            } else if focus_changed || changed || refresh_geometry && layers.requested_open {
                layers.schedule_hover(&mut self.timed, tree, id, control.root, now, draft_busy);
            }
        }
        candidates.clear();
        if self.scratch.hover_sync.capacity() < candidates.capacity() {
            self.scratch.hover_sync = candidates;
        }
    }

    pub(in crate::runtime) fn sync_tooltip_truncation(
        &mut self,
        tree: &mut UiTree,
        mut text: Option<&mut TextLayoutCache>,
    ) {
        let revision = tree.settled_layout_revision();
        let mut pending = SmallVec::<[_; 4]>::new();
        for &id in &self.index.anchored_overlays {
            let control = &self.controls[id];
            let Behavior::Layers(layers) = &control.behavior else {
                continue;
            };
            let Some(truncation) = &layers.truncation else {
                continue;
            };
            let Some(trigger) = control
                .part(TRIGGER)
                .and_then(|node| tree.occupant_id(node))
            else {
                continue;
            };
            if truncation.measured.is_none_or(|sample| {
                sample.revision != revision
                    || sample.trigger != trigger
                    || (sample.overflows.is_none() && text.is_some())
            }) {
                pending.push((id, trigger));
            }
        }
        for (id, trigger) in pending {
            // Projecting an earlier tooltip can publish new placement metrics.
            let revision = tree.settled_layout_revision();
            let control = &mut self.controls[id];
            let Behavior::Layers(layers) = &mut control.behavior else {
                continue;
            };
            if layers.truncation.is_none() {
                continue;
            }
            let overflows = layers.truncation_overflows(tree, trigger.node(), text.as_deref_mut());
            let Some(truncation) = &mut layers.truncation else {
                continue;
            };
            let previous = truncation.measured.replace(TruncationSample {
                trigger,
                revision,
                overflows,
            });
            let Some(overflows) = overflows else { continue };
            let changed = previous.is_none_or(|sample| {
                sample.trigger != trigger || sample.overflows != Some(overflows)
            });
            let waiting = if layers.requested_open {
                !layers.presented(tree)
            } else {
                layers.hover.interested() && layers.hover.dwell().is_none()
            };
            if !(changed || overflows && waiting) {
                continue;
            }
            self.project(tree, id);
            let control = &mut self.controls[id];
            let draft_busy = hover_draft_busy(control);
            let (Some(trigger), Some(content)) = (control.part(TRIGGER), control.part(CONTENT))
            else {
                continue;
            };
            let Behavior::Layers(layers) = &mut control.behavior else {
                continue;
            };
            if layers.requested_open || !overflows {
                continue;
            }
            let surface = self.floating.surface(tree, control.root, layers.content);
            let hover = &mut layers.hover;
            hover.reconcile_interest(tree, surface, trigger, content, !layers.interactive);
            let now = self.timed.now(tree);
            for entry in hover.pointers.iter_mut() {
                let pointer = &mut entry.metadata;
                if pointer.on_trigger && pointer.dwell.is_none() {
                    pointer.dwell = Some(now.saturating_add(layers.delay));
                }
            }
            if hover.focus.is_some() && !hover.suppressed && !hover.automatic {
                hover.pending_drive = true;
                self.timed
                    .schedule_deadline(tree, id, control.root, WakeReason::Tooltip, now);
            } else {
                layers.schedule_hover(&mut self.timed, tree, id, control.root, now, draft_busy);
            }
        }
    }

    pub(super) fn nearest_tooltip(&self, tree: &UiTree, target: NodeId) -> Option<ControlId> {
        std::iter::successors(Some(target), |&node| tree.parent(node)).find_map(|node| {
            self.part_owner(node)
                .filter(|owner| owner.part == TRIGGER)
                .map(|owner| owner.control)
                .into_iter()
                .chain(self.part_decorators(node).iter().copied())
                .find(|&id| self.controls[id].spec.kind == ControlKind::Tooltip)
        })
    }

    pub(in crate::runtime) fn settle_unavailable_hover(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) {
        let control = &self.controls[id];
        if let Behavior::Layers(layers) = &control.behavior
            && layers.hover.unavailable_close
            && layers.hover_close_ready(tree, hover_draft_busy(control))
        {
            self.drive_hover(
                tree,
                store,
                id,
                self.floating.surface(tree, control.root, layers.content),
            );
        }
    }

    pub(super) fn drive_hover(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        surface: NodeId,
    ) {
        let now = self.timed.now(tree);
        let control = &self.controls[id];
        let Behavior::Layers(layers) = &control.behavior else {
            return;
        };
        let was_locked = layers.hover.lock.locked();
        let root = control.root;
        let sibling_blocked = self
            .tooltip_shared_anchor(tree, id)
            .is_some_and(|anchor| self.anchor_has_open_popover(tree, anchor));
        let focus = layers.hover.focus.filter(|stamp| {
            layers.kind != ControlKind::Tooltip
                || tree
                    .focused_for_seat(stamp.seat)
                    .is_some_and(|node| self.nearest_tooltip(tree, node) == Some(id))
        });
        let interested = layers.hover.interested()
            || control
                .part(CONTENT)
                .is_some_and(|content| tree.layers().active_descendant_lock(content));
        let warming = !layers.skip_delay.is_zero()
            && (self.floating.hover_is_warm(
                tree,
                (surface, root),
                layers.kind,
                &layers.warm_group,
                self.timed.hover_elapsed(tree),
            ) || tree.layers().paint_order_in(surface).any(|layer| {
                self.part_owner(layer.root).is_some_and(|owner| {
                    self.same_hover_group(tree, id, owner.control)
                        && matches!(&self.controls[owner.control].behavior,
                            Behavior::Layers(peer) if peer.presented(tree)
                                || (tree.pseudo_state(layer.root).contains(P::EXITING)
                                    && tree.animation_running(layer.root)))
                })
            }));
        let target = control.part(TRIGGER);
        let content = control.part(CONTENT);
        let pointer = layers
            .hover
            .pointers
            .iter()
            .filter(|entry| {
                let pointer = &entry.metadata;
                pointer.on_trigger
                    && (warming || pointer.dwell.is_some_and(|deadline| deadline <= now))
            })
            .last();
        let warm_open = layers.kind == ControlKind::Tooltip
            && focus.is_none()
            && warming
            && pointer
                .and_then(|entry| entry.metadata.dwell)
                .is_some_and(|deadline| deadline > now);
        let ready = focus.is_some() || pointer.is_some();
        let permitted = layers.truncation_allows_presentation(tree, target) == Some(true);
        let draft_busy = hover_draft_busy(control);
        let request_open = interested
            && ready
            && permitted
            && !sibling_blocked
            && !layers.hover.suppressed
            && !layers.hover.automatic
            && !layers.requested_open
            && !draft_busy;
        let (seat, source) = if let Some(stamp) = focus {
            let seat = stamp.seat;
            (seat, tree.active_input_device_for_seat(seat).source())
        } else if let Some(pointer) = pointer {
            (pointer.seat.seat, pointer.contact.1.source())
        } else {
            let seat = layers
                .opening_seat
                .filter(|&seat| tree.is_presentation_seat_live(seat))
                .map_or(SeatId::PRIMARY, |seat| seat.seat());
            (seat, ChangeSource::Programmatic)
        };
        let reason = ChangeReason::Programmatic;
        if request_open
            && let Some(trigger) = target
            && let Some(parent) = tree
                .containing_opening(surface, trigger)
                .map(|opening| opening.root().node())
            && let Some(owner) = self.part_owner(parent)
            && let Behavior::Layers(parent_layers) = &self.controls[owner.control].behavior
            && parent_layers.hover_kind()
        {
            let seat_mismatch = tree.presentation_seat(parent) != Some(tree.seat_stamp(seat));
            let cannot_nest =
                content.is_none_or(|content| !tree.can_nest_tooltip(parent, trigger, content));
            if seat_mismatch || cannot_nest {
                if let Behavior::Layers(child) = &mut self.controls[id].behavior {
                    child.hover.clear_dwell();
                    child.hover.pending_drive = false;
                    child.hover.waiting_for_parent_lock = false;
                    child.hover.waiting_for_sibling = false;
                }
                self.project(tree, id);
                return;
            }
            if parent_layers.lock_delay.is_some() && !parent_layers.hover.lock.locked() {
                if let Behavior::Layers(child) = &mut self.controls[id].behavior {
                    child.hover.waiting_for_parent_lock = true;
                    child.hover.waiting_for_sibling = false;
                    child.hover.pending_drive = false;
                }
                self.project(tree, id);
                return;
            }
            if let Some(peer) = self.live_nested_sibling(tree, surface, parent, id) {
                let waiting = matches!(
                    &self.controls[id].behavior,
                    Behavior::Layers(child) if child.hover.waiting_for_sibling
                );
                if !waiting {
                    self.handoff_tooltip(tree, store, peer, (surface, seat, source));
                }
                if self
                    .live_nested_sibling(tree, surface, parent, id)
                    .is_some()
                {
                    if let Behavior::Layers(child) = &mut self.controls[id].behavior {
                        child.hover.pending_drive = false;
                        child.hover.waiting_for_parent_lock = false;
                        child.hover.waiting_for_sibling = true;
                    }
                    self.project(tree, id);
                    return;
                }
            }
        }
        let Behavior::Layers(layers) = &self.controls[id].behavior else {
            return;
        };
        if request_open
            && layers.kind == ControlKind::Tooltip
            && (layers.warm_group.provider.is_some() || !layers.warm_group.name.is_empty())
        {
            let peers = self.tooltip_group_peers(tree, surface, id);
            if !layers.hover.waiting_for_group {
                for peer in peers {
                    self.handoff_tooltip(tree, store, peer, (surface, seat, source));
                }
            }
            if !self.tooltip_group_peers(tree, surface, id).is_empty() {
                if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
                    layers.hover.pending_drive = false;
                    layers.hover.waiting_for_group = true;
                }
                self.project(tree, id);
                return;
            }
        }
        let control = &mut self.controls[id];
        let generation = control.generation;
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        layers.hover.pending_drive = false;
        layers.hover.waiting_for_group = false;
        layers.hover.waiting_for_parent_lock = false;
        layers.hover.waiting_for_sibling = false;
        for entry in layers.hover.pointers.iter_mut() {
            let pointer = &mut entry.metadata;
            pointer.dwell = pointer.dwell.filter(|&deadline| deadline > now);
        }
        if !interested {
            layers.hover.clear_dwell();
            layers.hover.suppressed = false;
            if !layers.requested_open && !draft_busy {
                layers.hover.automatic = false;
            }
        }
        layers.reconcile_hover_close_deadline(tree, now, draft_busy);
        let can_close = layers.hover_close_ready(tree, draft_busy)
            && layers
                .hover
                .close_deadline
                .is_none_or(|deadline| deadline <= now);
        let close_unavailable = layers.hover.unavailable_close;
        if let Some(target) = target.or(close_unavailable.then_some(root)) {
            if request_open {
                layers.hover.automatic = true;
                layers.hover.warm_open = warm_open;
                layers.hover.clear_instant_close();
                let opening = self.write_layer(
                    tree,
                    store,
                    LayerWrite {
                        id,
                        target,
                        surface,
                        seat,
                        source,
                        open: true,
                        dismiss: None,
                        reason,
                        allow_unavailable: false,
                    },
                );
                if opening.is_none()
                    && let Behavior::Layers(layers) = &mut self.controls[id].behavior
                {
                    layers.hover.automatic = false;
                    layers.hover.warm_open = false;
                }
            } else if can_close && let Some(content) = content {
                layers.hover.close_attempted = true;
                layers.hover.clear_instant_close();
                if !close_unavailable
                    && let Some(intent) = DismissIntent::new(
                        tree,
                        EditOrigin {
                            target: content,
                            surface,
                            seat,
                            source,
                        },
                        reason,
                        generation,
                    )
                {
                    self.request_layer_close(tree, store, id, target, intent);
                } else if !permitted || layers.hover.unavailable_close {
                    self.write_layer(
                        tree,
                        store,
                        LayerWrite {
                            id,
                            target,
                            surface,
                            seat,
                            source,
                            open: false,
                            dismiss: None,
                            reason,
                            allow_unavailable: close_unavailable,
                        },
                    );
                }
            }
        }
        self.project(tree, id);
        if !was_locked
            && let Some(control) = self.controls.get(id)
            && let Behavior::Layers(layers) = &control.behavior
            && layers.hover_kind()
            && layers.hover.lock.locked()
            && let Some(parent_content) = control.part(CONTENT)
        {
            self.wake_hover_children_for_locked_parent(tree, Some(store), surface, parent_content);
        }
    }

    fn live_nested_sibling(
        &self,
        tree: &UiTree,
        surface: NodeId,
        parent: NodeId,
        id: ControlId,
    ) -> Option<ControlId> {
        tree.layers().paint_order_in(surface).find_map(|layer| {
            (layer.parent_layer == Some(parent)
                && matches!(layer.kind, LayerKind::Tooltip | LayerKind::HoverCard)
                && layer_live(tree, layer.root))
            .then(|| self.part_owner(layer.root).map(|peer| peer.control))
            .flatten()
            .filter(|&peer| peer != id)
        })
    }

    pub(super) fn wake_hover_children_for_locked_parent(
        &mut self,
        tree: &mut UiTree,
        mut store: Option<&mut DataStore>,
        surface: NodeId,
        parent_content: NodeId,
    ) {
        let Some(parent_seat) = tree.presentation_seat(parent_content) else {
            return;
        };
        let mut children: SmallVec<[ControlId; 4]> = SmallVec::new();
        for &child_id in &self.index.anchored_overlays {
            let Some(control) = self.controls.get(child_id) else {
                continue;
            };
            let Behavior::Layers(layers) = &control.behavior else {
                continue;
            };
            if !layers.hover_kind()
                || layers.requested_open
                || layers.hover.suppressed
                || (!layers.hover.waiting_for_parent_lock && !layers.hover.interested())
            {
                continue;
            }
            if self.floating.surface(tree, control.root, layers.content) != surface {
                continue;
            }
            let Some(trigger) = control.part(TRIGGER) else {
                continue;
            };
            if tree
                .containing_opening(surface, trigger)
                .map(|opening| opening.root().node())
                != Some(parent_content)
            {
                continue;
            }
            let same_seat = layers.hover.focus == Some(parent_seat)
                || layers
                    .hover
                    .pointers
                    .iter()
                    .any(|entry| entry.metadata.on_trigger && entry.seat == parent_seat);
            if same_seat {
                children.push(child_id);
            }
        }
        let now = self.timed.now(tree);
        for child_id in children {
            if let Some(control) = self.controls.get_mut(child_id)
                && let Behavior::Layers(layers) = &mut control.behavior
            {
                layers.hover.waiting_for_parent_lock = false;
                layers.hover.pending_drive = true;
            }
            if let Some(store) = store.as_deref_mut() {
                self.drive_hover(tree, store, child_id, surface);
            } else if let Some(control) = self.controls.get(child_id) {
                self.timed.schedule_deadline(
                    tree,
                    child_id,
                    control.root,
                    WakeReason::Tooltip,
                    now,
                );
            }
        }
    }

    fn tooltip_group_peers(
        &self,
        tree: &UiTree,
        surface: NodeId,
        id: ControlId,
    ) -> SmallVec<[ControlId; 4]> {
        let same_group = |peer| self.same_hover_group(tree, id, peer);
        let mut peers = SmallVec::new();
        for peer in tree
            .layers()
            .paint_order_in(surface)
            .filter(|layer| {
                layer.kind == LayerKind::Tooltip
                    && (layer_live(tree, layer.root)
                        || tree.pseudo_state(layer.root).contains(P::EXITING)
                            && tree.animation_running(layer.root))
            })
            .filter_map(|layer| self.part_owner(layer.root).map(|owner| owner.control))
        {
            if same_group(peer) && !peers.contains(&peer) {
                peers.push(peer);
            }
        }
        for &peer in &self.active.edits {
            let peer_control = &self.controls[peer];
            if matches!(&peer_control.behavior, Behavior::Layers(other)
                if other.hover.automatic && !other.requested_open
                    && self.floating.surface(tree, peer_control.root, other.content) == surface
                    && hover_draft_busy(peer_control))
                && same_group(peer)
                && !peers.contains(&peer)
            {
                peers.push(peer);
            }
        }
        peers
    }

    fn same_hover_group(&self, tree: &UiTree, id: ControlId, peer: ControlId) -> bool {
        let control = &self.controls[id];
        let other = &self.controls[peer];
        peer != id
            && !matches!(&other.behavior, Behavior::Layers(layers) if layers.hover.lock.locked())
            && tree.same_interaction_mount(control.root, other.root)
            && matches!((&control.behavior, &other.behavior),
                (Behavior::Layers(a), Behavior::Layers(b)) if a.kind == b.kind && a.warm_group == b.warm_group)
    }

    fn handoff_tooltip(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        (surface, seat, source): (NodeId, SeatId, ChangeSource),
    ) {
        let control = &mut self.controls[id];
        let Some((trigger, content)) = control.part(TRIGGER).zip(control.part(CONTENT)) else {
            return;
        };
        let generation = control.generation;
        let controlled = !control.port.writable();
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        // An uncontrolled tooltip with `close_delay: 0ms` can already have started its
        // close on pointer-leave (either pending flush with `close_attempted == true`,
        // or already in `P::EXITING` running its exit animation) before the destination
        // tooltip runs its warm handoff. Stamp `instant_close` (and snap any running
        // exit animation) so warm switching incurs zero stall and zero double-tooltip
        // flash while leaving controlled tooltips under host control.
        if !controlled && !layers.delegate_dismiss {
            if !layers.requested_open
                && tree.pseudo_state(content).contains(P::EXITING)
                && tree.animation_running(content)
            {
                layers.hover.instant_close = true;
                self.project(tree, id);
                let _ = tree.close_layer(content);
                return;
            }
            if layers.hover.close_attempted && layers.presented(tree) {
                layers.hover.instant_close = true;
                self.project(tree, id);
                return;
            }
        }
        if !layers.hover.automatic || !layers.presented(tree) || layers.hover.close_attempted {
            return;
        }
        let reason = ChangeReason::Programmatic;
        if let Some(intent) = DismissIntent::new(
            tree,
            EditOrigin {
                target: content,
                surface,
                seat,
                source,
            },
            reason,
            generation,
        ) {
            layers.hover.close_attempted = true;
            let outcome = self.request_layer_close(tree, store, id, trigger, intent);
            if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
                match outcome {
                    LayerDismiss::Proposed(key) => {
                        layers.hover.pending_instant_close_key = Some(key);
                        layers.hover.pending_delegated_instant_close = false;
                    }
                    LayerDismiss::Delegated => {
                        layers.hover.pending_instant_close_key = None;
                        layers.hover.pending_delegated_instant_close = true;
                    }
                    LayerDismiss::Rejected => {
                        layers.hover.clear_instant_close();
                    }
                }
            }
            self.project(tree, id);
        }
    }
}

pub(super) fn hover_draft_busy(control: &ControlState) -> bool {
    control
        .draft_phase()
        .is_some_and(|phase| phase != crate::DraftPhase::Editing)
}

const TRUNCATION_EPSILON: f32 = 0.01;

fn node_oversize(tree: &UiTree, node: NodeId) -> bool {
    tree.content_bounds(node).is_some_and(|bounds| {
        let [_, _, width, height] = tree.layout_metrics(node);
        width > bounds.width + TRUNCATION_EPSILON || height > bounds.height + TRUNCATION_EPSILON
    }) || tree
        .scroll_limit(node)
        .iter()
        .any(|limit| limit.abs() > TRUNCATION_EPSILON)
}

fn text_node_overflows(
    tree: &UiTree,
    label: NodeId,
    text: Option<&mut TextLayoutCache>,
) -> Option<bool> {
    let Some(bounds) = tree.content_bounds(label) else {
        return Some(false);
    };
    let style = tree.text_style(label);
    let leaf = tree.node_text_leaf_options(label);
    if style.is_none() && leaf.is_none() {
        return Some(false);
    }
    let text = text?;
    let line_limit = leaf
        .and_then(|leaf| leaf.max_lines)
        .map(|limit| limit.get() as usize)
        .or_else(|| {
            style
                .and_then(|style| style.max_lines)
                .map(|limit| limit.get() as usize)
        })
        .filter(|_| tree.text_edit(label).is_none());
    let mut constrained_line = false;
    for (index, (range, line)) in text.semantic_lines(tree, label).enumerate() {
        if line_limit.is_some_and(|limit| index >= limit)
            || line.width > bounds.width + TRUNCATION_EPSILON
        {
            return Some(true);
        }
        constrained_line |= !range.is_empty() && line.width + TRUNCATION_EPSILON >= bounds.width;
    }
    // Bounded line boxes report the available width. Use actual run advances when
    // alignment or elision can conceal overflow in that width.
    let needs_advances = leaf.is_some_and(|leaf| leaf.truncate)
        || style.is_some_and(|style| {
            style.text_overflow != TextOverflow::Clip
                || !style.wrap
                || matches!(style.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre)
        });
    Some(
        constrained_line
            && needs_advances
            && text.semantic_runs(tree, label).is_some_and(|runs| {
                runs.chunk_by(|left, right| left.line() == right.line())
                    .any(|line| {
                        let (left, right) = line.iter().fold(
                            (f32::INFINITY, f32::NEG_INFINITY),
                            |(left, right), run| {
                                (
                                    left.min(run.bounds().x),
                                    right.max(run.bounds().x + run.bounds().width),
                                )
                            },
                        );
                        right - left > bounds.width + TRUNCATION_EPSILON
                    })
            }),
    )
}

fn trigger_overflows(
    tree: &UiTree,
    trigger: NodeId,
    mut text: Option<&mut TextLayoutCache>,
) -> Option<bool> {
    if node_oversize(tree, trigger) {
        return Some(true);
    }
    if !tree.eligibility(trigger).is_painted() {
        return Some(false);
    }
    let mut needs_text = false;
    if tree.text_content(trigger).is_some() {
        match text_node_overflows(tree, trigger, text.as_deref_mut()) {
            Some(true) => return Some(true),
            None => needs_text = true,
            Some(false) => {}
        }
    }
    let found = find_in_subtree(tree, trigger, |node| {
        if tree.layers().is_layer_root(node) || !tree.eligibility(node).is_painted() {
            return SubtreeVisit::SkipChildren;
        }
        if node_oversize(tree, node) {
            return SubtreeVisit::Found(true);
        }
        if tree.text_content(node).is_some() {
            match text_node_overflows(tree, node, text.as_deref_mut()) {
                Some(true) => return SubtreeVisit::Found(true),
                None => needs_text = true,
                Some(false) => {}
            }
        }
        SubtreeVisit::Descend
    });
    if found == Some(true) {
        Some(true)
    } else if needs_text {
        None
    } else {
        Some(false)
    }
}

pub(super) fn hover_focus(
    tree: &UiTree,
    surface: NodeId,
    trigger: NodeId,
    content: NodeId,
    interactive: bool,
    suppressed_focus: Option<(SeatStamp, u64)>,
) -> Option<SeatStamp> {
    if !tree.window_has_focus(surface) {
        return None;
    }
    tree.focused_seats().find_map(|(seat, node)| {
        let stamp = tree.seat_stamp(seat);
        ((tree.focus_visible_for_seat(seat)
            || tree.focus_cause_for_seat(seat)
                == Some(fret_core::behaviors::FocusCause::Accessibility))
            && within(tree, node, trigger)
            && tree.focus_cause_for_seat(seat) != Some(fret_core::behaviors::FocusCause::Restored)
            && suppressed_focus != Some((stamp, tree.focus_revision_for_seat(seat)))
            || interactive
                && tree
                    .opening_id(content)
                    .is_some_and(|opening| tree.opening_contains(opening, node)))
        .then_some(stamp)
        .filter(|_| ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus))
    })
}

pub(super) fn opposite(side: PlacementSide) -> PlacementSide {
    match side {
        PlacementSide::Above => PlacementSide::Below,
        PlacementSide::Below => PlacementSide::Above,
        PlacementSide::Left => PlacementSide::Right,
        PlacementSide::Right => PlacementSide::Left,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{
        InputDeviceId, KeyCode, KeyStroke, Modifiers,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{parse_blueprint, patch::MountOptions};

    const MOUSE: InputDeviceId = InputDeviceId(91);

    struct TestScene {
        base: BaseRuntime,
        tree: UiTree,
        store: DataStore,
        mount: fret_data::runtime::MountedBundle,
    }

    impl TestScene {
        fn new(source: &str) -> Self {
            let mut base = BaseRuntime::default();
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mount = base
                .mount(
                    &mut tree,
                    &mut store,
                    parse_blueprint(source).unwrap(),
                    "Main",
                    MountOptions::default(),
                )
                .unwrap();
            let mut scene = Self {
                base,
                tree,
                store,
                mount,
            };
            scene.layout();
            scene
        }

        fn layout(&mut self) {
            let pass = || LayoutPass::new(ViewportMetrics::new([480.0, 360.0]));
            self.tree.layout(pass());
            self.base.sync_layout(&mut self.tree);
            self.tree.layout(pass());
        }

        fn node(&self, key: &str) -> NodeId {
            self.tree.find_by_key(self.mount.root(), key).unwrap()
        }

        fn control(&self, key: &str) -> ControlId {
            self.base.control(self.node(key)).unwrap()
        }

        fn center(&self, key: &str) -> [f32; 2] {
            let rect = self.tree.visual_bounds(self.node(key)).unwrap();
            [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
        }

        fn dispatch(
            &mut self,
            device: InputDeviceId,
            event: InputEvent,
        ) -> fret_core::InputResponse {
            self.base.dispatch_for_pointer(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
                (Some(device), None),
            )
        }

        fn motion(&mut self, point: [f32; 2]) {
            self.dispatch(
                MOUSE,
                PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point),
            );
        }

        fn advance(&mut self, ms: u64) {
            self.base.advance(
                &mut self.tree,
                &mut self.store,
                self.base.frame_counter() + 1,
                Duration::from_millis(ms),
            );
            self.layout();
        }
    }

    #[test]
    fn alt_instant_lock_sets_full_progress_and_does_not_swallow_when_already_locked() {
        let mut scene = TestScene::new(
            r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px, pad_start: 80px, pad_top: 60px) {
        hover_card(key: "card", delay_ms: 0) {
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::HoverCard::Trigger)
            row(key: "panel", w: 120px, h: 70px) @wire(headless::HoverCard::Content)
        }
    }
}"#,
        );
        let card = scene.control("card");
        assert!(scene.base.set_hover_lock_delay(
            &mut scene.tree,
            card,
            Some(Duration::from_millis(1000)),
        ));
        let panel = scene.node("panel");
        scene.motion(scene.center("trigger"));
        scene.advance(1);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("false"));
        assert_eq!(
            scene.tree.state_attr(panel, "data-lock-progress"),
            Some("0.001")
        );

        // CapsLock with Alt held must not trigger Alt instant lock.
        let caps_with_alt = KeyStroke::logical(
            KeyCode::CapsLock,
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        let caps_resp = scene.dispatch(
            InputDeviceId::DEFAULT,
            InputEvent::KeyDown {
                stroke: caps_with_alt,
                repeat: false,
            },
        );
        assert!(!caps_resp.consumed);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("false"));

        // Standalone Alt instant-locks and projects full progress "1.000".
        let alt = KeyStroke::logical(
            KeyCode::Modifier,
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        let lock_resp = scene.dispatch(
            InputDeviceId::DEFAULT,
            InputEvent::KeyDown {
                stroke: alt.clone(),
                repeat: false,
            },
        );
        assert!(lock_resp.consumed);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("true"));
        assert_eq!(
            scene.tree.state_attr(panel, "data-lock-progress"),
            Some("1.000")
        );

        // Once locked, subsequent middle-click or Alt presses must not be swallowed.
        let panel_pt = scene.center("panel");
        scene.motion(panel_pt);
        let mid_resp = scene.dispatch(
            MOUSE,
            PointerPhase::Down(PointerButton::Middle).at(PointerId::Mouse, panel_pt),
        );
        assert!(!mid_resp.consumed);
        let alt_again = scene.dispatch(
            InputDeviceId::DEFAULT,
            InputEvent::KeyDown {
                stroke: alt,
                repeat: false,
            },
        );
        assert!(!alt_again.consumed);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("true"));
    }

    #[test]
    fn child_hover_opens_when_parent_finishes_locking_without_reenter() {
        let mut scene = TestScene::new(
            r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px, pad_start: 80px, pad_top: 60px) {
        hover_card(key: "parent", delay_ms: 0) {
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::HoverCard::Trigger)
            col(key: "panel", w: 120px, h: 70px) @wire(headless::HoverCard::Content) {
                tooltip(key: "child", delay_ms: 20) {
                    row(key: "link", w: 80px, h: 30px) @wire(headless::Tooltip::Trigger)
                    row(key: "definition", w: 100px, h: 40px) @wire(headless::Tooltip::Content)
                }
            }
        }
    }
}"#,
        );
        let parent = scene.control("parent");
        let child = scene.control("child");
        assert!(scene.base.set_hover_lock_delay(
            &mut scene.tree,
            parent,
            Some(Duration::from_millis(200)),
        ));
        assert!(scene.base.set_hover_lock_delay(
            &mut scene.tree,
            child,
            Some(Duration::from_millis(1000)),
        ));
        let panel = scene.node("panel");
        let definition = scene.node("definition");

        scene.motion(scene.center("trigger"));
        scene.advance(1);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("false"));

        // Hover child trigger inside the still-unlocking parent and let child dwell expire first.
        scene.motion(scene.center("link"));
        scene.advance(50);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("false"));
        assert!(scene.tree.opening_id(definition).is_none());

        // Once parent finishes its lock dwell, the child opens without leaving/re-entering.
        scene.advance(200);
        assert_eq!(scene.tree.state_attr(panel, "data-locked"), Some("true"));
        assert!(scene.tree.opening_id(definition).is_some());
        assert_eq!(
            scene.tree.state_attr(definition, "data-stack-depth"),
            Some("2")
        );
    }
}
