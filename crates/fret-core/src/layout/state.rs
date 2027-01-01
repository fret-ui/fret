//! Maintain retained layout state and synchronize changed nodes with the solver.

use super::node::ParentPlacement;
use super::solve::style::SolverStyle;
use super::solve::{LayoutFlags, LayoutNode, children_of, gutters, has_enclosing_solve};
use super::{
    AxisSizing, ContainerTopology, Direction, Display, LayoutDirection, LayoutScope, LayoutState,
    LayoutSyncArgs, MeasuredScrollOverflow, PlacementWork, SurfaceLayout, UnitFlags,
    flattened_children, horizontal, layout_root_of, layout_surface_of, scroll, solve,
};
use crate::behaviors::LayerStack;
use crate::tree::style::StyleColumns;
use crate::tree::{DirtyFlags, NodeId, accessors, release_column};
use fret_render::Rect;
use taffy::geometry::Size as SolverSize;
use taffy::style::Contain;

// Valid for one immutable view of StyleColumns and one viewport. Only
// newly interned nodes become representatives, so no entry can be released
// or redirected to a scratch style during this pass.
#[derive(Clone, Copy)]
struct Projection {
    source: NodeId,
    direction: Direction,
    parent: ParentPlacement,
    style: solve::StyleId,
    units: UnitFlags,
}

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

    pub(crate) fn invalidate_fixed_text(&mut self, id: NodeId) {
        self.invalidate_text_envelope(id);
        self.caches.clear(id, &mut self.nodes[id]);
    }

    pub(crate) fn invalidate_text_envelope(&mut self, id: NodeId) {
        self.measured_text_envelopes.remove(&id);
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
        self.nodes[id].flags.remove(LayoutFlags::PENDING_SUBTREE);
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

    pub(crate) fn remove(&mut self, id: NodeId) {
        if let Some(mut node) = self.nodes.remove(id) {
            if let Some(parent) = node.parent {
                self.detach_child(parent, id);
                let before = self.split.contribution(id, &node);
                self.split
                    .update_parents(&self.nodes, Some(parent), before, Default::default());
            }
            if !self.split.is_empty() {
                self.split.remove(id);
            }
            self.queries.remove(id);
            self.styles.remove(id, node.style);
            self.caches.remove(id, &mut node);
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

    fn sync_contents(&mut self, styles: &StyleColumns, layers: &LayerStack, scope: &LayoutScope) {
        let mut refresh = std::mem::take(&mut self.contents_refresh);
        refresh.clear();
        for (&id, work) in &self.pending {
            if self.is_exiting(id) || !scope.includes(&self.nodes, layers, id) {
                continue;
            }
            let display = styles.flags[id].display_for_query(self.queries.value(id).display);
            let contents = display == Display::Contents;
            let previous = self.nodes[id].contents;
            let hidden = display == Display::None;
            if work.style {
                self.split.set_sizing_lead(
                    &self.nodes,
                    id,
                    styles.axis_sizing(id, self.queries.value(id))[0]
                        == Some(AxisSizing::SplitLead),
                );
            }
            let entry = &mut self.nodes[id];
            if work.style
                && (contents != previous || hidden != entry.flags.contains(LayoutFlags::HIDDEN))
            {
                let before = self.split.contribution(id, entry);
                entry.contents = contents;
                entry.flags.set(LayoutFlags::HIDDEN, hidden);
                if contents != previous {
                    if contents {
                        entry.measured = taffy::Layout::new();
                        self.reveal_natural_boxes.remove(id);
                    } else {
                        refresh.insert(id);
                    }
                }
                let parent = entry.parent;
                let next = self.split.contribution(id, entry);
                self.split.update_parents(&self.nodes, parent, before, next);
            }
            if contents || previous {
                let mut parent = id;
                while let Some(next) = self.nodes[parent].parent {
                    parent = next;
                    if styles.flags[parent].display() != Display::Contents {
                        break;
                    }
                }
                refresh.insert(parent);
            } else if !self.flattened.is_empty() && self.flattened.contains_key(id) {
                refresh.insert(id);
            }
        }
        for parent in refresh.drain() {
            let children = children_of(&self.children, parent);
            if !children
                .iter()
                .any(|&child| styles.flags[child].display() == Display::Contents)
            {
                self.flattened.remove(parent);
                continue;
            }
            let Some(entry) = self.flattened.entry(parent) else {
                continue;
            };
            let flattened = entry.or_default();
            flattened.clear();
            flattened.extend(flattened_children(&self.children, styles, parent));
        }
        self.contents_refresh = refresh;
    }

    pub(super) fn sync<TextUnits>(&mut self, args: LayoutSyncArgs<'_, TextUnits>) -> bool
    where
        TextUnits: Fn(NodeId) -> UnitFlags,
    {
        let LayoutSyncArgs {
            styles,
            layers,
            lexical,
            text_units,
            viewport,
            scope,
            previous,
            direction_changed,
            root_direction,
        } = args;
        let mut changed_units = UnitFlags::all();
        if let Some(last) = previous {
            changed_units.set(
                UnitFlags::VIEWPORT | UnitFlags::TEXT_VIEWPORT,
                last.size != viewport.size,
            );
            changed_units.set(UnitFlags::SAFE_AREA, last.safe_area != viewport.safe_area);
            let font_changed = last.root_font_size != viewport.root_font_size;
            changed_units.set(UnitFlags::ROOT_FONT | UnitFlags::TEXT_REM, font_changed);
        }
        if !changed_units.is_empty() {
            for (&node, &units) in &self.relative {
                let changed = units & changed_units;
                if !changed.is_empty() && scope.includes(&self.nodes, layers, node) {
                    self.pending.entry(node).or_default().style |=
                        !(changed - (UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT)).is_empty();
                }
            }
        }
        self.sync_contents(styles, layers, scope);
        let resolved = &mut self.styles;
        let nodes = &mut self.nodes;
        let stack = &mut self.stack;
        stack.clear();
        let pending = &mut self.pending;
        stack.extend(pending.iter().filter_map(|(&node, work)| {
            (work.style && scope.includes(nodes, layers, node)).then_some(node)
        }));
        self.root_direction = root_direction;
        if direction_changed {
            stack.extend(
                self.roots
                    .iter()
                    .copied()
                    .filter(|&node| scope.includes(nodes, layers, node)),
            );
        }
        while let Some(node) = stack.pop() {
            if nodes[node].flags.contains(LayoutFlags::EXITING) {
                continue;
            }
            let previous = nodes[node].direction;
            let inherited =
                std::iter::successors(lexical.0.get(node).and_then(|link| link.parent), |&id| {
                    lexical.0.get(id).and_then(|link| link.parent)
                })
                .find_map(|id| {
                    let authored = styles.layout[id].direction;
                    (authored != LayoutDirection::Inherit).then(|| authored.resolve(root_direction))
                });
            let direction = styles.layout[node]
                .direction
                .resolve(inherited.unwrap_or(root_direction));
            if previous != Some(direction) {
                nodes[node].direction = Some(direction);
                nodes[node].queue_post(node, &mut self.changed);
                pending.entry(node).or_default().style = true;
                // Pending style roots already resolve from authored ancestors,
                // independently of the order in which the stack is drained.
                stack.extend(
                    children_of(lexical.1, node)
                        .iter()
                        .copied()
                        .filter(|&child| {
                            styles.layout[child].direction == LayoutDirection::Inherit
                                && !pending.get(&child).is_some_and(|work| work.style)
                                && scope.includes(nodes, layers, child)
                        }),
                );
            }
        }
        if styles.has_topology_or_axis_sizing() || !self.parent_placements.is_empty() {
            stack.extend(pending.iter().filter_map(|(&node, work)| {
                (work.style && scope.includes(nodes, layers, node)).then_some(node)
            }));
            for node in stack.drain(..) {
                let effective = solve::solver_children(&self.children, &self.flattened, node);
                if effective.is_empty()
                    || nodes[node].contents
                    || nodes[node].flags.contains(LayoutFlags::EXITING)
                {
                    continue;
                }
                let placement = styles.parent_placement(
                    node,
                    nodes[node].direction.unwrap_or(root_direction),
                    self.queries.value(node),
                );
                if self.parent_placements.get(node) != Some(&placement) {
                    let old = self.parent_placements.insert(node, placement);
                    for &child in effective {
                        if styles.flags[child].display() != Display::None
                            && (placement.is_cell()
                                || old.is_some_and(ParentPlacement::is_cell)
                                || styles.axis_sizing(child, self.queries.value(child))
                                    != [None; 2])
                        {
                            pending.entry(child).or_default().style = true;
                        }
                    }
                }
            }
        }
        let solve_roots = &mut self.solve_roots;
        solve_roots.clear();
        let resize = changed_units.contains(UnitFlags::VIEWPORT);
        let mut projections = [None::<Projection>; 128];
        let bulk = pending.len() >= 16;
        #[cfg(any(test, feature = "test-support"))]
        let bulk = bulk && !self.caches.reference_flex;
        for (&node, work) in &*pending {
            if !scope.includes(nodes, layers, node) {
                continue;
            }
            let mut units = if work.style {
                let parent = std::iter::successors(nodes[node].parent, |&id| nodes[id].parent)
                    .find(|&id| !nodes[id].contents)
                    .map(|id| {
                        styles.parent_placement(
                            id,
                            nodes[id].direction.unwrap_or(root_direction),
                            self.queries.value(id),
                        )
                    })
                    .or_else(|| {
                        layers.overlay_panel(node).map(|panel| ParentPlacement {
                            topology: Some(ContainerTopology::Stack),
                            direction: nodes[panel].direction.unwrap_or(root_direction),
                            ..ParentPlacement::default()
                        })
                    })
                    .unwrap_or_default();
                let entry = &mut nodes[node];
                let direction = entry.direction.unwrap_or(root_direction);
                let reset_auto_gutters = entry.flags.contains(LayoutFlags::RESET_AUTO_GUTTERS);
                entry.flags.remove(LayoutFlags::RESET_AUTO_GUTTERS);
                let active_gutters = if reset_auto_gutters {
                    [false; 2]
                } else {
                    gutters(entry.measured)
                };
                let had_style = entry.style != Default::default();
                let bucket = (bulk
                    && !had_style
                    && !entry.contents
                    && !self.root_sizing.contains_key(node)
                    && !self.queries.has_value(node)
                    && !self.queries.has_self_padding(node)
                    && !styles.control_widths.contains_key(node)
                    && styles.calc_lengths(node).is_none()
                    && styles.grid_style(node).is_none()
                    && active_gutters == [false; 2])
                    .then(|| styles.layout_bucket(node) % projections.len());
                let cached = bucket.and_then(|i| projections[i]).filter(|p| {
                    p.direction == direction
                        && p.parent == parent
                        && styles.same_layout_columns(node, p.source)
                });
                let (id, changed, mut units) = if let Some(p) = cached {
                    resolved.retain_interned(p.style);
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        self.caches.style_reuses += 1;
                    }
                    (p.style, true, p.units)
                } else {
                    let (mut style, mut units, shared_tracks) = styles.to_taffy(
                        (node, resolved.style(entry.style)),
                        direction,
                        viewport,
                        active_gutters,
                        parent,
                        &self.queries,
                    );
                    resolved.sync_calc_view(node, styles.calc_lengths(node).is_some(), viewport);
                    if !entry.contents
                        && let Some(&sizing) = self.root_sizing.get(node)
                    {
                        units |= sizing.apply(
                            &mut style,
                            viewport,
                            entry.parent.is_some(),
                            |handle, basis| resolved.calc(&styles.calcs, handle, basis),
                        );
                    }
                    let style = SolverStyle::from_layout(style, shared_tracks);

                    let (id, changed) = resolved.sync(
                        node,
                        entry.style,
                        style,
                        entry.flags.contains(LayoutFlags::STYLE_EDITED),
                    );
                    if let Some(i) = bucket {
                        projections[i] = Some(Projection {
                            source: node,
                            direction,
                            parent,
                            style: id,
                            units,
                        });
                    }
                    (id, changed, units)
                };
                entry.sync_dependencies(resolved.style(id));
                units |= styles.project_query_padding(node, &mut self.queries, viewport, entry);
                entry.style = id;
                resolved.sync_split_lead(node, id, self.split.is_lead(node), changed);
                if had_style && changed {
                    entry.flags.insert(LayoutFlags::STYLE_EDITED);
                }
                if entry.contents || styles.reveal(node) == [None; 2] {
                    resolved.remove_reveal(node);
                }
                self.caches.contained.remove(node);
                units
            } else {
                self.relative.get(&node).copied().unwrap_or_default()
            };
            units.remove(UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT);
            units |= text_units(node);
            if units.is_empty() {
                self.relative.remove(&node);
            } else {
                self.relative.insert(node, units);
            }
            nodes[node].queue_post(node, &mut self.changed);
        }
        let reveal_nodes = styles.reveal_widths.keys().chain(
            styles
                .reveal_heights
                .keys()
                .filter(|&id| !styles.reveal_widths.contains_key(id)),
        );
        for id in reveal_nodes {
            if nodes[id].contents
                || nodes[id].flags.contains(LayoutFlags::EXITING)
                || !scope.includes(nodes, layers, id)
            {
                continue;
            }
            let parent_axis =
                std::iter::successors(nodes[id].parent, |&parent| nodes[parent].parent)
                    .find(|&parent| !nodes[parent].contents)
                    .filter(|&parent| styles.flags[parent].display() == Display::Flex)
                    .map(|parent| {
                        styles
                            .flex_axis(parent, self.queries.value(parent))
                            .is_row()
                    });
            let start = self
                .reveal_start_extents
                .get(id)
                .copied()
                .unwrap_or_default();
            if resolved.sync_reveal(id, nodes[id].style, styles.reveal(id), start, parent_axis) {
                self.measured_text_envelopes.remove(&id);
                self.caches.clear(id, &mut nodes[id]);
            }
        }
        for (&node, work) in &*pending {
            if !scope.includes(nodes, layers, node) || work.stable_measure && !work.style {
                continue;
            }
            let mut next = Some(node);
            let positioned = layers.len() != 0
                && layers.is_positioned(
                    std::iter::successors(Some(node), |&id| nodes[id].parent)
                        .last()
                        .unwrap_or(node),
                );
            while let Some(node) = next {
                let depends = !resize
                    && self.caches.contained.contains_key(node)
                    && nodes.baseline_dependency(node);
                let entry = &mut nodes[node];
                self.measured_text_envelopes.remove(&node);
                self.caches.clear(node, entry);
                next = entry.parent;
                if !resize
                    && (next.is_none()
                        || !positioned
                            && self.caches.contained.contains_key(node)
                            && !self.split.contains(node)
                            && (!depends || resolved.style(entry.style).contain == Contain::LAYOUT)
                            && !pending.get(&node).is_some_and(|work| work.style)
                            && entry.measured.size != SolverSize::ZERO)
                {
                    solve_roots.insert(node);
                    break;
                }
                // A pending parent belongs to the same layout surface and
                // will clear its own path, independent of iteration order.
                // Stable probes, however, do not propagate invalidation.
                if next.is_some_and(|parent| {
                    pending
                        .get(&parent)
                        .is_some_and(|work| work.style || !work.stable_measure)
                }) {
                    break;
                }
            }
        }
        // Multiple edits can schedule both a boundary and an enclosing solve. Make
        // the enclosing walk descend to the local invalidation through cached parents.
        for &local in &*solve_roots {
            if !has_enclosing_solve(nodes, local, solve_roots) {
                continue;
            }
            let mut parent = nodes[local].parent;
            while let Some(id) = parent.filter(|id| !solve_roots.contains(id)) {
                let entry = &mut nodes[id];
                self.measured_text_envelopes.remove(&id);
                self.caches.clear(id, entry);
                parent = entry.parent;
            }
        }
        resize
    }
}
