//! Per-pass topology and lexical inheritance. Only paths to affected nodes are visited.

use super::solve::style::SolverStyle;
use super::solve::{gutters, has_enclosing_solve};
use super::{
    AxisSizing, ContainerTopology, Direction, Display, LayoutDirection, LayoutFlags, LayoutNodes,
    LayoutScope, LayoutState, LayoutSyncArgs, ParentPlacement, PendingLayout, UnitFlags,
    WARM_SCRATCH_CAPACITY, cache, calc, children_of, flattened_children, solve,
};
use crate::behaviors::LayerStack;
use crate::tree::style::StyleColumns;
use crate::tree::{NodeId, NodeLinks};
use rustc_hash::FxHashMap;
use slotmap::SlotMap;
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

#[derive(Debug, Clone, Copy)]
struct Path {
    included: bool,
    positioned: bool,
    effective_parent: Option<NodeId>,
    // A boxless root still owns the solver's flattened child list.
    flattened_owner: NodeId,
    placement: Option<ParentPlacement>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    path: Option<Path>,
    direction: Option<Direction>,
    queued: Option<NodeId>,
    pending: Option<PendingLayout>,
}

// Slots cannot change generations during sync. Dense batches can address them
// directly. A local edit at a high arena index uses only its ancestor paths.
#[derive(Debug, Default)]
pub(super) struct SyncWork {
    scratch_path: Vec<NodeId>,
    dense: Vec<Facts>,
    sparse: FxHashMap<NodeId, Facts>,
    pub(super) order: Vec<NodeId>,
    pub(super) all_in_scope: bool,
    #[cfg(test)]
    lookups: usize,
    #[cfg(test)]
    clears: usize,
}

impl SyncWork {
    pub(super) fn recycle(&mut self, capacity: usize) {
        // Sparse edits can have arbitrarily deep lexical and layout paths.
        // Preserve the paths just used, independently of the dirty-node count.
        let path_capacity = capacity.max(self.sparse.len());
        // Sparse edits span both stores. Bulk passes must release their
        // order immediately, before the next allocation-free small edit.
        let order_capacity = if self.dense.len() <= WARM_SCRATCH_CAPACITY {
            capacity.max(self.order.len())
        } else {
            path_capacity
        };
        // A scoped pass will stage the remaining surfaces' slots again.
        let mut dense_capacity = capacity.saturating_mul(2);
        if !self.all_in_scope {
            dense_capacity = dense_capacity.max(self.dense.len());
        }
        self.sparse.clear();
        self.order.clear();
        self.dense.clear();
        self.dense.shrink_to(dense_capacity);
        self.sparse
            .shrink_to(path_capacity.max(WARM_SCRATCH_CAPACITY * 2));
        self.order.shrink_to(order_capacity);
    }

    fn facts(&self, node: NodeId) -> Facts {
        self.dense
            .get(calc::node_index(node) as usize)
            .or_else(|| self.sparse.get(&node))
            .copied()
            .unwrap_or_default()
    }

    fn facts_mut(&mut self, node: NodeId) -> &mut Facts {
        self.dense
            .get_mut(calc::node_index(node) as usize)
            .unwrap_or_else(|| self.sparse.entry(node).or_default())
    }

    fn needs_style(&self, node: NodeId) -> bool {
        self.facts(node).pending.is_some_and(|work| work.style)
    }

    fn invalidates(&self, node: NodeId) -> bool {
        self.facts(node)
            .pending
            .is_some_and(|work| work.style || !work.stable_measure)
    }

    // Keep the durable queue intact until the surface commits. Only newly
    // discovered style work needs a write through during propagation.
    fn require_style(&mut self, node: NodeId, pending: &mut FxHashMap<NodeId, PendingLayout>) {
        let slot = &mut self.facts_mut(node).pending;
        if !slot.is_some_and(|work| work.style) {
            let work = pending.entry(node).or_default();
            work.style = true;
            *slot = Some(*work);
        }
    }

    pub(super) fn includes(&self, node: NodeId) -> bool {
        self.facts(node).path.is_some_and(|path| path.included)
    }

    fn path(&self, node: NodeId) -> Path {
        let Some(path) = self.facts(node).path else {
            unreachable!("scheduled layout path")
        };
        path
    }

    fn schedule(
        &mut self,
        node: NodeId,
        nodes: &LayoutNodes,
        styles: &StyleColumns,
        layers: &LayerStack,
        scope: &LayoutScope,
    ) -> bool {
        self.scratch_path.clear();
        let mut next = Some(node);
        while let Some(id) = next {
            if self.facts(id).path.is_some() {
                break;
            }
            self.scratch_path.push(id);
            next = nodes[id].parent;
        }
        while let Some(id) = self.scratch_path.pop() {
            let path = if let Some(parent) = nodes[id].parent {
                let ancestor = self.path(parent);
                let contents = styles.flags[parent].display() == Display::Contents;
                Path {
                    included: ancestor.included,
                    positioned: ancestor.positioned,
                    effective_parent: if contents {
                        ancestor.effective_parent
                    } else {
                        Some(parent)
                    },
                    flattened_owner: if contents {
                        ancestor.flattened_owner
                    } else {
                        parent
                    },
                    placement: None,
                }
            } else {
                #[cfg(test)]
                {
                    self.lookups += usize::from(!scope.all_roots);
                }
                Path {
                    included: scope.includes(nodes, layers, id),
                    positioned: layers.len() != 0 && layers.is_positioned(id),
                    effective_parent: None,
                    flattened_owner: id,
                    placement: None,
                }
            };
            self.facts_mut(id).path = Some(path);
            if path.included {
                self.order.push(id);
            }
        }
        self.includes(node)
    }

    // A portal can inherit from a different layout root. Cache authored lexical
    // inheritance separately, without publishing direction to an inactive surface.
    fn direction(
        &mut self,
        node: NodeId,
        links: &SlotMap<NodeId, NodeLinks>,
        styles: &StyleColumns,
        root: Direction,
    ) -> Direction {
        self.scratch_path.clear();
        let mut next = Some(node);
        let mut result = root;
        while let Some(id) = next {
            if let Some(direction) = self.facts(id).direction {
                result = direction;
                break;
            }
            self.scratch_path.push(id);
            let authored = styles.layout[id].direction;
            if authored != LayoutDirection::Inherit {
                result = authored.resolve(root);
                break;
            }
            next = links.get(id).and_then(|link| link.parent);
        }
        while let Some(id) = self.scratch_path.pop() {
            self.facts_mut(id).direction = Some(result);
        }
        result
    }
}

impl LayoutState {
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
        let mut batch = std::mem::take(&mut self.sync_work);
        batch.all_in_scope = true;
        // Choose the representation before relative units can schedule paths.
        let dense = self.pending.len() >= WARM_SCRATCH_CAPACITY;
        let slots = if dense {
            self.pending.len().saturating_mul(2).min(65_536)
        } else {
            WARM_SCRATCH_CAPACITY.min(batch.dense.capacity())
        };
        if slots != 0 {
            batch.dense.resize(slots, Facts::default());
        }
        if scope.all_roots {
            batch.order.reserve(self.pending.len());
        }
        #[cfg(test)]
        {
            batch.lookups = 0;
            batch.clears = 0;
        }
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
                if !changed.is_empty() && batch.schedule(node, &self.nodes, styles, layers, scope) {
                    self.pending.entry(node).or_default().style |=
                        !(changed - (UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT)).is_empty();
                }
            }
        }
        self.root_direction = root_direction;
        let mut stack = std::mem::take(&mut self.stack);
        stack.clear();
        let mut refresh = std::mem::take(&mut self.contents_refresh);
        refresh.clear();
        // Bucket a bulk remount by arena index to visit adjacent rows together.
        // The sparse tail still scales with the edit, even after a large removal.
        for (&id, &work) in &self.pending {
            let index = calc::node_index(id) as usize;
            let slot = batch.facts_mut(id);
            slot.pending = Some(work);
            if dense && index < slots {
                slot.queued = Some(id);
            } else if !batch.schedule(id, &self.nodes, styles, layers, scope) {
                batch.all_in_scope = false;
            }
        }
        if dense {
            for i in 0..batch.dense.len() {
                if let Some(id) = batch.dense[i].queued
                    && !batch.schedule(id, &self.nodes, styles, layers, scope)
                {
                    batch.all_in_scope = false;
                }
            }
        }
        // Ordered paths include clean ancestors. Only pending nodes are
        // candidates for both the style stack and post-layout queue here.
        let scheduled = batch.order.len().min(self.pending.len());
        if scheduled >= WARM_SCRATCH_CAPACITY {
            stack.reserve(scheduled);
            self.changed.reserve(scheduled);
        }
        // Display changes must settle before a parent propagates cell placement.
        for &id in &batch.order {
            let Some(work) = batch.facts(id).pending else {
                continue;
            };
            if self.nodes[id].flags.contains(LayoutFlags::EXITING) {
                continue;
            }
            let style = work.style;
            if style {
                stack.push(id);
            }
            let display = styles.flags[id].display_for_query(self.queries.value(id).display);
            let contents = display == Display::Contents;
            let previous = self.nodes[id].contents;
            let hidden = display == Display::None;
            if style {
                self.split.set_sizing_lead(
                    &self.nodes,
                    id,
                    styles.axis_sizing(id, self.queries.value(id))[0]
                        == Some(AxisSizing::SplitLead),
                );
            }
            let entry = &mut self.nodes[id];
            if style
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
                let owner = batch.path(id).flattened_owner;
                refresh.insert(owner);
                if contents && !previous && owner != id && !self.flattened.is_empty() {
                    self.flattened.remove(id);
                }
            } else if !self.flattened.is_empty() && self.flattened.contains_key(id) {
                refresh.insert(id);
            }
        }
        if direction_changed {
            stack.extend(
                self.roots
                    .iter()
                    .copied()
                    .filter(|&id| !batch.needs_style(id)),
            );
        }
        while let Some(id) = stack.pop() {
            if self.is_exiting(id)
                || (!batch.includes(id) && !batch.schedule(id, &self.nodes, styles, layers, scope))
            {
                continue;
            }
            let direction = batch.direction(id, lexical.0, styles, root_direction);
            if self.nodes[id].direction != Some(direction) {
                self.nodes[id].direction = Some(direction);
                batch.require_style(id, &mut self.pending);
                stack.extend(children_of(lexical.1, id).iter().copied().filter(|&child| {
                    styles.layout[child].direction == LayoutDirection::Inherit
                        && !batch.needs_style(child)
                }));
            }
        }
        self.stack = stack;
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

        let resolved = &mut self.styles;
        let nodes = &mut self.nodes;
        let pending = &mut self.pending;
        let track_placements =
            styles.has_topology_or_axis_sizing() || !self.parent_placements.is_empty();
        let solve_roots = &mut self.solve_roots;
        solve_roots.clear();
        let resize = changed_units.contains(UnitFlags::VIEWPORT);
        let mut projections = [[None::<Projection>; 2]; 128];
        let bulk = pending.len() >= 16;
        #[cfg(any(test, feature = "test-support"))]
        let bulk = bulk && !self.caches.reference_flex;
        let mut cursor = 0;
        while let Some(&node) = batch.order.get(cursor) {
            cursor += 1;
            let Some(work) = batch.facts(node).pending else {
                continue;
            };
            let style = work.style;
            let invalidate = style || !work.stable_measure;
            let fresh = nodes[node].style == solve::StyleId::default()
                && nodes[node].cache_id == cache::NO_SLOT;
            let path = batch.path(node);
            let mut units = if style {
                let effective = if track_placements {
                    solve::solver_children(&self.children, &self.flattened, node)
                } else {
                    &[]
                };
                if !effective.is_empty()
                    && !nodes[node].contents
                    && !nodes[node].flags.contains(LayoutFlags::EXITING)
                {
                    let placement = styles.parent_placement(
                        node,
                        nodes[node].direction.unwrap_or(root_direction),
                        self.queries.value(node),
                    );
                    if let Some(path) = batch.facts_mut(node).path.as_mut() {
                        path.placement = Some(placement);
                    }
                    if self.parent_placements.get(node) != Some(&placement) {
                        let old = self.parent_placements.insert(node, placement);
                        for &child in effective {
                            if !batch.needs_style(child)
                                && styles.flags[child].display() != Display::None
                                && (placement.is_cell()
                                    || old.is_some_and(ParentPlacement::is_cell)
                                    || styles.axis_sizing(child, self.queries.value(child))
                                        != [None; 2])
                            {
                                batch.require_style(child, pending);
                                batch.schedule(child, nodes, styles, layers, scope);
                            }
                        }
                    }
                }
                let parent = path
                    .effective_parent
                    .map(|id| {
                        let Some(path) = batch.facts_mut(id).path.as_mut() else {
                            unreachable!("ordered parent")
                        };
                        *path.placement.get_or_insert_with(|| {
                            styles.parent_placement(
                                id,
                                nodes[id].direction.unwrap_or(root_direction),
                                self.queries.value(id),
                            )
                        })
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
                    .then(|| styles.layout_bucket(node) & (projections.len() - 1));
                let cached = bucket.and_then(|i| {
                    let matches = |p: &Projection| {
                        p.direction == direction
                            && p.parent == parent
                            && styles.same_layout_columns(node, p.source)
                    };
                    if let Some(p) = projections[i][0].filter(matches) {
                        Some(p)
                    } else if let Some(p) = projections[i][1].filter(matches) {
                        projections[i].swap(0, 1);
                        Some(p)
                    } else {
                        None
                    }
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
                        projections[i][1] = projections[i][0];
                        projections[i][0] = Some(Projection {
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
                if !fresh && !self.caches.contained.is_empty() {
                    self.caches.contained.remove(node);
                }
                units
            } else {
                self.relative.get(&node).copied().unwrap_or_default()
            };
            units.remove(UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT);
            units |= text_units(node);
            if units.is_empty() {
                if !fresh && !self.relative.is_empty() {
                    self.relative.remove(&node);
                }
            } else {
                self.relative.insert(node, units);
            }
            nodes[node].queue_post(node, &mut self.changed);
            if !invalidate {
                continue;
            }
            // An unsolved child has no previous geometry or measurement. Its
            // pending parent already owns the invalidation path to the root.
            if fresh && nodes[node].parent.is_some_and(|id| batch.invalidates(id)) {
                continue;
            }
            let mut next = Some(node);
            let positioned = path.positioned;
            let mut skip_clear = fresh;
            while let Some(node) = next {
                let depends = !resize
                    && self.caches.contained.contains_key(node)
                    && nodes.baseline_dependency(node);
                let entry = &mut nodes[node];
                if !skip_clear {
                    #[cfg(test)]
                    {
                        batch.clears += 1;
                    }
                    self.measured_text_envelopes.remove(&node);
                    self.caches.clear(node, entry);
                }
                skip_clear = false;
                next = entry.parent;
                if !resize
                    && (next.is_none()
                        || !positioned
                            && self.caches.contained.contains_key(node)
                            && !self.split.contains(node)
                            && (!depends || resolved.style(entry.style).contain == Contain::LAYOUT)
                            && !batch.needs_style(node)
                            && entry.measured.size != SolverSize::ZERO)
                {
                    solve_roots.insert(node);
                    break;
                }
                // A pending parent belongs to the same layout surface and
                // will clear its own path, independent of iteration order.
                // Stable probes, however, do not propagate invalidation.
                if next.is_some_and(|parent| batch.invalidates(parent)) {
                    break;
                }
            }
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
                || !batch.schedule(id, nodes, styles, layers, scope)
            {
                continue;
            }
            let parent_axis = batch
                .path(id)
                .effective_parent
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
        self.sync_work = batch;
        resize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{
        FlexDirection, LayoutPass, Length, Overflow, RootSizing, ViewportMetrics, layout_rect,
    };
    use crate::{NodeKind, UiTree, text::TextLayoutCache};
    use crate::{
        NodeStyle,
        behaviors::{Layer, LayerKind, OpenPresentation, PlacementTarget},
    };

    #[test]
    fn scoped_order_matches_clean_and_remounted_portal_geometry() {
        let metrics = ViewportMetrics::new([400., 240.]);
        let build = |reverse: bool| {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let other = tree.spawn(NodeKind::Box, NodeStyle::default());
            let group = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| s.display = Display::Contents),
                )
                .unwrap();
            let mut child = |parent, width| {
                tree.spawn_child(
                    parent,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Percent(width);
                        s.height = Length::Px(24.);
                        s.padding.start = Length::Percent(2.);
                    }),
                )
                .unwrap()
            };
            let a = child(group, 25.);
            let b = child(group, 40.);
            let popup = child(a, 50.);
            let inside = child(popup, 30.);
            if reverse {
                tree.reorder_children(group, &[b, a]).unwrap();
            }
            tree.open_presentation(OpenPresentation::surface(
                root,
                Layer::new(popup, LayerKind::Persistent)
                    .with(|l| l.placement_target = Some(PlacementTarget::ViewportCenter)),
            ))
            .unwrap();
            (tree, [root, group, a, b, popup, inside, other])
        };
        for direction in [Direction::Ltr, Direction::Rtl] {
            let (mut tree, ids) = build(false);
            let [root, group, a, b, _, inside, other] = ids;
            let pass = |id| {
                LayoutPass::new(metrics)
                    .for_root(id, RootSizing::Surface)
                    .with_direction(direction)
            };
            tree.layout(pass(root));
            assert_eq!(tree.layout.sync_work.lookups, 3);
            assert_eq!(tree.layout.sync_work.clears, 0);
            assert!(tree.node_layout_pending(other));
            assert_eq!(tree.layout.nodes[inside].direction, Some(direction));
            let revision = tree.scroll_topology_revision();
            tree.reorder_children(group, &[b, a]).unwrap();
            assert_eq!(tree.scroll_topology_revision(), revision + 1);
            tree.layout(pass(root));
            assert!(tree.layout.sync_work.clears > 0);
            assert!(tree.node_layout_pending(other));
            let (mut remount, fresh) = build(true);
            remount.layout(pass(fresh[0]));
            for (id, other_id) in ids.into_iter().zip(fresh).take(6) {
                assert_eq!(tree.local_bounds(id), remount.local_bounds(other_id));
            }
            for (id, clean) in
                tree.clean_layout_rects(Some(root), metrics, &mut TextLayoutCache::new(), 1.)
            {
                assert_eq!(layout_rect(tree.layout.nodes[id].measured), clean, "{id:?}");
            }
            tree.layout(pass(other));
            assert!(!tree.node_layout_pending(other));
        }
    }

    #[test]
    fn every_reorder_advances_scroll_topology_once() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let [a, b, c] = [(); 3].map(|_| {
            tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap()
        });
        for parent in [a, c] {
            tree.spawn_child(
                parent,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.overflow_y = Overflow::Scroll),
            )
            .unwrap();
        }
        let before = tree.scroll_topology_revision();
        tree.reorder_children(root, &[b, a, c]).unwrap();
        assert_eq!(tree.scroll_topology_revision(), before + 1);
        tree.reorder_children(root, &[b, a, c]).unwrap();
        assert_eq!(tree.scroll_topology_revision(), before + 1);
        tree.reorder_children(root, &[b, c, a]).unwrap();
        assert_eq!(tree.scroll_topology_revision(), before + 2);
    }

    fn sized(width: f32, height: f32) -> NodeStyle {
        NodeStyle::default().with(|s| {
            s.width = Length::Px(width);
            s.height = Length::Px(height);
            s.flex_shrink = 0.;
        })
    }

    fn check_warm_edits(tree: &mut UiTree, leaves: &[NodeId]) {
        let mut frame = |width| {
            for &leaf in leaves {
                tree.node_mut(leaf)
                    .unwrap()
                    .edit_style(|s| s.width = Length::Px(width))
                    .unwrap();
            }
            tree.layout(LayoutPass::new(ViewportMetrics::new([800., 600.])));
            tree.clear_dirty();
            assert_eq!(tree.local_bounds(leaves[0]).unwrap().width, width);
        };
        for width in [3., 4., 3., 4.] {
            frame(width);
        }
        let allocations = allocation_counter::measure(|| {
            for width in [3., 4., 3., 4.] {
                frame(width);
            }
        });
        assert_eq!(
            allocations.count_total,
            0,
            "{} edits: {allocations:?}",
            leaves.len()
        );
    }

    #[test]
    fn inherited_direction_deep_leaf_edits_reuse_paths() {
        let mut tree = UiTree::new();
        let mut parent = tree.spawn(NodeKind::Box, sized(800., 600.));
        for _ in 0..24 {
            parent = tree
                .spawn_child(parent, NodeKind::Box, sized(500., 200.))
                .unwrap();
        }
        check_warm_edits(&mut tree, &[parent]);
    }

    #[test]
    fn dirty_batches_reuse_scratch_across_dense_threshold() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, sized(800., 600.));
        let leaves = (0..100)
            .map(|_| {
                tree.spawn_child(root, NodeKind::Box, sized(2., 20.))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for count in [33, 63, 64, 65] {
            check_warm_edits(&mut tree, &leaves[..count]);
        }
    }

    #[test]
    fn sparse_viewport_paths_keep_their_order_capacity() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, sized(800., 600.));
        let mut leaf = root;
        for _ in 0..48 {
            let mut parent = root;
            for _ in 0..2 {
                parent = tree
                    .spawn_child(parent, NodeKind::Box, sized(12., 10.))
                    .unwrap();
            }
            leaf = tree
                .spawn_child(
                    parent,
                    NodeKind::Box,
                    sized(1., 10.).with(|s| s.width = Length::Vw(1.)),
                )
                .unwrap();
        }
        let mut resize = |width| {
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 600.])));
            tree.clear_dirty();
            assert_eq!(tree.layout.relative.len(), 48);
            assert_eq!(tree.len(), 145);
            assert_eq!(tree.local_bounds(leaf).unwrap().width, width / 100.);
        };
        for width in [800., 900., 800., 900.] {
            resize(width);
        }
        let counts = allocation_counter::measure(|| {
            for width in [800., 900., 800., 900.] {
                resize(width);
            }
        });
        assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
    }

    #[test]
    fn scoped_leaf_edits_ignore_other_pending_surface_reservations() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, sized(800., 600.));
        let leaf = tree
            .spawn_child(root, NodeKind::Box, sized(2., 20.))
            .unwrap();
        let other = tree.spawn(NodeKind::Box, sized(800., 600.));
        for _ in 1..200 {
            tree.spawn_child(other, NodeKind::Box, sized(2., 20.))
                .unwrap();
        }
        let mut frame = |width| {
            tree.node_mut(leaf)
                .unwrap()
                .edit_style(|s| s.width = Length::Px(width))
                .unwrap();
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([800., 600.]))
                    .for_root(root, RootSizing::Surface),
            );
            tree.clear_dirty();
            assert_eq!(tree.local_bounds(leaf).unwrap().width, width);
            assert_eq!(tree.layout.pending.len(), 200);
            assert!(tree.node_layout_pending(other));
        };
        for width in [3., 4., 3., 4.] {
            frame(width);
        }
        let counts = allocation_counter::measure(|| {
            for width in [3., 4., 3., 4.] {
                frame(width);
            }
        });
        assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
    }

    #[test]
    fn large_mount_returns_to_compact_incremental_work() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, sized(800., 600.));
        let mut leaf = root;
        let contents = NodeStyle::default().with(|s| s.display = Display::Contents);
        for _ in 0..512 {
            let row = tree
                .spawn_child(root, NodeKind::Box, sized(500., 20.))
                .unwrap();
            let group = tree
                .spawn_child(row, NodeKind::Box, contents.clone())
                .unwrap();
            for _ in 0..75 {
                leaf = tree
                    .spawn_child(group, NodeKind::Box, sized(2., 20.))
                    .unwrap();
            }
        }
        tree.layout(LayoutPass::new(ViewportMetrics::new([800., 600.])));
        check_warm_edits(&mut tree, &[leaf]);
        assert!(tree.layout.pending.capacity() <= 512);
        assert!(tree.layout.sync_work.dense.capacity() <= 512);
        assert!(tree.layout.sync_work.order.capacity() <= 512);
        assert!(tree.layout.contents_refresh.capacity() <= 512);
    }

    fn check_clean(tree: &mut UiTree, metrics: ViewportMetrics) {
        let clean = tree.clean_layout_rects(None, metrics, &mut TextLayoutCache::new(), 1.);
        assert_eq!(clean.len(), tree.len());
        for (id, rect) in clean {
            assert_eq!(layout_rect(tree.layout.nodes[id].measured), rect, "{id:?}");
        }
    }

    #[test]
    fn contents_root_owns_nested_order_across_removal_reuse_and_remount() {
        let mut tree = UiTree::new();
        let style = NodeStyle::default().with(|s| s.display = Display::Contents);
        let root = tree.spawn(NodeKind::Box, style.clone());
        let group = tree
            .spawn_child(root, NodeKind::Box, style.clone())
            .unwrap();
        let child = |tree: &mut UiTree, parent, width| {
            tree.spawn_child(parent, NodeKind::Box, sized(width, 12.))
                .unwrap()
        };
        let a = child(&mut tree, group, 10.);
        let b = child(&mut tree, group, 20.);
        let check = |tree: &mut UiTree, expected: &[NodeId]| {
            let metrics = ViewportMetrics::new([100., 100.]);
            tree.layout(LayoutPass::new(metrics));
            assert_eq!(children_of(&tree.layout.flattened, root), expected);
            assert_eq!(tree.layout.flattened.len(), 1);
            check_clean(tree, metrics);
        };
        check(&mut tree, &[a, b]);
        tree.reorder_children(group, &[b, a]).unwrap();
        check(&mut tree, &[b, a]);
        assert!(tree.remove_subtree(a));
        check(&mut tree, &[b]);
        assert!(tree.remove_subtree(b));
        let c = child(&mut tree, group, 30.);
        assert_eq!(calc::node_index(b), calc::node_index(c));
        assert_ne!(b, c);
        check(&mut tree, &[c]);
        assert!(tree.remove_subtree(group));
        let mut group = root;
        for _ in 0..24 {
            group = tree
                .spawn_child(group, NodeKind::Box, style.clone())
                .unwrap();
        }
        let d = child(&mut tree, group, 40.);
        check(&mut tree, &[d]);
    }

    #[test]
    fn clean_layout_keeps_auto_gutter_inside_hysteresis_band() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            sized(100., 100.).with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Auto;
            }),
        );
        let child = tree
            .spawn_child(
                root,
                NodeKind::Box,
                sized(100., 100.).with(|s| s.width = Length::Percent(100.)),
            )
            .unwrap();
        let metrics = ViewportMetrics::new([200., 200.]);
        for (height, width) in [(100., 100.), (102., 88.), (100., 88.), (98., 100.)] {
            tree.node_mut(child)
                .unwrap()
                .edit_style(|s| s.height = Length::Px(height))
                .unwrap();
            tree.layout(LayoutPass::new(metrics));
            assert_eq!(tree.local_bounds(child).unwrap().width, width);
            check_clean(&mut tree, metrics);
        }
    }

    #[test]
    fn deep_reorder_does_not_walk_non_scrolling_subtrees() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let [a, b] = [(); 2].map(|_| {
            let branch = tree
                .spawn_child(root, NodeKind::Box, NodeStyle::default())
                .unwrap();
            let mut parent = branch;
            for _ in 0..32 {
                parent = tree
                    .spawn_child(parent, NodeKind::Box, NodeStyle::default())
                    .unwrap();
            }
            branch
        });
        tree.reorder_children(root, &[b, a]).unwrap();
        let before = tree.scroll_topology_revision();
        let allocations =
            allocation_counter::measure(|| tree.reorder_children(root, &[a, b]).unwrap());
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
        assert_eq!(tree.scroll_topology_revision(), before + 1);
    }

    #[test]
    fn sync_preserves_box_rem_sizing_while_skipping_text_relative_units_on_plain_boxes() {
        use crate::runtime::{InkSlotId, LayoutNodeFlags, MetricField, TextMetrics};
        use crate::text::TextStyle;

        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(300.0);
                s.flex_direction = FlexDirection::Column;
            }),
        );
        // Apply a rem-based font-size typography scope on the root so every Text descendant
        // inherits TEXT_REM while plain pixel/percent Box descendants must NOT inherit it.
        assert!(tree.set_node_typography(
            root,
            TextMetrics {
                font_size: MetricField::Literal(Length::Rem(1.0)),
                ..Default::default()
            },
            InkSlotId::default(),
            LayoutNodeFlags::OVERRIDE_FONT_SIZE,
        ));

        let rem_box = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Rem(10.0);
                    s.height = Length::Rem(2.0);
                    s.padding.start = Length::Rem(1.0);
                }),
            )
            .unwrap();
        let px_box = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(50.0);
                    s.flex_direction = FlexDirection::Column;
                }),
            )
            .unwrap();
        let text_node = tree
            .spawn_child(px_box, NodeKind::Text("Hello".into()), NodeStyle::default())
            .unwrap();
        let explicit_rem_box = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(80.0);
                    s.height = Length::Px(20.0);
                }),
            )
            .unwrap();
        tree.set_text_style(
            explicit_rem_box,
            Some(TextStyle::default().with(|s| s.font_size = Length::Rem(1.5))),
        )
        .unwrap();

        let mut text = TextLayoutCache::new();
        text.register_font_bytes(font_test_data::AHEM);

        let m16 = ViewportMetrics::new([400.0, 300.0]).with_root_font_size(16.0);
        tree.layout(LayoutPass::new(m16).with_text(&mut text, 1.0));
        assert_eq!(tree.local_bounds(rem_box).unwrap().width, 160.0);
        assert_eq!(tree.local_bounds(rem_box).unwrap().height, 32.0);
        assert_eq!(tree.local_bounds(px_box).unwrap().width, 200.0);
        let text_h16 = tree.local_bounds(text_node).unwrap().height;
        assert!(text_h16 > 0.0);

        // Plain pixel/percent Box under a rem theme scope must not register TEXT_REM,
        // while the rem-sized Box tracks ROOT_FONT, the Text node tracks TEXT_REM, and
        // the Box with an explicit rem TextStyle still tracks TEXT_REM.
        assert!(!tree.layout.relative.contains_key(&px_box));
        assert_eq!(
            tree.layout.relative.get(&rem_box).copied(),
            Some(UnitFlags::ROOT_FONT)
        );
        assert!(
            tree.layout
                .relative
                .get(&text_node)
                .is_some_and(|u| u.contains(UnitFlags::TEXT_REM))
        );
        assert_eq!(
            tree.layout.relative.get(&explicit_rem_box).copied(),
            Some(UnitFlags::TEXT_REM)
        );

        // Changing root_font_size must update both the rem Box and the inherited Text node.
        let m24 = ViewportMetrics::new([400.0, 300.0]).with_root_font_size(24.0);
        tree.layout(LayoutPass::new(m24).with_text(&mut text, 1.0));
        assert_eq!(tree.local_bounds(rem_box).unwrap().width, 240.0);
        assert_eq!(tree.local_bounds(rem_box).unwrap().height, 48.0);
        assert_eq!(tree.local_bounds(px_box).unwrap().width, 200.0);
        let text_h24 = tree.local_bounds(text_node).unwrap().height;
        assert!(
            text_h24 > text_h16,
            "inherited rem text must grow on root_font_size change: {text_h16} -> {text_h24}"
        );
    }
}
