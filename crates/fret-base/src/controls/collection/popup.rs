use crate::controls::ControlAdmission;
use fret_core::{
    ChangeReason, CoreEditProposal,
    behaviors::{LayerKind, Placement, PlacementSize, PresentationSeat},
};
use fret_data::{frame::SettlementOutcome, patch::EventRoute};

use crate::{
    DismissAttempt,
    overlay::{self, FloatingRequest, OverlayRequests, PendingDismiss},
    pending_intent::PendingIntent,
    port::WriteRoute,
    runtime::layers::{delegate_dismiss, has_deliverable_dismiss},
};

use super::*;

#[derive(Debug)]
pub(super) struct CollectionOpenRequest {
    pub(super) origin: PendingIntent<Option<CollectionOpenIntent>, TransactionId>,
    pub(super) open: bool,
    frame: u64,
    pub(super) root: OccupantId,
    pub(super) focus_revision: u64,
    pub(super) command_context: Option<Arc<fret_core::CommandContext>>,
    pub(super) seat: PresentationSeat,
    pub(super) dismissal: Option<PendingDismiss>,
    pub(super) applied: bool,
}

impl CollectionOpenRequest {
    pub(super) fn is_live(&self, tree: &UiTree, trigger: NodeId) -> bool {
        self.root.is_live_in(tree)
            && self.origin.target.node() == trigger
            && self.origin.is_live(tree)
            && tree.interaction_root(trigger) == self.origin.surface.node()
    }

    pub(super) fn focus_is_current(&self, tree: &UiTree) -> bool {
        self.focus_revision == tree.focus_revision_for_seat(self.origin.seat())
            && self
                .command_context
                .as_ref()
                .is_none_or(|context| context.is_valid_in(tree))
    }

    pub(super) fn typeahead_focus_is_current(&self, tree: &UiTree) -> bool {
        self.focus_is_current(tree) && tree.window_has_focus(self.origin.surface.node())
    }

    pub(super) fn has_typeahead(&self) -> bool {
        matches!(
            &self.origin.payload,
            Some(CollectionOpenIntent::Typeahead { .. })
        )
    }
}

impl Collection {
    pub(crate) fn is_controlled_open(&self) -> bool {
        self.authored_open.is_some()
    }

    pub(super) fn has_palette_exit(&self) -> bool {
        !self.palette()
            || self.embedded
            || !self.is_controlled_open()
            || self.open_route().is_some()
            || self.palette_dismiss
            || self.palette_close
    }

    fn open_route(&self) -> Option<WriteRoute> {
        self.open_port
            .as_ref()?
            .route_for(self.open_writer)
            .filter(|route| !matches!(route, WriteRoute::Local))
    }

    pub(super) fn palette_close_pending(&self, tree: &UiTree) -> bool {
        self.palette()
            && self.open_request.as_ref().is_some_and(|request| {
                !request.open
                    && request.is_live(tree, request.origin.target.node())
                    && request.dismissal.is_some_and(|pending| {
                        self.content.and_then(|node| tree.opening_id(node)) == Some(pending.opening)
                    })
            })
    }

    /// Returns the requested state and whether its layer still presents in `tree`.
    pub fn open_state(&self, tree: &UiTree) -> OverlayOpenState {
        let mut open = self.open;
        open.set_presented(self.content.is_some_and(|content| {
            (self.embedded || tree.layer_surface(content).is_some())
                && !tree.pseudo_state(content).contains(P::EXITING)
        }));
        open
    }

    pub(super) fn layer_live(&self, tree: &UiTree) -> bool {
        self.content.is_some_and(|node| {
            tree.layer_surface(node).is_some() && !tree.pseudo_state(node).contains(P::EXITING)
        })
    }

    pub(super) fn palette_fallback_anchor(&self, tree: &UiTree, seat: SeatId) -> Option<NodeId> {
        let content = self.content?;
        tree.focused_for_seat(seat).is_none().then(|| {
            self.resolved_trigger(tree)
                .filter(|&node| !within(tree, node, content) && tree.is_available(node))
        })?
    }

    pub(super) fn popup(&self) -> bool {
        self.kind != ControlKind::Listbox
    }

    pub(in crate::runtime) fn pending_popup_dismissal(&self) -> Option<DismissAttempt> {
        self.open_request
            .as_ref()
            .and_then(|request| request.dismissal)
            .or(self.delegated_dismissal)?
            .attempt
    }

    pub(super) fn accepts_close_readback(
        &mut self,
        tree: &mut UiTree,
        menus: &mut crate::runtime::menus::MenuRuntime,
    ) -> bool {
        let Some(pending) = self
            .open_request
            .take_if(|request| !request.open)
            .and_then(|request| request.dismissal)
            .or_else(|| self.delegated_dismissal.take())
        else {
            return true;
        };
        self.delegated_dismissal = None;
        let surface = tree
            .layer_surface(pending.opening.root().node())
            .unwrap_or_default();
        let accepted = pending.settle(
            tree,
            surface,
            self.open_writer_generation,
            self.content == Some(pending.opening.root().node()),
        );
        if accepted && let Some(attempt) = pending.attempt {
            menus.popup_dismissed(attempt);
        }
        accepted
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn begin_controlled_collection_exit(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        let should_close = {
            let control = &mut self.controls[id];
            let Behavior::Collection(collection) = &mut control.behavior else {
                return;
            };
            collection.authored_open = Some(false);
            collection.observed_open = Some(false);
            collection.accepts_close_readback(tree, &mut self.menus)
        };
        if should_close {
            self.finish_collection_close(tree, id);
        }
    }

    pub(in crate::runtime) fn detached_collection(&self, tree: &UiTree, id: ControlId) -> bool {
        self.collection(id).is_some_and(|collection| {
            !collection.embedded && collection.open.presented != collection.layer_live(tree)
        })
    }

    pub(in crate::runtime) fn retire_collection(&mut self, tree: &mut UiTree, id: ControlId) {
        self.floating.collections.remove(&id);
        self.floating
            .exiting_collections
            .retain(|&other| other != id);
        self.floating.select_presses.retain(|other| *other != id);
        self.active
            .pending_ime_announcements
            .retain(|(pending, _)| *pending != id);
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        let wrapped_trigger = collection.wrapped_trigger.take();
        collection.clear_select_press(tree);
        let rows: SmallVec<[NodeId; 32]> = collection.rows.iter().map(|row| row.node).collect();
        let external = collection.external;
        if collection.popup()
            && let Some(content) = collection.content
        {
            self.floating.unregister(tree, content);
        }
        for node in rows {
            tree.clear_logical_focus_item(node);
            tree.set_control_pointer_focus(node, None);
            if external {
                self.owners.remove(&node);
                if let Some(projector) = &self.projector {
                    projector.clear(tree, node);
                }
            }
        }
        if let Some(target) = wrapped_trigger {
            self.clear_wrapped_popup(tree, target);
        }
    }
}

impl BaseRuntime {
    /// Opens a popup on the given surface, capturing the focused command context for a palette.
    pub fn open_collection(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        seat: SeatId,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        self.sync_collection_if_live(tree, id);
        if self
            .collection(id)
            .is_some_and(|collection| collection.open.presented)
        {
            return self.collection(id).is_some_and(|collection| {
                collection.embedded
                    || collection
                        .content
                        .and_then(|content| tree.layer_surface(content))
                        == Some(surface)
            });
        }
        if self
            .collection(id)
            .is_some_and(|collection| collection.authored_open == Some(false))
        {
            return self.request_collection_open(
                tree,
                surface,
                id,
                seat,
                ChangeSource::Programmatic,
            );
        }
        if !self.collection(id).is_some_and(Collection::multi_combobox) {
            self.cancel(tree, id, false);
        }
        let context = self
            .collection(id)
            .filter(|collection| collection.palette())
            .and_then(|collection| {
                let fallback = collection.palette_fallback_anchor(tree, seat);
                tree.capture_command_context(surface, seat, fallback)
                    .map(Arc::new)
            });
        if !self.present_collection(
            tree,
            surface,
            id,
            tree.capture_presentation_seat(seat),
            context,
            None,
        ) {
            return false;
        }
        if let Some(collection) = self.collection_mut(id) {
            collection.open_request = None;
        }
        self.project(tree, id);
        if let Some(index) = self.collection(id).and_then(Collection::active_index)
            && self.collection(id).is_some_and(|collection| {
                collection.external && collection.bound_node(tree, index).is_none()
            })
        {
            self.highlight(tree, surface, id, index, seat, true);
            if let Some(collection) = self.collection_mut(id) {
                collection.explicit_highlight = false;
            }
        }
        true
    }

    pub(super) fn request_collection_open(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        seat: SeatId,
        source: ChangeSource,
    ) -> bool {
        self.request_collection_open_with_intent(tree, surface, id, seat, source, None)
    }

    pub(super) fn request_collection_open_with_intent(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        seat: SeatId,
        source: ChangeSource,
        intent: Option<CollectionOpenIntent>,
    ) -> bool {
        if self
            .collection(id)
            .is_some_and(|collection| collection.authored_open == Some(false))
        {
            self.propose_collection_open(tree, id, (surface, seat, source), true, intent)
        } else {
            self.open_collection(tree, surface, id, seat)
        }
    }

    pub(super) fn present_collection(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        opening_seat: PresentationSeat,
        context: Option<Arc<fret_core::CommandContext>>,
        admitted_tx: Option<TransactionId>,
    ) -> bool {
        if !tree.is_presentation_seat_live(opening_seat) {
            return false;
        }
        let seat = opening_seat.seat();
        let Some(control) = self.state(id) else {
            return false;
        };
        let Some(collection) = self.collection(id) else {
            return false;
        };
        let Some(content) = collection.content.filter(|_| collection.popup()) else {
            return false;
        };
        if collection.open.presented {
            return collection.embedded || tree.layer_surface(content) == Some(surface);
        }
        if !collection.has_palette_exit() {
            return false;
        }
        let palette = collection.palette();
        if !(ControlAdmission::Routed(surface, seat).allows(
            tree,
            control.root,
            Interaction::Restore,
        ) || palette
            && !collection.embedded
            && tree.interaction_root(control.root) == surface
            && tree.is_available(control.root))
        {
            return false;
        }
        let embedded = collection.embedded;
        let owner = collection.editor_owner(control);
        let anchor = collection.popup_placement_anchor(tree, control.root, content);
        let input = collection.parts.input;
        let embedded_context = embedded
            .then(|| {
                context.clone().or_else(|| {
                    let fallback = collection.palette_fallback_anchor(tree, seat);
                    tree.capture_command_context(surface, seat, fallback)
                        .map(Arc::new)
                })
            })
            .flatten();
        let layer = if palette {
            let Some(input) = input.filter(|&node| within(tree, node, content)) else {
                return false;
            };
            let fallback_anchor = collection.palette_fallback_anchor(tree, seat);
            overlay::layer(content, LayerKind::Modal).with(|layer| {
                layer.anchor = fallback_anchor;
                layer.placement_target =
                    Some(PlacementTarget::ViewportTop(collection.placement_inset));
                layer.initial_focus = Some(input);
                layer.placement_size = PlacementSize::FIT_AVAILABLE_MAIN;
                layer.block_shortcuts = true;
                if let Some(color) = collection.scrim_color {
                    layer.scrim_color = color;
                }
                layer.backdrop_blur = collection.backdrop_blur;
            })
        } else {
            let Some(anchor) = anchor.filter(|&node| {
                ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Restore)
            }) else {
                return false;
            };
            let logical_opener =
                collection.popup_logical_opener(tree, control.root, content, anchor);
            overlay::layer(content, LayerKind::Popover).with(|layer| {
                layer.anchor = Some(logical_opener);
                layer.placement_target = Some(PlacementTarget::Anchor(anchor));
                layer.placement = Some(
                    Placement::default().with(|placement| placement.gap = collection.placement_gap),
                );
                layer.placement_size =
                    PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN;
                layer.entrance_slide_px = 4.0;
                layer.hide_when_detached = true;
                layer.initial_focus = input.filter(|&node| within(tree, node, content));
            })
        }
        .with(|layer| {
            crate::overlay::apply_managed_layer_policy(
                layer,
                crate::overlay::OverlayDismissMode::SwallowOutsidePress,
            );
            layer.dismiss_on_escape = !(palette && collection.has_parent_page);
            layer.dismiss_on_focus_outside = !palette;
            layer.focus_outside_requires_receipt = collection.is_controlled_open();
            layer.auto_focus = palette;
            layer.dismiss_on_backdrop = true;
        });
        let mut request = FloatingRequest::new(surface, opening_seat, layer);
        request.command = context;
        let control = &mut self.controls[id];
        let Behavior::Collection(collection) = &mut control.behavior else {
            return false;
        };
        if collection.exiting {
            collection.end_exit(tree, &mut self.owners);
            self.floating
                .exiting_collections
                .retain(|&other| other != id);
        }
        collection.open.set_requested_open(true);
        collection.request_active_reveal();
        collection.execution_frame = None;
        let opening = if embedded {
            tree.set_control_hidden(content, false);
            collection.open.set_presented(true);
            None
        } else {
            let presented = self.floating.present(tree, request).is_ok();
            if !presented && !self.floating.is_suspended(tree, content) {
                collection.open.set_requested_open(false);
                return false;
            }
            tree.set_control_hidden(content, false);
            collection.open.set_presented(presented);
            self.floating.collections.insert(id);
            self.floating.opening(tree, content)
        };
        collection.embedded_context = embedded_context;
        collection.opening_seat = seat;
        collection.bind_presented_select_press(tree, admitted_tx, opening);
        if collection.select_press.is_none() {
            self.floating.select_presses.retain(|other| *other != id);
        }
        collection.sync_bound_query(tree, None);
        collection.sync_row_visibility(tree, control.root);
        collection.active = collection
            .selected_index(tree, &control.value_state.accepted)
            .or_else(|| collection.initial_active(tree));
        if collection.registered_palette() {
            collection.refresh_commands(tree);
            collection.fit_command_window(true);
            collection.sync_command_slots(tree);
            collection.index_rows();
        }
        if collection.open.presented
            && let Some(owner) = owner.filter(|&node| tree.focused_for_seat(seat) != Some(node))
        {
            let _ = tree.set_focus_for_seat(surface, seat, owner);
        }
        if collection.kind == ControlKind::Select {
            collection.select_opener = owner
                .and_then(|node| tree.occupant_id(node))
                .map(|opener| (opener, tree.focus_intent_revision_for_seat(seat)));
        }
        self.track_collection_reveal(id);
        true
    }

    fn sync_collection_if_live(&mut self, tree: &mut UiTree, id: ControlId) {
        if self.collection(id).is_some() {
            self.sync_collection(tree, id);
        }
    }

    /// Resolves an outside press or Escape delivered through [`UiTree::drain_dismiss_attempts`].
    pub fn resolve_collection_dismissal(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        attempt: DismissAttempt,
        accept: bool,
    ) -> bool {
        if !self.owns(tree, store) {
            return false;
        }
        let Some(owner) = self
            .part_owner(attempt.root)
            .filter(|owner| owner.part == CONTENT)
        else {
            return false;
        };
        let Some(collection) = self
            .collection(owner.control)
            .filter(|collection| collection.content == Some(attempt.root))
        else {
            return false;
        };
        if !accept || !tree.is_current_dismiss_attempt(attempt) {
            return tree.resolve_dismiss_attempt(attempt, false);
        }
        if collection.is_controlled_open() {
            return self.request_collection_close(
                tree,
                store,
                owner.control,
                EditOrigin {
                    target: attempt.root,
                    surface: attempt.surface,
                    seat: attempt.seat,
                    source: attempt.source,
                },
                Some(attempt),
            );
        }
        if tree.resolve_dismiss_attempt(attempt, true) {
            self.close_collection(tree, store, owner.control, attempt.source);
            self.menus.popup_dismissed(attempt);
            true
        } else {
            false
        }
    }

    pub(in crate::runtime) fn collection_accepted(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        key: EditKey,
    ) {
        let Some(control) = self.controls.get_mut(key.control()) else {
            return;
        };
        let collection = match &mut control.behavior {
            Behavior::Collection(collection) => collection,
            Behavior::TreeView(view) => {
                view.selection_accepted(key);
                return;
            }
            _ => return,
        };
        let cursor = collection
            .pending_cursor
            .take_if(|(pending, _)| *pending == key);
        let cleared = collection
            .pending_clear
            .take_if(|pending| *pending == key)
            .is_some();
        let query_changed = collection.query_changed_since_submit(key);
        collection
            .submitted_query
            .take_if(|(pending, _)| *pending == key);
        let close = collection.popup()
            && collection.close_on_select
            && !cleared
            && (!collection.multiple || cursor.is_some())
            && !query_changed
            && !collection.has_active_ime(tree);
        if (cleared || collection.multi_combobox() && cursor.is_some())
            && !query_changed
            && !collection.has_active_ime(tree)
        {
            // Keep the accepted option as the accessible active descendant while
            // restoring the unfiltered list for the next query.
            collection.inline_input_value = SmolStr::default();
            collection.clear_query();
            collection.querying = false;
            collection.editor_edited = false;
            collection.parts.chip_cursor = None;
            if cleared {
                collection.free_text = None;
            }
        }
        if let Some((_, cursor)) = cursor {
            collection.selection.set_cursor(key.seat(), cursor);
        }
        if let Some((_, free_text)) = collection
            .pending_text
            .take_if(|(pending, _)| *pending == key)
        {
            if !query_changed {
                collection.querying = false;
                collection.editor_edited = false;
            }
            collection.free_text = free_text
                .filter(|text| control.value_state.accepted.as_str() == Some(text.as_str()));
        }
        collection.sync_selection(tree, &control.value_state.accepted);
        if !collection.palette()
            && !query_changed
            && !collection.has_active_ime(tree)
            && collection.has_inline_input(tree)
            && !collection.multi_combobox()
        {
            collection.inline_input_value = collection.value_label(&control.value_state.accepted);
            collection.clear_query();
            collection.querying = false;
            collection.editor_edited = false;
        }
        if close {
            self.close_collection(
                tree,
                store,
                key.control(),
                tree.active_input_device_for_seat(key.seat()).source(),
            );
            if self
                .collection(key.control())
                .is_some_and(|collection| collection.open.presented)
            {
                self.project(tree, key.control());
            }
        } else {
            self.project(tree, key.control());
        }
    }

    pub(super) fn close_collection(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        id: ControlId,
        source: ChangeSource,
    ) {
        if let Some((collection, content)) = self
            .collection(id)
            .filter(|collection| {
                collection.open.presented
                    && (collection.embedded || collection.layer_live(tree))
                    && collection.is_controlled_open()
            })
            .and_then(|collection| Some((collection, collection.content?)))
        {
            self.request_collection_close(
                tree,
                store,
                id,
                EditOrigin {
                    target: content,
                    surface: tree.interaction_root(self.controls[id].root),
                    seat: collection.opening_seat,
                    source,
                },
                None,
            );
            return;
        }
        self.retire_collection_presentation(tree, id);
        self.project(tree, id);
    }

    fn request_collection_close(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        id: ControlId,
        origin: EditOrigin,
        attempt: Option<DismissAttempt>,
    ) -> bool {
        let EditOrigin {
            target: content,
            surface,
            seat,
            source,
        } = origin;
        let Some(collection) = self.collection(id) else {
            return false;
        };
        let mut dismissal =
            PendingDismiss::capture(tree, content, seat, collection.open_writer_generation);
        if let Some(attempt) = attempt {
            if !tree.resolve_dismiss_attempt(attempt, false) {
                return false;
            }
            if let Some(pending) = &mut dismissal {
                pending.attempt = Some(attempt);
                *pending = pending.delivered();
            }
        }
        if self.propose_collection_open(tree, id, (surface, seat, source), false, None) {
            if attempt.is_some()
                && let Some(collection) = self.collection_mut(id)
                && let Some(request) = &mut collection.open_request
            {
                request.dismissal = dismissal;
            }
            return true;
        }
        let delegated = has_deliverable_dismiss(tree, store, content)
            && delegate_dismiss(tree, content, seat, source, None);
        if delegated && let Some(collection) = self.collection_mut(id) {
            collection.delegated_dismissal = dismissal;
        }
        delegated || attempt.is_some()
    }

    pub(super) fn finish_collection_close(&mut self, tree: &mut UiTree, id: ControlId) {
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        collection.close(tree, &mut self.owners, &mut self.floating);
        let exiting = collection.exiting;
        self.floating.collections.remove(&id);
        self.floating.select_presses.retain(|other| *other != id);
        if exiting && !self.floating.exiting_collections.contains(&id) {
            self.floating.exiting_collections.push(id);
        }
        self.active
            .pending_ime_announcements
            .retain(|(pending, _)| *pending != id);
    }

    pub(super) fn retire_collection_presentation(&mut self, tree: &mut UiTree, id: ControlId) {
        self.finish_collection_close(tree, id);
        self.cancel(tree, id, false);
    }

    pub(in crate::runtime) fn reconcile_exiting_collections(&mut self, tree: &mut UiTree) {
        if self.floating.exiting_collections.is_empty() {
            return;
        }
        let mut finished = std::mem::take(&mut self.floating.exiting_collections_scratch);
        finished.clear();
        self.floating.exiting_collections.retain(|id| {
            let id = *id;
            let Some(collection) =
                self.controls
                    .get(id)
                    .and_then(|control| match &control.behavior {
                        Behavior::Collection(collection) => Some(collection),
                        _ => None,
                    })
            else {
                return false;
            };
            if !collection.exiting {
                return false;
            }
            let still_exiting = collection
                .content
                .is_some_and(|node| tree.pseudo_state(node).contains(P::EXITING));
            if !still_exiting {
                finished.push(id);
                return false;
            }
            true
        });
        for &id in &finished {
            if self.controls.contains_key(id) {
                self.project(tree, id);
            }
        }
        finished.clear();
        self.floating.exiting_collections_scratch = finished;
    }

    fn propose_collection_open(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        (surface, seat, source): (NodeId, SeatId, ChangeSource),
        open: bool,
        intent: Option<CollectionOpenIntent>,
    ) -> bool {
        let frame = self.frame;
        let root = self.controls[id].root;
        let Some(collection) = self.collection_mut(id) else {
            return false;
        };
        if collection.authored_open == Some(open) && (open || !collection.open.requested_open) {
            return true;
        }
        let trigger = collection
            .parts
            .trigger
            .or(collection.parts.input)
            .unwrap_or(root);
        if !open && collection.palette_close_pending(tree) {
            return true;
        }
        if collection.open_request.as_ref().is_some_and(|request| {
            (request.frame == frame || open && collection.palette())
                && request.open == open
                && request.origin.seat() == seat
                && request.origin.is_on_surface(surface)
                && request.is_live(tree, trigger)
                && (!request.has_typeahead() || request.typeahead_focus_is_current(tree))
        }) {
            return true;
        }
        collection.open_request = None;
        collection.clear_select_press(tree);
        let (Some(route), Some(root), Some(trigger), Some(surface)) = (
            collection.open_route(),
            tree.occupant_id(root),
            tree.occupant_id(trigger),
            tree.occupant_id(surface),
        ) else {
            return false;
        };
        let tx = TransactionId::allocate();
        let value = UiValue::Bool(open);
        let origin = tree.surface_origin(surface.node());
        let command_context = (open && collection.palette())
            .then(|| {
                let fallback = collection.palette_fallback_anchor(tree, seat);
                tree.capture_command_context(surface.node(), seat, fallback)
                    .map(Arc::new)
            })
            .flatten();
        let proposal = CoreEditProposal::absolute(
            tx,
            EditPhase::Commit,
            value.clone(),
            ChangeReason::TriggerToggle,
            seat,
            origin,
        )
        .with_occupant(trigger)
        .with_writer(collection.open_writer);
        let request = fret_core::input::AuthoredEventInput {
            source_kind: source,
            seat,
            surface: origin,
            tx,
            point: None,
            command_context: command_context.clone(),
            payload: Some(value),
        };
        let queued = match route {
            WriteRoute::LocalPath(path) => {
                let begin = proposal.clone().with_phase(EditPhase::Begin);
                tree.queue_path_proposal(root, path, None, source, begin, false)
                    && tree.queue_path_proposal(root, path, None, source, proposal, true)
            }
            WriteRoute::HostPath(path) => {
                tree.queue_path_proposal(root, path, None, source, proposal, false)
            }
            WriteRoute::AuthoredRequest { event, generation } => EventRoute::Authored(generation)
                .dispatch_proposal(
                    tree,
                    root.node(),
                    trigger.node(),
                    &EventKind::named(event),
                    request,
                    proposal.with_occupant(root),
                ),
            _ => route.dispatch_request(tree, root.node(), request),
        };
        if queued {
            collection.open_request = Some(CollectionOpenRequest {
                origin: PendingIntent::from_occupants(
                    tx,
                    surface,
                    trigger,
                    tree.seat_stamp(seat),
                    intent,
                ),
                open,
                frame,
                root,
                focus_revision: tree.focus_revision_for_seat(seat),
                command_context,
                seat: tree.capture_presentation_seat(seat),
                dismissal: (!open)
                    .then(|| {
                        PendingDismiss::capture(
                            tree,
                            collection.content?,
                            seat,
                            collection.open_writer_generation,
                        )
                    })
                    .flatten(),
                applied: false,
            });
        }
        queued
    }

    /// Delivers a terminal receipt for a controlled popup's `open` request.
    /// Apply receipts before projecting the corresponding authoritative `open` value.
    pub fn settle_collection_open_request(
        &mut self,
        tree: &UiTree,
        occupant: OccupantId,
        tx: TransactionId,
        outcome: SettlementOutcome,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        let Some(id) = self.control(occupant.node()) else {
            return false;
        };
        let Some(collection) = self.collection_mut(id) else {
            return false;
        };
        let palette = collection.palette();
        let palette_close_pending = collection.palette_close_pending(tree);
        let Some(request) = collection
            .open_request
            .as_mut()
            .filter(|request| request.origin.matches_key(&tx) && request.root == occupant)
        else {
            return false;
        };
        if matches!(outcome, SettlementOutcome::Applied { .. })
            && (request.open && (palette || request.is_live(tree, request.origin.target.node()))
                || !request.open)
        {
            request.applied = true;
        } else {
            if palette_close_pending {
                collection.execution_frame = None;
            }
            collection.open_request = None;
        }
        true
    }
}

impl Collection {
    pub(super) fn end_exit(
        &mut self,
        tree: &mut UiTree,
        owners: &mut FxHashMap<NodeId, PartOwner>,
    ) {
        self.exiting = false;
        self.remote.failure_pending = false;
        if self.kind == ControlKind::Autocomplete && self.querying {
            self.clear_query();
            self.visible = None;
            self.positions.clear();
        } else {
            self.reset_search();
        }
        self.query_read_pending = self.bound_query.is_some();
        if let Some((revision, items)) = self.deferred_items.take()
            && !self.remote.stale_delivery
            && revision == self.remote.revision
            && revision.is_none_or(|token| token == self.query_revision)
        {
            if self.external {
                self.replace_external_items(tree, items, self.parts.trigger, owners);
            } else {
                let previous = self.replace_items(items);
                self.items_replaced(tree, &previous);
            }
        }
    }

    pub(super) fn close(
        &mut self,
        tree: &mut UiTree,
        owners: &mut FxHashMap<NodeId, PartOwner>,
        floating: &mut OverlayRequests,
    ) {
        self.clear_select_press(tree);
        if let Some(content) = self.content {
            if self.embedded {
                tree.set_control_hidden(content, true);
            } else {
                let _ = floating.retire(tree, content);
            }
            self.exiting = tree.pseudo_state(content).contains(P::EXITING);
        }
        // A virtual row can keep the focused slot while its item changes.
        // Recover only the opening seat's unchanged focus, never a later user choice.
        let seat = self.opening_seat;
        if let Some((opener, intent)) = self.select_opener.take()
            && !opener.is_live_in(tree)
            && tree.focused_for_seat(seat) == Some(opener.node())
            && tree.focus_intent_revision_for_seat(seat) == intent
        {
            tree.clear_focus_for_seat(seat);
            tree.recover_reset_focus(seat, opener.node(), |node| node == opener.node());
        }
        self.open.set_requested_open(false);
        self.remote.failure_pending = false;
        self.clear_pending_reveal();
        self.execution_frame = None;
        self.open_request = None;
        self.clear_focus();
        self.pending_cursor = None;
        self.pending_clear = None;
        self.pending_text = None;
        self.embedded_context = None;
        if !self.exiting {
            self.end_exit(tree, owners);
        }
    }

    pub(super) fn popup_placement_anchor(
        &self,
        tree: &UiTree,
        root: NodeId,
        content: NodeId,
    ) -> Option<NodeId> {
        let fallback = match self.kind {
            ControlKind::Listbox => Some(root),
            ControlKind::Select => self.parts.trigger,
            _ => self.parts.input,
        };
        self.parts
            .anchor
            .or(self.parts.trigger)
            .or(fallback)
            .filter(|&node| !within(tree, node, content) && tree.kind(node).is_some())
    }

    pub(super) fn popup_logical_opener(
        &self,
        tree: &UiTree,
        root: NodeId,
        content: NodeId,
        placement_anchor: NodeId,
    ) -> NodeId {
        if self.multi_combobox() {
            // The chips belong to the opener even when they sit beside the input.
            return root;
        }
        let opener_parts = [
            self.parts.anchor,
            self.parts.trigger,
            self.parts.input,
            self.parts.clear,
        ];
        let all_contained = opener_parts
            .into_iter()
            .flatten()
            .filter(|&node| !within(tree, node, content) && tree.kind(node).is_some())
            .all(|node| within(tree, node, placement_anchor));
        if all_contained {
            placement_anchor
        } else {
            root
        }
    }
}
