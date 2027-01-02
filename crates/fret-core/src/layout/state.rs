//! Maintain retained layout state and track pending changes.

use super::solve::{LayoutFlags, LayoutNode, children_of};
use super::{
    Direction, LayoutScope, LayoutState, MeasuredScrollOverflow, PlacementWork, SurfaceLayout,
    horizontal, layout_root_of, layout_surface_of, scroll, solve,
};
use crate::behaviors::LayerStack;
use crate::tree::{DirtyFlags, NodeId, accessors, release_column};
use fret_render::Rect;

impl LayoutState {
    pub(super) fn next_geometry_revision(&mut self) -> u64 {
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.geometry_revision
    }

    pub(crate) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        self.caches.release_heap_columns(record);
        self.styles.release_heap_columns(record);
        self.split.release_heap_columns(record);
        self.queries.release_heap_columns(record);
        release_column(record, "layout.query_boxes", self.query_boxes);
        self.placement_graph.release_heap_columns(record);
        release_column(record, "layout.placement_work", self.placement_work);
        release_column(record, "layout.solve_counts", self.solve_counts);
        release_column(record, "layout.gutter_changes", self.gutter_changes);
        release_column(record, "layout.nodes", self.nodes);
        release_column(record, "layout.children", self.children);
        release_column(record, "layout.flattened", self.flattened);
        release_column(record, "layout.roots", self.roots);
        release_column(record, "layout.pending", self.pending);
        release_column(record, "layout.sync_work", self.sync_work);
        release_column(record, "layout.surfaces", self.surfaces);
        release_column(record, "layout.surface_geometry", self.surface_geometry);
        release_column(record, "layout.surface_layout", self.surface_layout);
        release_column(record, "layout.root_sizing", self.root_sizing);
        release_column(
            record,
            "layout.reveal_natural_boxes",
            self.reveal_natural_boxes,
        );
        release_column(
            record,
            "layout.reveal_start_extents",
            self.reveal_start_extents,
        );
        release_column(record, "layout.sticky_nodes", self.sticky_nodes);
        release_column(record, "layout.sticky_order", self.sticky_order);
        release_column(record, "layout.resize_observers", self.resize_observers);
        release_column(record, "layout.resized_nodes", self.resized_nodes);
        release_column(
            record,
            "layout.pending_layer_reveals",
            self.pending_layer_reveals,
        );
        release_column(record, "layout.relative", self.relative);
        release_column(record, "layout.parent_placements", self.parent_placements);
        release_column(record, "layout.stack", self.stack);
        release_column(record, "layout.changed", self.changed);
        release_column(record, "layout.flip_pre_pass", self.flip_pre_pass);
        release_column(
            record,
            "layout.provisional_layout_nodes",
            self.provisional_layout_nodes,
        );
        release_column(record, "layout.overlay_posts", self.overlay_posts);
        release_column(
            record,
            "layout.overlay_scroll_geometry",
            self.overlay_scroll_geometry,
        );
        release_column(record, "layout.solve_roots", self.solve_roots);
        release_column(record, "layout.measures", self.measures);
        release_column(
            record,
            "layout.measured_text_envelopes",
            self.measured_text_envelopes,
        );
    }

    accessors! {
        pub(crate) fn parent(&self, id: NodeId) -> Option<NodeId> = self.nodes.get(id)?.parent;
        pub(crate) fn root_ids(&self) -> impl Iterator<Item = NodeId> + '_ = self.roots.iter().copied();
        pub(crate) fn direction(&self, node: NodeId) -> Direction =
            self.nodes.get(node).and_then(|node| node.direction).unwrap_or(self.root_direction);
        pub(crate) fn invalidate(&mut self, id: NodeId, flags: DirtyFlags) -> () = {
            if flags.contains(DirtyFlags::LAYOUT) && !self.is_exiting(id) {
                self.invalidate_text_envelope(id);
                self.nodes.mark_pending_path(id, true);
                let pending = self.pending.entry(id).or_default();
                pending.style |= flags.contains(DirtyFlags::STYLE);
                pending.external |= !self.applying_feedback;
                pending.stable_measure = false;
                if pending.style && pending.external
                    && let Some(node) = self.nodes.get_mut(id)
                {
                    node.flags.insert(LayoutFlags::PENDING_FULL);
                }
            }
        };
        pub(crate) fn measured_scroll_overflow(&self, id: NodeId, bounds: Rect) -> Option<MeasuredScrollOverflow> = {
            let layout = self.nodes.get(id)?.measured;
            if (layout.size.width, layout.size.height) != (bounds.width, bounds.height) {
                return None;
            }
            let overflow = layout.scrollable_overflow_rect;
            let rect = overflow.rect();
            let reversed = overflow.is_reversed();
            let raw_signed = scroll::layout_signed_raw_scroll_overflow(&layout);
            Some(MeasuredScrollOverflow {
                rect: [rect.left, rect.right, rect.top, rect.bottom],
                reversed: [reversed.x, reversed.y],
                raw_signed,
            })
        };
        pub(crate) fn scroll_limit(&self, id: NodeId, bounds: Rect, scale_factor: f32) -> Option<[f32; 2]> = {
            let layout = self.nodes.get(id)?.measured;
            if (layout.size.width, layout.size.height) != (bounds.width, bounds.height) { return None; }
            Some(scroll::layout_scroll_limit(&layout, scale_factor))
        };
    }

    // Eager resolution can turn viewport, safe-area and rem lengths into
    // pixels. The dependency map also records inherited text metrics.
    pub(crate) fn has_relative_units(&self, id: NodeId) -> bool {
        !self.relative.is_empty() && self.relative.contains_key(&id)
    }

    pub(crate) fn stable_band_insets(&self, id: NodeId) -> bool {
        self.styles
            .style(self.nodes[id].style)
            .proofs
            .stable_band_insets
            && !self.styles.has_reveal(id)
            && !self.queries.has_self_padding(id)
    }

    pub(crate) fn text_baseline_dependency(&self, id: NodeId) -> bool {
        self.nodes.baseline_dependency(id)
    }

    pub(crate) fn fixed_text_minimum_is_independent(&self, id: NodeId) -> bool {
        if self.styles.has_reveal(id) {
            return false;
        }
        let Some(parent) = self.box_parent(id) else {
            return true;
        };
        let container = self.styles.style(self.nodes[parent].style);
        let item = self.styles.style(self.nodes[id].style);
        if solve::flex_minimum_is_independent(item, container) {
            return true;
        }
        let row = horizontal(container.flex_direction);
        let size = if row {
            item.size.width
        } else {
            item.size.height
        };
        let Some(preferred) = size.into_option() else {
            return false;
        };
        if !item.flex_basis.is_auto() {
            return false;
        }
        // A lone item that fits its root has no negative free space to share.
        // This proof is local to this allocation, so discard probes on edit.
        let layout = self.nodes[parent].measured;
        let margins = self.nodes[id].measured.margin;
        self.box_parent(parent).is_none()
            && solve::solver_children(&self.children, &self.flattened, parent) == [id]
            && if row {
                layout.content_box_width() >= preferred + margins.horizontal_axis_sum()
            } else {
                layout.content_box_height() >= preferred + margins.vertical_axis_sum()
            }
    }

    pub(crate) fn is_fresh_pending(&self, id: NodeId) -> bool {
        self.nodes.get(id).is_some_and(|node| {
            node.style == solve::StyleId::default()
                && node
                    .flags
                    .contains(LayoutFlags::PENDING_SUBTREE | LayoutFlags::PENDING_FULL)
                && !node.flags.contains(LayoutFlags::EXITING)
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn is_pending_full(&self, id: NodeId) -> bool {
        self.pending
            .get(&id)
            .is_some_and(|pending| pending.style && pending.external && !pending.stable_measure)
    }

    pub(crate) fn invalidate_fixed_text(&mut self, id: NodeId) {
        self.invalidate_text_envelope(id);
        self.caches.clear(id, &mut self.nodes[id]);
    }

    pub(crate) fn invalidate_text_envelope(&mut self, id: NodeId) {
        if !self.measured_text_envelopes.is_empty() {
            self.measured_text_envelopes.remove(&id);
        }
    }

    pub(super) fn is_exiting(&self, id: NodeId) -> bool {
        self.nodes
            .get(id)
            .is_some_and(|entry| entry.flags.contains(LayoutFlags::EXITING))
    }

    pub(super) fn exclude_from_layout(&mut self, id: NodeId) -> Option<NodeId> {
        let entry = self.nodes.get_mut(id)?;
        if entry.flags.contains(LayoutFlags::EXITING) {
            return None;
        }
        let before = self.split.contribution(id, entry);
        entry.flags.insert(LayoutFlags::EXITING);
        let parent = entry.parent;
        self.split
            .update_parents(&self.nodes, parent, before, Default::default());
        self.roots.remove(&id);
        self.pending.remove(&id);
        self.nodes[id]
            .flags
            .remove(LayoutFlags::PENDING_SUBTREE | LayoutFlags::PENDING_FULL);
        self.relative.remove(&id);
        self.parent_placements.remove(id);
        if let Some(parent) = parent {
            self.detach_child(parent, id);
        }
        parent.filter(|&parent| !self.is_exiting(parent))
    }

    pub(super) fn restore_exiting(&mut self, id: NodeId) -> Option<NodeId> {
        let entry = self.nodes.get_mut(id)?;
        if !entry.flags.contains(LayoutFlags::EXITING) {
            return None;
        }
        entry.flags.remove(LayoutFlags::EXITING);
        let parent = entry.parent;
        let contribution = self.split.contribution(id, entry);
        if let Some(parent) = parent {
            self.attach_child(parent, id);
        } else {
            self.roots.insert(id);
        }
        self.split
            .update_parents(&self.nodes, parent, Default::default(), contribution);
        Some(parent.unwrap_or(id))
    }

    pub(super) fn root_of(&self, id: NodeId) -> NodeId {
        layout_root_of(&self.nodes, id)
    }

    pub(super) fn box_parent(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.parent(id), |&node| self.parent(node))
            .find(|&node| !self.nodes[node].contents)
    }

    pub(super) fn surface(&self, root: Option<NodeId>) -> &SurfaceLayout {
        root.and_then(|id| self.surfaces.get(id))
            .unwrap_or(&self.default_surface)
    }

    pub(super) fn surface_mut(&mut self, scope: &LayoutScope) -> &mut SurfaceLayout {
        let default = self.default_surface;
        scope
            .surface
            .and_then(|id| self.surfaces.entry(id))
            .map_or(&mut self.default_surface, |entry| entry.or_insert(default))
    }

    pub(super) fn has_pending(&self, scope: &LayoutScope, layers: &LayerStack) -> bool {
        self.pending
            .keys()
            .any(|&node| scope.includes(&self.nodes, layers, node))
    }

    pub(super) fn has_placement_work(&self, scope: &LayoutScope, remeasure: bool) -> bool {
        let pending = |work: &PlacementWork| work.refresh || remeasure && work.remeasure;
        if let Some(surface) = scope.surface {
            self.placement_work.get(&surface).is_some_and(pending)
        } else {
            self.placement_work.values().any(pending)
        }
    }

    pub(crate) fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    pub(crate) fn all_surfaces_dirty_single(&self) -> bool {
        match self.surfaces.len() {
            0 => true,
            1 => self
                .surfaces
                .values()
                .next()
                .is_some_and(|surface| surface.dirty_visuals),
            _ => false,
        }
    }

    pub(crate) fn dirty_surface(&mut self, id: NodeId, layers: &crate::behaviors::LayerStack) {
        if !self.surfaces.is_empty() {
            let root = layout_surface_of(&self.nodes, layers, id);
            if let Some(surface) = self.surfaces.get_mut(root) {
                surface.dirty_visuals = true;
            }
        }
    }

    pub(crate) fn dirty_all_surfaces(&mut self) {
        for (_, surface) in &mut self.surfaces {
            surface.dirty_visuals = true;
        }
    }

    pub(crate) fn retire_surface(&mut self, root: NodeId) -> bool {
        if !self.placement_work.is_empty() {
            self.placement_work.remove(&root);
        }
        if !self.surface_geometry.is_empty() {
            self.surface_geometry.remove(root);
        }
        if !self.surface_layout.is_empty() {
            self.surface_layout.remove(root);
        }
        !self.surfaces.is_empty() && self.surfaces.remove(root).is_some()
    }

    pub(crate) fn can_fit_slots(slots: usize) -> bool {
        std::alloc::Layout::array::<(NodeId, LayoutNode)>(slots).is_ok()
    }

    pub(crate) fn spawn(&mut self, id: NodeId, parent: Option<NodeId>) {
        self.nodes.insert(
            id,
            LayoutNode {
                parent,
                ..LayoutNode::default()
            },
        );
        if let Some(parent) = parent {
            self.attach_child(parent, id);
        } else {
            self.roots.insert(id);
        }
    }

    pub(crate) fn remove_detached(&mut self, id: NodeId, detached_layout_parent: Option<NodeId>) {
        if let Some(mut node) = self.nodes.remove(id) {
            let parent_live = node
                .parent
                .is_some_and(|parent| self.nodes.get(parent).is_some());
            if let Some(parent) = node.parent
                && parent_live
            {
                if detached_layout_parent != Some(parent) && !self.children.is_empty() {
                    self.detach_child(parent, id);
                }
                if !self.split.is_empty() {
                    let before = self.split.contribution(id, &node);
                    self.split.update_parents(
                        &self.nodes,
                        Some(parent),
                        before,
                        Default::default(),
                    );
                }
            }
            if !self.split.is_empty() {
                self.split.remove(id);
            }
            self.queries.remove(id);
            self.styles.remove(id, node.style);
            self.caches.remove(id, &mut node, parent_live);
        }
        if !self.measured_text_envelopes.is_empty() {
            self.measured_text_envelopes.remove(&id);
        }
        if !self.children.is_empty() {
            self.children.remove(id);
        }
        if !self.flattened.is_empty() {
            self.flattened.remove(id);
        }
        if !self.roots.is_empty() {
            self.roots.remove(&id);
        }
        if !self.pending.is_empty() {
            self.pending.remove(&id);
        }
        if !self.relative.is_empty() {
            self.relative.remove(&id);
        }
        if !self.parent_placements.is_empty() {
            self.parent_placements.remove(id);
        }
        self.retire_surface(id);
        if !self.root_sizing.is_empty() {
            self.root_sizing.remove(id);
        }
        if !self.reveal_natural_boxes.is_empty() {
            self.reveal_natural_boxes.remove(id);
        }
        if !self.reveal_start_extents.is_empty() {
            self.reveal_start_extents.remove(id);
        }
        if !self.sticky_nodes.is_empty() {
            self.sticky_nodes.remove(id);
        }
        if !self.resize_observers.is_empty() && self.resize_observers.remove(id).is_some() {
            self.resized_nodes.retain(|(node, _)| *node != id);
        }
    }

    pub(crate) fn clear_text_envelopes(&mut self) {
        self.measured_text_envelopes.clear();
    }

    pub(crate) fn reparent(&mut self, child: NodeId, parent: Option<NodeId>) {
        let exiting = self.is_exiting(child);
        let crosses_surface = !exiting
            && !self.relative.is_empty()
            && self.root_of(child) != parent.map_or(child, |id| self.root_of(id));
        let old = std::mem::replace(&mut self.nodes[child].parent, parent);
        if old != parent {
            let contribution = self.split.contribution(child, &self.nodes[child]);
            self.split
                .update_parents(&self.nodes, old, contribution, Default::default());
            self.split
                .update_parents(&self.nodes, parent, Default::default(), contribution);
        }
        self.caches.contained.remove(child);
        if let Some(old) = old {
            self.detach_child(old, child);
        }
        if exiting {
            return;
        }
        if let Some(parent) = parent {
            self.retire_surface(child);
            self.attach_child(parent, child);
            self.roots.remove(&child);
        } else {
            self.roots.insert(child);
        }
        let mut stack = std::mem::take(&mut self.stack);
        stack.push(child);
        while let Some(id) = stack.pop() {
            self.nodes.mark_pending_path(id, true);
            self.pending.entry(id).or_default().style = true;
            if self.nodes[id].contents {
                stack.extend_from_slice(children_of(&self.children, id));
            }
        }
        self.stack = stack;
        for parent in [old, parent].into_iter().flatten() {
            self.parent_placements.remove(parent);
            self.nodes.mark_pending_path(parent, true);
            self.pending.entry(parent).or_default().style = true;
        }
        if crosses_surface || old != parent && self.queries.has_scopes() {
            let mut stack = std::mem::take(&mut self.stack);
            stack.push(child);
            while let Some(id) = stack.pop() {
                if self.queries.refresh(&self.nodes, id)
                    || crosses_surface && self.relative.contains_key(&id)
                {
                    self.invalidate(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
                }
                stack.extend_from_slice(children_of(&self.children, id));
            }
            self.stack = stack;
        }
    }

    pub(crate) fn reorder_children(
        &mut self,
        parent: NodeId,
        children: impl IntoIterator<Item = NodeId>,
    ) {
        let nodes = &self.nodes;
        let mut children = children
            .into_iter()
            .filter(|&child| !nodes[child].flags.contains(LayoutFlags::EXITING))
            .peekable();
        if children.peek().is_none() {
            self.children.remove(parent);
        } else if let Some(entry) = self.children.entry(parent) {
            let existing = entry.or_default();
            existing.clear();
            existing.extend(children);
        }
    }

    fn attach_child(&mut self, parent: NodeId, child: NodeId) {
        if let Some(entry) = self.children.entry(parent) {
            entry.or_default().push(child);
        }
    }

    fn detach_child(&mut self, parent: NodeId, child: NodeId) {
        if let Some(children) = self.children.get_mut(parent) {
            children.retain(|id| *id != child);
            if children.is_empty() {
                self.children.remove(parent);
            }
        }
    }
}
