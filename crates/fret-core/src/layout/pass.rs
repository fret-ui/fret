//! Schedule layout passes and invalidate surfaces when their inputs change.

use super::solve::{LayoutFlags, children_of};
use super::{
    AvailableSpace, Direction, LayoutPass, LayoutScope, Size, SurfaceLayout, ViewportMetrics,
    WARM_SCRATCH_CAPACITY, layout_scale, layout_surface_of,
};
use super::{
    measure::text_leaf_measure,
    surface::{layout_surface, reusable_overlay_plan},
};
use crate::SurfaceMapping;
use crate::text::{ResolvedTextStyle, TextLayoutCache};
use crate::tree::{DirtyFlags, NodeId, NodeKind, UiTree};
use fret_render::FontScope;
use rustc_hash::FxHashMap;
use taffy::AvailableSpace as SolverSpace;
use taffy::geometry::Size as SolverSize;

struct LayoutPassGuard<'a> {
    tree: &'a mut UiTree,
    scope: &'a LayoutScope,
    previous_scope: Option<NodeId>,
    finished: bool,
}

impl Drop for LayoutPassGuard<'_> {
    fn drop(&mut self) {
        let layout = &mut self.tree.layout;
        layout.placement_scope = self.previous_scope;
        if self.finished {
            return;
        }
        // A leaf callback can unwind after the base geometry has been published.
        // Schedule a fresh solve even if that publication already drained pending work.
        layout.resume_overlay_posts(None);
        layout.sync_work.recycle(WARM_SCRATCH_CAPACITY);
        layout.measures.clear();
        layout.surface_mut(self.scope).viewport = None;
        if self.scope.all_roots {
            for (_, surface) in &mut layout.surfaces {
                surface.viewport = None;
            }
        }
    }
}

impl UiTree {
    /// Interpolates a reveal from a visible logical-pixel extent to the natural extent.
    /// Axis 0 is width and axis 1 is height. `None` restores the zero origin.
    pub fn set_reveal_start_extent(&mut self, node: NodeId, axis: usize, extent: Option<f32>) {
        if axis >= 2 || self.kind(node).is_none() {
            return;
        }
        let mut start = self
            .layout
            .reveal_start_extents
            .get(node)
            .copied()
            .unwrap_or_default();
        let extent = extent.filter(|value| value.is_finite() && *value >= 0.0);
        if start[axis] == extent {
            return;
        }
        start[axis] = extent;
        if start == [None; 2] {
            self.clear_reveal_start_extents(node);
        } else {
            self.layout.reveal_start_extents.insert(node, start);
            self.mark_dirty(node, DirtyFlags::LAYOUT);
        }
    }

    pub(crate) fn clear_provisional_layout_nodes(&mut self) {
        if self.layout.provisional_layout_nodes.is_empty() {
            return;
        }
        let mut nodes = std::mem::take(&mut self.layout.provisional_layout_nodes);
        for id in nodes.drain(..) {
            if let Some(entry) = self.layout.nodes.get_mut(id) {
                entry.flags.remove(LayoutFlags::PROVISIONAL_LAYOUT);
            }
        }
        nodes.shrink_to(WARM_SCRATCH_CAPACITY);
        self.layout.provisional_layout_nodes = nodes;
    }

    /// Returns the last measured natural extent along `axis` (0 = width, 1 = height)
    /// recorded during an active reveal pass.
    pub fn reveal_natural_extent(&self, node: NodeId, axis: usize) -> Option<f32> {
        let natural = self.layout.reveal_natural_boxes.get(node)?;
        let extent = match axis {
            0 => natural.size.width,
            1 => natural.size.height,
            _ => return None,
        };
        (extent.is_finite() && extent > 0.0).then_some(extent)
    }

    pub(crate) fn clear_reveal_start_extents(&mut self, node: NodeId) {
        if !self.layout.reveal_start_extents.is_empty()
            && self.layout.reveal_start_extents.remove(node).is_some()
        {
            self.mark_dirty(node, DirtyFlags::LAYOUT);
        }
    }

    /// Reports whether this pass would update the surface's layout or coordinate mapping.
    /// Includes floating refreshes that can change measurement or retire a presentation.
    /// This does not track editor reveal or application-owned virtual rows.
    pub fn needs_layout(&self, pass: &LayoutPass<'_>) -> bool {
        let layout = &self.layout;
        let scope = LayoutScope::new(self, pass.root.map(|(root, _)| root));
        if let Some((root, sizing)) = pass.root {
            if self.kind(root).is_none() || layout.is_exiting(root) {
                return false;
            }
            if layout.root_sizing.get(root) != Some(&sizing) {
                return true;
            }
        }
        let snap = pass.pixel_snap();
        let overflow_scale = Some(pass.overflow_scale());
        let text_input = pass.text.as_ref().map(|(cache, scale)| {
            (
                cache.font_scope(),
                layout_scale(pass.mapping.map_or(*scale, SurfaceMapping::scale)),
                snap.map(|(scale, _)| scale),
            )
        });
        let viewport = Some(pass.metrics.normalized());
        let direction = pass.direction.unwrap_or(self.root_direction);
        let differs = |previous: &SurfaceLayout| {
            previous.viewport != viewport
                || previous.direction_override != pass.direction
                || previous.direction != direction
                || (
                    previous.snap,
                    previous.overflow_scale,
                    previous.mapping,
                    previous.text_input,
                ) != (snap, overflow_scale, pass.mapping, text_input)
        };
        differs(layout.surface(scope.surface))
            || scope.all_roots && layout.surfaces.iter().any(|(_, surface)| differs(surface))
            || layout.has_pending(&scope, &self.layers)
            || self.needs_placement_layout(&scope)
            || self
                .has_pending_shared_arrivals(|id| scope.includes(&layout.nodes, &self.layers, id))
    }

    fn needs_placement_layout(&self, scope: &LayoutScope) -> bool {
        let layout = &self.layout;
        if !scope.all_roots {
            return layout.has_placement_work(scope, true);
        }
        if layout.placement_work.values().any(|work| work.remeasure) {
            return true;
        }
        if !layout.has_placement_work(scope, false) {
            return false;
        }
        self.layer_placement_dependencies(true)
            .any(|(root, dependencies)| {
                let surface = self.layout_surface_root(root);
                if !layout
                    .placement_work
                    .get(&surface)
                    .is_some_and(|work| work.refresh)
                {
                    return false;
                }
                // A dependent can only confirm reuse after its upstream projections settle.
                self.layer_reference_visibility(root)
                    == crate::behaviors::ReferenceVisibilityPolicy::Retire
                    || !self.retain_detached_placement(root)
                        && (dependencies
                            .nodes()
                            .any(|node| self.layers.is_positioned(self.routed_root(node)))
                            || reusable_overlay_plan(
                                self.layer_geometry(root),
                                self.placement_measurement(root),
                            )
                            .is_none())
            })
    }

    /// Enables or resets per-root counts of calls into the layout solver.
    /// Tracking allocates storage only while enabled. Pass `false` to discard the counts.
    pub fn track_layout_solves(&mut self, enabled: bool) {
        if enabled {
            self.layout
                .solve_counts
                .get_or_insert_with(FxHashMap::default)
                .clear();
        } else {
            self.layout.solve_counts = None;
        }
    }

    /// Number of solves of this root since tracking was enabled or reset.
    pub fn layout_root_solve_count(&self, root: NodeId) -> usize {
        self.layout
            .solve_counts
            .as_ref()
            .and_then(|counts| counts.get(&root).copied())
            .unwrap_or(0)
    }

    /// Total number of solves since tracking was enabled or reset.
    pub fn layout_solve_count(&self) -> usize {
        self.layout
            .solve_counts
            .as_ref()
            .map_or(0, |counts| counts.values().sum())
    }

    pub(crate) fn request_placement_refresh(&mut self, node: NodeId) {
        if self.layers.len() == 0 {
            return;
        }
        let surface = layout_surface_of(&self.layout.nodes, &self.layers, node);
        let work = self.layout.placement_work.entry(surface).or_default();
        work.refresh = true;
        work.external |= self.layout.placing.is_none() && !self.layout.applying_feedback;
    }

    pub(crate) fn placement_input_is_external(&self, surface: NodeId) -> bool {
        self.layout
            .placing
            .map_or(!self.layout.applying_feedback, |external| {
                let surface = layout_surface_of(&self.layout.nodes, &self.layers, surface);
                external
                    || self
                        .layout
                        .placement_work
                        .get(&surface)
                        .is_some_and(|work| work.external)
            })
    }

    pub(crate) fn request_layer_placement_update(&mut self, root: NodeId) {
        self.request_placement_refresh(self.layers.surface(root).unwrap_or(root));
        if self.layers.is_positioned(root)
            && !self.retain_detached_placement(root)
            && reusable_overlay_plan(self.layer_geometry(root), self.placement_measurement(root))
                .is_none()
        {
            let surface = layout_surface_of(&self.layout.nodes, &self.layers, root);
            self.layout
                .placement_work
                .entry(surface)
                .or_default()
                .remeasure = true;
        }
    }

    /// Whether the presenting surface has published geometry and has no pending layout work.
    pub fn has_settled_surface_layout(&self, surface: NodeId) -> bool {
        let scope = LayoutScope::new(self, Some(surface));
        self.kind(surface).is_some()
            && self.layout.surface(scope.surface).viewport.is_some()
            && !self.layout.has_pending(&scope, &self.layers)
            && !self.layout.has_placement_work(&scope, true)
    }

    /// Reveals the current row after placement has fit this opening to the viewport.
    pub fn reveal_after_layout(&mut self, layer: NodeId, row: NodeId) {
        if self.is_within(row, layer)
            && let Some(generation) = self.layer_open_generation(layer)
            && let Some(occupant) = self.occupant_id(row)
        {
            self.layout
                .pending_layer_reveals
                .insert(layer, (generation, occupant));
        }
    }

    fn settle_layer_reveals(&mut self, scope: &LayoutScope) {
        let mut ready = smallvec::SmallVec::<[_; 4]>::new();
        let mut pending = std::mem::take(&mut self.layout.pending_layer_reveals);
        pending.retain(|&layer, &mut (generation, row)| {
            if self.layer_open_generation(layer) != Some(generation)
                || !row.is_live_in(self)
                || self
                    .pseudo_state(layer)
                    .contains(crate::PseudoState::EXITING)
                || !self.is_within(row.node, layer)
            {
                return false;
            }
            if !scope.includes(&self.layout.nodes, &self.layers, layer) {
                return true;
            }
            if let Some(surface) = self.layer_surface(layer) {
                ready.push((surface, row.node));
            }
            false
        });
        self.layout.pending_layer_reveals = pending;
        for (surface, row) in ready {
            let _ = self.scroll_into_view(surface, row);
        }
    }

    /// Solves layout inside an optional profiling scope.
    pub fn layout_profiled(
        &mut self,
        pass: LayoutPass<'_>,
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
    ) {
        let _guard = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Layout);
        self.layout(pass)
    }

    /// Lays out pending branches and publishes the resulting input geometry.
    pub fn layout(&mut self, pass: LayoutPass<'_>) {
        self.with_layout_publication(|tree| tree.layout_pass(pass));
    }

    fn layout_pass(&mut self, pass: LayoutPass<'_>) {
        let snap = pass.pixel_snap();
        let overflow_scale = pass.overflow_scale();
        let LayoutPass {
            metrics,
            direction,
            root,
            text,
            mapping,
            mut measure,
            ..
        } = pass;
        let metrics = metrics.normalized();
        if let Some((root, sizing)) = root
            && (self.layout.is_exiting(root) || self.set_root_sizing(root, sizing).is_err())
        {
            return;
        }
        let scope = LayoutScope::new(self, root.map(|(id, _)| id));
        let previous_scope = std::mem::replace(&mut self.layout.placement_scope, scope.surface);
        let mut guard = LayoutPassGuard {
            tree: self,
            scope: &scope,
            previous_scope,
            finished: false,
        };
        let tree = &mut *guard.tree;
        tree.set_layout_mapping(&scope, snap, mapping, overflow_scale);
        let measure = |id,
                       kind: &NodeKind,
                       style: ResolvedTextStyle<'_>,
                       known: SolverSize<Option<f32>>,
                       available: SolverSize<SolverSpace>| {
            measure.as_deref_mut().map_or(SolverSize::ZERO, |measure| {
                measure(
                    id,
                    kind,
                    style,
                    Size::from_solver(known),
                    Size::from_solver(available.map(AvailableSpace::from_solver)),
                )
                .into_solver()
            })
        };
        if let Some((cache, scale)) = text {
            let scale = layout_scale(mapping.map_or(scale, SurfaceMapping::scale));
            layout_with_text(tree, (metrics, direction), &scope, cache, scale, measure);
        } else {
            tree.set_layout_text_input(&scope, None);
            let mut measure = measure;
            layout_surface(
                tree,
                (metrics, direction),
                &scope,
                |input| {
                    (
                        measure(
                            input.id,
                            input.kind,
                            input.style,
                            input.known,
                            input.available,
                        ),
                        None,
                    )
                },
                |_, _| {},
            );
        }
        tree.settle_layer_reveals(&scope);
        tree.settle_nav_continuations(scope.surface);
        guard.finished = true;
    }

    pub(super) fn set_layout_mapping(
        &mut self,
        scope: &LayoutScope,
        snap: Option<(f32, [f32; 2])>,
        mapping: Option<SurfaceMapping>,
        overflow_scale: f32,
    ) {
        let overflow_scale = layout_scale(overflow_scale);
        let next_overflow = Some(overflow_scale);
        let mut changed = false;
        let mut overflow_scale_changed = false;
        let mut update = |surface: &mut SurfaceLayout| {
            let prev_scale = surface
                .overflow_scale
                .or_else(|| surface.snap.map(|(scale, _)| scale));
            let had_layout = surface.viewport.is_some() || prev_scale.is_some();
            if (surface.snap, surface.mapping, surface.overflow_scale)
                == (snap, mapping, next_overflow)
            {
                return;
            }
            if had_layout && prev_scale.unwrap_or(1.0) != overflow_scale {
                overflow_scale_changed = true;
            }
            surface.snap = snap;
            surface.mapping = mapping;
            surface.overflow_scale = next_overflow;
            surface.dirty_visuals = true;
            changed = true;
        };
        update(self.layout.surface_mut(scope));
        if scope.all_roots {
            for (_, surface) in &mut self.layout.surfaces {
                update(surface);
            }
        }
        if overflow_scale_changed {
            self.sync_scroll_overflow_for_scale_change(scope);
        }
        if changed {
            self.dirty_visuals = true;
            self.invalidate_pointer_geometry();
            if let Some(surface) = scope.surface {
                self.request_placement_refresh(surface);
            } else if self.layers.len() != 0 {
                for root in self.layout.roots.iter().copied() {
                    let surface = layout_surface_of(&self.layout.nodes, &self.layers, root);
                    let work = self.layout.placement_work.entry(surface).or_default();
                    work.refresh = true;
                    work.external |= !self.layout.applying_feedback;
                }
            }
        }
    }

    /// Re-evaluates `Overflow::Auto` containers and re-publishes scroll limits, committed
    /// scroll offsets, and scroll motion leases when a surface's effective overflow scale
    /// changes (even when logical viewport dimensions and text measurements stay identical).
    fn sync_scroll_overflow_for_scale_change(&mut self, scope: &LayoutScope) {
        let scroll_nodes: Vec<NodeId> = self
            .links
            .keys()
            .filter(|&id| {
                self.layout.nodes.get(id).is_some()
                    && !self.layout.is_exiting(id)
                    && scope.includes(&self.layout.nodes, &self.layers, id)
                    && (self.node_scrolls(id)
                        || self.scroll_progress_limits.contains_key(id)
                        || self.scroll_offsets.contains_key(id)
                        || self.scroll_motion.has_track(id))
            })
            .collect();
        for id in scroll_nodes {
            if self
                .styles
                .flags
                .get(id)
                .is_some_and(|flags| flags.auto_scroll_axes().contains(&true))
            {
                if let Some(entry) = self.layout.nodes.get_mut(id) {
                    entry.flags.insert(LayoutFlags::RESET_AUTO_GUTTERS);
                }
                self.layout
                    .invalidate(id, DirtyFlags::LAYOUT | DirtyFlags::STYLE);
            }
            if self.publish_scroll_limit(id) {
                self.mark_semantic_geometry(id);
                self.mark_subtree_paint(id);
            }
            if self.scroll_offsets.contains_key(id) || self.scroll_motion.has_track(id) {
                self.reclamp_scroll(id);
            }
        }
    }

    fn set_layout_text_input(&mut self, scope: &LayoutScope, next: Option<(FontScope, f32)>) {
        let surface = self.layout.surface_mut(scope);
        // A geometric density change can move an editor's snapped text origin.
        let next =
            next.map(|(fonts, raster)| (fonts, raster, surface.snap.map(|(scale, _)| scale)));
        let update = |surface: &mut SurfaceLayout| {
            std::mem::replace(&mut surface.text_input, next) != next && surface.viewport.is_some()
        };
        let mut changed = update(surface);
        if scope.all_roots {
            for (_, surface) in &mut self.layout.surfaces {
                changed |= update(surface);
            }
        }
        if changed {
            if scope.all_roots {
                self.invalidate_text_measurements();
            } else {
                let mut nodes = smallvec::SmallVec::<[NodeId; 16]>::new();
                nodes.extend(
                    self.layout
                        .roots
                        .iter()
                        .copied()
                        .filter(|&root| scope.includes(&self.layout.nodes, &self.layers, root)),
                );
                while let Some(id) = nodes.pop() {
                    if self.layout.is_exiting(id) {
                        continue;
                    }
                    if self.kinds[id].text_content().is_some() {
                        self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::A11Y);
                    }
                    nodes.extend_from_slice(children_of(&self.layout.children, id));
                }
            }
        }
    }
}

fn layout_with_text(
    tree: &mut UiTree,
    view: (ViewportMetrics, Option<Direction>),
    scope: &LayoutScope,
    text: &mut TextLayoutCache,
    scale: f32,
    measure: impl FnMut(
        NodeId,
        &NodeKind,
        ResolvedTextStyle<'_>,
        SolverSize<Option<f32>>,
        SolverSize<SolverSpace>,
    ) -> SolverSize<f32>,
) {
    let scale = layout_scale(scale);
    text.bind_tree(tree, scale);
    tree.set_layout_text_input(scope, Some((text.font_scope(), scale)));
    let mut editors = smallvec::SmallVec::<[NodeId; 8]>::new();
    layout_surface(
        tree,
        view,
        scope,
        text_leaf_measure(text, tree.id(), scale, measure),
        |tree, id| {
            if tree.text_edits.contains_key(id)
                && tree
                    .layout
                    .nodes
                    .get(id)
                    .is_some_and(|entry| !entry.contents)
            {
                editors.push(id);
            }
        },
    );
    for id in editors {
        if tree.focused() != Some(id) {
            let root = tree.interaction_root(id);
            let _ = text.refresh_editor(tree, root, id);
        }
    }
    if let Some(id) = tree
        .focused()
        .filter(|&id| scope.includes(&tree.layout.nodes, &tree.layers, id))
    {
        let root = tree
            .focus_surface(crate::SeatId::PRIMARY)
            .unwrap_or_else(|| tree.interaction_root(id));
        text.reveal_focused_editor(tree, root, id);
    }
}
