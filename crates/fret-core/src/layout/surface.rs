//! Solve surface roots, place overlays and publish geometry.

use super::measure::{check_leaf_measurements, solve_layout_root, text_relative_units};
use super::overlay::PlacementGraph;
use super::solve::{LayoutFlags, PostState, ScrollGeometry, has_enclosing_solve};
use super::{
    Direction, LayoutScope, LayoutSyncArgs, LeafMeasureInput, LeafMeasurement, Length,
    RESIZE_SCRATCH_CAPACITY, UnitFlags, ViewportMetrics, WARM_SCRATCH_CAPACITY, layout_rect,
    layout_surface_of, presentation,
};
use crate::behaviors::{
    FitPlan, LayerGeometry, PlacementMeasure, PlacementMeasurement, PlacementStatus,
};
use crate::tree::{NodeId, UiTree};
use rustc_hash::FxHashSet;
use taffy::geometry::Size as SolverSize;

// Keep viewport invalidation and geometry publication shared between the text
// and box-only passes. Only the solve and post walks need their callbacks.
enum SurfaceWork {
    Clean,
    Placements,
    Solve(SurfaceSolve),
}

struct SurfaceSolve {
    previous: Option<ViewportMetrics>,
    direction: Direction,
    direction_changed: bool,
    viewport_changed: bool,
    scratch_capacity: usize,
    external: bool,
}

pub(super) fn layout_surface(
    tree: &mut UiTree,
    (metrics, direction_override): (ViewportMetrics, Option<Direction>),
    scope: &LayoutScope,
    mut measure: impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    mut on_layout: impl FnMut(&UiTree, NodeId),
) {
    // layout_pass sanitizes the metrics before selecting the measurement callbacks.
    let work = match prepare_surface(tree, metrics, direction_override, scope) {
        SurfaceWork::Clean => return,
        SurfaceWork::Placements => {
            let (solved, bounds_changed) = layout_placements(
                tree,
                scope,
                None,
                (metrics, false, false),
                &mut measure,
                &mut on_layout,
            );
            finish_placements(tree, scope, solved, bounds_changed);
            return;
        }
        SurfaceWork::Solve(work) => work,
    };
    let anchors = (!tree.scroll_offsets.is_empty()).then(|| tree.capture_scroll_anchors(scope));
    invalidate_surface_visuals(tree, scope, &work);
    if !work.viewport_changed && !work.direction_changed {
        check_leaf_measurements(tree, scope, metrics, &mut measure);
    }
    let candidates = prepare_surface_roots(tree, scope, metrics, &work);
    let mut solved = false;
    let mut enclosing_roots = smallvec::SmallVec::<[NodeId; 4]>::new();
    for &root in &candidates {
        let nodes = &tree.layout.nodes;
        if tree.layers.is_positioned(root)
            || !scope.includes(nodes, &tree.layers, root)
            || has_enclosing_solve(nodes, root, &candidates)
        {
            continue;
        }
        solved = true;
        let parent_affected = solve_layout_root(tree, (root, None), metrics, &mut measure, None);
        if parent_affected {
            let layout = &mut tree.layout;
            let mut enclosing = root;
            while let Some(id) = layout.nodes[enclosing].parent {
                layout.measured_text_envelopes.remove(&id);
                layout.caches.clear(id, &mut layout.nodes[id]);
                enclosing = id;
            }
            if !enclosing_roots.contains(&enclosing) {
                enclosing_roots.push(enclosing);
            }
        }
    }
    for root in enclosing_roots {
        solve_layout_root(tree, (root, None), metrics, &mut measure, None);
    }
    commit_surface_roots(tree, scope, metrics, &work);
    let bounds_changed = tree.with_layout_geometry_feedback(|tree| {
        let changed = publish_layout(
            tree,
            scope,
            &mut on_layout,
            Some(work.scratch_capacity),
            work.direction_changed,
        );
        restore_surface_geometry(tree, scope, anchors);
        changed
    });
    prepare_placements(tree, scope, bounds_changed);
    let (placement_solves, placement_bounds) = layout_placements(
        tree,
        scope,
        Some(&candidates),
        (metrics, work.external, work.direction_changed),
        &mut measure,
        &mut on_layout,
    );
    finish_surface_layout(
        tree,
        scope,
        &work,
        candidates,
        solved || placement_solves,
        bounds_changed || placement_bounds,
    );
}

fn prepare_surface(
    tree: &mut UiTree,
    metrics: ViewportMetrics,
    direction_override: Option<Direction>,
    scope: &LayoutScope,
) -> SurfaceWork {
    let direction = direction_override.unwrap_or(tree.root_direction);
    let layout = &mut tree.layout;
    let surface = layout.surface_mut(scope);
    let mut previous = surface.viewport;
    surface.direction_override = direction_override;
    let mut direction_changed = surface.direction != direction;
    if scope.all_roots {
        for (_, surface) in &mut layout.surfaces {
            if surface.viewport != Some(metrics) {
                previous = None;
            }
            direction_changed |= surface.direction != direction;
            surface.direction_override = direction_override;
        }
    }
    let viewport_changed = previous != Some(metrics);
    let same_view = !viewport_changed && !direction_changed;
    if same_view
        && !layout.has_pending(scope, &tree.layers)
        && !layout.has_placement_work(scope, true)
    {
        tree.retire_invalid_layer_sources(|tree, surface| {
            scope.includes(&tree.layout.nodes, &tree.layers, surface)
        });
        if !tree.layout.has_pending(scope, &tree.layers)
            && !tree.layout.has_placement_work(scope, true)
        {
            tree.settle_shared_element_arrivals(|tree, id| {
                scope.includes(&tree.layout.nodes, &tree.layers, id)
            });
            if !tree.layout.has_placement_work(scope, true) {
                tree.refresh_hit_bands();
                tree.reconcile_active_pointer_hover();
                return SurfaceWork::Clean;
            }
        }
    }
    let layout = &mut tree.layout;
    let steady = same_view && !layout.has_pending(scope, &tree.layers);
    if steady {
        prepare_placements(tree, scope, false);
        return SurfaceWork::Placements;
    }
    // Consecutive viewport changes consume the same scratch space. Keep it bounded so a
    // one-time large layout does not determine the retained size of a smaller tree.
    let scratch_capacity = if tree.links.len() > 16_384 {
        // Retain one page of work for large remounts, bounded independently of peak size.
        tree.links.len().next_power_of_two().min(65_536)
    } else if viewport_changed && previous.is_some() {
        RESIZE_SCRATCH_CAPACITY
    } else {
        // Include ancestors and publication work when an edit spans the dense threshold.
        WARM_SCRATCH_CAPACITY * 2
    };
    let external = viewport_changed
        || direction_changed
        || layout
            .pending
            .iter()
            .any(|(&id, work)| work.external && scope.includes(&layout.nodes, &tree.layers, id));
    SurfaceWork::Solve(SurfaceSolve {
        previous,
        direction,
        direction_changed,
        viewport_changed,
        scratch_capacity,
        external,
    })
}

fn finish_placements(tree: &mut UiTree, scope: &LayoutScope, solved: bool, bounds_changed: bool) {
    if bounds_changed {
        tree.dirty_visuals = true;
        tree.layout.surface_mut(scope).dirty_visuals = true;
        tree.invalidate_pointer_geometry();
        tree.publish_resizes(scope);
    }
    if solved {
        tree.record_layout_pass();
        tree.record_surface_layout(scope);
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
    tree.refresh_hit_bands();
    tree.reconcile_active_pointer_hover();
}

fn invalidate_surface_visuals(tree: &mut UiTree, scope: &LayoutScope, work: &SurfaceSolve) {
    if work.direction_changed || tree.layout.root_direction != work.direction {
        tree.invalidate_global_paint();
    }
    let layout = &mut tree.layout;
    if work.direction_changed {
        layout.surface_mut(scope).dirty_visuals = true;
    }
    tree.dirty_visuals |= work.viewport_changed || work.direction_changed;
}

fn prepare_surface_roots(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    work: &SurfaceSolve,
) -> FxHashSet<NodeId> {
    let layout = &mut tree.layout;
    let resize = layout.sync(LayoutSyncArgs {
        styles: &tree.styles,
        layers: &tree.layers,
        lexical: (&tree.links, &tree.child_lists),
        text_units: |id| {
            if tree.kinds.text_content(id).is_some() {
                text_relative_units(id, &tree.text_styles, &tree.theme_scopes, &tree.links)
            } else if tree
                .text_styles
                .get(id)
                .is_some_and(|style| matches!(style.font_size, Length::Rem(_)))
            {
                UnitFlags::TEXT_REM
            } else {
                UnitFlags::empty()
            }
        },
        viewport: metrics,
        scope,
        previous: work.previous,
        direction_changed: work.direction_changed,
        root_direction: work.direction,
    });
    let mut candidates = std::mem::take(&mut layout.solve_roots);
    if resize {
        candidates.extend(
            layout
                .roots
                .iter()
                .copied()
                .filter(|&root| scope.includes(&layout.nodes, &tree.layers, root)),
        );
    }
    candidates
}

fn commit_surface_roots(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    work: &SurfaceSolve,
) {
    let layout = &mut tree.layout;
    let surface = layout.surface_mut(scope);
    surface.viewport = Some(metrics);
    surface.direction = work.direction;
    if scope.all_roots {
        for (_, surface) in &mut layout.surfaces {
            surface.viewport = Some(metrics);
            surface.direction = work.direction;
            surface.dirty_visuals |= work.viewport_changed || work.direction_changed;
        }
    }
    // Paths never cross layout roots. Leave other surfaces' pending bits intact.
    for &node in &layout.sync_work.order {
        if let Some(entry) = layout.nodes.get_mut(node) {
            entry.flags.remove(LayoutFlags::PENDING_FULL);
        }
        layout.nodes.mark_pending_path(node, false);
    }
    let map_capacity = if layout.pending.len() >= WARM_SCRATCH_CAPACITY {
        work.scratch_capacity
    } else {
        WARM_SCRATCH_CAPACITY * 2
    };
    if scope.all_roots || layout.sync_work.all_in_scope {
        layout.pending.clear();
    } else {
        layout
            .pending
            .retain(|&node, _| !layout.sync_work.includes(node));
    }
    let warm_cap = work.scratch_capacity.max(tree.motion.flips.spec_count());
    // Release bulk scheduling slots with the admission map after a small edit.
    // The shared traversal stack also serves direction and FLIP walks.
    layout.sync_work.recycle(map_capacity);
    layout.stack.shrink_to(warm_cap);
    // Iterating empty hash buckets costs time even on a one-leaf edit. Retain
    // bulk space only while the batch itself is large (e.g. consecutive resizes).
    layout.pending.shrink_to(map_capacity);
    layout.contents_refresh.shrink_to(map_capacity);
    layout.measures.clear();
    layout.measures.shrink_to(work.scratch_capacity);
    layout.defer_overlay_posts(&tree.layers);
}

fn restore_surface_geometry(
    tree: &mut UiTree,
    scope: &LayoutScope,
    anchors: Option<smallvec::SmallVec<[presentation::ScrollAnchor; 4]>>,
) {
    if let Some(anchors) = anchors {
        tree.restore_scroll_anchors(anchors);
    }
    tree.compensate_pop_layout_exits(scope.surface, true);
    tree.refresh_layout_sticky_offsets(None);
}

fn prepare_placements(tree: &mut UiTree, scope: &LayoutScope, bounds_changed: bool) {
    if bounds_changed {
        tree.invalidate_affines();
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        !tree.layers.is_positioned(tree.layout.root_of(id))
            && scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
}

fn finish_surface_layout(
    tree: &mut UiTree,
    scope: &LayoutScope,
    work: &SurfaceSolve,
    mut candidates: FxHashSet<NodeId>,
    solved: bool,
    bounds_changed: bool,
) {
    tree.compensate_pop_layout_exits(scope.surface, true);
    candidates.clear();
    tree.layout.solve_roots = candidates;
    tree.layout.measures.clear();
    if bounds_changed {
        tree.dirty_visuals = true;
        tree.invalidate_affines();
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
    if bounds_changed || work.viewport_changed {
        tree.layout.surface_mut(scope).dirty_visuals = true;
        tree.invalidate_pointer_geometry();
    }
    tree.publish_settled_layout(work.external);
    tree.record_surface_layout(scope);
    tree.publish_resizes(scope);
    tree.refresh_hit_bands();
    tree.reconcile_active_pointer_hover();
    if solved {
        tree.record_layout_pass();
    }
}

fn layout_placements(
    tree: &mut UiTree,
    scope: &LayoutScope,
    candidates: Option<&FxHashSet<NodeId>>,
    (metrics, external, direction_changed): (ViewportMetrics, bool, bool),
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    on_layout: &mut impl FnMut(&UiTree, NodeId),
) -> (bool, bool) {
    // A plain surface has no dependencies to order. Pending work and deferred
    // posts can outlive the last layer and still need to be drained.
    if tree.layers.len() == 0
        && tree.layout.placement_work.is_empty()
        && tree.layout.overlay_posts.is_empty()
    {
        return (false, false);
    }
    let mut solved = false;
    let mut changed = false;
    tree.visit_layer_placements(scope, true, external, |tree, root| {
        let scheduled = candidates.is_some_and(|roots| roots.contains(&root));
        let queued = tree.layout.resume_overlay_posts(Some(root));
        let mut remeasured = false;
        let fitted = if tree.retain_detached_placement(root) {
            if scheduled {
                tree.invalidate_layer_measurement(root);
            }
            None
        } else {
            let geometry = tree.layer_geometry(root);
            let previous = tree.placement_measurement(root).filter(|_| !scheduled);
            let (measurement, plan, size) =
                measure_overlay(geometry, previous, root_size(tree, root), |placement| {
                    solve_layout_root(tree, (root, Some(placement)), metrics, measure, None);
                    remeasured = true;
                    tree.layout.measures.clear();
                    root_size(tree, root)
                });
            tree.record_layer_measurement(root, measurement);
            Some((geometry, plan, size))
        };

        // The post queue spans both solves so each node publishes its final geometry once.
        if (queued || remeasured)
            && tree.with_layout_geometry_feedback(|tree| {
                publish_layout(tree, scope, on_layout, None, direction_changed)
            })
        {
            changed = true;
            tree.invalidate_affines();
        }
        let metrics_changed = fitted.is_some_and(|(geometry, plan, size)| {
            tree.settle_layer_geometry(root, geometry, plan, size)
        });
        if candidates.is_some() || remeasured {
            tree.refresh_layout_sticky_offsets(Some(root));
        }
        if remeasured {
            solved = true;
            let surface = tree.layers.surface(root).unwrap_or(root);
            tree.publish_settled_layout(tree.placement_input_is_external(surface));
            let rev = tree.layout.settled_revision;
            tree.layout.surface_layout.insert(root, rev);
            tree.layout.surface_layout.insert(surface, rev);
        }
        Some(metrics_changed)
    });
    if tree.layout.resume_overlay_posts(None) {
        changed |= tree.with_layout_geometry_feedback(|tree| {
            publish_layout(tree, scope, on_layout, None, direction_changed)
        });
    }
    (solved, changed)
}

pub(super) fn root_size(tree: &UiTree, root: NodeId) -> [f32; 2] {
    tree.layout.nodes.get(root).map_or([0.0; 2], |node| {
        let SolverSize { width, height } = node.measured.size;
        [width, height]
    })
}

pub(super) fn reusable_overlay_plan(
    geometry: Option<LayerGeometry>,
    measurement: Option<PlacementMeasurement>,
) -> Option<Option<FitPlan>> {
    let measurement = measurement?;
    let plan = geometry.and_then(|geometry| geometry.plan(measurement.natural));
    let base = geometry.map_or(PlacementMeasure::UNCONSTRAINED, LayerGeometry::base);
    let constraints = geometry.map_or(base.constraints, |geometry| {
        geometry.constraints(plan, base)
    });
    let unchanged = base == measurement.base && constraints == measurement.applied;
    unchanged.then_some(plan)
}

pub(super) fn measure_overlay(
    geometry: Option<LayerGeometry>,
    previous: Option<PlacementMeasurement>,
    mut size: [f32; 2],
    mut solve: impl FnMut(PlacementMeasure) -> [f32; 2],
) -> (PlacementMeasurement, Option<FitPlan>, [f32; 2]) {
    let base = geometry.map_or(PlacementMeasure::UNCONSTRAINED, LayerGeometry::base);
    let mut measurement = previous
        .filter(|previous| previous.base == base)
        .unwrap_or_else(|| {
            size = solve(base);
            PlacementMeasurement {
                base,
                natural: size,
                applied: base.constraints,
            }
        });
    let plan = geometry.and_then(|geometry| geometry.plan(measurement.natural));
    let constraints = geometry.map_or(base.constraints, |geometry| {
        geometry.constraints(plan, base)
    });
    if measurement.applied != constraints {
        measurement.applied = constraints;
        size = solve(PlacementMeasure {
            constraints,
            ..base
        });
    }
    (measurement, plan, size)
}

impl UiTree {
    pub(super) fn order_layer_placements(
        &self,
        graph: &mut PlacementGraph,
        include_detach_checks: bool,
        includes: impl Fn(NodeId) -> bool,
    ) {
        for (root, dependencies) in self.layer_placement_dependencies(include_detach_checks) {
            if !self.layout.is_exiting(root) && includes(root) {
                graph.insert(root, dependencies);
            }
        }
        graph.order(self, None);
    }

    fn visit_layer_placements(
        &mut self,
        scope: &LayoutScope,
        measuring: bool,
        external: bool,
        mut settle: impl FnMut(&mut Self, NodeId) -> Option<bool>,
    ) {
        if self.layout.placing.is_some() {
            return;
        }
        let includes = |tree: &Self, surface| {
            let surface = layout_surface_of(&tree.layout.nodes, &tree.layers, surface);
            scope.surface.is_none_or(|scope| scope == surface)
                && (measuring
                    || tree
                        .layout
                        .placement_work
                        .get(&surface)
                        .is_some_and(|work| work.refresh))
        };
        self.layout.placing = Some(external);
        self.retire_invalid_layer_sources(includes);
        let mut graph = std::mem::take(&mut self.layout.placement_graph);
        self.order_layer_placements(&mut graph, true, |root| includes(self, root));
        graph.visit_ready(|root| {
            let Some(surface) = self.layers.surface(root) else {
                return true;
            };
            if self.retire_layer_with_detached_anchor(root, measuring)
                || !self.layers.is_positioned(root)
            {
                return true;
            }
            match settle(self, root) {
                Some(metrics_changed) => {
                    if metrics_changed {
                        self.publish_placement_metrics_change(surface);
                    }
                    true
                }
                None => false,
            }
        });
        for root in graph.unresolved() {
            if self.layers.is_positioned(root)
                && self.clear_overlay_placement(root, PlacementStatus::Unprojectable)
            {
                self.publish_placement_metrics_change(self.layers.surface(root).unwrap_or(root));
            }
        }
        graph.clear();
        self.layout.placement_graph = graph;
        self.layout.placement_work.retain(|&surface, work| {
            if scope.surface.is_some_and(|root| root != surface) {
                return true;
            }
            work.refresh = false;
            !measuring && work.remeasure
        });
        self.layout.placing = None;
    }

    pub(crate) fn refresh_layer_placements(&mut self) {
        let scope = LayoutScope::new(self, self.layout.placement_scope);
        if !self.layout.has_placement_work(&scope, false) {
            return;
        }
        self.with_layout_publication(|tree| {
            tree.visit_layer_placements(&scope, false, false, |tree, root| {
                if tree.retain_detached_placement(root) {
                    return Some(false);
                }
                let geometry = tree.layer_geometry(root);
                let Some(plan) = reusable_overlay_plan(geometry, tree.placement_measurement(root))
                else {
                    let surface = layout_surface_of(&tree.layout.nodes, &tree.layers, root);
                    let work = tree.layout.placement_work.entry(surface).or_default();
                    work.remeasure = true;
                    return None;
                };
                let size = tree.layout.nodes[root].measured.size;
                Some(tree.settle_layer_geometry(root, geometry, plan, [size.width, size.height]))
            });
        });
    }
}

pub(super) fn publish_layout(
    tree: &mut UiTree,
    scope: &LayoutScope,
    on_layout: &mut impl FnMut(&UiTree, NodeId),
    scratch_capacity: Option<usize>,
    snap_flips: bool,
) -> bool {
    let mut changed = std::mem::take(&mut tree.layout.changed);
    let mut flip_pre = std::mem::take(&mut tree.layout.flip_pre_pass);
    flip_pre.clear();
    if snap_flips {
        tree.retire_flips_where(|tree, id| scope.includes(&tree.layout.nodes, &tree.layers, id));
    }
    let collect_flips = !snap_flips && tree.motion.flips.has_specs() && !changed.is_empty();
    if collect_flips {
        for &id in &changed {
            if let Some(entry) = tree.layout.nodes.get_mut(id) {
                entry.flags.insert(LayoutFlags::IN_CHANGED_PASS);
            }
        }
        for id in tree.motion.flips.spec_nodes() {
            if tree.layout.is_exiting(id)
                || tree
                    .layout
                    .nodes
                    .get(id)
                    .is_some_and(|entry| entry.flags.contains(LayoutFlags::PROVISIONAL_LAYOUT))
                || !scope.includes(&tree.layout.nodes, &tree.layers, id)
            {
                continue;
            }
            let mut affected = false;
            let mut depth = 0usize;
            let mut cursor = Some(id);
            while let Some(node) = cursor {
                if let Some(entry) = tree.layout.nodes.get(node) {
                    if entry.flags.contains(LayoutFlags::IN_CHANGED_PASS) {
                        affected = true;
                    }
                    cursor = entry.parent;
                } else {
                    break;
                }
                depth += 1;
            }
            if !affected {
                continue;
            }
            let Some(old_local) = tree.local_bounds(id) else {
                continue;
            };
            let old_parent_origin = tree
                .layout
                .parent(id)
                .and_then(|parent| tree.parent_flip_visual_origin(parent));
            flip_pre.push((id, depth, old_local, old_parent_origin));
        }
    }
    let defer_new_flips = tree.pointer_hover_is_deferred();
    let mut bounds_changed = false;
    let revision = tree.layout.next_geometry_revision();
    let single_root = (tree.layout.roots.len() == 1 && tree.layers.len() == 0)
        .then(|| tree.layout.roots.iter().next().copied())
        .flatten();
    let single_surface = scope.surface.or(single_root);
    let mut last_surface = None;
    let mut invalidated = None;
    for id in changed.drain(..) {
        let previous_scroll = if tree.layout.overlay_scroll_geometry.is_empty() {
            None
        } else {
            tree.layout.overlay_scroll_geometry.remove(&id)
        };
        let is_first_layout = defer_new_flips
            && tree
                .local_bounds(id)
                .is_none_or(|rect| rect.width <= 0.0 || rect.height <= 0.0);
        let Some(entry) = tree.layout.nodes.get_mut(id) else {
            continue;
        };
        entry.flags.remove(LayoutFlags::IN_CHANGED_PASS);
        let post = std::mem::take(&mut entry.post);
        if entry.flags.contains(LayoutFlags::EXITING) {
            continue;
        }
        let bounds = layout_rect(entry.measured);
        let scroll_changed =
            previous_scroll.is_some_and(|old| old != ScrollGeometry::from(entry.measured));
        let mark_provisional =
            is_first_layout && !entry.flags.contains(LayoutFlags::PROVISIONAL_LAYOUT);
        if mark_provisional {
            entry.flags.insert(LayoutFlags::PROVISIONAL_LAYOUT);
        }
        if mark_provisional {
            tree.layout.provisional_layout_nodes.push(id);
        }
        // Solver and virtual-slot updates publish natural boxes through one shared reveal transform.
        let bounds = tree.natural_to_display_bounds(id, bounds);
        let geometry_changed =
            tree.write_local_bounds_in_layout(id, bounds, true, &mut invalidated, single_root);
        if geometry_changed {
            tree.refresh_relative_keyframes(id);
        }
        if !geometry_changed {
            // Paint also uses the published padding, border, gutter, direction and reveal box.
            tree.mark_subtree_paint(id);
        }
        if geometry_changed || scroll_changed || post == PostState::ScrollChanged {
            let surface = single_surface.unwrap_or_else(|| tree.layout_surface_root(id));
            if last_surface != Some(surface) {
                last_surface = Some(surface);
                tree.layout.surface_geometry.insert(surface, revision);
            }
        }
        bounds_changed |= geometry_changed;
        if scroll_changed && !geometry_changed {
            tree.mark_semantic_geometry(id);
        }
        on_layout(tree, id);
        if tree.node_scrolls(id) || tree.scroll_progress_limits.contains_key(id) {
            let _ = tree.publish_scroll_limit(id);
        }
        if tree.scroll_offsets.contains_key(id) || tree.scroll_motion.has_track(id) {
            tree.reclamp_scroll(id);
        }
    }
    tree.compensate_pop_layout_exits(scope.surface, false);
    if !flip_pre.is_empty() {
        // Process ancestor FLIPs before descendants (in-place, 0 B) so descendant
        // parent-origin deltas measure only residual displacement not absorbed by an
        // ancestor's active FLIP projection.
        flip_pre.sort_unstable_by_key(|&(_, depth, _, _)| depth);
        for (id, _, old_local, old_parent_origin) in flip_pre.drain(..) {
            if tree.layout.is_exiting(id) {
                continue;
            }
            let Some(new_local) = tree.local_bounds(id) else {
                continue;
            };
            let parent_delta = if let Some(before) = old_parent_origin
                && let Some(parent) = tree.layout.parent(id)
                && let Some(after) = tree.parent_flip_visual_origin(parent)
            {
                [after[0] - before[0], after[1] - before[1]]
            } else {
                [0.0; 2]
            };
            if old_local != new_local
                || parent_delta[0].abs() > 1e-4
                || parent_delta[1].abs() > 1e-4
            {
                tree.layout_transition_changed(id, old_local, new_local, parent_delta);
            }
        }
    }
    let mut presentation = tree.layout.queries.take_presentation();
    for id in presentation.drain(..) {
        tree.publish_query_display(id, tree.layout.queries.value(id).display);
    }
    tree.layout.queries.return_presentation(presentation);
    if let Some(capacity) = scratch_capacity {
        let spec_count = tree.motion.flips.spec_count();
        if spec_count > capacity {
            let changed_floor = spec_count.max(capacity);
            if changed.capacity() > changed_floor.saturating_mul(2) {
                changed.shrink_to(changed_floor);
            }
        } else {
            changed.shrink_to(capacity);
        }
        let flip_floor = spec_count.max(capacity);
        if (spec_count == 0 && flip_pre.capacity() > capacity)
            || flip_pre.capacity() > flip_floor.saturating_mul(2)
        {
            flip_pre.shrink_to(flip_floor);
        }
    }
    tree.layout.changed = changed;
    tree.layout.flip_pre_pass = flip_pre;
    bounds_changed
}
