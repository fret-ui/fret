use std::{iter::successors, sync::Arc};

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    ActionId, ActionOrigin, AuthoredEventInput, CaptureIntercept, CaptureRule, ChangeSource,
    CommandAvailability, CommandContext, ControlKeys, CueSpec, CueTrigger, EditMode, EditPhase,
    EventKind, GestureArena, HoverKey, InputDeviceId, InputPath, NavDirection, PenInput, PointerId,
    SeatId, SurfaceOrigin, TransactionId, UiAction, UiCue, ValueEdit, WriteBinding, edits,
};
use crate::{
    NodeId, NodeKind, OccupantId, PathId, UiTree, UiValue,
    behaviors::Interaction,
    tree::{NodeCapabilities as Caps, accessors, records},
    value::VectorChannel,
};

const MAX_PENDING_CUES: usize = 1024;

records! {
    #[derive(Default)]
    pub(super) struct NodeInput {
        pub(super) cues: SmallVec<[(CueTrigger, CueSpec); 2]>,
        pub(super) actions: SmallVec<[(EventKind, ActionId); 2]>,
        pub(super) bindings: SmallVec<[(SmolStr, WriteBinding); 1]>,
        pub(super) open_binding_generation: u64,
        pub(super) event_argument: Option<Box<UiValue>>,
        pub(super) capture: SmallVec<[CaptureRule; 1]>,
        pub(super) owns_activation: bool,
        pub(super) control_hit_target: bool,
        pub(super) touch_drag: bool,
        pub(super) control_keys: ControlKeys,
        pub(super) action_string_limit: Option<usize>,
    }
}

#[derive(Debug)]
pub(super) struct ContextMenuOpening {
    pub(super) surface: NodeId,
    pub(super) occupant: OccupantId,
    pub(super) revision: u64,
    pub(super) point: [f32; 2],
    pub(super) context: Option<Arc<CommandContext>>,
}

pub(super) fn find_write_binding(
    bindings: &[(SmolStr, WriteBinding)],
    property: &str,
) -> Option<WriteBinding> {
    bindings
        .iter()
        .find_map(|(name, binding)| (name == property).then_some(*binding))
}

impl UiTree {
    /// Borrows the arena for inspecting gestures and candidate state after dispatch.
    pub fn gesture_arena(&self) -> &GestureArena {
        &self.input.arena
    }

    /// Queues a path proposal with its captured occupant while preserving the `SetPath` wire form.
    /// Set `began_session` when a Begin was already queued for this transaction. Retirement
    /// replaces an undelivered Commit for that session with a Cancel.
    pub fn queue_path_proposal(
        &mut self,
        writer: crate::OccupantId,
        path: PathId,
        channel: Option<VectorChannel>,
        source_kind: ChangeSource,
        proposal: crate::CoreEditProposal,
        began_session: bool,
    ) -> bool {
        let surface_occupant = self.occupant_id(proposal.surface().root);
        let cancel = proposal.phase() == EditPhase::Cancel;
        if writer.tree != self.id()
            || proposal.surface().tree != self.id()
            || !cancel
                && (!writer.is_live_in(self)
                    || surface_occupant.is_none()
                    || proposal
                        .occupant()
                        .is_none_or(|owner| !owner.is_live_in(self)))
        {
            return false;
        }
        let action = UiAction::SetPath {
            source: writer.node,
            path,
            mode: proposal.mode().clone(),
            phase: proposal.phase(),
            source_kind,
            reason: proposal.reason(),
            seat: proposal.seat(),
            surface: proposal.surface(),
            tx: proposal.tx(),
            channel,
        };
        if !self.accepts_action(&action) {
            return false;
        }
        self.resolve_action_queue_with_provenance(|_, mut actions, mut stamps| {
            stamps.push(edits::AuthoredActionStamp {
                offset: actions.len(),
                node: writer.node,
                transition_epoch: None,
                occupant: Some(writer),
                origin_occupant: proposal.occupant(),
                surface_occupant,
                tx: Some(proposal.tx()),
                dependency: None,
                text: None,
                session_commit: began_session && proposal.phase() == EditPhase::Commit,
                edit: Some(proposal),
            });
            actions.push(action);
            (actions, stamps)
        });
        true
    }

    pub(crate) fn has_surface_pointer_work(&self, root: NodeId) -> bool {
        (self.captures().any(|capture| capture.surface == root)
            || self
                .input
                .arena
                .transfers()
                .any(|(_, transfer)| transfer.root == root))
            && self.has_edge_scroll_work_on(root)
            || self.has_gamepad_work_on(root)
    }

    pub(crate) fn committed_write_bindings(&self, id: NodeId) -> &[(SmolStr, WriteBinding)] {
        self.input
            .nodes
            .get(id)
            .map_or(&[], |node| node.bindings.as_slice())
    }

    fn editor_bindings(&self, id: NodeId) -> &[(SmolStr, WriteBinding)] {
        self.staged_editor_bindings(id)
            .unwrap_or_else(|| self.committed_write_bindings(id))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn input_retired(&self, id: NodeId) -> bool {
        !self.input.context_points.contains_key(id)
            && !self.input.nodes.contains_key(id)
            && !self.input.device_projections.contains_key(id)
            && !self.input.control_pointer_focus.contains_key(id)
            && !self.input.control_focus_modes.contains_key(id)
            && !self.input.drag_sources.contains_key(&id)
            && !self.input.drop_targets.contains_key(&id)
            && !self.input.spring_load_targets.contains_key(&id)
            && !self.input.pending_drop_targets.contains_key(&id)
            && self.input.gestures.retired(id)
            && self.input.ime.retired(id)
            && self.input.keymap.retired(id)
            && self.gamepad_retired(id)
            && self.tooltip_retired(id)
            && self.authored_input_retired(id)
            && self.input.root != Some(id)
            && !self
                .input
                .pointer_positions
                .iter()
                .any(|pointer| pointer.root == id)
    }

    pub(crate) fn has_pending_chords(&self) -> bool {
        self.input.keymap.has_pending_chords()
    }

    pub(super) fn input_node(&mut self, id: NodeId, create: bool) -> Option<&mut NodeInput> {
        if create {
            self.kind(id)?;
            self.note(id, Caps::INPUT);
            Some(self.input.nodes.entry(id)?.or_default())
        } else {
            self.input.nodes.get_mut(id)
        }
    }

    pub(super) fn prune_input_node(&mut self, id: NodeId) {
        if self.input.nodes.get(id).is_some_and(|node| {
            node.cues.is_empty()
                && node.actions.is_empty()
                && node.event_argument.is_none()
                && node.bindings.is_empty()
                && node.capture.is_empty()
                && !node.owns_activation
                && !node.control_hit_target
                && !node.touch_drag
                && node.control_keys.is_empty()
                && node.action_string_limit.is_none()
        }) {
            self.input.nodes.remove(id);
        }
    }

    accessors! {
        /// Associates feedback with a node's trigger. Passing `None` clears it.
        pub fn set_cue(&mut self, id: NodeId, trigger: CueTrigger, cue: Option<CueSpec>) -> () = {
            if let Some(node) = self.input_node(id, cue.is_some()) {
                node.cues.retain(|(kind, _)| *kind != trigger);
                node.cues.extend(cue.map(|cue| (trigger, cue)));
            }
            self.prune_input_node(id);
        };
        /// Enables collection of up to `capacity` pending cues. Zero disables collection.
        /// Capacity is capped at 1024. Timeline markers retry when the queue is full.
        /// Other new cues are dropped when the queue is full.
        pub fn set_cue_capacity(&mut self, capacity: usize) -> () = {
            self.input.cue_capacity = capacity.min(MAX_PENDING_CUES);
            if capacity == 0 { self.input.cues = Vec::new(); }
            else { self.input.cues.truncate(self.input.cue_capacity); }
            if self.input.cue_capacity == 0 || self.input.cues.len() < self.input.cue_capacity {
                self.resume_motion_cues();
            }
        };
        /// Attempts to queue the node's cue and reports whether one was configured.
        #[must_use]
        pub fn emit_cue(&mut self, source: NodeId, trigger: CueTrigger, source_kind: ChangeSource, seat: SeatId, screen_pos: [f32; 2]) -> bool = {
            let cue = self.input.nodes.get(source).and_then(|node| node.cues.iter().find(|(kind, _)| *kind == trigger));
            let Some((_, cue)) = cue else { return false };
            if self.input.cues.len() < self.input.cue_capacity {
                self.input.cues.push(UiCue::from_spec(source, trigger, source_kind, seat, screen_pos, cue, 0.0));
            }
            true
        };
        pub(crate) fn try_emit_cue_spec(&mut self, source: NodeId, trigger: CueTrigger, (source_kind, seat): (ChangeSource, SeatId),
            screen_pos: [f32; 2], cue: &CueSpec, subframe_offset_s: f32) -> bool = {
            if self.input.cues.len() < self.input.cue_capacity {
                self.input.cues.push(UiCue::from_spec(source, trigger, source_kind, seat, screen_pos, cue, subframe_offset_s));
                return true;
            }
            self.input.cue_capacity == 0
        };
        /// Drains the sensory feedback queue in emission order.
        pub fn drain_cues(&mut self) -> std::vec::Drain<'_, UiCue> = {
            self.resume_motion_cues();
            self.input.cues.drain(..)
        };
        /// Checks whether a queued action meets the source node's output constraints.
        pub fn accepts_action(&self, action: &UiAction) -> bool = {
            // Check on admission so a queued write stays bounded after its source is removed.
            if let UiAction::SetPath { source, mode, .. } = action {
                if self.is_text_input(*source) && self.text_presentation(*source).is_masked() { return false; }
                match mode {
                    EditMode::Absolute(value) if self.input.nodes.get(*source).and_then(|node| node.action_string_limit)
                        .is_some_and(|max| !value.strings_fit(max)) => return false,
                    EditMode::RelativeDelta(delta) | EditMode::ScaleRatio(delta) if !delta.is_finite() => return false,
                    _ => {}
                }
            }
            if let UiAction::Trigger { source, payload, .. } = action {
                return self.accepts_trigger_payload(*source, payload.as_ref());
            }
            true
        };
        pub(super) fn accepts_trigger_payload(&self, source: NodeId, payload: Option<&UiValue>) -> bool =
            payload.is_none_or(|value| self.input.nodes.get(source).and_then(|node| node.action_string_limit)
                .is_none_or(|max| value.strings_fit(max)));
        /// The result of the shortcut claimed by the most recent dispatch, if any.
        pub fn last_shortcut_availability(&self) -> Option<&CommandAvailability> = self.input.shortcut_availability.as_ref();
        /// Whether the latest input dispatch was claimed by a keymap binding or chord.
        pub fn input_keymap_claimed(&self) -> bool = self.input.keymap_claimed;
        /// Queues an action if it satisfies the source's output constraints.
        pub fn emit_action(&mut self, action: UiAction) -> () = {
            self.try_emit_action(action);
        };
        /// Queues an action and returns whether [`UiTree::accepts_action`] admitted it.
        pub fn try_emit_action(&mut self, action: UiAction) -> bool = {
            if !self.accepts_action(&action) { return false; }
            self.input.actions.push(action);
            true
        };
        /// Flushes pending drag output and drains the host action queue in order.
        /// Use the stamped drain when source occupancy or deferred edit validation is required.
        pub fn drain_actions(&mut self) -> std::vec::Drain<'_, UiAction> = {
            self.flush_drag_events();
            self.clear_completion_stamps();
            self.input.actions.drain(..)
        };
        /// Filters queued actions and their associated completion stamps in place.
        pub fn retain_actions(&mut self, mut keep: impl FnMut(&UiAction) -> bool) -> () =
            self.input.handlers.retain_actions(&mut self.input.actions, |action, _| keep(action));
        /// Borrows the current action queue without flushing pending drag output.
        pub fn pending_actions(&self) -> &[UiAction] = &self.input.actions;
        /// Reports pending actions, authored events, cues, dismiss attempts, or drag output.
        pub fn has_input_output(&self) -> bool = !self.input.actions.is_empty() || !self.input.handlers.pending.is_empty()
            || !self.input.cues.is_empty() || self.has_dismiss_attempts() || self.has_pending_drag_events();
        /// The enabled node activated by the most recent input dispatch.
        pub fn input_activation(&self) -> Option<NodeId> = self.input.activation;
        /// Controller that claimed the current key or directional navigation event.
        pub fn input_control_key(&self) -> Option<NodeId> = self.input.control_key;
        /// The navigation direction remaining after keymap and IME interception.
        pub fn input_navigation(&self) -> Option<NavDirection> = self.input.navigation;
        /// Takes the pending platform request to acquire (`true`) or release (`false`) pointer lock.
        pub fn take_pointer_lock_request(&mut self) -> Option<bool> = self.input.pointer_lock.take();
        /// Replaces this node's two-way property bindings.
        pub fn set_write_bindings(&mut self, id: NodeId, bindings: &[(SmolStr, WriteBinding)]) -> () = {
            let current = self.editor_bindings(id);
            if current == bindings {
                return;
            }
            let next = find_write_binding(bindings, "value");
            let changed = find_write_binding(current, "value") != next;
            if self.stage_editor_bindings(id, bindings) {
                return;
            }
            if changed {
                self.rebind_text_value(id, next);
            }
            if let Some(node) = self.input_node(id, !bindings.is_empty()) {
                if find_write_binding(&node.bindings, "open") != find_write_binding(bindings, "open") {
                    node.open_binding_generation = crate::tree::next_identity();
                }
                node.bindings.clear();
                node.bindings.extend(bindings.iter().cloned());
            }
            self.prune_input_node(id);
        };
        /// Inserts, replaces, or removes a single named two-way property binding,
        /// preserving any unrelated bindings on the node.
        pub fn set_write_binding(&mut self, id: NodeId, name: &str, binding: Option<WriteBinding>) -> () = {
            let current = self.editor_bindings(id);
            if find_write_binding(current, name) == binding
                && current.iter().filter(|(k, _)| k == name).count() <= usize::from(binding.is_some())
            {
                return;
            }
            let mut next: SmallVec<[(SmolStr, WriteBinding); 2]> = current
                .iter()
                .filter(|(k, _)| k != name)
                .cloned()
                .collect();
            if let Some(binding) = binding {
                next.push((SmolStr::new(name), binding));
            }
            self.set_write_bindings(id, &next);
        };
        /// Supplies the value copied into events emitted by this node's authored actions.
        pub fn set_event_argument(&mut self, id: NodeId, payload: Option<UiValue>) -> () = {
            if let Some(node) = self.input_node(id, payload.is_some()) {
                if node.event_argument.as_deref() == payload.as_ref() { return; }
                node.event_argument = payload.map(Box::new);
            }
            self.prune_input_node(id);
        };
        /// Sets the byte limit for strings in SetPath actions emitted by this node.
        pub fn set_action_string_limit(&mut self, id: NodeId, limit: Option<usize>) -> () = {
            if let Some(node) = self.input_node(id, limit.is_some()) { node.action_string_limit = limit; }
            self.prune_input_node(id);
        };
        /// Sets or clears the click route, preserving other event routes on the node.
        pub fn set_click_action(&mut self, id: NodeId, action: Option<ActionId>) -> () = {
            if self.event_action(id, &EventKind::Click) != action
                && let Some(node) = self.input_node(id, action.is_some()) {
                node.actions.retain(|(name, _)| *name != EventKind::Click);
                node.actions.extend(action.map(|action| (EventKind::Click, action)));
                self.mark_semantics(id);
                if self.hit_mode(id) == crate::HitMode::Auto {
                    self.invalidate_pointer_geometry();
                }
                self.prune_input_node(id);
            }
        };
    }

    /// Replaces the node's action routes and refreshes advertised semantic activation if needed.
    pub fn set_event_actions(&mut self, id: NodeId, actions: &[(EventKind, ActionId)]) {
        let advertised = [EventKind::Click, EventKind::ContextMenu];
        let before = advertised
            .each_ref()
            .map(|event| self.event_action(id, event).is_some());
        let had_pointer =
            self.hit_mode(id) == crate::HitMode::Auto && self.has_pointer_event_handler(id);
        self.set_node_list(id, actions, |node| &mut node.actions);
        if before
            != advertised
                .each_ref()
                .map(|event| self.event_action(id, event).is_some())
        {
            self.mark_semantics(id);
        }
        if self.hit_mode(id) == crate::HitMode::Auto
            && had_pointer != self.has_pointer_event_handler(id)
        {
            self.invalidate_pointer_geometry();
        }
    }

    pub(crate) fn invalidate_auto_hit(&mut self, id: NodeId) {
        if self.hit_mode(id) == crate::HitMode::Auto {
            self.invalidate_pointer_geometry();
        }
    }

    /// Reports whether `id` has any live pointer-routed handler, action, capture, or drag/drop binding.
    pub fn has_pointer_event_handler(&self, id: NodeId) -> bool {
        if self.drag_source(id).is_some()
            || self.has_drop_target(id)
            || self.text_clear_target(id).is_some()
        {
            return true;
        }
        if let Some(node) = self.input.nodes.get(id)
            && (node.control_hit_target
                || node.owns_activation
                || node.capture.iter().any(|rule| {
                    rule.events
                        .intersects(CaptureIntercept::POINTER | CaptureIntercept::WHEEL)
                })
                || node.actions.iter().any(|(kind, _)| kind.is_pointer_event()))
        {
            return true;
        }
        self.input.handlers.has_live_pointer_handler(id)
    }

    pub(super) fn set_node_list<A: smallvec::Array>(
        &mut self,
        id: NodeId,
        items: &[A::Item],
        column: fn(&mut NodeInput) -> &mut SmallVec<A>,
    ) where
        A::Item: Clone,
    {
        if let Some(node) = self.input_node(id, !items.is_empty()) {
            let list = column(node);
            list.clear();
            list.extend(items.iter().cloned());
        }
        self.prune_input_node(id);
    }

    accessors! {
        pub(crate) fn event_action(&self, id: NodeId, event: &EventKind) -> Option<ActionId> =
            Some(self.input.nodes.get(id)?.actions.iter().find(|(name, _)| name == event)?.1);
        pub(crate) fn write_binding(&self, id: NodeId, property: &str) -> Option<WriteBinding> =
            find_write_binding(self.editor_bindings(id), property);
        pub(crate) fn open_binding_with_generation(&self, id: NodeId) -> Option<(WriteBinding, u64)> = {
            let node = self.input.nodes.get(id)?;
            Some((find_write_binding(&node.bindings, "open")?, node.open_binding_generation))
        };
        /// Invokes a configured node event using the current dispatch seat.
        #[must_use]
        pub fn trigger(&mut self, source: NodeId, event: &EventKind, source_kind: ChangeSource) -> bool =
            self.trigger_for_seat(source, event, source_kind, self.event_seat());
        /// Invokes a node event on behalf of `seat`. Returns whether the route handled it.
        #[must_use]
        pub fn trigger_for_seat(&mut self, source: NodeId, event: &EventKind, source_kind: ChangeSource, seat: SeatId) -> bool = {
            self.trigger_routed(source, event, source_kind, seat, None)
        };
        pub(super) fn trigger_id(&mut self, source: NodeId, action: ActionId, source_kind: ChangeSource) -> () =
            self.emit_trigger(source, action, None, source_kind, self.event_seat());
        /// Originating seat while handling an input event, or the primary seat outside dispatch.
        pub fn event_seat(&self) -> SeatId = self.current_input_seat().unwrap_or(SeatId::PRIMARY);
        pub(crate) fn cue_origin(&self) -> (ChangeSource, SeatId) = self.input.cue_origin.unwrap_or_else(|| self.input.action_origin.map_or(
            (ChangeSource::Programmatic, SeatId::PRIMARY), |origin| (self.active_input_device_for_seat(origin.seat).source(), origin.seat)));
        /// Returns a recorded menu opening point while its source occupancy remains live.
        pub fn context_menu_point(&self, surface: NodeId, source: NodeId) -> Option<[f32; 2]> = {
            Some(self.context_menu_opening(surface, source)?.point)
        };
        /// Returns the captured command route for that menu opening, when available.
        pub fn context_menu_command_context(&self, surface: NodeId, source: NodeId) -> Option<Arc<CommandContext>> =
            self.context_menu_opening(surface, source)?.context.clone();
        /// Returns the publication serial of the latest live context-menu invocation at this source.
        pub fn context_menu_revision(&self, surface: NodeId, source: NodeId) -> Option<u64> =
            Some(self.context_menu_opening(surface, source)?.revision);
        /// Returns the latest context-menu publication serial on this tree.
        pub fn context_menu_publication_revision(&self) -> u64 = self.input.context_menu_revision;
        fn context_menu_opening(&self, surface: NodeId, source: NodeId) -> Option<&ContextMenuOpening> = {
            self.input.context_points.get(source).filter(|opening| {
                opening.surface == surface && opening.occupant.is_live_in(self)
            })
        };
        pub(crate) fn pointer_point_in_for_device(&self, root: NodeId, device: InputDeviceId, id: PointerId) -> Option<[f32; 2]> = self.pointer_point_for(HoverKey { root, device, id });
        pub(super) fn pointer_point_for(&self, key: HoverKey) -> Option<[f32; 2]> = self.input.pointer_positions.iter()
            .find(|position| position.key() == key).map(|position| position.point);
    }

    /// Visits sources published after `revision`, or returns `None` if history expired.
    pub fn context_menu_sources_since(
        &self,
        revision: u64,
    ) -> Option<impl Iterator<Item = NodeId> + '_> {
        let sources = &self.input.context_menu_sources;
        let count = self
            .context_menu_publication_revision()
            .wrapping_sub(revision);
        (count <= sources.len() as u64).then(|| {
            (1..=count).filter_map(move |offset| {
                let slot = revision.wrapping_add(offset) % sources.len() as u64;
                sources[slot as usize]
            })
        })
    }

    pub(super) fn admits_routed_event(&self, source: NodeId, event: &EventKind) -> bool {
        event.allowed_during_exit()
            || (!self.is_exiting_snapshot(source)
                && !self.layers.is_closed(self.routed_root(source)))
    }

    pub(super) fn trigger_routed(
        &mut self,
        source: NodeId,
        event: &EventKind,
        source_kind: ChangeSource,
        seat: SeatId,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        if !self.admits_routed_event(source, event) {
            return false;
        }
        let cleared = *event == EventKind::Click
            && seat == SeatId::PRIMARY
            && self.clear_linked_text(source, source_kind);
        self.queue_routed_authored_event(source, event, source_kind, seat, pen)
            || self.event_action(source, event).is_some_and(|action| {
                let payload = self
                    .input
                    .nodes
                    .get(source)
                    .and_then(|node| node.event_argument.as_deref())
                    .cloned();
                self.emit_trigger(source, action, payload, source_kind, seat);
                true
            })
            || cleared
    }

    /// Queues a named action with an explicit seat and the current dispatch transaction.
    /// Outside dispatch, the source's surface and a fresh transaction are used.
    pub fn emit_trigger(
        &mut self,
        source: NodeId,
        action: ActionId,
        payload: Option<UiValue>,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        let (surface, tx) = self.trigger_origin(source);
        self.emit_action(UiAction::Trigger {
            source,
            action,
            payload,
            source_kind,
            seat,
            surface,
            tx,
            point: None,
            command_context: self.layer_selection_context(source, seat),
        });
    }

    /// Pairs a presenting root with the identity of the tree that owns it.
    pub fn surface_origin(&self, root: NodeId) -> SurfaceOrigin {
        SurfaceOrigin {
            tree: self.id(),
            root,
        }
    }

    pub(crate) fn trigger_origin(&mut self, source: NodeId) -> (SurfaceOrigin, TransactionId) {
        let new_tx = TransactionId::allocate;
        let (root, tx) = if let Some(origin) = &mut self.input.action_origin {
            (origin.surface, *origin.tx.get_or_insert_with(new_tx))
        } else {
            (self.interaction_root(source), new_tx())
        };
        (self.surface_origin(root), tx)
    }

    /// Shares the input origin with controllers that continue handling the event after dispatch.
    pub fn with_input_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let pointer = self.input.action_origin.and_then(|origin| {
            (origin.seat == seat && origin.surface == surface)
                .then_some(origin.pointer)
                .flatten()
        });
        self.with_action_origin(surface, seat, pointer, run)
    }

    /// Continues a dispatched pointer event in a controller, preserving which capture owns an edit.
    pub fn with_pointer_input_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        device: InputDeviceId,
        pointer: PointerId,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.with_action_origin(surface, seat, Some((device, pointer)), run)
    }

    pub(super) fn with_action_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        pointer: Option<(InputDeviceId, PointerId)>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if self.input.action_origin.is_some_and(|active| {
            (active.surface, active.seat, active.pointer) == (surface, seat, pointer)
        }) {
            return run(self);
        }
        let previous = self.input.action_origin.replace(ActionOrigin {
            surface,
            seat,
            pointer,
            tx: None,
        });
        let result = run(self);
        self.input.action_origin = previous;
        result
    }

    /// Applies deferred state changes with their original input source and seat.
    pub fn with_cue_origin<T>(
        &mut self,
        origin: (ChangeSource, SeatId),
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = self.input.cue_origin.replace(origin);
        let result = run(self);
        self.input.cue_origin = previous;
        result
    }

    /// Routes a context menu invocation with its opening point in the presenting surface.
    #[must_use]
    pub fn trigger_context_menu(
        &mut self,
        source: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
    ) -> bool {
        self.trigger_context_menu_for_target(source, source, source_kind, pointer_point)
    }

    pub(crate) fn trigger_context_menu_for_target(
        &mut self,
        source: NodeId,
        target: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
    ) -> bool {
        self.trigger_routed_context_menu(source, target, source_kind, pointer_point, None)
    }

    pub(super) fn trigger_routed_context_menu(
        &mut self,
        source: NodeId,
        target: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        if !self.admits_routed_event(source, &EventKind::ContextMenu)
            || !self.admits_routed_event(target, &EventKind::ContextMenu)
            || !self.has_node_event(source, &EventKind::ContextMenu)
        {
            return false;
        }
        let (surface, tx) = self.trigger_origin(source);
        let Some(point) = pointer_point
            .or_else(|| self.resolve_context_anchor(surface.root, target))
            .filter(|point| point.iter().all(|value| value.is_finite()))
        else {
            return false;
        };
        let Some(occupant) = self.occupant_id(source) else {
            return false;
        };
        let seat = self.event_seat();
        let command_context = self
            .capture_command_context(surface.root, seat, Some(target))
            .map(Arc::new);
        self.input.context_menu_revision = self.input.context_menu_revision.wrapping_add(1);
        let slot = self.input.context_menu_revision % self.input.context_menu_sources.len() as u64;
        self.input.context_menu_sources[slot as usize] = Some(source);
        self.note(source, Caps::INPUT);
        self.input.context_points.insert(
            source,
            ContextMenuOpening {
                surface: surface.root,
                occupant,
                revision: self.input.context_menu_revision,
                point,
                context: command_context.clone(),
            },
        );
        if self.queue_authored_event(
            source,
            &EventKind::ContextMenu,
            AuthoredEventInput {
                source_kind,
                seat,
                surface,
                tx,
                point: Some(point),
                command_context: command_context.clone(),
                payload: None,
            },
            pen,
        ) {
            return true;
        }
        let Some(action) = self.event_action(source, &EventKind::ContextMenu) else {
            return false;
        };
        let payload = self
            .input
            .nodes
            .get(source)
            .and_then(|node| node.event_argument.as_deref())
            .cloned();
        self.emit_action(UiAction::Trigger {
            source,
            action,
            payload,
            source_kind,
            seat,
            surface,
            tx,
            point: Some(point),
            command_context,
        });
        true
    }

    /// Resolves a keyboard or accessibility context-menu point at the visible inline-start edge.
    pub fn resolve_context_anchor(&self, surface: NodeId, target: NodeId) -> Option<[f32; 2]> {
        let bounds = self.overlay_anchor_bounds(surface, target)?;
        let inline_start = if self.resolved_layout_direction(target).is_rtl() {
            bounds.x + bounds.width
        } else {
            bounds.x
        };
        Some([inline_start, bounds.y + bounds.height])
    }

    /// Emits a two-way update when the authoring policy accepts the edit.
    #[must_use]
    pub fn edit_bound_value(&mut self, source: NodeId, property: &str, edit: ValueEdit) -> bool {
        let Some(binding) = self.write_binding(source, property) else {
            return false;
        };
        if edit.phase != EditPhase::Cancel && !binding.commit.accepts_trigger(edit.trigger) {
            return false;
        }
        self.emit_path_edit(
            source,
            binding.path,
            edit.mode,
            edit.phase,
            edit.source_kind,
        );
        true
    }

    accessors! {
        /// Returns the wrapping activity serial advanced by input dispatch.
        pub fn input_activity(&self) -> u64 = self.input.activity;
        /// Gives a control first claim on activation and pointer gestures over its ancestors.
        pub fn set_control_activation(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) && node.owns_activation != enabled {
                node.owns_activation = enabled;
                self.invalidate_auto_hit(id);
            }
            if !enabled { self.prune_input_node(id); }
        };
        /// Includes a controller part in pointer picking when its style ignores only itself.
        /// The override follows the control and preserves a filter on the entire branch.
        pub fn set_control_hit_target(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) && node.control_hit_target != enabled {
                node.control_hit_target = enabled;
                self.invalidate_pointer_geometry();
            }
            if !enabled { self.prune_input_node(id); }
        };
        pub(crate) fn control_hit_target(&self, id: NodeId) -> bool =
            self.input.nodes.get(id).is_some_and(|node| node.control_hit_target);
        /// Reserves touch motion for a control's drag before ancestor scrolling.
        pub fn set_touch_drag(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) { node.touch_drag = enabled; }
            if !enabled { self.prune_input_node(id); }
        };
        pub(super) fn owns_activation(&self, id: NodeId) -> bool = self.is_text_input(id) || self.is_text_selectable(id)
            || self.input.nodes.get(id).is_some_and(|node| node.owns_activation);
        pub(crate) fn remove_input_node(&mut self, id: NodeId) -> () = {
            if self.input.root == Some(id) { self.input.root = None; }
            if self.has_gamepad_axis_state() { self.clear_gamepad_axes(id); }
            self.input.pointer_positions.retain(|pointer| pointer.root != id);
            self.input.gestures.remove_node(id);
            self.input.ime.remove_node(id);
            self.remove_tooltip(id);
            self.input.context_points.remove(id);
            self.retire_keymap_node(id);
            self.remove_wheel_scroll_target(id);
            self.input.nodes.remove(id);
            self.input.device_projections.remove(id);
            self.input.control_pointer_focus.remove(id);
            self.input.control_focus_modes.remove(id);
            self.retire_authored_input(id);
            self.input.drag_sources.remove(&id);
            self.input.drop_targets.remove(&id);
            self.input.spring_load_targets.remove(&id);
            self.invalidate_drop_destination(id);
        };
        pub(super) fn routed_ancestors(&self, root: NodeId, target: NodeId) -> impl Iterator<Item = NodeId> + '_ =
            successors(Some(target), move |&id| if id == root { None } else { self.route_parent(id) });
        pub(super) fn route(&self, root: NodeId, target: NodeId, path: &mut InputPath) -> () =
            path.extend(self.routed_ancestors(root, target));
        pub(super) fn disabled_in(&self, path: &[NodeId]) -> Option<NodeId> =
            path.iter().copied().find(|&id| self.locally_disabled(id));
        pub(crate) fn interactive_viewport(&self, id: NodeId) -> bool =
            matches!(self.kind(id), Some(NodeKind::Viewport { interactive: true, .. }));
        pub(super) fn blur_pointer_focus(&mut self, root: NodeId, pointer_target: Option<NodeId>) -> () = {
            let seat = self.event_seat();
            if self.focused_for_seat(seat).is_some_and(|id| self.can_interact_for_seat(root, seat, id, Interaction::Pointer)) {
                self.blur_for_pointer_hit(root, seat, pointer_target);
            } else if self.focused_for_seat(seat).is_none() {
                self.cancel_parked_logical_focus_on_pointer_blur(root, seat);
            }
        };
        pub(super) fn activation_owner(&self, path: &[NodeId]) -> Option<NodeId> = path.iter().copied()
            .find(|&id| self.owns_activation(id) || self.has_node_event(id, &EventKind::Click)
                || self.has_node_event(id, &EventKind::DoubleClick));
    }

    pub(super) fn bubble(
        &mut self,
        path: &[NodeId],
        event: &EventKind,
        source: ChangeSource,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        let seat = self.event_seat();
        let handler = path
            .iter()
            .copied()
            .find(|&id| self.trigger_routed(id, event, source, seat, pen));
        if self.is_tracing()
            && let Some(handler) = handler
        {
            self.trace_handler(handler);
        }
        handler.is_some()
    }

    pub(super) fn activate(
        &mut self,
        root: NodeId,
        path: &[NodeId],
        source: ChangeSource,
        seat: SeatId,
        point: [f32; 2],
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        let owner = self.activation_owner(path);
        self.input.activation = owner.or(path.first().copied());
        let editing = self.input.activation.is_some_and(|id| {
            self.focused_for_seat(seat) == Some(id) && self.focus_text_for_seat(root, seat, id)
        });
        let cue = path
            .iter()
            .any(|&id| self.emit_cue(id, CueTrigger::Click, source, seat, point));
        owner.is_some_and(|id| {
            self.trigger_routed(id, &EventKind::Click, source, seat, pen)
                || self.owns_activation(id)
        }) || cue
            || editing
    }
}
