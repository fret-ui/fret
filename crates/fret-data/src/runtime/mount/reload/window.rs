//! Admit and publish virtual windows and recycle their retained rows.

use super::super::{
    BundleError, DataStore, MountedBundle, NodeId, UiTree, UiValue, VirtualAdapterSnapshot,
    VirtualAdapters,
    build::{SiteIdentity, VirtualRow, VirtualWindow, site_identity, virtual_row_identity},
    rom, tree_error,
    virtual_window::{
        AdmittedItems, EditPin, EditPins, ReadingView, WindowGeometry, WindowTracks, admit_window,
        occupant_value,
    },
};
use super::commit::retire_subtree;
use super::{BundleReconcile, ReconcileMode};
use crate::patch::{AdmittedWindow, VirtualAdmission};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) struct PreparedVirtualUpdate {
    pub(super) adapters: VirtualAdapters,
    pub(super) id: SmolStr,
    pub(super) plan: VirtualUpdate,
}

#[derive(Default)]
pub(super) struct VirtualUpdate {
    windows: SmallVec<[WindowUpdate; 1]>,
    writes: Vec<(usize, u16, UiValue)>,
    orders: BTreeMap<NodeId, rustc_hash::FxHashMap<NodeId, NodeId>>,
    pub(super) recycled: Vec<RecycledRow>,
}

struct WindowUpdate {
    admitted: Arc<AdmittedWindow>,
    rows: Vec<VirtualRow>,
    geometry: WindowGeometry,
    grid_placements: Option<Vec<super::super::virtual_window::Placement>>,
    edit_pins: SmallVec<[EditPin; 1]>,
}

struct KeyedRows {
    survivors: Vec<Option<usize>>,
    departing: Vec<usize>,
}

impl KeyedRows {
    fn new(
        window: &VirtualWindow,
        occupants: &[super::super::virtual_window::Occupant],
        adapter: &str,
        adapters: &VirtualAdapters,
    ) -> Self {
        let mut previous: rustc_hash::FxHashMap<_, _> = window
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| adapters.contains_key_lease(adapter, &row.lease))
            .map(|(index, row)| (&row.occupant.key, index))
            .collect();
        let mut retained = vec![false; window.rows.len()];
        let survivors = occupants
            .iter()
            .map(|occupant| {
                let index = previous.remove(&occupant.key)?;
                retained[index] = true;
                Some(index)
            })
            .collect();
        let departing = retained
            .into_iter()
            .enumerate()
            .filter_map(|(index, keep)| (!keep).then_some(index))
            .collect();
        Self {
            survivors,
            departing,
        }
    }
}

pub(super) struct RecycledRow {
    frame: usize,
    identity: SiteIdentity,
    pub(super) nodes: Vec<(usize, SiteIdentity)>,
    roots: SmallVec<[usize; 1]>,
}

impl MountedBundle {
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
        let mut adapters = self.virtual_adapters.clone();
        adapters
            .insert(id, snapshot)
            .map_err(BundleError::VirtualAdapter)?;
        if let Some((id, plan)) =
            self.plan_virtual_update(tree, store, &adapters, self.environment)?
        {
            let result = tree.defer_observer_invalidations(|tree| {
                self.publish_virtual_update(
                    tree,
                    store,
                    PreparedVirtualUpdate { adapters, id, plan },
                )
            });
            tree.flush_observer_invalidations();
            return result;
        }
        if let Some(prepared) = self.prepare_structure(
            tree,
            store,
            Some(&adapters),
            self.environment,
            BundleReconcile::default(),
        )? {
            self.publish_reconciliation(*prepared, tree, store)?;
        }
        Ok(())
    }
}

impl MountedBundle {
    pub(super) fn plan_virtual_update(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<Option<(SmolStr, VirtualUpdate)>, BundleError> {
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
        let mut edit_pins = EditPins::default();
        self.capture_edit_pins(tree, id, adapters, ReconcileMode::Update, &mut edit_pins)?;
        self.prepare_virtual_update(tree, id, adapters, &edit_pins)
            .map(|plan| plan.map(|plan| (id.clone(), plan)))
    }

    fn prepare_virtual_update(
        &self,
        tree: &UiTree,
        id: &str,
        adapters: &VirtualAdapters,
        edit_pins: &EditPins,
    ) -> Result<Option<VirtualUpdate>, BundleError> {
        let mut plan = VirtualUpdate::default();
        let Some(windows) = self.virtual_windows.get(id) else {
            return Ok(Some(plan));
        };
        let old = self.virtual_adapters.get(id).ok_or(rom::INVALID)?;
        let next = adapters.get(id).ok_or(rom::INVALID)?;
        let mut admission = VirtualAdmission::default();
        for window in windows {
            let AdmittedItems {
                admitted,
                occupants,
                pins: edit_pins,
                grid_placements,
            } = admit_window(
                &mut admission,
                id,
                next,
                window.budget,
                edit_pins
                    .get(&window.identity.reload)
                    .cloned()
                    .unwrap_or_default(),
            )?;
            if occupants.len() as u64 > window.max_items {
                return Err(super::super::mount_error(
                    "W603",
                    "loop exceeds its @bounded maximum",
                ));
            }
            let delta = KeyedRows::new(window, &occupants, id, adapters);
            let mut vacant = delta.departing.iter().copied();
            let mut order = SmallVec::<[usize; 32]>::new();
            let mut rows = Vec::with_capacity(occupants.len());
            for (occupant, prior) in occupants.into_iter().zip(delta.survivors) {
                let item = occupant_value(next, &edit_pins, &occupant)?;
                let (prior, recycling) = match prior {
                    Some(prior) => (prior, false),
                    None => {
                        let Some(slot) = vacant.next() else {
                            return Ok(None);
                        };
                        (slot, true)
                    }
                };
                order.push(prior);
                let row = &window.rows[prior];
                if recycling {
                    let Some(recycled) = self.prepare_row_recycling(
                        tree,
                        id,
                        next.generation(),
                        &occupant.key,
                        window,
                        row,
                    )?
                    else {
                        return Ok(None);
                    };
                    plan.recycled.push(recycled);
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
                    && (recycling || occupant != row.occupant || old_item != Some(item))
                {
                    changes.push((slot, occupant.project_value(item, window.budget)?));
                }
                if (occupant.row, occupant.column) != (row.occupant.row, row.occupant.column)
                    && let Some(slot) = slots.index
                {
                    changes.push((slot, occupant.index()?));
                }
                if !changes.is_empty() && self.row_requires_readmission(row) {
                    return Ok(None);
                }
                plan.writes.extend(
                    changes
                        .into_iter()
                        .map(|(slot, value)| (row.frames.start, slot, value)),
                );
                rows.push(VirtualRow {
                    lease: if recycling {
                        adapters
                            .lease_admitted_key(id, occupant.key.clone())
                            .ok_or(rom::INVALID)?
                    } else {
                        row.lease.clone()
                    },
                    occupant,
                    ..row.clone()
                });
            }
            if vacant.next().is_some() {
                return Ok(None);
            }
            if !order.iter().copied().eq(0..order.len()) {
                let roots = |row: &VirtualRow| {
                    row.nodes
                        .clone()
                        .map(|index| &self.nodes[index])
                        .filter(|node| node.parent == window.parent)
                        .map(|node| node.node)
                };
                let parent = window
                    .parent
                    .map_or(self.root, |index| self.nodes[index].node);
                let replacements = plan.orders.entry(parent).or_default();
                for (old, next) in window
                    .rows
                    .iter()
                    .flat_map(roots)
                    .zip(rows.iter().flat_map(roots))
                {
                    if tree.parent(old) != Some(parent) || replacements.insert(old, next).is_some()
                    {
                        return Ok(None);
                    }
                }
            }
            let mut geometry = WindowGeometry::default();
            if let Some(parent) = window.parent {
                let parent = self.nodes[parent].node;
                geometry.restore_from(
                    window,
                    old,
                    WindowTracks {
                        snapshot: next,
                        admitted: &admitted,
                        budget: window.budget,
                    },
                    ReadingView {
                        scroll: tree.scroll_offset(parent),
                        axes: window.scroll_axes(&self.nodes, tree),
                        layout: tree.surface_geometry_revision(parent),
                    },
                )?;
            }
            plan.windows.push(WindowUpdate {
                admitted,
                rows,
                geometry,
                grid_placements,
                edit_pins,
            });
        }
        Ok(Some(plan))
    }

    fn prepare_row_recycling(
        &self,
        tree: &UiTree,
        adapter: &str,
        generation: u64,
        key: &crate::patch::VirtualItemKey,
        window: &VirtualWindow,
        row: &VirtualRow,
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
        let mut nodes = Vec::with_capacity(row.nodes.len());
        let mut roots = SmallVec::new();
        let owned: BTreeSet<_> = self.nodes[row.nodes.clone()]
            .iter()
            .map(|node| node.node)
            .collect();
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
                || tree.is_exiting_subtree(node.node)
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
                return Ok(None);
            }
            nodes.push((index, site_identity(&self.bundle, identity, owner, site)?));
            if node.parent == window.parent {
                roots.push(index);
            }
        }
        Ok(Some(RecycledRow {
            frame,
            identity,
            nodes,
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
        PreparedVirtualUpdate { adapters, id, plan }: PreparedVirtualUpdate,
    ) -> Result<(), BundleError> {
        let next = adapters.get(&id).ok_or(rom::INVALID)?;
        self.reap_row_exits(tree, store);
        let mut orders = SmallVec::<[_; 1]>::new();
        for (parent, replacements) in plan.orders {
            let before = tree.children(parent);
            if before
                .iter()
                .filter(|node| replacements.contains_key(node))
                .count()
                != replacements.len()
            {
                return Err(rom::INVALID.into());
            }
            let after = before
                .iter()
                .map(|node| replacements.get(node).unwrap_or(node))
                .copied()
                .collect::<SmallVec<[_; 32]>>();
            orders.push((parent, SmallVec::<[_; 32]>::from_slice(before), after));
        }
        for (index, (parent, _, order)) in orders.iter().enumerate() {
            if let Err(error) = tree.reorder_children(*parent, order) {
                for (parent, before, _) in orders[..index].iter().rev() {
                    tree.reorder_children(*parent, before).map_err(tree_error)?;
                }
                return Err(tree_error(error));
            }
        }
        let mut undo = Vec::new();
        for (frame, slot, value) in plan.writes {
            if let Some(parameter) = self.instances[frame].parameters.get_mut(&slot) {
                undo.push((frame, slot, std::mem::replace(parameter, value)));
                if let Some(dirty) = &mut self.invalidation {
                    dirty.parameter_changed(frame, slot);
                }
                self.refresh_event_value(Some(frame), fret_loader::OP_LOAD_PARAM, slot);
            }
        }
        let mut undo_text_hashes = Vec::new();
        for &(index, _) in plan.recycled.iter().flat_map(|row| &row.nodes) {
            if let Some(hash) = self.nodes[index].projected_text_hash.take() {
                undo_text_hashes.push((index, hash));
            }
        }
        let mut editors = Vec::new();
        let projected = self.flush_admitted(tree, store, None).and_then(|()| {
            let mut scratch = fret_core::runtime::FrameScratchBytes::default();
            for &(index, _) in plan.recycled.iter().flat_map(|row| &row.nodes) {
                let node = self.nodes[index].node;
                if tree.text_edit(node).is_some() {
                    editors.push((
                        node,
                        self.recycled_editor_text(index, tree, store, &mut scratch)?,
                    ));
                }
            }
            Ok(())
        });
        if let Err(error) = projected {
            for (index, hash) in undo_text_hashes {
                self.nodes[index].projected_text_hash = Some(hash);
            }
            for (frame, slot, value) in undo.into_iter().rev() {
                self.instances[frame].parameters.insert(slot, value);
            }
            for (parent, before, _) in orders.into_iter().rev() {
                tree.reorder_children(parent, &before).map_err(tree_error)?;
            }
            let _ = self.refresh(tree, store);
            return Err(error);
        }
        tree.reset_interactive_subtrees(
            plan.recycled
                .iter()
                .flat_map(|row| row.roots.iter().map(|&index| self.nodes[index].node)),
        );
        for row in plan.recycled {
            self.instances[row.frame].identity = row.identity;
            for index in row.roots {
                let root = self.nodes[index].node;
                tree.retire_occupant(root).ok_or(rom::INVALID)?;
            }
            for (index, identity) in row.nodes {
                self.nodes[index].identity = identity;
                self.reset_sessions.insert(self.nodes[index].node);
                self.renew_row_events(tree, store, &self.nodes[index]);
            }
        }
        for (node, text) in editors {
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
        for (window, update) in self
            .virtual_windows
            .get_mut(&id)
            .into_iter()
            .flatten()
            .zip(plan.windows)
        {
            for row in &update.rows {
                for (_, metadata) in self.virtual_row_roots.range_mut(row.nodes.clone()) {
                    if metadata.frame == row.frames.start {
                        metadata.generation = next.generation();
                        metadata.region = row.occupant.region(window.budget);
                        metadata.occupant = row.occupant.clone();
                    }
                }
            }
            window.geometry = update.geometry;
            window.admitted = update.admitted;
            window.rows = update.rows;
            window.edit_pins = update.edit_pins;
            window.grid_placements = update.grid_placements;
        }
        self.virtual_revisions
            .insert(id, Some(super::super::adapter_revision(next)));
        self.virtual_adapters = adapters;
        if self.refresh_virtual_geometry(tree, store)? {
            self.refresh_dirty(tree, store)?;
        }
        for (parent, before, after) in orders {
            self.record_virtual_reorder(parent, &before, &after);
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
        let owner = (self.tree, self.root);
        let mut retired = Vec::new();
        self.row_exits.retain(|exit| {
            if exit.is_running(tree, store, owner) {
                true
            } else {
                retired.extend(exit.nodes.iter().map(|node| node.node));
                retire_subtree(tree, store, exit.root);
                false
            }
        });
        self.remove_node_tables(retired.iter().copied(), tree);
    }

    pub(in crate::runtime::mount) fn reap_exit_removals(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        self.exit_removals.retain(|&node| {
            if tree.is_exiting_snapshot(node)
                || crate::store::in_closing_layer(tree, node, store.closing_layers())
            {
                true
            } else {
                retire_subtree(tree, store, node);
                false
            }
        });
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
                let rows: rustc_hash::FxHashMap<_, _> = earlier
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
