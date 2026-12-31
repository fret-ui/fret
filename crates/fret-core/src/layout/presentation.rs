use std::cell::Cell;

use fret_render::Rect;
use smallvec::SmallVec;

use super::{
    Display, Edges, LayoutScope, LayoutState, OverflowAnchor, Position, flattened_children,
    inset_rect, layout_root_of,
};
use crate::{NodeId, TreeError, UiTree, behaviors::LayerStack, spatial::TransformSpace};

pub(super) struct ScrollAnchor {
    scroller: NodeId,
    child: NodeId,
    origin: [f32; 2],
    offset: [f32; 2],
}

#[derive(Debug, Default)]
pub(super) struct LayoutPublication {
    settled: bool,
    placement_metrics: bool,
    external: bool,
}

#[derive(Debug)]
pub(super) struct DeferredLayoutPost {
    root: NodeId,
    order: usize,
    work: Option<LayoutPost>,
}

#[derive(Debug)]
enum LayoutPost {
    Geometry(NodeId),
    QueryDisplay(NodeId),
}

impl LayoutState {
    pub(super) fn defer_overlay_posts(&mut self, layers: &LayerStack) {
        if layers.len() == 0 {
            return;
        }
        let mut defer = |node, work| {
            let root = layout_root_of(&self.nodes, node);
            if !layers.is_positioned(root) {
                return true;
            }
            self.overlay_posts.push(DeferredLayoutPost {
                root,
                order: self.overlay_posts.len(),
                work: Some(work),
            });
            false
        };
        self.changed
            .retain(|&node| defer(node, LayoutPost::Geometry(node)));
        let mut display = self.queries.take_presentation();
        display.retain(|&node| defer(node, LayoutPost::QueryDisplay(node)));
        self.queries.return_presentation(display);
        self.overlay_posts
            .sort_unstable_by_key(|post| (post.root, post.order));
    }

    pub(super) fn resume_overlay_posts(&mut self, root: Option<NodeId>) -> bool {
        let start = root.map_or(0, |root| {
            self.overlay_posts.partition_point(|post| post.root < root)
        });
        let mut resumed = false;
        for post in self.overlay_posts[start..]
            .iter_mut()
            .take_while(|post| root.is_none_or(|root| root == post.root))
        {
            match post.work.take() {
                Some(LayoutPost::Geometry(node)) => self.changed.push(node),
                Some(LayoutPost::QueryDisplay(node)) => self.queries.queue_presentation(node),
                None => continue,
            }
            resumed = true;
        }
        if root.is_none() {
            self.overlay_posts.clear();
        }
        resumed
    }
}

struct PublicationGuard<'a> {
    tree: &'a mut UiTree,
    placing: Option<bool>,
}

impl Drop for PublicationGuard<'_> {
    fn drop(&mut self) {
        self.tree.layout.placing = self.placing;
        if let Some(change) = self.tree.layout.publication.take() {
            self.tree.publish_layout_change(change);
        }
    }
}

struct VirtualBatch<'a> {
    tree: &'a mut UiTree,
    deferred: bool,
}

impl Drop for VirtualBatch<'_> {
    fn drop(&mut self) {
        self.tree.layout.deferring_sticky_offsets = self.deferred;
        if let Some(surfaces) = self.tree.scroll_motion.virtual_batch.take() {
            for surface in surfaces {
                self.tree.commit_virtual_geometry(surface);
            }
        }
    }
}

struct FeedbackGuard<'a> {
    tree: &'a mut UiTree,
    previous: bool,
    previous_sticky_deferral: bool,
}

impl Drop for FeedbackGuard<'_> {
    fn drop(&mut self) {
        self.tree.layout.applying_feedback = self.previous;
        self.tree.layout.deferring_sticky_offsets = self.previous_sticky_deferral;
    }
}

impl UiTree {
    /// Returns the settled border-box and content extents in logical pixels, in that order.
    /// Content includes scrollable overflow and the full measured extent of a revealed box.
    pub fn layout_metrics(&self, id: NodeId) -> [f32; 4] {
        let (Some(bounds), Some(node)) = (self.local_bounds(id), self.layout.nodes.get(id)) else {
            return [0.0; 4];
        };
        let measured = node.measured;
        let overflow = measured.scrollable_overflow_rect;
        let insets = self.viewport_insets(id) + Edges::from_solver(measured.padding);
        let natural = self
            .layout
            .reveal_natural_boxes
            .get(id)
            .map_or(measured.size, |natural| natural.size);
        let content_width = (natural.width - insets.left - insets.right).max(
            overflow.right() - overflow.left() - measured.padding.left - measured.padding.right,
        );
        let content_height = (natural.height - insets.top - insets.bottom).max(
            overflow.bottom() - overflow.top() - measured.padding.top - measured.padding.bottom,
        );
        [bounds.width, bounds.height, content_width, content_height].map(|extent| extent.max(0.0))
    }

    /// Advances when a settled layout consumes independent input, such as a resize or style edit.
    pub fn layout_feedback_revision(&self) -> u64 {
        self.layout.feedback_revision
    }

    /// Advances for each settled layout and for placement metric changes between layouts.
    pub fn settled_layout_revision(&self) -> u64 {
        self.layout.settled_revision
    }

    /// Number of layout passes that solved at least one root in this tree.
    pub fn layout_pass_count(&self) -> u64 {
        self.layout.layout_passes
    }

    pub(super) fn record_layout_pass(&mut self) {
        self.layout.layout_passes = self.layout.layout_passes.wrapping_add(1);
        self.track_observation(|stats| stats.layout_passes += 1);
    }

    /// Returns the most recent geometry publication for the node's layout surface.
    pub fn surface_geometry_revision(&self, node: NodeId) -> u64 {
        let stop = self.layout_surface_root(node);
        let mut best = self
            .layout
            .surface_geometry
            .get(stop)
            .copied()
            .unwrap_or_default();
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Some(&rev) = self.layout.surface_geometry.get(current) {
                best = best.max(rev);
            }
            if current == stop {
                break;
            }
            cursor = self.parent(current);
        }
        best
    }

    /// Returns whether the node currently has pending layout work before the next layout pass.
    #[doc(hidden)]
    pub fn node_layout_pending(&self, id: NodeId) -> bool {
        self.layout.pending.contains_key(&id)
    }

    /// Whether this node, an ancestor or any descendant awaits layout.
    pub fn subtree_layout_pending(&self, id: NodeId) -> bool {
        self.layout.nodes.get(id).is_some_and(|node| {
            node.flags.contains(super::LayoutFlags::PENDING_SUBTREE)
                || std::iter::successors(node.parent, |&id| self.layout.parent(id))
                    .any(|id| self.node_layout_pending(id))
        })
    }

    /// Returns the most recent settled layout pass revision for the node's layout surface.
    #[doc(hidden)]
    pub fn surface_layout_revision(&self, node: NodeId) -> u64 {
        let stop = self.layout_surface_root(node);
        let mut best = self
            .layout
            .surface_layout
            .get(stop)
            .copied()
            .unwrap_or_default();
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if let Some(&rev) = self.layout.surface_layout.get(current) {
                best = best.max(rev);
            }
            if current == stop {
                break;
            }
            cursor = self.parent(current);
        }
        best
    }

    pub(super) fn record_surface_layout(&mut self, scope: &LayoutScope) {
        self.layout.surface_layout_epoch = self.layout.surface_layout_epoch.wrapping_add(1);
        let rev = self.layout.surface_layout_epoch;
        if let Some(surface) = scope.surface {
            self.layout.surface_layout.insert(surface, rev);
        } else {
            let super::LayoutState {
                roots,
                nodes,
                surface_layout,
                ..
            } = &mut self.layout;
            for &root in roots.iter() {
                if scope.includes(nodes, &self.layers, root) {
                    surface_layout.insert(root, rev);
                }
            }
        }
    }

    // Caller-managed bounds also affect descendants whose rounded paint anchors are unchanged.
    pub(crate) fn publish_manual_geometry(&mut self, node: NodeId) {
        let surface = self.layout_surface_root(node);
        let revision = self.layout.next_geometry_revision();
        self.layout.surface_geometry.insert(surface, revision);
    }

    /// Advances when settled floating placements publish different available space.
    pub fn placement_metrics_revision(&self) -> u64 {
        self.layout.placement_metrics_revision
    }

    pub(crate) fn publish_placement_metrics_change(&mut self, surface: NodeId) {
        self.publish_layout_change(LayoutPublication {
            settled: true,
            placement_metrics: true,
            external: self.placement_input_is_external(surface),
        });
    }

    pub(super) fn publish_settled_layout(&mut self, external: bool) {
        self.publish_layout_change(LayoutPublication {
            settled: true,
            external,
            ..LayoutPublication::default()
        });
    }

    fn publish_layout_change(&mut self, change: LayoutPublication) {
        if let Some(pending) = &mut self.layout.publication {
            pending.settled |= change.settled;
            pending.placement_metrics |= change.placement_metrics;
            pending.external |= change.external;
            return;
        }
        if change.placement_metrics {
            self.layout.placement_metrics_revision =
                self.layout.placement_metrics_revision.wrapping_add(1);
        }
        if change.settled {
            self.layout.settled_revision = self.layout.settled_revision.wrapping_add(1);
        }
        if change.external {
            self.layout.feedback_revision = self.layout.feedback_revision.wrapping_add(1);
        }
    }

    pub(crate) fn with_layout_publication<T>(&mut self, publish: impl FnOnce(&mut Self) -> T) -> T {
        if self.layout.publication.is_some() {
            return publish(self);
        }
        self.layout.publication = Some(LayoutPublication::default());
        let placing = self.layout.placing;
        let guard = PublicationGuard {
            tree: self,
            placing,
        };
        publish(guard.tree)
    }

    /// Reports whether the tree is currently executing a layout-feedback pass.
    #[doc(hidden)]
    pub fn is_applying_layout_feedback(&self) -> bool {
        self.layout.applying_feedback
    }

    /// Applies changes derived from settled layout metrics without rearming layout feedback.
    pub fn with_layout_feedback<T>(&mut self, apply: impl FnOnce(&mut Self) -> T) -> T {
        self.apply_layout_feedback(false, apply)
    }

    pub(super) fn with_layout_geometry_feedback<T>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> T,
    ) -> T {
        // The solver has finalized measured border boxes. Resolve paint before
        // publishing the changed queue, including deferred overlay geometry.
        self.resolve_border_box_lengths();
        self.apply_layout_feedback(true, apply)
    }

    fn apply_layout_feedback<T>(
        &mut self,
        defer_sticky: bool,
        apply: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let layout = &mut self.layout;
        let previous = std::mem::replace(&mut layout.applying_feedback, true);
        let previous_sticky_deferral = layout.deferring_sticky_offsets;
        layout.deferring_sticky_offsets |= defer_sticky;
        let guard = FeedbackGuard {
            tree: self,
            previous,
            previous_sticky_deferral,
        };
        apply(guard.tree)
    }

    /// Publishes virtual placement changes once per affected surface when the outer
    /// scope ends. Local bounds are available immediately, including in nested scopes.
    pub fn with_virtual_offsets<T>(&mut self, apply: impl FnOnce(&mut Self) -> T) -> T {
        if self.scroll_motion.virtual_batch.is_some() {
            return apply(self);
        }
        self.scroll_motion.virtual_batch = Some(SmallVec::new());
        let deferred = std::mem::replace(&mut self.layout.deferring_sticky_offsets, true);
        let guard = VirtualBatch {
            tree: self,
            deferred,
        };
        apply(guard.tree)
    }

    pub(super) fn virtual_geometry_changed(&mut self, id: NodeId) {
        let surface = self.layout_surface_root(id);
        if !self.defer_surface_geometry(surface) {
            self.commit_virtual_geometry(surface);
        }
    }

    fn defer_surface_geometry(&mut self, surface: NodeId) -> bool {
        let Some(surfaces) = &mut self.scroll_motion.virtual_batch else {
            return false;
        };
        if !surfaces.contains(&surface) {
            surfaces.push(surface);
        }
        true
    }

    fn commit_virtual_geometry(&mut self, surface: NodeId) {
        if self.kind(surface).is_none() {
            return;
        }
        self.publish_manual_geometry(surface);
        self.spatial_changed(surface, true);
        self.refresh_surface_sticky_offsets(surface);
        if !self.layout.resize_observers.is_empty() {
            self.publish_resizes(&LayoutScope::new(self, Some(surface)));
        }
    }

    pub(super) fn refresh_surface_sticky_offsets(&mut self, surface: NodeId) {
        if !self.defer_surface_geometry(surface) && !self.layout.deferring_sticky_offsets {
            self.refresh_sticky_offsets_in(
                |tree, root| tree.layout_surface_root(root) == surface,
                |tree, node| {
                    tree.spatial_changed(node, true);
                },
            );
        }
    }

    /// Observes changes to the node's untransformed border box in surface layout coordinates.
    pub fn set_resize_observer(&mut self, id: NodeId, enabled: bool) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        if enabled {
            let previous = self.bounds(id);
            if let Some(entry) = self.layout.resize_observers.entry(id) {
                entry.or_insert(previous);
            }
        } else if self.layout.resize_observers.remove(id).is_some() {
            self.layout.resized_nodes.retain(|(node, _)| *node != id);
        }
        Ok(())
    }

    /// Drains changes in layout-pass order. Removed nodes are discarded automatically.
    pub fn drain_resized_nodes(&mut self) -> Vec<(NodeId, Rect)> {
        std::mem::take(&mut self.layout.resized_nodes)
    }

    pub(super) fn publish_resizes(&mut self, scope: &LayoutScope) {
        if self.layout.resize_observers.is_empty() {
            return;
        }
        let mut observers = std::mem::take(&mut self.layout.resize_observers);
        let mut changes = SmallVec::<[_; 8]>::new();
        for (id, previous) in &mut observers {
            if !self.layout.is_exiting(id)
                && scope.includes(&self.layout.nodes, &self.layers, id)
                && let Some(bounds) = self.bounds(id)
                && *previous != Some(bounds)
            {
                *previous = Some(bounds);
                changes.push((id, bounds));
            }
        }
        changes.sort_unstable_by_key(|&(id, _)| id);
        self.layout.resized_nodes.extend(changes);
        self.layout.resize_observers = observers;
    }

    pub(crate) fn sync_sticky_node(&mut self, id: NodeId) {
        if self.layout.is_exiting(id) {
            return;
        }
        if self.styles.flags[id].display() != Display::Contents
            && self.styles.layout[id].position == Position::Sticky
        {
            if let Some(entry) = self.layout.sticky_nodes.entry(id) {
                entry.or_default();
            }
        } else if !self.layout.sticky_nodes.is_empty()
            && let Some(offset) = self.layout.sticky_nodes.remove(id)
        {
            self.spatial_changed(id, offset != [0.0; 2]);
        }
    }

    #[cfg(test)]
    pub(crate) fn sticky_pass_count(&self) -> usize {
        self.scroll_motion.sticky_passes
    }

    pub(crate) fn has_sticky_nodes(&self) -> bool {
        !self.layout.sticky_nodes.is_empty()
    }

    pub(crate) fn sticky_offset(&self, id: NodeId) -> [f32; 2] {
        self.layout
            .sticky_nodes
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn refresh_sticky_offsets(&mut self) {
        if self.layout.deferring_sticky_offsets {
            return;
        }
        self.refresh_sticky_offsets_in(
            |_, _| true,
            |tree, node| {
                tree.spatial_changed(node, true);
            },
        );
    }

    pub(super) fn refresh_layout_sticky_offsets(&mut self, root: Option<NodeId>) {
        self.refresh_sticky_offsets_in(
            |tree, candidate| {
                root.map_or_else(
                    || !tree.layers.is_positioned(candidate),
                    |root| root == candidate,
                )
            },
            Self::publish_spatial_change,
        );
    }

    pub(crate) fn refresh_transform_sticky_offsets(&mut self, root: NodeId) {
        if self.layout.deferring_sticky_offsets
            || !self.has_sticky_nodes()
            || self.children(root).is_empty()
        {
            return;
        }
        self.refresh_sticky_subset(
            |_, _| true,
            Some(root),
            |tree, id| {
                tree.spatial_changed(id, true);
            },
        );
    }

    pub(super) fn refresh_sticky_offsets_in(
        &mut self,
        includes: impl Fn(&Self, NodeId) -> bool,
        changed: impl FnMut(&mut Self, NodeId),
    ) {
        self.refresh_sticky_subset(includes, None, changed);
    }

    fn refresh_sticky_subset(
        &mut self,
        includes: impl Fn(&Self, NodeId) -> bool,
        branch: Option<NodeId>,
        mut changed: impl FnMut(&mut Self, NodeId),
    ) {
        if !self.has_sticky_nodes() {
            return;
        }

        let mut ordered = std::mem::take(&mut self.layout.sticky_order);
        let live = self.layout.sticky_nodes.len();
        let retained = live.max(super::WARM_SCRATCH_CAPACITY);
        if ordered.capacity() > retained.saturating_mul(2) {
            ordered.shrink_to(retained);
        }
        ordered.extend(self.layout.sticky_nodes.keys().filter_map(|id| {
            if self.layout.is_exiting(id) {
                return None;
            }
            let mut depth = 0;
            let mut in_branch = branch.is_none();
            let mut ancestor = id;
            while let Some(parent) = self.layout.parent(ancestor) {
                in_branch |= branch == Some(parent);
                depth += 1;
                ancestor = parent;
            }
            (in_branch && includes(self, ancestor)).then_some((depth, id))
        }));
        #[cfg(test)]
        if !ordered.is_empty() {
            self.scroll_motion.sticky_passes += 1;
        }
        ordered.sort_unstable();
        for (_, id) in ordered.drain(..) {
            #[cfg(test)]
            {
                *self.scroll_motion.sticky_visits.entry(id).or_default() += 1;
            }
            let next = self.compute_sticky_offset(id).unwrap_or_default();
            if next != self.layout.sticky_nodes[id] {
                self.layout.sticky_nodes[id] = next;
                changed(self, id);
            }
        }
        self.layout.sticky_order = ordered;
    }

    fn compute_sticky_offset(&self, id: NodeId) -> Option<[f32; 2]> {
        let bounds = self.local_bounds(id)?;
        let metrics = self.layout_view(id)?;
        let parent = self.layout.parent(id);
        let mut current = parent;
        let mut parent_to_view = TransformSpace::IDENTITY;
        let mut viewport = Rect::new(0.0, 0.0, metrics.size[0], metrics.size[1]);
        while let Some(ancestor) = current {
            parent_to_view = self
                .scrolled_space(ancestor, TransformSpace::IDENTITY)
                .compose(parent_to_view);
            if let Some(scrollport) = self.scroll_viewport_rect(ancestor) {
                viewport = scrollport;
                break;
            }
            current = self.layout.parent(ancestor);
            parent_to_view = self
                .content_parent_space(ancestor, current)?
                .compose(parent_to_view);
        }
        let containing = if let Some(parent) = self.layout.box_parent(id) {
            let parent_bounds = self.local_bounds(parent)?;
            let padding = self.layout.nodes[parent].measured.padding;
            inset_rect(
                Rect::new(0.0, 0.0, parent_bounds.width, parent_bounds.height),
                self.viewport_insets(parent) + Edges::from_solver(padding),
            )
            .translated(self.visual_scroll_offset(parent))
        } else {
            viewport
        };
        let direction = self.layout.direction(id);
        let precedence = self
            .styles
            .edge_precedence
            .get(id)
            .copied()
            .unwrap_or_default()[2];
        let inset = self
            .styles
            .inset
            .get(id)
            .copied()
            .unwrap_or_default()
            .physical(direction, precedence);
        let units = Cell::default();
        let resolve = |length, basis| {
            self.resolve_length(id, length, metrics, direction, &units, basis)
                .filter(|value| value.is_finite())
        };
        let source = axes(parent_to_view.bounds(bounds)?);
        let target = axes(viewport);
        let near = [inset.left, inset.top];
        let far = [inset.right, inset.bottom];
        let delta = std::array::from_fn::<_, 2, _>(|axis| {
            let [position, size] = source[axis];
            let [view_start, view_size] = target[axis];
            let mut lower = resolve(near[axis], view_size).map(|inset| view_start + inset);
            let mut upper =
                resolve(far[axis], view_size).map(|inset| view_start + view_size - inset - size);
            if let (Some(start), Some(end)) = (lower, upper)
                && start > end
            {
                if axis == 0 && direction.is_rtl() {
                    lower = upper;
                } else {
                    upper = lower;
                }
            }
            position
                .max(lower.unwrap_or(f32::NEG_INFINITY))
                .min(upper.unwrap_or(f32::INFINITY))
                - position
        });
        if delta == [0.0; 2] {
            return Some(delta);
        }
        let origin = [bounds.x, bounds.y];
        let [x, y] = parent_to_view.point(origin)?;
        let local_target = parent_to_view.unproject([x + delta[0], y + delta[1]])?;
        let local = axes(bounds);
        let block = axes(containing);
        Some(std::array::from_fn(|axis| {
            let [start, size] = local[axis];
            let [block_start, block_size] = block[axis];
            (local_target[axis] - origin[axis]).clamp(
                (block_start - start).min(0.0),
                (block_start + block_size - size - start).max(0.0),
            )
        }))
    }

    fn reveal_offset_x(&self, id: NodeId) -> f32 {
        if let Some(natural) = self.layout.reveal_natural_boxes.get(id)
            && self.layout.direction(id).is_rtl()
        {
            (self.layout.nodes[id].measured.size.width - natural.size.width).min(0.0)
        } else {
            0.0
        }
    }

    pub(crate) fn reveal_child_offset_x(&self, child: NodeId) -> f32 {
        if self.layout.reveal_natural_boxes.is_empty() {
            return 0.0;
        }
        self.layout
            .box_parent(child)
            .map_or(0.0, |parent| self.reveal_offset_x(parent))
    }

    pub(crate) fn viewport_insets(&self, id: NodeId) -> Edges<f32> {
        let measured = self.layout.nodes[id].measured;
        let mut insets = Edges::from_solver(measured.border) + self.scrollbar_insets(id);
        // Direct text has no child box. Shift the content origin while preserving
        // the natural shaping width.
        if !self.layout.reveal_natural_boxes.is_empty() && self.kinds[id].text_content().is_some() {
            let dx = self.reveal_offset_x(id);
            insets.left += dx;
            insets.right -= dx;
        }
        insets
    }

    pub(crate) fn scrollbar_insets(&self, id: NodeId) -> Edges<f32> {
        let measured = self.layout.nodes[id].measured;
        let mut insets = Edges::zero();
        if self.layout.direction(id).is_rtl() && self.has_layout_children(id) {
            insets.left += measured.scrollbar_size.width;
        } else {
            insets.right += measured.scrollbar_size.width;
        }
        insets.bottom += measured.scrollbar_size.height;
        insets
    }

    pub(super) fn capture_scroll_anchors(
        &self,
        scope: &LayoutScope,
    ) -> SmallVec<[ScrollAnchor; 4]> {
        self.scroll_offsets
            .iter()
            .filter_map(|(scroller, &offset)| {
                if self.layout.is_exiting(scroller)
                    || self.scroll_scene_origins.contains_key(scroller)
                    || self.styles.overflow_anchors.get(scroller) == Some(&OverflowAnchor::None)
                    || !scope.includes(&self.layout.nodes, &self.layers, scroller)
                {
                    return None;
                }
                let offset = offset.map(|offset| offset as f32);
                let rect = self.bounds(scroller)?;
                let viewport = self
                    .scroll_viewport_rect(scroller)?
                    .translated([rect.x + offset[0], rect.y + offset[1]]);
                let (child, bounds) = self.scroll_anchor_child(scroller, rect, viewport)?;
                Some(ScrollAnchor {
                    scroller,
                    child,
                    origin: anchor_origin(bounds, rect, offset),
                    offset,
                })
            })
            .collect()
    }

    fn scroll_anchor_child(
        &self,
        mut parent: NodeId,
        mut bounds: Rect,
        mut viewport: Rect,
    ) -> Option<(NodeId, Rect)> {
        let mut fallback = None;
        let scroller = parent;
        loop {
            if parent != scroller
                && let Some(shape) = self.child_clip_shape(parent, bounds)
            {
                let contour = shape.resolve(None);
                let Some(clipped) = (!contour.is_empty())
                    .then(|| contour.coarse_bounds(fret_render::Affine2d::IDENTITY))
                    .and_then(|bounds| bounds.intersection(viewport))
                else {
                    return fallback;
                };
                viewport = clipped;
            }
            let candidate = flattened_children(&self.layout.children, &self.styles, parent)
                .find_map(|child| {
                    if self.styles.layout[child].position != Position::Relative
                        || self.styles.overflow_anchors.get(child) == Some(&OverflowAnchor::None)
                        || !self.eligibility(child).is_painted()
                    {
                        return None;
                    }
                    let child_bounds = self.local_bounds(child)?.translated([bounds.x, bounds.y]);
                    child_bounds
                        .intersection(viewport)
                        .map(|_| (child, child_bounds))
                });
            let Some((child, child_bounds)) = candidate else {
                return fallback;
            };
            fallback = candidate;
            if self.styles.flags[child].scrolls() {
                return fallback;
            }
            (parent, bounds) = (child, child_bounds);
        }
    }

    pub(super) fn restore_scroll_anchors(&mut self, anchors: SmallVec<[ScrollAnchor; 4]>) {
        for ScrollAnchor {
            scroller,
            child,
            origin,
            offset,
        } in anchors
        {
            let (Some(scroller_bounds), Some(bounds)) = (self.bounds(scroller), self.bounds(child))
            else {
                continue;
            };
            let now = anchor_origin(bounds, scroller_bounds, offset);
            let shift = std::array::from_fn(|axis| {
                if offset[axis] != 0.0 {
                    now[axis] - origin[axis]
                } else {
                    0.0
                }
            });
            if shift != [0.0; 2] {
                let _ = self.write_anchored_scroll(scroller, shift);
            }
        }
    }
}

fn axes(rect: Rect) -> [[f32; 2]; 2] {
    [[rect.x, rect.width], [rect.y, rect.height]]
}

fn anchor_origin(bounds: Rect, scroller: Rect, offset: [f32; 2]) -> [f32; 2] {
    let child = axes(bounds);
    let viewport = axes(scroller);
    std::array::from_fn(|axis| {
        let [start, size] = child[axis];
        let [view_start, view_size] = viewport[axis];
        let origin = start - view_start;
        if offset[axis] < 0.0 {
            origin + size - view_size
        } else {
            origin
        }
    })
}
