use std::hash::Hash;

use fret_data::{
    VirtualRowPool, VirtualRowPoolError,
    patch::{MountedBlueprint, VirtualAdapterError, VirtualWindowSnapshot},
};

use crate::virtual_axis::{VirtualFocusOutcome, VirtualFocusRequest};

use super::*;

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Row {
    pub(super) node: NodeId,
    pub(super) occupant: Option<OccupantId>,
    pub(super) index: usize,
    pub(super) label: Option<NodeId>,
    pub(super) shortcut: Option<NodeId>,
    pub(super) reason: Option<NodeId>,
    pub(super) bound_layout: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeferredReveal {
    pub(super) surface: Option<NodeId>,
    pub(super) seat: Option<SeatId>,
    pub(super) key: Option<RowKey>,
    pub(super) occupant: Option<OccupantId>,
    pub(super) deferred_surface_layout: Option<u64>,
    pub(super) wait_for_settled_feedback: bool,
}

impl Collection {
    pub(super) fn has_pending_reveal(&self) -> bool {
        self.pending_reveal.is_some()
    }

    pub(super) fn request_active_reveal(&mut self) {
        self.pending_reveal = Some(DeferredReveal {
            surface: None,
            seat: None,
            key: None,
            occupant: None,
            deferred_surface_layout: None,
            wait_for_settled_feedback: self.external || self.authored_virtual,
        });
    }

    pub(super) fn clear_pending_reveal(&mut self) {
        self.pending_reveal = None;
    }

    pub(super) fn reveal_surface(&self, tree: &UiTree, content: NodeId) -> Option<NodeId> {
        if self.popup() && !self.embedded && tree.layer_open_generation(content).is_some() {
            tree.layer_surface(content)
        } else {
            Some(tree.interaction_root(content))
        }
    }

    pub(super) fn row_layout_pending(&self, tree: &UiTree, content: NodeId, node: NodeId) -> bool {
        if tree.bounds(node).is_none()
            || tree.local_bounds(node).is_none()
            || tree.bounds(content).is_none()
        {
            return true;
        }
        let surface_layout = tree.surface_layout_revision(content);
        if let Some(index) = self.active
            && let Some(row) = self.mounted.get(&index)
            && row.node == node
            && row.bound_layout == Some(surface_layout)
        {
            return true;
        }
        // Check ancestors from target row up to owning viewport/content container.
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if tree.node_layout_pending(current) {
                return true;
            }
            if current == content {
                break;
            }
            cursor = tree.parent(current);
        }
        // Check descendants of the row root (catches reused slots whose inner text grew).
        let mut stack: SmallVec<[NodeId; 16]> = SmallVec::new();
        stack.extend_from_slice(tree.children(node));
        let mut visited = 0usize;
        while let Some(child) = stack.pop() {
            if tree.node_layout_pending(child) {
                return true;
            }
            visited += 1;
            if visited < 256 {
                stack.extend_from_slice(tree.children(child));
            }
        }
        false
    }
    /// Logical item index to reveal in a caller-owned virtual window.
    /// The request is consumed when the window binds that item to a live row.
    pub fn pending_focus_index(&self, tree: &UiTree) -> Option<usize> {
        self.next_reveal(tree).map(|(_, index)| index)
    }

    /// Stable logical key the window owner should realize before keyboard activation.
    pub fn pending_reveal_key(&self, tree: &UiTree) -> Option<&str> {
        self.pending_reveal_row_key(tree)?.as_str()
    }

    /// Typed logical key the window owner should realize next.
    pub fn pending_reveal_row_key(&self, tree: &UiTree) -> Option<&RowKey> {
        let (seat, _) = self.next_reveal(tree)?;
        self.pending_reveal_row_key_for_seat(tree, seat)
    }

    /// Logical index awaiting realization for this seat.
    pub fn pending_focus_index_for_seat(&self, tree: &UiTree, seat: SeatId) -> Option<usize> {
        self.reveal_index(tree, self.focus.get(seat)?)
    }

    pub(super) fn reveal_index(
        &self,
        tree: &UiTree,
        request: &VirtualFocusRequest<RowKey>,
    ) -> Option<usize> {
        if !request.is_current(tree, request.owner())
            || self.popup() && !self.presented_on(tree, request.surface)
        {
            return None;
        }
        self.focus_index(tree, &request.key)
    }

    /// Stable logical key awaiting realization for this seat.
    pub fn pending_reveal_key_for_seat(&self, tree: &UiTree, seat: SeatId) -> Option<&str> {
        self.pending_reveal_row_key_for_seat(tree, seat)?.as_str()
    }

    /// Typed logical key awaiting realization for this seat.
    pub fn pending_reveal_row_key_for_seat(&self, tree: &UiTree, seat: SeatId) -> Option<&RowKey> {
        self.pending_focus_index_for_seat(tree, seat)?;
        Some(&self.focus.get(seat)?.key)
    }

    fn next_reveal(&self, tree: &UiTree) -> Option<(SeatId, usize)> {
        self.focus
            .iter()
            .filter_map(|request| Some((request.seat, self.reveal_index(tree, request)?)))
            .min_by_key(|&(seat, _)| seat)
    }

    pub(super) fn row_index(&self, row: Row) -> usize {
        if self.registered_palette() {
            self.result_offset + row.index
        } else {
            row.index
        }
    }

    pub(super) fn live_row(&self, tree: &UiTree, row: Row) -> bool {
        row.occupant
            .is_some_and(|occupant| occupant.is_live_in(tree))
            && (!self.external
                || if self.authored_virtual {
                    self.content
                        .is_some_and(|content| within(tree, row.node, content))
                } else {
                    tree.parent(row.node) == self.content
                })
    }

    pub(super) fn active_node(&self, tree: &UiTree) -> Option<NodeId> {
        self.active
            .and_then(|index| self.eligible_bound_node(tree, index))
    }

    pub(super) fn eligible_bound_node(&self, tree: &UiTree, index: usize) -> Option<NodeId> {
        self.enabled_live(tree, index).then_some(())?;
        let node = self.bound_node(tree, index)?;
        (!tree.semantic_flags(node).contains(F::HIDDEN)).then_some(node)
    }

    pub(super) fn sync_row_visibility(&mut self, tree: &mut UiTree, root: NodeId) {
        for &row in &self.rows {
            if !self.live_row(tree, row) {
                continue;
            }
            // A loading row was inert in the previous projection. Restore its
            // eligibility before reanchoring the highlight, including when a
            // keyed node survives the response and moves to another position.
            if !self.blocked() && tree.control_semantics(row.node).is_some_and(|s| s.inert) {
                tree.set_control_semantics(row.node, None);
            }
            if !self.registered_palette() {
                let visible = self.position(self.row_index(row)).is_some();
                tree.set_control_hidden(row.node, !visible);
            }
        }
        if !self.parts.groups.is_empty() || !self.parts.separators.is_empty() {
            self.index_visible_paths(tree, root);
            let visible = &self.parts.visible_paths;
            for &group in self.parts.groups.keys() {
                tree.set_control_hidden(group, visible.get(&group) != Some(&true));
            }
        }
    }

    pub(super) fn bound_node(&self, tree: &UiTree, index: usize) -> Option<NodeId> {
        let row = *self.mounted.get(&index)?;
        self.live_row(tree, row).then_some(row.node)
    }

    pub(super) fn index_rows(&mut self) {
        self.mounted.clear();
        self.row_nodes.clear();
        for offset in 0..self.rows.len() {
            let row = self.rows[offset];
            let index = self.row_index(row);
            self.mounted.insert(index, row);
            self.row_nodes.insert(row.node, index);
        }
    }

    pub(super) fn focus_index(&self, tree: &UiTree, key: &RowKey) -> Option<usize> {
        let index = *self.indices.get(key)?;
        self.enabled_live(tree, index).then_some(index)
    }

    fn presented_on(&self, tree: &UiTree, surface: NodeId) -> bool {
        self.open.presented
            && self.content.is_some_and(|content| {
                if self.embedded {
                    tree.interaction_root(content) == surface
                } else {
                    tree.layer_surface(content) == Some(surface)
                }
            })
    }

    fn item_focus_outcome(
        &self,
        tree: &UiTree,
        request: &VirtualFocusRequest<RowKey>,
    ) -> VirtualFocusOutcome<usize> {
        let Some(index) = self.reveal_index(tree, request) else {
            return VirtualFocusOutcome::Rejected;
        };
        let candidate = match self.mounted.get(&index) {
            Some(&row) if self.live_row(tree, row) => row.occupant,
            Some(_) => return VirtualFocusOutcome::Rejected,
            None => None,
        };
        match request.resolve_candidate(tree, candidate) {
            VirtualFocusOutcome::Pending => VirtualFocusOutcome::Pending,
            VirtualFocusOutcome::Ready(_) => VirtualFocusOutcome::Ready(index),
            VirtualFocusOutcome::Rejected => VirtualFocusOutcome::Rejected,
        }
    }
}

impl BaseRuntime {
    /// Stages an authored collection window with its current keyboard targets pinned.
    /// Include the pinned row payloads in `snapshot`; mount admission checks the complete window.
    pub fn stage_collection_window(
        &self,
        tree: &UiTree,
        mount: &mut MountedBlueprint,
        id: ControlId,
        adapter: &str,
        snapshot: VirtualWindowSnapshot,
    ) -> Result<bool, VirtualAdapterError> {
        let Some(collection) = self.collection(id) else {
            return Ok(false);
        };
        let control = &self.controls[id];
        if self.owner.is_none_or(|owner| owner.0 != tree.id())
            || !self.control_owned_by(id, mount.root_instance())
        {
            return Ok(false);
        }
        let mut pins = SmallVec::<[_; 4]>::new();
        if let Some(owner) = collection.editor_owner(control) {
            let seats = tree
                .focused_seats()
                .filter_map(|(seat, focus)| (focus == owner).then_some(seat));
            let presented =
                (collection.editable() && collection.open.presented).then_some(SeatId::PRIMARY);
            let mut seen = SmallVec::<[SeatId; 4]>::new();
            for seat in seats.chain(presented) {
                if seen.contains(&seat) {
                    continue;
                }
                seen.push(seat);
                if collection.create_is_active(tree, seat) {
                    continue;
                }
                let index = collection
                    .focus
                    .cursor(seat)
                    .and_then(|key| collection.focus_index(tree, key))
                    .or_else(|| {
                        (collection.focus_seat.unwrap_or(SeatId::PRIMARY) == seat)
                            .then_some(collection.active)
                            .flatten()
                    })
                    .or_else(|| collection.cursor_index(tree, control.accepted_value(), seat));

                let Some(row) = index.and_then(|index| collection.eligible_bound_node(tree, index))
                else {
                    continue;
                };
                let Some(lease) = mount.virtual_row_lease_for_node(tree, row) else {
                    continue;
                };
                if let Some(pin) = mount.lease_virtual_row_key(
                    tree,
                    lease.occupant().node,
                    adapter,
                    snapshot.revision().generation,
                )? {
                    pins.push(pin);
                }
            }
        }
        mount.set_virtual_adapter(adapter, snapshot.pin_keys(pins))?;
        Ok(true)
    }

    pub(in crate::runtime) fn restore_collection_item(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        request: fret_core::behaviors::LogicalFocusRestore,
    ) {
        let Some(collection) = self.collection(id) else {
            return;
        };
        if collection
            .pending_focus_index_for_seat(tree, request.seat)
            .is_some()
        {
            return;
        }
        let anchor = VirtualFocusAnchor::new(
            RowKey::from_focus_key(request.key.as_str()),
            request.previous_index,
        );
        let index = anchor.resolve_index(
            collection.items.len(),
            |key| collection.indices.get(key.as_ref()?).copied(),
            |index| collection.enabled_live(tree, index),
        );
        if let Some(key) = index
            .and_then(|index| collection.items.get(index))
            .map(|item| item.key.clone())
        {
            self.focus_collection_item_by_key(tree, request.surface, id, &key, request.seat);
        }
    }

    pub(super) fn track_collection_reveal(&mut self, id: ControlId) {
        if self
            .collection(id)
            .is_some_and(Collection::has_pending_reveal)
        {
            self.pending_collection_reveals.insert(id);
        } else {
            self.pending_collection_reveals.remove(&id);
        }
    }

    pub(in crate::runtime) fn schedule_collection_reveal(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        let mounts_settled = !self.defer_collection_reveals;
        let _ = self.try_consume_collection_reveal(tree, id, mounts_settled);
    }

    fn try_consume_collection_reveal(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        mounts_settled: bool,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            self.pending_collection_reveals.remove(&id);
            return false;
        };
        let Behavior::Collection(collection) = &control.behavior else {
            self.pending_collection_reveals.remove(&id);
            return false;
        };
        let Some(reveal) = collection.pending_reveal.as_ref() else {
            self.pending_collection_reveals.remove(&id);
            return false;
        };
        if collection.popup() && !collection.open.presented {
            if !collection.open.requested_open {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
            } else {
                self.pending_collection_reveals.insert(id);
            }
            return false;
        }
        // Validate keyed reveal target against current highlight, focus seat, and occupant.
        if let Some(req_key) = &reveal.key
            && collection.highlighted_row_key() != Some(req_key)
        {
            if let Some(collection) = self.collection_mut(id) {
                collection.clear_pending_reveal();
            }
            self.pending_collection_reveals.remove(&id);
            return false;
        }
        if let Some(seat) = reveal.seat
            && !collection.popup()
        {
            let owner = collection.editor_owner(control);
            let still_focused = collection.focus_seat == Some(seat)
                && owner.is_some_and(|owner| {
                    tree.focused_for_seat(seat)
                        .is_some_and(|focus| focus == owner || within(tree, focus, owner))
                });
            if !still_focused {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
                return false;
            }
        }
        let Some(content) = collection.content else {
            if !collection.popup() || !collection.open.requested_open {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
            } else {
                self.pending_collection_reveals.insert(id);
            }
            return false;
        };
        let Some(node) = collection.active_node(tree) else {
            if !collection.external && (!collection.popup() || !collection.open.requested_open) {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
            } else {
                self.pending_collection_reveals.insert(id);
            }
            return false;
        };
        if let Some(expected_occupant) = reveal.occupant
            && expected_occupant.is_live_in(tree)
            && tree.occupant_id(node) != Some(expected_occupant)
        {
            if let Some(collection) = self.collection_mut(id) {
                collection.clear_pending_reveal();
            }
            self.pending_collection_reveals.remove(&id);
            return false;
        }
        let target_surface = collection.reveal_surface(tree, content);
        if let Some(expected_surface) = reveal.surface
            && target_surface != Some(expected_surface)
        {
            if target_surface.is_none() {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
            } else {
                self.pending_collection_reveals.insert(id);
            }
            return false;
        }
        let surface_layout = tree.surface_layout_revision(content);
        let layout_advanced = reveal
            .deferred_surface_layout
            .is_none_or(|rev| rev != surface_layout);
        let row_pending = collection.row_layout_pending(tree, content, node);
        let is_popup_layer = tree.layer_open_generation(content).is_some();
        let wait_feedback = reveal.wait_for_settled_feedback
            || collection.authored_virtual
            || (collection.external && row_pending);

        if wait_feedback && (!mounts_settled || !layout_advanced || row_pending) {
            self.pending_collection_reveals.insert(id);
            return false;
        }
        if is_popup_layer && tree.bounds(node).is_none() {
            if !wait_feedback {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
                tree.reveal_after_layout(content, node);
            } else {
                self.pending_collection_reveals.insert(id);
            }
            return false;
        }
        if !layout_advanced
            || row_pending
            || tree.bounds(node).is_none()
            || tree.bounds(content).is_none()
        {
            self.pending_collection_reveals.insert(id);
            return false;
        }
        let target_surface = target_surface.unwrap_or_else(|| tree.interaction_root(content));
        if let Some(collection) = self.collection_mut(id) {
            collection.clear_pending_reveal();
        }
        self.pending_collection_reveals.remove(&id);
        let before = tree.scroll_revision();
        let _ = tree.scroll_into_view(target_surface, node);
        tree.scroll_revision() != before
    }

    pub(crate) fn has_pending_collection_reveal(&self, tree: &UiTree) -> bool {
        self.pending_collection_reveals.iter().any(|&id| {
            let Some(control) = self.controls.get(id) else {
                return false;
            };
            let Behavior::Collection(collection) = &control.behavior else {
                return false;
            };
            let Some(reveal) = &collection.pending_reveal else {
                return false;
            };
            if collection.popup() && !collection.open.presented {
                return false;
            }
            let Some(content) = collection.content else {
                return false;
            };
            let Some(node) = collection.active_node(tree) else {
                return false;
            };
            let surface_layout = tree.surface_layout_revision(content);
            let layout_advanced = reveal
                .deferred_surface_layout
                .is_none_or(|rev| rev != surface_layout);
            layout_advanced
                && !collection.row_layout_pending(tree, content, node)
                && tree.bounds(node).is_some()
                && tree.bounds(content).is_some()
        })
    }

    pub(crate) fn sync_collection_reveals_on_layout(
        &mut self,
        tree: &mut UiTree,
        mounts_settled: bool,
    ) -> bool {
        if self.pending_collection_reveals.is_empty() {
            return false;
        }
        let mut revealed = false;
        let ids: SmallVec<[ControlId; 8]> =
            self.pending_collection_reveals.iter().copied().collect();
        for id in ids {
            if self.try_consume_collection_reveal(tree, id, mounts_settled) {
                revealed = true;
            }
        }
        revealed
    }

    pub(super) fn highlight(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        index: usize,
        seat: SeatId,
        reveal: bool,
    ) {
        let Some(collection) = self.collection_mut(id) else {
            return;
        };
        let was_create = collection.create.active_seat.take().is_some();
        if reveal && collection.external && collection.bound_node(tree, index).is_none() {
            if let Some(key) = collection.items.get(index).map(|item| item.key.clone()) {
                self.focus_collection_item_by_key(tree, surface, id, &key, seat);
            }
            if was_create {
                self.project(tree, id);
            }
            return;
        }
        let mut cursor_changed = false;
        if let Some(item) = collection.items.get(index)
            && collection.focus.cursor(seat) != Some(&item.key)
        {
            collection.focus.set_cursor(seat, item.key.clone());
            cursor_changed = true;
        }
        let previous = collection.active;
        collection.focus.cancel(seat);
        collection.active = Some(index);
        collection.explicit_highlight =
            reveal || collection.explicit_highlight && previous == Some(index);
        if collection.registered_palette() && collection.fit_command_window(true) {
            self.project(tree, id);
        } else if (previous != Some(index) || cursor_changed || was_create)
            && let (Some(projector), Some(control), Some(collection)) =
                (&self.projector, self.controls.get(id), self.collection(id))
        {
            if previous != Some(index) || was_create {
                let owner = collection.editor_owner(control);
                for index in previous
                    .filter(|&prior| prior != index)
                    .into_iter()
                    .chain([index])
                {
                    if let Some(&row) = collection.mounted.get(&index)
                        && collection.live_row(tree, row)
                    {
                        collection.project_row(projector, tree, control, owner, row);
                    }
                }
            }
            if was_create {
                collection.project_create(projector, tree, control);
            }
            collection.project_owner(projector, tree, control);
        }
        if reveal
            && let Some(collection) = self.collection(id)
            && let Some(node) = collection.active_node(tree)
        {
            let content = collection.content;
            let target_surface = content
                .and_then(|content| collection.reveal_surface(tree, content))
                .unwrap_or(surface);
            let is_popup_layer =
                content.is_some_and(|content| tree.layer_open_generation(content).is_some());
            let row_pending = content.map_or(tree.bounds(node).is_none(), |content| {
                collection.row_layout_pending(tree, content, node)
            });
            let wait_for_feedback =
                collection.authored_virtual || (collection.external && row_pending);
            let layout_incomplete = row_pending
                || tree.bounds(node).is_none()
                || content.is_some_and(|content| tree.bounds(content).is_none());
            let needs_deferred = wait_for_feedback
                || layout_incomplete
                || (is_popup_layer
                    && (collection.has_pending_reveal()
                        || content.is_some_and(|content| tree.has_pending_layer_reveal(content))));
            if !needs_deferred {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
                let _ = tree.scroll_into_view(target_surface, node);
            } else if let Some(content) = content
                && is_popup_layer
                && !wait_for_feedback
            {
                if let Some(collection) = self.collection_mut(id) {
                    collection.clear_pending_reveal();
                }
                self.pending_collection_reveals.remove(&id);
                tree.reveal_after_layout(content, node);
            } else {
                let key = collection.items.get(index).map(|item| item.key.clone());
                let occupant = tree.occupant_id(node);
                let deferred_surface_layout =
                    content.map(|content| tree.surface_layout_revision(content));
                if let Some(collection) = self.collection_mut(id) {
                    collection.pending_reveal = Some(DeferredReveal {
                        surface: Some(target_surface),
                        seat: Some(seat),
                        key,
                        occupant,
                        deferred_surface_layout,
                        wait_for_settled_feedback: wait_for_feedback
                            || (is_popup_layer && collection.external),
                    });
                }
                self.pending_collection_reveals.insert(id);
            }
        }
    }
}

impl Collection {
    pub(super) fn leave_focus(&mut self, tree: &UiTree, owner: NodeId, seat: SeatId) {
        self.focus.cancel(seat);
        self.focus.remove_cursor(seat);
        if self
            .pending_reveal
            .as_ref()
            .is_some_and(|reveal| reveal.seat == Some(seat))
        {
            self.pending_reveal = None;
        }
        if self.focus_seat == Some(seat) {
            self.focus_seat = tree.focused_seats().find_map(|(other, focus)| {
                (other != seat && within(tree, focus, owner)).then_some(other)
            });
            if self.focus_seat.is_none() {
                self.clear_focus();
            }
        }
    }

    pub(super) fn clear_focus(&mut self) {
        self.active = None;
        self.create.active_seat = None;
        self.remote.last_settled_highlight_key = None;
        self.keyboard_hover = None;
        self.focus.clear();
        self.focus.clear_cursors();
        self.focus_seat = None;
        self.explicit_highlight = false;
        self.pending_reveal = None;
        self.typeahead.clear();
    }
}

impl BaseRuntime {
    /// Focuses the keyboard owner of a virtual Listbox or an open virtual Select.
    /// For an offscreen item, use [`Collection::pending_focus_index`] to scroll the model
    /// before submitting the next window to [`Self::reconcile_collection_window`].
    pub fn focus_collection_item(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        key: &str,
        seat: SeatId,
    ) -> bool {
        self.focus_collection_item_by_key(tree, surface, id, &RowKey::from(key), seat)
    }

    /// Requests a typed logical key for a seat and publishes its highlight when bound.
    pub fn focus_collection_item_by_key(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        key: &RowKey,
        seat: SeatId,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        let Some(collection) = self.collection(id).filter(|collection| collection.external) else {
            return false;
        };
        let Some(index) = collection.focus_index(tree, key) else {
            return false;
        };
        if collection.popup() && !collection.presented_on(tree, surface) {
            return false;
        }
        let Some(owner) = collection.editor_owner(&self.controls[id]) else {
            return false;
        };
        let collection = self.collection_mut(id).expect("attached collection");
        if !collection
            .focus
            .request(tree, surface, owner, seat, key.clone())
        {
            return false;
        }
        collection.focus_seat.get_or_insert(seat);
        let request = collection.focus.get(seat).expect("requested focus");
        match collection.item_focus_outcome(tree, request) {
            VirtualFocusOutcome::Ready(_) => self.highlight(tree, surface, id, index, seat, true),
            VirtualFocusOutcome::Pending => tree.request_anim_frame(surface),
            VirtualFocusOutcome::Rejected => {
                collection.focus.cancel(seat);
                return false;
            }
        }
        true
    }

    /// Realizes logical indices in display order using a caller-owned fixed-topology pool.
    /// Each slice supplies the template's fields, in the pool's field order. The pool and
    /// control must share the same tree, store and `content` container across calls.
    /// Reserve capacity for rows with eligible edits or pointer captures outside the window.
    /// Returns false if the model or a requested logical index is missing.
    pub fn reconcile_collection_window<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        pool: &mut VirtualRowPool<SmolStr>,
        rows: impl IntoIterator<Item = (usize, &'values [UiValue])>,
    ) -> Result<bool, VirtualRowPoolError> {
        self.realize_collection_window(tree, store, id, pool, rows, |key| {
            key.as_str().map(SmolStr::new)
        })
    }

    /// Realizes a window using a pool keyed by the same typed keys as the collection.
    pub fn reconcile_collection_window_by_key<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        pool: &mut VirtualRowPool<RowKey>,
        rows: impl IntoIterator<Item = (usize, &'values [UiValue])>,
    ) -> Result<bool, VirtualRowPoolError> {
        self.realize_collection_window(tree, store, id, pool, rows, |key| Some(key.clone()))
    }

    fn realize_collection_window<'values, Key: Clone + Eq + Hash>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        pool: &mut VirtualRowPool<Key>,
        rows: impl IntoIterator<Item = (usize, &'values [UiValue])>,
        pool_key: impl Fn(&RowKey) -> Option<Key>,
    ) -> Result<bool, VirtualRowPoolError> {
        if !self.owns(tree, store) {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        let Some(collection) = self
            .collection(id)
            .filter(|collection| collection.external && !collection.authored_virtual)
        else {
            return Ok(false);
        };
        let Some(content) = collection.content else {
            return Ok(false);
        };
        if collection.exiting && tree.pseudo_state(content).contains(P::EXITING) {
            return Ok(true);
        }
        if collection.exiting {
            self.sync_collection(tree, id);
        }
        let collection = self.collection(id).expect("attached collection");
        let mut pinned = SmallVec::<[_; 4]>::new();
        let mut window = SmallVec::<[_; 32]>::new();
        for (index, values) in rows {
            let Some(item) = collection.items.get(index) else {
                return Ok(false);
            };
            let Some(key) = pool_key(&item.key) else {
                return Ok(false);
            };
            window.push((key, index, values));
        }
        let editors = tree.focused_seats().filter_map(|(seat, node)| {
            let surface = tree.focus_surface(seat)?;
            ((tree.is_text_editing(node) || tree.marked_range_utf16(node).is_some())
                && tree.can_interact_for_seat(surface, seat, node, Interaction::Edit))
            .then_some(node)
        });
        let edits = self.active_edits.iter().filter_map(|&id| {
            let control = self.controls.get(id)?;
            let draft = control.draft.as_ref()?;
            (draft.matches_nodes(tree, control.root)
                && tree.can_interact_for_seat(
                    draft.surface.root,
                    draft.key.seat,
                    draft.target,
                    Interaction::Edit,
                ))
            .then_some(draft.target)
        });
        let captures = tree
            .eligible_pointer_captures()
            .map(|capture| capture.target);
        let targets: SmallVec<[_; 4]> = editors
            .chain(edits)
            .chain(captures)
            .filter(|&node| within(tree, node, content))
            .collect();
        if !targets.is_empty() {
            for &row in &collection.rows {
                let Some(item) = collection.items.get(row.index) else {
                    continue;
                };
                let Some(key) = pool_key(&item.key) else {
                    continue;
                };
                if targets.iter().any(|&node| within(tree, node, row.node))
                    && collection.focus_index(tree, &item.key) == Some(row.index)
                    && collection.live_row(tree, row)
                    && pool
                        .row_mount(&key)
                        .is_some_and(|mount| mount.root() == row.node)
                    && !window.iter().any(|(existing, _, _)| existing == &key)
                {
                    let paths = pool
                        .row_field_paths(&key)
                        .ok_or(VirtualRowPoolError::Detached)?;
                    let values: SmallVec<[UiValue; 4]> = paths
                        .iter()
                        .map(|&path| store.get(path).cloned().unwrap_or_default())
                        .collect();
                    pinned.push((key, row.index, values));
                }
            }
        }
        window.extend(
            pinned
                .iter()
                .map(|(key, index, values)| (key.clone(), *index, values.as_slice())),
        );
        pool.reconcile_authoritative(
            tree,
            store,
            content,
            window.iter().map(|(key, _, values)| (key.clone(), *values)),
        )?;
        let focus_owner = self
            .collection(id)
            .and_then(|collection| collection.editor_owner(&self.controls[id]));
        let collection = self.collection_mut(id).expect("attached collection");
        let surface_layout = tree.surface_layout_revision(content);
        let previous = std::mem::take(&mut collection.rows);
        let prev_by_node: FxHashMap<NodeId, Row> = previous
            .iter()
            .copied()
            .map(|row| (row.node, row))
            .collect();
        collection.rows.reserve(window.len());
        for (key, index, _) in window {
            if let Some(mount) = pool.row_mount(&key) {
                let node = mount.root();
                if let Some(owner) = focus_owner {
                    tree.set_logical_focus_item(
                        node,
                        owner,
                        collection.items[index].key.focus_key(),
                        index,
                    );
                }
                let occupant = tree.occupant_id(node);
                let prior = prev_by_node.get(&node);
                let changed_binding =
                    prior.is_none_or(|prev| prev.occupant != occupant || prev.index != index);
                let bound_layout = if changed_binding {
                    Some(surface_layout)
                } else {
                    prior.and_then(|prev| prev.bound_layout)
                };
                collection.rows.push(Row {
                    node,
                    occupant,
                    index,
                    bound_layout,
                    ..Default::default()
                });
            }
        }
        let owner = PartOwner {
            control: id,
            part: OPTION,
        };
        let active: SmallVec<[NodeId; 32]> = collection.rows.iter().map(|row| row.node).collect();
        let live: rustc_hash::FxHashSet<_> = active.iter().copied().collect();
        collection.index_rows();
        for row in previous.into_iter().filter(|row| !live.contains(&row.node)) {
            tree.clear_logical_focus_item(row.node);
            self.owners.remove(&row.node);
            tree.set_control_pointer_focus(row.node, None);
            if let Some(projector) = &self.projector {
                projector.clear(tree, row.node);
            }
        }
        self.owners
            .extend(active.into_iter().map(|node| (node, owner)));
        self.project(tree, id);
        self.settle_collection_reveals(tree, store, id);
        self.settle_logical_focus(tree);
        Ok(true)
    }

    pub(in crate::runtime) fn settle_collection_reveals(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) {
        let Some(collection) = self.collection(id) else {
            return;
        };
        let mut seats: SmallVec<[_; 2]> = collection
            .focus
            .iter()
            .map(|request| request.seat)
            .collect();
        seats.sort_unstable();
        for seat in seats {
            let collection = self.collection_mut(id).expect("attached collection");
            let Some(request) = collection.focus.get(seat) else {
                continue;
            };
            let index = match collection.item_focus_outcome(tree, request) {
                VirtualFocusOutcome::Pending => continue,
                VirtualFocusOutcome::Ready(index) => index,
                VirtualFocusOutcome::Rejected => {
                    collection.focus.cancel(seat);
                    continue;
                }
            };
            let request = collection.focus.take(seat).expect("ready focus");
            let surface = request.surface;
            self.highlight(tree, surface, id, index, seat, true);
            if let Some(range) = request.range {
                self.choose_collection_item(
                    tree,
                    store,
                    (surface, seat, range.source),
                    id,
                    index,
                    OptionChoice::Extend {
                        fallback_anchor: range.fallback_anchor,
                    },
                );
            }
        }
        let mounts_settled = !self.defer_collection_reveals;
        let _ = self.try_consume_collection_reveal(tree, id, mounts_settled);
    }
}
