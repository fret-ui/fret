//! Admit and publish virtual windows and recycle their retained rows.

use super::super::{
    BundleError, DataStore, MountedBundle, NodeId, UiTree, UiValue, VirtualAdapterSnapshot,
    VirtualAdapters,
    build::{SiteIdentity, VirtualRow, VirtualWindow, site_identity, virtual_row_identity},
    rom, tree_error,
    virtual_window::{
        AdmitWindowScratch, EditPin, EditPins, Occupant, Placement, ReadingView, WindowGeometry,
        WindowTracks, admit_window_into, occupant_value,
    },
};
use super::commit::retire_subtree;
use super::{BundleReconcile, ReconcileMode};
use crate::patch::{AdmittedWindow, VirtualItemKey};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{ops::Range, sync::Arc};

pub(crate) struct PreparedVirtualUpdate {
    pub(super) id: SmolStr,
    pub(super) use_staged_adapters: bool,
}

#[derive(Default)]
pub(crate) struct VirtualUpdateScratch {
    pub(super) staged_adapters: VirtualAdapters,
    edit_pins: EditPins,
    admit_scratch: AdmitWindowScratch,
    occupants: Vec<Occupant>,
    previous: FxHashMap<VirtualItemKey, usize>,
    retained: Vec<bool>,
    survivors: Vec<Option<usize>>,
    departing: Vec<usize>,
    order: Vec<usize>,
    owned_nodes: FxHashSet<NodeId>,
    old_rows: Vec<Option<VirtualRow>>,
    windows: Vec<WindowUpdate>,
    writes: Vec<(usize, u16, UiValue)>,
    orders: Vec<OrderPlan>,
    recycled: Vec<RecycledRow>,
    recycled_nodes: Vec<(usize, SiteIdentity)>,
    undo: Vec<(usize, u16, UiValue)>,
    undo_text_hashes: Vec<(usize, u64)>,
    editors: Vec<(NodeId, super::super::style::StagedEditorText)>,
    spare_windows: Vec<WindowUpdate>,
    spare_orders: Vec<OrderPlan>,
}

impl VirtualUpdateScratch {
    fn clear_plan(&mut self) {
        self.writes.clear();
        self.recycled.clear();
        self.recycled_nodes.clear();
        for mut window in self.windows.drain(..) {
            window.clear();
            self.spare_windows.push(window);
        }
        for mut order in self.orders.drain(..) {
            order.clear();
            self.spare_orders.push(order);
        }
    }

    fn take_window(&mut self) -> WindowUpdate {
        let mut window = self.spare_windows.pop().unwrap_or_default();
        window.clear();
        window
    }

    fn take_order(&mut self, parent: NodeId) -> OrderPlan {
        let mut order = self.spare_orders.pop().unwrap_or_default();
        order.clear();
        order.parent = parent;
        order
    }
}

struct PlannedRow {
    prior_slot: usize,
    recycling: bool,
    occupant: Occupant,
}

struct WindowUpdate {
    admitted: Arc<AdmittedWindow>,
    planned_rows: Vec<PlannedRow>,
    geometry: GeometryUpdate,
    grid_placements: Option<Vec<Placement>>,
    edit_pins: SmallVec<[EditPin; 1]>,
}

impl Default for WindowUpdate {
    fn default() -> Self {
        Self {
            admitted: Arc::new(AdmittedWindow::default()),
            planned_rows: Vec::new(),
            geometry: GeometryUpdate::None,
            grid_placements: None,
            edit_pins: SmallVec::new(),
        }
    }
}

impl WindowUpdate {
    fn clear(&mut self) {
        self.planned_rows.clear();
        self.geometry = GeometryUpdate::None;
        if let Some(grid) = &mut self.grid_placements {
            grid.clear();
        }
        self.grid_placements = None;
        self.edit_pins.clear();
    }
}

#[derive(Default)]
struct OrderPlan {
    parent: NodeId,
    replacements: FxHashMap<NodeId, NodeId>,
    before: Vec<NodeId>,
    after: Vec<NodeId>,
}

impl OrderPlan {
    fn clear(&mut self) {
        self.parent = NodeId::default();
        self.replacements.clear();
        self.before.clear();
        self.after.clear();
    }
}

enum GeometryUpdate {
    None,
    ReuseInPlace {
        revision: crate::patch::VirtualRevision,
        order_revision: Option<u64>,
        reanchor: bool,
    },
    Replace(Box<WindowGeometry>),
}

pub(super) struct RecycledRow {
    frame: usize,
    identity: SiteIdentity,
    nodes: Range<usize>,
    roots: SmallVec<[usize; 1]>,
}

impl MountedBundle {
    pub(super) fn prepared_virtual_recycled_nodes(&self) -> Vec<usize> {
        let scratch = self
            .virtual_update_scratch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scratch
            .recycled_nodes
            .iter()
            .map(|&(index, _)| index)
            .collect()
    }

    pub(super) fn revoked_virtual_rows<'a>(
        &'a self,
        adapters: &'a VirtualAdapters,
    ) -> impl Iterator<Item = &'a VirtualRow> {
        self.virtual_windows
            .iter()
            .filter(move |(adapter, _)| {
                self.virtual_revisions.get(*adapter).copied().flatten()
                    != adapters.get(adapter).map(super::super::adapter_revision)
            })
            .flat_map(move |(adapter, windows)| {
                windows
                    .iter()
                    .flat_map(|window| &window.rows)
                    .filter(move |row| !adapters.contains_key_lease(adapter, &row.lease))
            })
    }

    /// Admits and publishes a new snapshot for a declared virtual adapter.
    /// The current window remains live on rejection. Rows whose provider generation
    /// and item key are unchanged keep their retained identities.
    pub fn set_virtual_adapter(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: &str,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)?;
        if !self.virtual_revisions.contains_key(id) {
            return Err(super::super::mount_error("E410", "unknown virtual adapter"));
        }
        let mut staged = {
            let mut scratch = self
                .virtual_update_scratch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut scratch.staged_adapters)
        };
        staged.copy_from(&self.virtual_adapters);
        if let Err(err) = staged.insert(id, snapshot) {
            let mut scratch = self
                .virtual_update_scratch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            scratch.staged_adapters = staged;
            return Err(BundleError::VirtualAdapter(err));
        }
        let planned = self.plan_virtual_update(tree, store, &staged, self.environment);
        match planned {
            Ok(Some(planned_id)) => {
                {
                    let mut scratch = self
                        .virtual_update_scratch
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    scratch.staged_adapters = staged;
                }
                let result = tree.defer_observer_invalidations(|tree| {
                    self.publish_virtual_update(
                        tree,
                        store,
                        PreparedVirtualUpdate {
                            id: planned_id,
                            use_staged_adapters: true,
                        },
                    )
                });
                tree.flush_observer_invalidations();
                return result;
            }
            Err(error) => {
                let mut scratch = self
                    .virtual_update_scratch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                scratch.staged_adapters = staged;
                return Err(error);
            }
            Ok(None) => {}
        }
        let result = (|| {
            if let Some(prepared) = self.prepare_structure(
                tree,
                store,
                Some(&staged),
                self.environment,
                BundleReconcile::default(),
            )? {
                self.publish_reconciliation(*prepared, tree, store)?;
            }
            Ok(())
        })();
        {
            let mut scratch = self
                .virtual_update_scratch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            scratch.staged_adapters = staged;
        }
        result
    }
}

impl MountedBundle {
    pub(super) fn plan_virtual_update(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<Option<SmolStr>, BundleError> {
        let mut changed = self.virtual_revisions.iter().filter_map(|(id, &old)| {
            let next = adapters.get(id);
            (next.map(super::super::adapter_revision) != old).then_some((id, old, next))
        });
        let Some((id, Some(_), Some(_))) = changed.next() else {
            return Ok(None);
        };
        if changed.next().is_some()
            || !self.structure_dependencies_current(tree, store, environment)
        {
            return Ok(None);
        }
        let mut scratch = self
            .virtual_update_scratch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scratch.edit_pins.clear();
        let has_potential_editors = tree.focused_seats().any(|(_, editor)| {
            tree.text_edit(editor)
                .is_some_and(|edit| edit.config().is_some())
        }) || tree.active_ime_editors_by_seat().next().is_some();
        if has_potential_editors {
            self.capture_edit_pins(
                tree,
                id,
                adapters,
                ReconcileMode::Update,
                &mut scratch.edit_pins,
            )?;
        }
        let ok = self.prepare_virtual_update(tree, id, adapters, &mut scratch)?;
        Ok(ok.then(|| id.clone()))
    }

    fn prepare_virtual_update(
        &self,
        tree: &UiTree,
        id: &str,
        adapters: &VirtualAdapters,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<bool, BundleError> {
        scratch.clear_plan();
        let Some(windows) = self.virtual_windows.get(id) else {
            return Ok(true);
        };
        let old = self.virtual_adapters.get(id).ok_or(rom::INVALID)?;
        let next = adapters.get(id).ok_or(rom::INVALID)?;
        for window in windows {
            let mut update = scratch.take_window();
            if let Some(pins) = scratch.edit_pins.get(&window.identity.reload) {
                update.edit_pins.extend(pins.iter().cloned());
            }
            if let Err(error) = admit_window_into(
                &mut scratch.admit_scratch,
                next,
                window.budget,
                &mut update.edit_pins,
                &mut update.admitted,
                &mut scratch.occupants,
                &mut update.grid_placements,
            ) {
                update.clear();
                scratch.spare_windows.push(update);
                return Err(error);
            }
            if scratch.occupants.len() as u64 > window.max_items {
                update.clear();
                scratch.spare_windows.push(update);
                return Err(super::super::mount_error(
                    "W603",
                    "loop exceeds its @bounded maximum",
                ));
            }
            // Keyed row diffing into persistent scratch buffers (0 B steady state).
            scratch.previous.clear();
            let needed = window.rows.len();
            if scratch.previous.capacity() < needed.saturating_mul(2) {
                scratch.previous.reserve(needed.saturating_mul(4));
            }
            for (index, row) in window.rows.iter().enumerate() {
                if adapters.contains_key_lease(id, &row.lease) {
                    scratch.previous.insert(row.occupant.key.clone(), index);
                }
            }
            scratch.retained.clear();
            scratch.retained.resize(window.rows.len(), false);
            scratch.survivors.clear();
            for occupant in &scratch.occupants {
                let prior = scratch.previous.remove(&occupant.key).inspect(|&index| {
                    scratch.retained[index] = true;
                });
                scratch.survivors.push(prior);
            }
            scratch.departing.clear();
            for (index, &keep) in scratch.retained.iter().enumerate() {
                if !keep {
                    scratch.departing.push(index);
                }
            }

            let mut vacant_pos = 0usize;
            scratch.order.clear();
            let mut fallback = false;
            for occ_idx in 0..scratch.occupants.len() {
                let occupant = &scratch.occupants[occ_idx];
                let item = occupant_value(next, &update.edit_pins, occupant)?;
                let (prior, recycling) = match scratch.survivors[occ_idx] {
                    Some(prior) => (prior, false),
                    None => {
                        let Some(&slot) = scratch.departing.get(vacant_pos) else {
                            fallback = true;
                            break;
                        };
                        vacant_pos += 1;
                        (slot, true)
                    }
                };
                scratch.order.push(prior);
                let row = &window.rows[prior];
                if recycling {
                    let Some(recycled) = self.prepare_row_recycling(
                        tree,
                        id,
                        next.generation(),
                        &occupant.key,
                        window,
                        row,
                        &mut scratch.owned_nodes,
                        &mut scratch.recycled_nodes,
                    )?
                    else {
                        fallback = true;
                        break;
                    };
                    scratch.recycled.push(recycled);
                }
                let slots = self.instances[row.frames.start]
                    .loop_inputs
                    .ok_or(rom::INVALID)?;
                let mut changes = SmallVec::<[(u16, UiValue); 2]>::new();
                let old_item = occupant_value(old, &window.edit_pins, &row.occupant).ok();
                if recycling || old_item != Some(item) {
                    self.check_virtual_item(window.item_ty, item)?;
                }
                if let Some(slot) = slots.item
                    && (recycling || *occupant != row.occupant || old_item != Some(item))
                {
                    changes.push((slot, occupant.project_value(item, window.budget)?));
                }
                if (occupant.row, occupant.column) != (row.occupant.row, row.occupant.column)
                    && let Some(slot) = slots.index
                {
                    changes.push((slot, occupant.index()?));
                }
                if !changes.is_empty() && self.row_requires_readmission(row) {
                    fallback = true;
                    break;
                }
                scratch.writes.extend(
                    changes
                        .into_iter()
                        .map(|(slot, value)| (row.frames.start, slot, value)),
                );
                update.planned_rows.push(PlannedRow {
                    prior_slot: prior,
                    recycling,
                    occupant: occupant.clone(),
                });
            }
            if fallback || vacant_pos < scratch.departing.len() {
                update.clear();
                scratch.spare_windows.push(update);
                scratch.clear_plan();
                return Ok(false);
            }
            if !scratch.order.iter().copied().eq(0..scratch.order.len()) {
                let parent = window
                    .parent
                    .map_or(self.root, |index| self.nodes[index].node);
                let order_idx =
                    if let Some(pos) = scratch.orders.iter().position(|o| o.parent == parent) {
                        pos
                    } else {
                        let order_plan = scratch.take_order(parent);
                        scratch.orders.push(order_plan);
                        scratch.orders.len() - 1
                    };
                let replacements = &mut scratch.orders[order_idx].replacements;
                let row_roots = |row: &VirtualRow| {
                    row.nodes
                        .clone()
                        .map(|index| &self.nodes[index])
                        .filter(|node| node.parent == window.parent)
                        .map(|node| node.node)
                };
                for (old_root, next_root) in window.rows.iter().flat_map(row_roots).zip(
                    update
                        .planned_rows
                        .iter()
                        .flat_map(|planned| row_roots(&window.rows[planned.prior_slot])),
                ) {
                    if tree.parent(old_root) != Some(parent)
                        || replacements.insert(old_root, next_root).is_some()
                    {
                        update.clear();
                        scratch.spare_windows.push(update);
                        scratch.clear_plan();
                        return Ok(false);
                    }
                }
            }
            update.geometry = if old.same_order_and_provider_sizes(next) {
                GeometryUpdate::ReuseInPlace {
                    revision: super::super::adapter_revision(next),
                    order_revision: next.order_revision(),
                    reanchor: !old.same_sticky_bands(next),
                }
            } else {
                let mut geometry = WindowGeometry::default();
                if let Some(parent) = window.parent {
                    let parent = self.nodes[parent].node;
                    geometry.restore_from(
                        window,
                        old,
                        WindowTracks {
                            snapshot: next,
                            admitted: &update.admitted,
                            budget: window.budget,
                        },
                        ReadingView {
                            scroll: tree.scroll_offset(parent),
                            axes: window.scroll_axes(&self.nodes, tree),
                            layout: tree.surface_geometry_revision(parent),
                        },
                    )?;
                }
                GeometryUpdate::Replace(Box::new(geometry))
            };
            scratch.windows.push(update);
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_row_recycling(
        &self,
        tree: &UiTree,
        adapter: &str,
        generation: u64,
        key: &VirtualItemKey,
        window: &VirtualWindow,
        row: &VirtualRow,
        owned: &mut FxHashSet<NodeId>,
        recycled_nodes: &mut Vec<(usize, SiteIdentity)>,
    ) -> Result<Option<RecycledRow>, BundleError> {
        let Some(identity) = virtual_row_identity(window.identity, adapter, generation, key) else {
            return Err(rom::INVALID.into());
        };
        // Component lifetimes and shared projections require structural admission.
        // A single-frame row can renew its local routes after retiring its occupant.
        let frame = row.frames.start;
        if row.frames.len() != 1
            || row.nodes.is_empty()
            || self.sandbox.is_some()
            || self.structural_virtual_rows.contains(&frame)
            || !self.mods.is_empty()
            || self.port_schedule.has_native_output_in(row.nodes.clone())
            || self.port_schedule.touches_frame(frame)
        {
            return Ok(None);
        }
        let instance = &self.instances[frame];
        let owner = &self.rom.owners[&instance.owner];
        let nodes_start = recycled_nodes.len();
        let mut roots = SmallVec::new();
        owned.clear();
        for node in self.nodes.range(row.nodes.clone()) {
            owned.insert(node.node);
        }
        for index in row.nodes.clone() {
            let node = &self.nodes[index];
            let site = node.record as usize;
            if node.instance != frame
                || node.host_container
                    && (node.host_slot.is_some()
                        || !crate::schema::registered_tag(&self.tags, &node.tag)
                            .is_some_and(crate::patch::TagSpec::is_part_boundary))
                || !node.writebacks.is_empty()
                || node.motion.is_some()
                || node.portal_host
                || node.theme_scope.is_some()
                || node.secret
                || tree.text_edit(node.node).is_some()
                    && !matches!(tree.kind(node.node), Some(fret_core::NodeKind::Text(_)))
                || tree.is_exiting_snapshot(node.node)
                || node.props.iter().any(|prop| prop.directive.is_some())
                || tree.parent(node.node)
                    != Some(
                        node.parent
                            .map_or(self.root, |index| self.nodes[index].node),
                    )
                || tree
                    .children(node.node)
                    .iter()
                    .any(|child| !owned.contains(child))
                || node.identity != site_identity(&self.bundle, instance.identity, owner, site)?
            {
                recycled_nodes.truncate(nodes_start);
                return Ok(None);
            }
            recycled_nodes.push((index, site_identity(&self.bundle, identity, owner, site)?));
            if node.parent == window.parent {
                roots.push(index);
            }
        }
        let nodes_end = recycled_nodes.len();
        Ok(Some(RecycledRow {
            frame,
            identity,
            nodes: nodes_start..nodes_end,
            roots,
        }))
    }

    fn row_requires_readmission(&self, row: &VirtualRow) -> bool {
        // Admit inputs that control structure or a fallible projection before
        // publishing any of the window's changes.
        self.sandbox.is_some()
            || self
                .structural_virtual_rows
                .range(row.frames.clone())
                .next()
                .is_some()
    }

    pub(crate) fn publish_virtual_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: PreparedVirtualUpdate,
    ) -> Result<(), BundleError> {
        self.publish_virtual_update_inner(tree, store, None, prepared)
    }

    pub(crate) fn publish_virtual_update_with_adapters(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        external_adapters: &VirtualAdapters,
        prepared: PreparedVirtualUpdate,
    ) -> Result<(), BundleError> {
        self.publish_virtual_update_inner(tree, store, Some(external_adapters), prepared)
    }

    fn publish_virtual_update_inner(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        external_adapters: Option<&VirtualAdapters>,
        PreparedVirtualUpdate {
            id,
            use_staged_adapters,
        }: PreparedVirtualUpdate,
    ) -> Result<(), BundleError> {
        let mut scratch = {
            let mut guard = self
                .virtual_update_scratch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        let result = self.publish_virtual_update_with_scratch(
            tree,
            store,
            external_adapters,
            id,
            use_staged_adapters,
            &mut scratch,
        );
        scratch.clear_plan();
        scratch.undo.clear();
        scratch.undo_text_hashes.clear();
        scratch.editors.clear();
        scratch.old_rows.clear();
        *self
            .virtual_update_scratch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = scratch;
        result
    }

    fn rollback_virtual_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<(), BundleError> {
        for (index, hash) in scratch.undo_text_hashes.drain(..) {
            self.nodes[index].projected_text_hash = Some(hash);
        }
        for (frame, slot, value) in scratch.undo.drain(..).rev() {
            self.instances[frame].parameters.insert(slot, value);
            self.refresh_event_value(Some(frame), fret_loader::OP_LOAD_PARAM, slot);
        }
        for order in scratch.orders.iter().rev() {
            tree.reorder_children(order.parent, &order.before)
                .map_err(tree_error)?;
        }
        let _ = self.refresh(tree, store);
        // Failed projection may already have captured the replacement's
        // keys. Relink against restored parameters on this cold error path.
        if let Some(previous) = self.lifecycle.invalidation.take() {
            let mut restored = super::super::dirty::Invalidation::build(self, tree, store);
            restored.inherit_pending(store, previous);
            self.lifecycle.invalidation = Some(restored);
        }
        Ok(())
    }

    fn publish_virtual_update_with_scratch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        external_adapters: Option<&VirtualAdapters>,
        id: SmolStr,
        use_staged_adapters: bool,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<(), BundleError> {
        let next_adapters: &VirtualAdapters = if use_staged_adapters {
            &scratch.staged_adapters
        } else {
            external_adapters.ok_or(rom::INVALID)?
        };
        let next_gen = next_adapters.get(&id).ok_or(rom::INVALID)?.generation();
        let next_rev = super::super::adapter_revision(next_adapters.get(&id).ok_or(rom::INVALID)?);
        self.reap_row_exits(tree, store);
        for order in &mut scratch.orders {
            let before = tree.children(order.parent);
            if before
                .iter()
                .filter(|node| order.replacements.contains_key(node))
                .count()
                != order.replacements.len()
            {
                return Err(rom::INVALID.into());
            }
            order.before.clear();
            order.before.extend_from_slice(before);
            order.after.clear();
            order.after.extend(
                before
                    .iter()
                    .map(|node| *order.replacements.get(node).unwrap_or(node)),
            );
        }
        for index in 0..scratch.orders.len() {
            let parent = scratch.orders[index].parent;
            if let Err(error) = tree.reorder_children(parent, &scratch.orders[index].after) {
                for prev in (0..index).rev() {
                    let prev_parent = scratch.orders[prev].parent;
                    tree.reorder_children(prev_parent, &scratch.orders[prev].before)
                        .map_err(tree_error)?;
                }
                return Err(tree_error(error));
            }
        }
        for row in &scratch.recycled {
            self.prepare_row_recycle(row.frame);
        }
        scratch.undo.clear();
        for (frame, slot, value) in scratch.writes.drain(..) {
            if let Some(parameter) = self.instances[frame].parameters.get_mut(&slot) {
                scratch
                    .undo
                    .push((frame, slot, std::mem::replace(parameter, value)));
                if let Some(dirty) = &mut self.lifecycle.invalidation {
                    dirty.parameter_changed(frame, slot);
                }
                self.refresh_event_value(Some(frame), fret_loader::OP_LOAD_PARAM, slot);
            }
        }
        scratch.undo_text_hashes.clear();
        for &(index, _) in &scratch.recycled_nodes {
            if let Some(hash) = self.nodes[index].projected_text_hash.take() {
                scratch.undo_text_hashes.push((index, hash));
            }
        }
        scratch.editors.clear();
        let projected = self.flush_admitted(tree, store, None).and_then(|()| {
            let mut text_scratch = fret_core::runtime::FrameScratchBytes::default();
            for &(index, _) in &scratch.recycled_nodes {
                let node = self.nodes[index].node;
                if tree.text_edit(node).is_some() {
                    scratch.editors.push((
                        node,
                        self.recycled_editor_text(index, tree, store, &mut text_scratch)?,
                    ));
                }
            }
            Ok(())
        });
        if let Err(error) = projected {
            self.rollback_virtual_update(tree, store, scratch)?;
            return Err(error);
        }
        tree.reset_virtual_subtrees(
            scratch
                .recycled
                .iter()
                .flat_map(|row| row.roots.iter().map(|&index| self.nodes[index].node)),
        );
        for row in scratch.recycled.drain(..) {
            self.instances[row.frame].identity = row.identity;
            for index in row.roots {
                let root = self.nodes[index].node;
                tree.retire_reset_occupant(root).ok_or(rom::INVALID)?;
            }
            for &(index, identity) in &scratch.recycled_nodes[row.nodes] {
                self.nodes[index].identity = identity;
                self.recycle_node(tree, store, index);
            }
        }
        for (node, text) in scratch.editors.drain(..) {
            match text {
                super::super::style::StagedEditorText::Public(text) => {
                    tree.set_text_authoritative(node, text)
                        .map_err(tree_error)?;
                }
                super::super::style::StagedEditorText::Secret(text) => {
                    tree.set_secret_editor_text(node, &text)
                        .map_err(tree_error)?;
                }
            }
        }
        // Swap adapters into self before recycling row leases so leases bind to the new revision.
        // Keep `old_snapshot` cloned (Arc bump = 0 B) in case sticky band reanchor needs it.
        let old_snapshot = self.virtual_adapters.get(&id).cloned();
        if use_staged_adapters {
            std::mem::swap(&mut self.virtual_adapters, &mut scratch.staged_adapters);
        } else if let Some(external) = external_adapters {
            self.virtual_adapters.copy_from(external);
        }
        let next_snapshot = self
            .virtual_adapters
            .get(&id)
            .cloned()
            .ok_or(rom::INVALID)?;
        if let Some(windows) = self.virtual_windows.get_mut(&id) {
            for (window, mut update) in windows.iter_mut().zip(scratch.windows.drain(..)) {
                scratch.old_rows.clear();
                scratch.old_rows.extend(window.rows.drain(..).map(Some));
                for planned in update.planned_rows.drain(..) {
                    let mut row = scratch.old_rows[planned.prior_slot]
                        .take()
                        .ok_or(rom::INVALID)?;
                    if planned.recycling {
                        row.lease = self
                            .virtual_adapters
                            .recycle_row_lease(&id, row.lease, planned.occupant.key.clone())
                            .ok_or(rom::INVALID)?;
                    }
                    row.occupant = planned.occupant;
                    for (_, metadata) in self.virtual_row_roots.range_mut(row.nodes.clone()) {
                        if metadata.frame == row.frames.start {
                            metadata.generation = next_gen;
                            metadata.region = row.occupant.region(window.budget);
                            metadata.occupant = row.occupant.clone();
                        }
                    }
                    window.rows.push(row);
                }
                match std::mem::replace(&mut update.geometry, GeometryUpdate::None) {
                    GeometryUpdate::None => {}
                    GeometryUpdate::ReuseInPlace {
                        revision,
                        order_revision,
                        reanchor,
                    } => {
                        if reanchor
                            && let Some(old_snap) = &old_snapshot
                            && let Some(parent_idx) = window.parent
                        {
                            let parent = self.nodes[parent_idx].node;
                            window.geometry.reanchor_for_band_change(
                                old_snap,
                                &window.admitted,
                                &next_snapshot,
                                &update.admitted,
                                window.budget,
                                ReadingView {
                                    scroll: tree.scroll_offset(parent),
                                    axes: window.scroll_axes(&self.nodes, tree),
                                    layout: tree.surface_geometry_revision(parent),
                                },
                            )?;
                        }
                        window
                            .geometry
                            .adopt_scroll_revision(revision, order_revision);
                    }
                    GeometryUpdate::Replace(geometry) => {
                        window.geometry = *geometry;
                    }
                }
                if let Some(parent) = window.parent.map(|index| self.nodes[index].node)
                    && let Some(reveal) = self.lifecycle.tables.scroll_reveals.get_mut(&parent)
                {
                    reveal.adapter_changed();
                }
                std::mem::swap(&mut window.admitted, &mut update.admitted);
                std::mem::swap(&mut window.edit_pins, &mut update.edit_pins);
                std::mem::swap(&mut window.grid_placements, &mut update.grid_placements);
                update.clear();
                scratch.spare_windows.push(update);
            }
        }
        if let Some(rev_slot) = self.virtual_revisions.get_mut(&id) {
            *rev_slot = Some(next_rev);
        } else {
            self.virtual_revisions.insert(id, Some(next_rev));
        }
        if self.refresh_virtual_geometry(tree, store)? {
            self.refresh_dirty(tree, store)?;
        }
        for order in &scratch.orders {
            self.lifecycle
                .reorder(order.parent, &order.before, &order.after);
        }
        Ok(())
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn reap_row_exits(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        if self.row_exits.is_empty() {
            return;
        }
        let owner = (self.tree, self.root);
        let mut exits = std::mem::take(&mut self.row_exits);
        exits.retain(|exit| {
            if exit.is_running(tree, store, owner) {
                return true;
            }
            self.finish_exit(tree, store, exit);
            false
        });
        self.row_exits = exits;
    }

    pub(in crate::runtime::mount) fn reap_exit_removals(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        if self.exit_removals.is_empty() {
            return;
        }
        let mut removals = std::mem::take(&mut self.exit_removals);
        removals.retain(|&node| {
            if tree.is_exiting_snapshot(node)
                || crate::store::in_closing_layer(tree, node, store.closing_layers())
            {
                true
            } else {
                self.retire_nodes(
                    tree,
                    store,
                    [(node, super::super::RetireMode::FinishExit)],
                    &Default::default(),
                );
                retire_subtree(tree, store, node);
                false
            }
        });
        self.exit_removals = removals;
    }
}

impl MountedBundle {
    pub(super) fn changed_window_nodes(
        &self,
        candidate: &Self,
        previous: &[Option<usize>],
    ) -> Vec<usize> {
        let mut nodes: Vec<_> = previous
            .iter()
            .enumerate()
            .filter_map(|(index, old)| old.is_none().then_some(index))
            .collect();
        for (id, windows) in &candidate.virtual_windows {
            let (Some(old), Some(next)) = (
                self.virtual_adapters.get(id),
                candidate.virtual_adapters.get(id),
            ) else {
                continue;
            };
            for window in windows {
                let Some(earlier) = self
                    .virtual_windows
                    .get(id)
                    .into_iter()
                    .flatten()
                    .find(|earlier| earlier.identity.reload == window.identity.reload)
                else {
                    continue;
                };
                let rows: FxHashMap<_, _> = earlier
                    .rows
                    .iter()
                    .map(|row| (&row.occupant.key, row))
                    .collect();
                for row in &window.rows {
                    if let Some(prior) = rows.get(&row.occupant.key)
                        && (prior.occupant != row.occupant
                            || occupant_value(old, &earlier.edit_pins, &prior.occupant).ok()
                                != occupant_value(next, &window.edit_pins, &row.occupant).ok())
                    {
                        nodes.extend(row.nodes.clone());
                    }
                }
            }
        }
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }
}

#[test]
#[cfg(feature = "source")]
fn keyed_rollback_restores_watches_after_replacement_projection() {
    use crate::{
        patch::{KeyedVecAdapter, VirtualRowSize},
        runtime::{BundleMountOptions, FretBundle},
    };
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly levels: KeyedTable<Int, Number>
export component Main() {
    scroll_view(w: 100px, h: 20px) {
        for item in @virtual(rows, extent: 20px, capacity: 1, overscan: 0) {
            row(opacity: lookup(levels, item) ?? 1.0, h: 20px)
        }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("levels");
    let table = store.create_keyed_table();
    store.set_keyed_table(path, table).unwrap();
    let mut adapter = KeyedVecAdapter::new(
        1,
        vec![1i64, 2],
        VirtualRowSize::Fixed(20.),
        |&i| i,
        |&i| Some(UiValue::I64(i)),
    );
    adapter.set_visible(0..1).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[path])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let row = &mount.virtual_windows["rows"][0].rows[0];
    let node = mount.nodes[row.nodes.start].node;
    let frame = row.frames.start;
    let slot = mount.instances[frame].loop_inputs.unwrap().item.unwrap();
    // Simulate failure after the replacement has already captured its key.
    let mut scratch = VirtualUpdateScratch::default();
    mount.prepare_row_recycle(frame);
    let old = mount.instances[frame]
        .parameters
        .insert(slot, UiValue::I64(2))
        .unwrap();
    scratch.undo.push((frame, slot, old));
    store
        .upsert_keyed_entry(table, 2i64.into(), UiValue::F64(0.5))
        .unwrap();
    mount.flush_admitted(&mut tree, &mut store, None).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.5);
    mount
        .rollback_virtual_update(&mut tree, &mut store, &mut scratch)
        .unwrap();
    store
        .upsert_keyed_entry(table, 1i64.into(), UiValue::F64(0.25))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);
}
