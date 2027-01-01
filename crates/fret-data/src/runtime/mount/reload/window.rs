//! Admit and publish virtual windows and recycle their retained rows.

use super::super::{
    BundleError, DataStore, MountedBundle, NodeId, UiTree, UiValue, VirtualAdapterSnapshot,
    VirtualAdapters,
    build::{SiteIdentity, VirtualRow, VirtualWindow, site_identity, virtual_row_identity},
    rom, style, tree_error,
    virtual_window::{
        AdmitWindowScratch, EditPin, EditPins, Occupant, Placement, PreparedReading, ReadingView,
        WindowGeometry, WindowTracks, admit_window_into, occupant_value,
    },
};
use super::commit::retire_subtree;
use super::recycle::RecycleMode;
use super::{BundleReconcile, ReconcileMode};
use crate::patch::{AdmittedWindow, VirtualItemKey};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{ops::Range, sync::Arc};

pub(crate) struct PreparedVirtualUpdate {
    id: SmolStr,
    scratch: super::super::ScratchLease<VirtualUpdateScratch>,
}

#[derive(Default)]
pub(crate) struct VirtualUpdateScratch {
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
    readings: Vec<PreparedReading>,
    writes: Vec<(usize, u16, UiValue)>,
    orders: Vec<OrderPlan>,
    recycled: Vec<RecycledRow>,
    recycled_frames: Vec<(usize, SiteIdentity)>,
    recycled_nodes: Vec<(usize, SiteIdentity)>,
    undo: Vec<(usize, u16, UiValue)>,
    undo_text_hashes: Vec<(usize, u64)>,
    editors: Vec<(NodeId, super::super::style::StagedEditorText)>,
    spare_windows: Vec<WindowUpdate>,
    spare_orders: Vec<OrderPlan>,
}

impl super::super::ScratchBuffer for VirtualUpdateScratch {
    fn clear_on_return(&mut self) {
        self.edit_pins.clear();
        self.admit_scratch.admission.clear_keys();
        self.occupants.clear();
        self.readings.clear();
        self.previous.clear();
        self.old_rows.clear();
        self.undo.clear();
        self.undo_text_hashes.clear();
        self.editors.clear();
        self.writes.clear();
        self.recycled.clear();
        self.recycled_frames.clear();
        self.recycled_nodes.clear();
        self.spare_windows.append(&mut self.windows);
        self.spare_windows.retain_mut(WindowUpdate::reset_for_reuse);
        for mut order in self.orders.drain(..) {
            order.clear();
            self.spare_orders.push(order);
        }
    }
}

impl VirtualUpdateScratch {
    fn take_window(&mut self) -> WindowUpdate {
        self.spare_windows.pop().unwrap_or_default()
    }

    fn take_order(&mut self, parent: NodeId) -> OrderPlan {
        let mut order = self.spare_orders.pop().unwrap_or_default();
        order.parent = parent;
        order
    }
}

#[derive(Clone)]
pub(in crate::runtime::mount) struct SpareSlot {
    frames: Range<usize>,
    pub(in crate::runtime::mount) nodes: Range<usize>,
}

impl From<&VirtualRow> for SpareSlot {
    fn from(row: &VirtualRow) -> Self {
        Self {
            frames: row.frames.clone(),
            nodes: row.nodes.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SlotChange {
    Rebind,
    Activate,
    Deactivate,
}

struct PlannedRow {
    prior_slot: usize,
    recycling: bool,
    occupant: Occupant,
}

struct WindowUpdate {
    admitted: Arc<AdmittedWindow>,
    planned_rows: Vec<PlannedRow>,
    deactivate: Vec<usize>,
    geometry: GeometryUpdate,
    grid_placements: Option<Vec<Placement>>,
    edit_pins: SmallVec<[EditPin; 1]>,
}

impl Default for WindowUpdate {
    fn default() -> Self {
        Self {
            admitted: Arc::new(AdmittedWindow::default()),
            planned_rows: Vec::new(),
            deactivate: Vec::new(),
            geometry: GeometryUpdate::None,
            grid_placements: None,
            edit_pins: SmallVec::new(),
        }
    }
}

impl WindowUpdate {
    fn reset_for_reuse(&mut self) -> bool {
        // A shared snapshot cannot be cleared and must not pin old keys in the pool.
        let Some(admitted) = Arc::get_mut(&mut self.admitted) else {
            return false;
        };
        admitted.rows.clear();
        if let Some(columns) = &mut admitted.columns {
            columns.clear();
        }
        self.planned_rows.clear();
        self.deactivate.clear();
        self.geometry = GeometryUpdate::None;
        if let Some(grid) = &mut self.grid_placements {
            grid.clear();
        }
        self.edit_pins.clear();
        true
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
    },
    Replace(Box<WindowGeometry>),
}

pub(super) struct RecycledRow {
    change: SlotChange,
    // Ranges into the identity buffers in VirtualUpdateScratch.
    frames: Range<usize>,
    nodes: Range<usize>,
    roots: SmallVec<[usize; 1]>,
}

impl PreparedVirtualUpdate {
    #[cfg(all(test, feature = "source"))]
    pub(super) fn reuses_geometry(&self) -> bool {
        self.scratch.buffer.as_ref().is_some_and(|scratch| {
            !scratch.windows.is_empty()
                && scratch
                    .windows
                    .iter()
                    .all(|update| matches!(update.geometry, GeometryUpdate::ReuseInPlace { .. }))
        })
    }

    pub(super) fn recycled_nodes(&self) -> impl Iterator<Item = usize> + '_ {
        self.scratch
            .buffer
            .iter()
            .flat_map(|scratch| &scratch.recycled_nodes)
            .map(|&(index, _)| index)
    }
}

impl MountedBundle {
    pub(super) fn revoked_virtual_rows<'a>(
        &'a self,
        adapters: &'a VirtualAdapters,
    ) -> impl Iterator<Item = &'a VirtualRow> {
        self.bundle
            .virtual_windows
            .iter()
            .filter(move |(adapter, _)| {
                self.bundle
                    .virtual_revisions
                    .get(*adapter)
                    .copied()
                    .flatten()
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
        if !self.bundle.virtual_revisions.contains_key(id) {
            return Err(super::super::mount_error("E410", "unknown virtual adapter"));
        }
        // Preserve independently queued requests if this immediate update is rejected.
        let prior = self
            .host
            .staged_virtual
            .dirty
            .then(|| self.requested_adapters().clone());
        self.stage_virtual_adapter(id, snapshot)
            .map_err(BundleError::VirtualAdapter)?;
        let result = (|| {
            let prepared = self.prepare_bundle_structure(
                tree,
                store,
                Some(self.requested_adapters()),
                self.host.environment,
                BundleReconcile::default(),
            )?;
            let result = tree
                .defer_observer_invalidations(|tree| self.publish_update(tree, store, prepared));
            tree.flush_observer_invalidations();
            result
        })();
        if result.is_err() {
            self.host.staged_virtual.dirty = prior.is_some();
            if let Some(prior) = prior {
                self.host.staged_virtual.adapters = Some(Box::new(prior));
            }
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
    ) -> Result<Option<PreparedVirtualUpdate>, BundleError> {
        let mut changed = self
            .bundle
            .virtual_revisions
            .iter()
            .filter_map(|(id, &old)| {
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
        let mut lease = self.scratch.window.checkout();
        let scratch = lease.buffer.as_deref_mut().ok_or(rom::INVALID)?;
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
        if !self.prepare_virtual_update(tree, id, adapters, scratch)? {
            return Ok(None);
        }
        Ok(Some(PreparedVirtualUpdate {
            id: id.clone(),
            scratch: lease,
        }))
    }

    fn prepare_virtual_update(
        &self,
        tree: &UiTree,
        id: &SmolStr,
        adapters: &VirtualAdapters,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<bool, BundleError> {
        let Some(windows) = self.bundle.virtual_windows.get(id) else {
            return Ok(true);
        };
        let old = self.host.virtual_adapters.get(id).ok_or(rom::INVALID)?;
        let next = adapters.get(id).ok_or(rom::INVALID)?;
        for (ordinal, window) in windows.iter().enumerate() {
            let spares = self
                .bundle
                .virtual_spares
                .get(&(id.clone(), ordinal))
                .map(Vec::as_slice)
                .unwrap_or_default();
            let active = window.rows.len();
            let warmed = active + spares.len();
            let physical = |index: usize| {
                if index < active {
                    SpareSlot::from(&window.rows[index])
                } else {
                    spares[index - active].clone()
                }
            };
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
                scratch.spare_windows.push(update);
                return Err(error);
            }
            if let Err(error) =
                super::MountLimitResource::check_bounded(scratch.occupants.len(), window.max_items)
            {
                scratch.spare_windows.push(update);
                return Err(error);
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

            // Extra edit reservations may temporarily exceed capacity. Never cache
            // them as spare cells once the reservation is released.
            if scratch.occupants.len() > warmed
                || warmed > window.budget.cells && scratch.occupants.len() < warmed
            {
                scratch.spare_windows.push(update);
                return Ok(false);
            }
            let mut vacant_pos = 0usize;
            scratch.order.clear();
            let mut fallback = false;
            for occ_idx in 0..scratch.occupants.len() {
                let occupant = scratch.occupants[occ_idx].clone();
                let item = occupant_value(next, &update.edit_pins, &occupant)?;
                let (prior, recycling) = match scratch.survivors[occ_idx] {
                    Some(prior) => (prior, false),
                    None => {
                        let slot = scratch
                            .departing
                            .get(vacant_pos)
                            .copied()
                            .unwrap_or_else(|| active + (vacant_pos - scratch.departing.len()));
                        vacant_pos += 1;
                        (slot, true)
                    }
                };
                scratch.order.push(prior);
                let row = window.rows.get(prior);
                let slot = physical(prior);
                if recycling {
                    let Some(recycled) = self.prepare_row_recycling(
                        tree,
                        window,
                        &slot,
                        virtual_row_identity(window.identity, id, next.generation(), &occupant.key)
                            .ok_or(rom::INVALID)?,
                        if row.is_some() {
                            SlotChange::Rebind
                        } else {
                            SlotChange::Activate
                        },
                        scratch,
                    )?
                    else {
                        fallback = true;
                        break;
                    };
                    scratch.recycled.push(recycled);
                }
                let slots = self.bundle.instances[slot.frames.start]
                    .loop_inputs
                    .ok_or(rom::INVALID)?;
                let mut changes = SmallVec::<[(u16, UiValue); 2]>::new();
                let old_item =
                    row.and_then(|row| occupant_value(old, &window.edit_pins, &row.occupant).ok());
                if recycling || old_item != Some(item) {
                    self.check_virtual_item(window.item_ty, item)?;
                }
                if let Some(item_slot) = slots.item
                    && (recycling
                        || row.is_none_or(|row| occupant != row.occupant)
                        || old_item != Some(item))
                {
                    changes.push((item_slot, occupant.project_value(item, window.budget)?));
                }
                if row.is_none_or(|row| {
                    (occupant.row, occupant.column) != (row.occupant.row, row.occupant.column)
                }) && let Some(index_slot) = slots.index
                {
                    changes.push((index_slot, occupant.index()?));
                }
                if !changes.is_empty() && row.is_some_and(|row| self.row_requires_readmission(row))
                {
                    fallback = true;
                    break;
                }
                scratch.writes.extend(
                    changes
                        .into_iter()
                        .map(|(key, value)| (slot.frames.start, key, value)),
                );
                update.planned_rows.push(PlannedRow {
                    prior_slot: prior,
                    recycling,
                    occupant,
                });
            }
            let activated = vacant_pos.saturating_sub(scratch.departing.len());
            scratch.order.extend(active + activated..warmed);
            for pos in vacant_pos..scratch.departing.len() {
                let index = scratch.departing[pos];
                let slot = physical(index);
                let occupant = &window.rows[index].occupant;
                // A revoked provider pin represents a retired business key. Its
                // node must disappear even if a later staged snapshot restores it.
                let revoked_pin = old.as_window().is_some_and(|snapshot| {
                    snapshot.persisted_keys().any(|key| key == &occupant.key)
                }) && !adapters.contains_key_lease(id, &window.rows[index].lease);
                let reserved = |axis, index| {
                    old.as_window()
                        .and_then(|window| window.axis(axis))
                        .is_some_and(|axis| {
                            axis.sticky.binary_search(&index).is_ok()
                                || axis.pinned.binary_search(&index).is_ok()
                        })
                };
                if revoked_pin
                    || occupant.row < window.budget.frozen_rows
                    || reserved(crate::patch::VirtualAxis::Row, occupant.row)
                    || occupant.column.is_some_and(|col| {
                        col < window.budget.frozen_columns
                            || reserved(crate::patch::VirtualAxis::Column, col)
                    })
                {
                    fallback = true;
                    break;
                }
                let Some(row) = self.prepare_row_recycling(
                    tree,
                    window,
                    &slot,
                    SiteIdentity::default(),
                    SlotChange::Deactivate,
                    scratch,
                )?
                else {
                    fallback = true;
                    break;
                };
                scratch.recycled.push(row);
                scratch.order.push(index);
                update.deactivate.push(index);
            }
            if fallback {
                scratch.spare_windows.push(update);
                return Ok(false);
            }
            if !scratch.order.iter().copied().eq(0..scratch.order.len()) {
                let parent = window
                    .parent
                    .map_or(self.bundle.root, |index| self.bundle.nodes[index].node);
                let order_idx =
                    if let Some(pos) = scratch.orders.iter().position(|o| o.parent == parent) {
                        pos
                    } else {
                        let order_plan = scratch.take_order(parent);
                        scratch.orders.push(order_plan);
                        scratch.orders.len() - 1
                    };
                let replacements = &mut scratch.orders[order_idx].replacements;
                // Keep the warm tail attached but runtime-hidden. Reordering is
                // always a permutation, including when the active prefix is empty.
                let row_roots = |slot| {
                    physical(slot)
                        .nodes
                        .map(|index| &self.bundle.nodes[index])
                        .filter(|node| node.parent == window.parent)
                        .map(|node| node.node)
                };
                for (old_root, next_root) in (0..warmed)
                    .flat_map(row_roots)
                    .zip(scratch.order.iter().copied().flat_map(row_roots))
                {
                    if tree.parent(old_root) != Some(parent)
                        || replacements.insert(old_root, next_root).is_some()
                    {
                        scratch.spare_windows.push(update);
                        return Ok(false);
                    }
                }
            }
            let reuse = old.same_order_and_provider_sizes(next);
            let mut replacement = (!reuse).then(Box::<WindowGeometry>::default);
            let reading = if let Some(parent) = window.parent {
                let parent = self.bundle.nodes[parent].node;
                let tracks = WindowTracks {
                    snapshot: next,
                    admitted: &update.admitted,
                    budget: window.budget,
                };
                let view = ReadingView {
                    scroll: tree.scroll_offset(parent),
                    axes: window.scroll_axes(&self.bundle.nodes, tree),
                    layout: tree.surface_geometry_revision(parent),
                };
                if let Some(geometry) = &mut replacement {
                    geometry.restore_from(window, old, tracks, view)?;
                }
                replacement
                    .as_deref()
                    .unwrap_or(&window.geometry)
                    .prepare_reading(
                        window,
                        old,
                        tracks,
                        view,
                        reuse && !old.same_sticky_bands(next),
                    )?
            } else {
                PreparedReading::default()
            };
            scratch.readings.push(reading);
            update.geometry = match replacement {
                Some(geometry) => GeometryUpdate::Replace(geometry),
                None => GeometryUpdate::ReuseInPlace {
                    revision: super::super::adapter_revision(next),
                    order_revision: next.order_revision(),
                },
            };
            scratch.windows.push(update);
        }
        Ok(true)
    }

    fn prepare_row_recycling(
        &self,
        tree: &UiTree,
        window: &VirtualWindow,
        row: &SpareSlot,
        identity: SiteIdentity,
        change: SlotChange,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<Option<RecycledRow>, BundleError> {
        if row.frames.is_empty()
            || row.nodes.is_empty()
            || self.bundle.sandbox.is_some()
            || !self.host.mods.is_empty()
            || self
                .bundle
                .port_schedule
                .has_native_output_in(row.nodes.clone())
        {
            return Ok(None);
        }
        let mode = if change == SlotChange::Rebind {
            RecycleMode::VirtualRebind
        } else {
            RecycleMode::VirtualPark
        };
        // The loop frame inherits the outer caller. Every component below it
        // must be an ordinary call from an earlier frame in this same slot.
        let frames = &mut scratch.recycled_frames;
        let frames_start = frames.len();
        let root = row.frames.start;
        for frame in row.frames.clone() {
            let Some(instance) = self.bundle.instances.get(frame) else {
                return Ok(None);
            };
            if self.bundle.structural_virtual_rows.contains(&frame)
                || self.bundle.port_schedule.touches_frame(frame)
                || !mode.accepts_frame_in_row(instance, &row.frames)
            {
                return Ok(None);
            }
            let next = if frame == root {
                let Some(inputs) = instance.loop_inputs else {
                    return Ok(None);
                };
                if inputs.source.is_some()
                    || instance.lexical_parent != Some(inputs.parent)
                    || row.frames.contains(&inputs.parent)
                {
                    return Ok(None);
                }
                identity
            } else {
                let Some((caller, record)) = instance.caller else {
                    return Ok(None);
                };
                if !(root..frame).contains(&caller)
                    || instance.lexical_parent.is_some()
                    || instance.loop_inputs.is_some()
                    || instance.state_scope != frame
                {
                    return Ok(None);
                }
                let parent = &self.bundle.instances[caller];
                let owner = &self.bundle.rom.owners[&parent.owner];
                if instance.identity
                    != site_identity(&self.bundle.program, parent.identity, owner, record)?
                {
                    return Ok(None);
                }
                site_identity(
                    &self.bundle.program,
                    frames[frames_start + (caller - root)].1,
                    owner,
                    record,
                )?
            };
            frames.push((frame, next));
        }
        // A component subtree must be free of focus, IME and portal owners.
        let node_mode = if row.frames.len() > 1 {
            RecycleMode::VirtualPark
        } else {
            mode
        };
        let owned = &mut scratch.owned_nodes;
        let recycled_nodes = &mut scratch.recycled_nodes;
        let nodes_start = recycled_nodes.len();
        let mut roots = SmallVec::new();
        owned.clear();
        for node in self.bundle.nodes.range(row.nodes.clone()) {
            owned.insert(node.node);
        }
        for index in row.nodes.clone() {
            let node = &self.bundle.nodes[index];
            let site = node.record as usize;
            if !row.frames.contains(&node.instance) {
                return Ok(None);
            }
            let instance = &self.bundle.instances[node.instance];
            let owner = &self.bundle.rom.owners[&instance.owner];
            if node.host_container
                && (node.host_slot.is_some()
                    || !crate::schema::registered_tag(&self.bundle.tags, &node.tag)
                        .is_some_and(crate::patch::TagSpec::is_part_boundary))
                || !node.writebacks.is_empty()
                || node.theme_scope.is_some()
                || !node_mode.accepts_node(tree, node)
                || node.parent != window.parent
                    && !node.parent.is_some_and(|p| row.nodes.contains(&p))
                || node.props.iter().any(|prop| prop.directive.is_some())
                || tree.parent(node.node)
                    != Some(
                        node.parent
                            .map_or(self.bundle.root, |index| self.bundle.nodes[index].node),
                    )
                || tree
                    .children(node.node)
                    .iter()
                    .any(|child| !owned.contains(child))
                || node.identity
                    != site_identity(&self.bundle.program, instance.identity, owner, site)?
            {
                return Ok(None);
            }
            recycled_nodes.push((
                index,
                site_identity(
                    &self.bundle.program,
                    frames[frames_start + (node.instance - root)].1,
                    owner,
                    site,
                )?,
            ));
            if node.parent == window.parent {
                roots.push(index);
            }
        }
        let nodes_end = recycled_nodes.len();
        Ok(Some(RecycledRow {
            change,
            frames: frames_start..frames.len(),
            nodes: nodes_start..nodes_end,
            roots,
        }))
    }

    fn row_requires_readmission(&self, row: &VirtualRow) -> bool {
        // Admit inputs that control structure or a fallible projection before
        // publishing any of the window's changes.
        self.bundle.sandbox.is_some()
            || self
                .bundle
                .structural_virtual_rows
                .range(row.frames.clone())
                .next()
                .is_some()
    }

    pub(crate) fn publish_virtual_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        PreparedVirtualUpdate {
            id,
            scratch: mut lease,
        }: PreparedVirtualUpdate,
    ) -> Result<(), BundleError> {
        let scratch = lease.buffer.as_deref_mut().ok_or(rom::INVALID)?;
        self.publish_virtual_update_with_scratch(tree, store, id, scratch)
    }

    fn park_virtual_row(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        row: &RecycledRow,
        scratch: &VirtualUpdateScratch,
    ) -> Result<(), BundleError> {
        for &(frame, _) in &scratch.recycled_frames[row.frames.clone()] {
            self.park_virtual_frame(frame);
        }
        for &index in &row.roots {
            tree.set_slot_hidden(self.bundle.nodes[index].node, true);
            self.bundle.virtual_row_roots.remove(&index);
        }
        for &(index, _) in &scratch.recycled_nodes[row.nodes.clone()] {
            self.park_virtual_node(tree, store, index)?;
        }
        Ok(())
    }

    // Parked frames skip ValueSteps, including reads of external paths that
    // may have settled while hidden. Restore all samples and event inputs in
    // the same order as the ordinary component value pass before projection.
    fn activate_virtual_frame(&mut self, frame: usize, tree: &mut UiTree, store: &DataStore) {
        for i in 0..self.bundle.instances[frame].actuals.len() {
            let actual = self.bundle.instances[frame].actuals[i];
            let inputs = style::Inputs::app(
                self,
                store,
                Some(actual.source),
                actual.theme_parent,
                Some(tree),
            );
            let value = style::owned(&self.bundle.program, actual.binding, &inputs, tree)
                .unwrap_or_default();
            self.bundle.instances[frame]
                .parameters
                .insert(actual.slot, value);
            self.queue_event_value((Some(frame), fret_loader::OP_LOAD_PARAM, actual.slot));
        }
        for i in 0..self.bundle.instances[frame].live_bindings.len() {
            let live = self.bundle.instances[frame].live_bindings[i];
            self.evaluate_live(frame, live, store, tree);
            if let Some((opcode, slot)) = live.target() {
                self.queue_event_value((Some(frame), opcode, slot));
            }
        }
    }

    fn rollback_virtual_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<(), BundleError> {
        for row in &scratch.recycled {
            match row.change {
                SlotChange::Activate => self.park_virtual_row(tree, store, row, scratch)?,
                SlotChange::Deactivate => {
                    for &(frame, _) in &scratch.recycled_frames[row.frames.clone()] {
                        self.bundle.parked_frames.remove(&frame);
                    }
                }
                SlotChange::Rebind => {}
            }
        }
        for (index, hash) in scratch.undo_text_hashes.drain(..) {
            self.bundle.nodes[index].projected_text_hash = Some(hash);
        }
        for (frame, slot, value) in scratch.undo.drain(..).rev() {
            self.bundle.instances[frame].parameters.insert(slot, value);
            self.queue_event_value((Some(frame), fret_loader::OP_LOAD_PARAM, slot));
        }
        self.publish_event_values();
        for order in scratch.orders.iter().rev() {
            self.bundle
                .lifecycle
                .scroll_queries
                .reorder_virtual_rows(tree, order.parent, &order.before)
                .map_err(tree_error)?;
        }
        let _ = self.refresh(tree, store);
        // Failed projection may already have captured the replacement's
        // keys. Relink against restored parameters on this cold error path.
        if let Some(previous) = self.bundle.lifecycle.invalidation.take() {
            let mut restored = super::super::dirty::Invalidation::build(self, tree, store);
            restored.inherit_pending(store, previous);
            self.bundle.lifecycle.invalidation = Some(restored);
        }
        Ok(())
    }

    fn publish_virtual_update_with_scratch(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: SmolStr,
        scratch: &mut VirtualUpdateScratch,
    ) -> Result<(), BundleError> {
        let next_adapters = self
            .host
            .staged_virtual
            .adapters
            .as_deref()
            .ok_or(rom::INVALID)?;
        let next_gen = next_adapters.get(&id).ok_or(rom::INVALID)?.generation();
        let next_rev = super::super::adapter_revision(next_adapters.get(&id).ok_or(rom::INVALID)?);
        // Focus/IME can change between admission and commit. Never retire a
        // newly pinned row on the strength of an earlier admission.
        for row in scratch
            .recycled
            .iter()
            .filter(|row| row.change == SlotChange::Deactivate || row.frames.len() > 1)
        {
            for &(index, _) in &scratch.recycled_nodes[row.nodes.clone()] {
                if !RecycleMode::VirtualPark.accepts_node(tree, &self.bundle.nodes[index]) {
                    return Err(rom::INVALID.into());
                }
            }
        }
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
            if let Err(error) = self.bundle.lifecycle.scroll_queries.reorder_virtual_rows(
                tree,
                parent,
                &scratch.orders[index].after,
            ) {
                for prev in (0..index).rev() {
                    let prev_parent = scratch.orders[prev].parent;
                    self.bundle
                        .lifecycle
                        .scroll_queries
                        .reorder_virtual_rows(tree, prev_parent, &scratch.orders[prev].before)
                        .map_err(tree_error)?;
                }
                return Err(tree_error(error));
            }
        }
        for row in &scratch.recycled {
            for &(frame, _) in &scratch.recycled_frames[row.frames.clone()] {
                if row.change == SlotChange::Deactivate {
                    // Suppress independently dirty reads but retain samples until commit.
                    self.bundle.parked_frames.insert(frame);
                    continue;
                }
                if row.change == SlotChange::Activate {
                    self.bundle.parked_frames.remove(&frame);
                }
                self.prepare_row_recycle(frame);
            }
        }
        scratch.undo.clear();
        for (frame, slot, value) in scratch.writes.drain(..) {
            if let Some(previous) = self.bundle.instances[frame].parameters.insert(slot, value) {
                scratch.undo.push((frame, slot, previous));
            }
            if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
                dirty.parameter_changed(frame, slot);
            }
            self.queue_event_value((Some(frame), fret_loader::OP_LOAD_PARAM, slot));
        }
        for row in &scratch.recycled {
            if row.change == SlotChange::Activate {
                for &(frame, _) in &scratch.recycled_frames[row.frames.clone()] {
                    self.activate_virtual_frame(frame, tree, store);
                }
                if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
                    for &(index, _) in &scratch.recycled_nodes[row.nodes.clone()] {
                        dirty.mark_node(index);
                    }
                }
            }
        }
        self.publish_event_values();
        scratch.undo_text_hashes.clear();
        let projecting = || {
            scratch
                .recycled
                .iter()
                .filter(|row| row.change != SlotChange::Deactivate)
                .flat_map(|row| &scratch.recycled_nodes[row.nodes.clone()])
        };
        for &(index, _) in projecting() {
            // Only editor text is staged until commit. Ordinary text may already
            // have changed on failure, so let rollback reproject its old value.
            if let Some(hash) = self.bundle.nodes[index].projected_text_hash.take()
                && tree.text_edit(self.bundle.nodes[index].node).is_some()
            {
                scratch.undo_text_hashes.push((index, hash));
            }
        }
        scratch.editors.clear();
        let projected = self.flush_admitted(tree, store).and_then(|()| {
            let mut text_scratch = fret_core::runtime::FrameScratchBytes::default();
            for &(index, _) in projecting() {
                let node = self.bundle.nodes[index].node;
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
        // A one-row slide can take an entire window to touch every physical slot.
        // Warm their sparse lifecycle indexes together on the first rebind.
        if !scratch.recycled.is_empty()
            && let Some(windows) = self.bundle.virtual_windows.get_mut(&id)
        {
            let mut nodes = 0;
            let mut roots = 0;
            let mut has_keys = false;
            for window in windows.iter_mut().filter(|w| !w.recycling_reserved) {
                for row in &window.rows {
                    for node in self.bundle.nodes.range(row.nodes.clone()) {
                        nodes += 1;
                        roots += usize::from(node.parent == window.parent);
                        has_keys |= tree.key(node.node).is_some();
                    }
                }
                window.recycling_reserved = true;
            }
            if nodes != 0 {
                tree.reserve_virtual_recycling(nodes, roots, has_keys);
            }
        }
        tree.reset_virtual_subtrees(
            scratch
                .recycled
                .iter()
                .flat_map(|row| row.roots.iter().map(|&index| self.bundle.nodes[index].node)),
        );
        for row in &scratch.recycled {
            for &(frame, identity) in &scratch.recycled_frames[row.frames.clone()] {
                self.bundle.instances[frame].identity = identity;
            }
            for &index in &row.roots {
                let root = self.bundle.nodes[index].node;
                tree.retire_reset_occupant(root).ok_or(rom::INVALID)?;
                if row.change == SlotChange::Activate {
                    tree.set_slot_hidden(root, false);
                }
            }
            if row.change == SlotChange::Deactivate {
                self.park_virtual_row(tree, store, row, scratch)?;
            }
            for &(index, identity) in &scratch.recycled_nodes[row.nodes.clone()] {
                self.bundle.nodes[index].identity = identity;
                if row.change != SlotChange::Deactivate {
                    self.recycle_node(tree, store, index);
                }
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
        self.publish_staged_adapters()?;
        if let Some(windows) = self.bundle.virtual_windows.get_mut(&id) {
            for (ordinal, (window, mut update)) in windows
                .iter_mut()
                .zip(scratch.windows.drain(..))
                .enumerate()
            {
                scratch.old_rows.clear();
                let active = window.rows.len();
                let activated = update.planned_rows.len().saturating_sub(active);
                let spares = self
                    .bundle
                    .virtual_spares
                    .entry((id.clone(), ordinal))
                    .or_default();
                scratch.old_rows.extend(window.rows.drain(..).map(Some));
                for planned in update.planned_rows.drain(..) {
                    let row = if planned.prior_slot < active {
                        let mut row = scratch.old_rows[planned.prior_slot]
                            .take()
                            .ok_or(rom::INVALID)?;
                        if planned.recycling {
                            row.lease = self
                                .host
                                .virtual_adapters
                                .recycle_row_lease(&id, row.lease, planned.occupant.key.clone())
                                .ok_or(rom::INVALID)?;
                        }
                        row.occupant = planned.occupant;
                        row
                    } else {
                        let slot = &spares[planned.prior_slot - active];
                        for index in slot
                            .nodes
                            .clone()
                            .filter(|&i| self.bundle.nodes[i].parent == window.parent)
                        {
                            self.bundle.virtual_row_roots.insert(
                                index,
                                super::super::build::VirtualRowRoot {
                                    adapter: id.clone(),
                                    generation: next_gen,
                                    frame: slot.frames.start,
                                    region: planned.occupant.region(window.budget),
                                    occupant: planned.occupant.clone(),
                                },
                            );
                        }
                        VirtualRow {
                            frames: slot.frames.clone(),
                            nodes: slot.nodes.clone(),
                            public_geometry: true,
                            lease: self
                                .host
                                .virtual_adapters
                                .lease_admitted_key(&id, planned.occupant.key.clone())
                                .ok_or(rom::INVALID)?,
                            occupant: planned.occupant,
                        }
                    };
                    for (_, metadata) in self.bundle.virtual_row_roots.range_mut(row.nodes.clone())
                    {
                        if metadata.frame == row.frames.start {
                            metadata.generation = next_gen;
                            metadata.region = row.occupant.region(window.budget);
                            metadata.occupant = row.occupant.clone();
                        }
                    }
                    window.rows.push(row);
                }
                spares.drain(..activated);
                for index in update.deactivate.drain(..) {
                    let row = scratch.old_rows[index].take().ok_or(rom::INVALID)?;
                    spares.push(SpareSlot::from(&row));
                    self.host.virtual_adapters.release_row_lease(&id, row.lease);
                }
                match std::mem::replace(&mut update.geometry, GeometryUpdate::None) {
                    GeometryUpdate::None => {}
                    GeometryUpdate::ReuseInPlace {
                        revision,
                        order_revision,
                    } => {
                        window
                            .geometry
                            .adopt_scroll_revision(revision, order_revision);
                    }
                    GeometryUpdate::Replace(geometry) => {
                        window.geometry = *geometry;
                    }
                }
                if let Some(parent) = window.parent.map(|index| self.bundle.nodes[index].node)
                    && let Some(reveal) =
                        self.bundle.lifecycle.tables.scroll_reveals.get_mut(&parent)
                {
                    reveal.adapter_changed();
                }
                std::mem::swap(&mut window.admitted, &mut update.admitted);
                std::mem::swap(&mut window.edit_pins, &mut update.edit_pins);
                std::mem::swap(&mut window.grid_placements, &mut update.grid_placements);
                scratch.spare_windows.push(update);
            }
        }
        if let Some(rev_slot) = self.bundle.virtual_revisions.get_mut(&id) {
            *rev_slot = Some(next_rev);
        } else {
            self.bundle
                .virtual_revisions
                .insert(id.clone(), Some(next_rev));
        }
        if self.publish_virtual_geometry(tree, store, &id, &mut scratch.readings)? {
            self.refresh_dirty(tree, store)?;
        }
        for order in &scratch.orders {
            self.bundle
                .lifecycle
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
        if self.scratch.row_exits.is_empty() {
            return;
        }
        let owner = (self.host.tree, self.bundle.root);
        let mut exits = std::mem::take(&mut self.scratch.row_exits);
        exits.retain(|exit| {
            if exit.is_running(tree, store, owner) {
                return true;
            }
            self.finish_exit(tree, store, exit);
            false
        });
        self.scratch.row_exits = exits;
    }

    pub(in crate::runtime::mount) fn reap_exit_removals(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        if self.scratch.exit_removals.is_empty() {
            return;
        }
        let mut removals = std::mem::take(&mut self.scratch.exit_removals);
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
        self.scratch.exit_removals = removals;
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
        for (id, windows) in &candidate.bundle.virtual_windows {
            let (Some(old), Some(next)) = (
                self.host.virtual_adapters.get(id),
                candidate.host.virtual_adapters.get(id),
            ) else {
                continue;
            };
            for window in windows {
                let Some(earlier) = self
                    .bundle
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
fn cancelled_window_releases_payloads_and_reuses_storage() {
    let pool = super::super::ScratchPool::<VirtualUpdateScratch>::default();
    let mut lease = pool.checkout();
    let scratch = lease.buffer.as_deref_mut().unwrap();
    let value: Arc<[UiValue]> = vec![UiValue::I64(5)].into();
    scratch.writes.push((0, 0, UiValue::List(value.clone())));
    scratch.undo.push((0, 0, UiValue::List(value.clone())));
    scratch.windows.push(WindowUpdate::default());
    let shared = Arc::new(AdmittedWindow::default());
    scratch.windows.push(WindowUpdate {
        admitted: shared.clone(),
        ..Default::default()
    });
    let capacity = scratch.writes.capacity();
    let plan = PreparedVirtualUpdate {
        id: "items".into(),
        scratch: lease,
    };
    assert_eq!(Arc::strong_count(&value), 3);
    drop(plan);
    assert_eq!(Arc::strong_count(&value), 1);
    assert_eq!(Arc::strong_count(&shared), 1);
    let lease = pool.checkout();
    let scratch = lease.buffer.as_deref().unwrap();
    assert!(scratch.writes.is_empty() && scratch.undo.is_empty() && scratch.windows.is_empty());
    assert_eq!(scratch.writes.capacity(), capacity);
    assert_eq!(scratch.spare_windows.len(), 1);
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
    let row = &mount.bundle.virtual_windows["rows"][0].rows[0];
    let node = mount.bundle.nodes[row.nodes.start].node;
    let frame = row.frames.start;
    let slot = mount.bundle.instances[frame]
        .loop_inputs
        .unwrap()
        .item
        .unwrap();
    // Simulate failure after the replacement has already captured its key.
    let mut scratch = VirtualUpdateScratch::default();
    mount.prepare_row_recycle(frame);
    let old = mount.bundle.instances[frame]
        .parameters
        .insert(slot, UiValue::I64(2))
        .unwrap();
    scratch.undo.push((frame, slot, old));
    store
        .upsert_keyed_entry(table, 2i64.into(), UiValue::F64(0.5))
        .unwrap();
    mount.flush_admitted(&mut tree, &mut store).unwrap();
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

#[cfg(all(test, feature = "source"))]
mod publication_tests {
    use super::*;
    use crate::{
        ValueKey,
        patch::{
            VirtualAdapterError, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle,
            VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
        },
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    #[derive(Debug)]
    struct Keys {
        revision: VirtualRevision,
        fail_at: Option<usize>,
        fail_reverse: Option<usize>,
        closed: AtomicBool,
    }

    impl Keys {
        fn new(revision: u64) -> Self {
            Self {
                revision: VirtualRevision {
                    generation: 1,
                    revision,
                },
                fail_at: None,
                fail_reverse: None,
                closed: false.into(),
            }
        }
    }

    impl VirtualKeyOracle for Keys {
        fn revision(&self) -> VirtualRevision {
            self.revision
        }
        fn key_at(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            assert!(!self.closed.load(Relaxed), "key_at during publish");
            if self.fail_at == Some(index) {
                return Err(VirtualAdapterError::InvalidKey);
            }
            Ok(Some(ValueKey::U64(index as u64)))
        }
        fn index_of(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            assert!(!self.closed.load(Relaxed), "index_of during publish");
            let ValueKey::U64(index) = key else {
                return Ok(None);
            };
            if self.fail_reverse == Some(*index as usize) {
                return Err(VirtualAdapterError::InvalidKey);
            }
            Ok(Some(*index as usize))
        }
    }

    fn item(row: usize) -> VirtualWindowItem {
        VirtualWindowItem {
            row,
            column: None,
            value: UiValue::I64(row as i64),
            fields: vec![],
        }
    }

    fn snapshot(
        keys: Arc<Keys>,
        visible: Range<usize>,
        sticky: Vec<usize>,
        sizes: VirtualAxisSize,
    ) -> VirtualWindowSnapshot {
        let items = visible.clone().chain(sticky.iter().copied()).map(item);
        VirtualWindowSnapshot::new(
            keys.revision(),
            keys,
            VirtualAxisWindow {
                count: 100_000,
                visible,
                sticky: sticky.clone(),
                pinned: vec![],
                sizes,
            },
            None,
            items,
        )
        .unwrap()
        .with_order_revision(1)
    }

    fn mount(snapshot: VirtualWindowSnapshot) -> (UiTree, DataStore, MountedBundle, NodeId) {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    stack(@scroll_scope, w: 120px, h: 60px) {
        scroll_view &list(w: 120px, h: 60px) {
            for item in @virtual(rows, extent: 20px, capacity: 32, overscan: 0) {
                row(key: f"{item}", h: 20px)
            }
        }
        frame &indicator(w: 10px, h: 10px, opacity: scroll.progress_y)
    }
}
"#,
        )
        .unwrap();
        let mut adapters = VirtualAdapters::default();
        adapters.insert("rows", snapshot).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mounted = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        let list = mounted.named_node("list").unwrap();
        tree.layout(layout());
        assert!(tree.set_scroll_offset(list, [0., 200.]));
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        (tree, store, mounted, list)
    }

    fn layout() -> LayoutPass<'static> {
        LayoutPass::new(ViewportMetrics::new([120., 60.]))
    }

    fn rejects_before_publish(sticky: bool) {
        let (mut tree, mut store, mut mounted, list) = mount(snapshot(
            Arc::new(Keys::new(1)),
            9..13,
            vec![],
            VirtualAxisSize::Fixed(20.),
        ));
        let indicator = mounted.named_node("indicator").unwrap();
        let progress = tree.scroll_progress(list);
        assert!(progress[1] > 0.);
        assert_eq!(tree.style(indicator).unwrap().opacity, progress[1]);
        let children = tree.children(list).to_vec();
        let ids = children
            .iter()
            .map(|&node| tree.occupant_id(node).unwrap())
            .collect::<Vec<_>>();
        let window = &mounted.bundle.virtual_windows["rows"][0];
        let version = window.geometry.geometry_version();
        let rows = window
            .rows
            .iter()
            .map(|row| (row.occupant.clone(), row.lease.clone()))
            .collect::<Vec<_>>();
        assert_eq!(rows[2].1.key(), &VirtualItemKey::Row(ValueKey::U64(11)));
        let mut keys = Keys::new(2);
        let (visible, band) = if sticky {
            // Row 10 is the old reading anchor and is absent from admission.
            keys.fail_reverse = Some(10);
            (11..14, vec![0])
        } else {
            keys.fail_at = Some(9);
            (10..14, vec![])
        };
        let next = snapshot(Arc::new(keys), visible, band, VirtualAxisSize::Fixed(20.))
            .with_persisted_keys([rows[2].1.clone()]);
        let error = mounted
            .set_virtual_adapter(&mut tree, &mut store, "rows", next)
            .unwrap_err();
        assert!(
            matches!(
                error,
                BundleError::VirtualAdapter(VirtualAdapterError::InvalidKey)
            ),
            "{error:?}"
        );
        assert_eq!(
            mounted.bundle.virtual_revisions["rows"],
            Some(Keys::new(1).revision())
        );
        assert_eq!(
            mounted
                .host
                .virtual_adapters
                .get("rows")
                .unwrap()
                .revision(),
            1
        );
        assert_eq!(tree.children(list), children);
        assert!(ids.iter().all(|id| id.is_live_in(&tree)));
        let window = &mounted.bundle.virtual_windows["rows"][0];
        assert_eq!(window.geometry.geometry_version(), version);
        assert_eq!(window.rows.len(), rows.len());
        for (row, (old, lease)) in window.rows.iter().zip(rows) {
            assert!(row.occupant == old);
            assert_eq!(row.lease.key(), lease.key());
            assert!(
                mounted
                    .host
                    .virtual_adapters
                    .contains_key_lease("rows", &lease)
            );
            assert!(
                mounted
                    .host
                    .virtual_adapters
                    .contains_key_lease("rows", &row.lease)
            );
        }
        assert_eq!(tree.scroll_offset_f64(list), [0., 200.]);
        assert_eq!(tree.scroll_progress(list), progress);
        assert_eq!(tree.style(indicator).unwrap().opacity, progress[1]);
    }

    #[test]
    fn failed_neighbor_lookup_preserves_live_window() {
        rejects_before_publish(false);
    }

    #[test]
    fn failed_sticky_reanchor_preserves_live_window() {
        rejects_before_publish(true);
    }

    #[test]
    fn publication_consumes_prepared_keys_without_calling_the_oracle() {
        let (mut tree, mut store, mut mounted, list) = mount(snapshot(
            Arc::new(Keys::new(1)),
            9..13,
            vec![],
            VirtualAxisSize::Fixed(20.),
        ));
        let keys = Arc::new(Keys::new(2));
        mounted
            .stage_virtual_adapter(
                "rows",
                snapshot(keys.clone(), 11..14, vec![0], VirtualAxisSize::Fixed(20.)),
            )
            .unwrap();
        let plan = mounted
            .prepare_bundle_structure(
                &mut tree,
                &mut store,
                Some(mounted.requested_adapters()),
                None,
                Default::default(),
            )
            .unwrap();
        let Some(super::super::PreparedBundleUpdate::Window(window)) = &plan else {
            panic!("expected a retained update")
        };
        assert!(window.reuses_geometry());
        keys.closed.store(true, Relaxed);
        mounted.publish_update(&mut tree, &mut store, plan).unwrap();
        assert_eq!(tree.scroll_offset_f64(list), [0., 180.]);
    }

    #[test]
    fn nonempty_variable_slides_bound_payload_and_reuse_mount_storage() {
        let base = snapshot(
            Arc::new(Keys::new(1)),
            9..41,
            vec![],
            VirtualAxisSize::Estimated {
                estimate: 18.,
                measured: (0..20_000).map(|row| (row, 20.)).collect(),
            },
        );
        let (mut tree, mut store, mut mounted, list) = mount(base.clone());
        let mut delta = mounted.take_control_delta();
        // Cross both first-use growth of sparse slot state and repeated key churn.
        for start in 10..10 + 1024 {
            tree.begin_frame();
            if start > 10 {
                assert!(tree.set_scroll_offset(list, [0., start as f32 * 20.]));
            }
            let keys = Arc::new(Keys::new(start as u64));
            let range = start..start + 32;
            let mut next = None;
            let payload = allocation_counter::measure(|| {
                next = Some(
                    base.with_viewport(
                        keys.revision(),
                        keys,
                        range.clone(),
                        None,
                        range.clone().rev().map(item),
                    )
                    .unwrap(),
                );
            });
            let next = next.unwrap();
            assert_eq!(payload.count_total, 1, "{payload:?}");
            for row in range {
                assert_eq!(
                    next.item(row, None).unwrap().value,
                    UiValue::I64(row as i64)
                );
            }
            let published = allocation_counter::measure(|| {
                mounted
                    .set_virtual_adapter(&mut tree, &mut store, "rows", next)
                    .unwrap()
            });
            if start >= 18 {
                assert_eq!(published.bytes_total, 0, "{start}: {published:?}");
            }
            let rows = &mounted.bundle.virtual_windows["rows"][0].rows;
            assert_eq!(rows.len(), 32);
            assert_eq!(rows[0].occupant.row, start);
            assert_eq!(tree.find_by_key(list, &(start - 1).to_string()), None);
            assert_eq!(
                tree.find_unique_by_key(list, &(start + 31).to_string()),
                tree.children(list).last().copied()
            );
            mounted.drain_control_changes(&mut delta);
            tree.layout(layout());
            mounted.flush(&mut tree, &mut store).unwrap();
            tree.layout(layout());
        }
    }
}
