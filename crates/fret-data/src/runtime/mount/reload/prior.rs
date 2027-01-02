//! Prior ownership indices and survivor slots for candidate construction.

use super::super::{DataStore, MountedBundle, NodeId, UiTree, VirtualAdapters, WriteTarget, rom};
use super::{
    BundleReconcile, PreparedReload, ReconcileMode, RetainedOutput,
    plan::{compatible_backing, compatible_slot},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{collections::BTreeSet, sync::Arc};

#[cfg(test)]
thread_local! {
    pub(super) static GLOBAL_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SLOT_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PRIOR_NODE_INDEXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PRIOR_FRAME_INDEXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static NEW_NODE_INDEXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PRIOR_NODE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(in crate::runtime::mount) struct PriorIndices {
    pub(super) instances: FxHashMap<u64, Option<usize>>,
    nodes: FxHashMap<u64, Option<usize>>,
    display_nodes: std::sync::OnceLock<FxHashMap<u64, Option<usize>>>,
    pending_display: Vec<std::ops::Range<usize>>,
    pub(super) keyed_loops: std::sync::OnceLock<FxHashSet<u64>>,
    disjoint_branch_switch: bool,
    mode: ReconcileMode,
}

impl PreparedReload {
    pub(in crate::runtime::mount) fn prior<'a>(&self, mount: &'a MountedBundle) -> PriorState<'a> {
        PriorState::borrow(mount, &self.plan.indices)
    }
}

pub(in crate::runtime::mount) struct PriorState<'a> {
    ownership: PriorOwnershipSnapshot<'a>,
    pub(in crate::runtime::mount) indices: Arc<PriorIndices>,
    pub(in crate::runtime::mount) retained_output: Option<&'a RetainedOutput<'a>>,
    pub(in crate::runtime::mount) controller_outputs: Option<&'a super::super::ControllerOutputs>,
}

pub(in crate::runtime::mount) fn prior_diagnostic_path(
    next: &MountedBundle,
    prior: &PriorState<'_>,
    target: WriteTarget,
) -> Option<crate::PathId> {
    prior
        .mount()
        .diagnostic_target_path(prior.target(next, target)?)
}

/// A read-only view of the admitted image, lexical scopes, and slot contracts.
/// Reconciliation records decisions from this view before editing the live tree.
#[derive(Clone, Copy)]
pub(in crate::runtime::mount) struct PriorOwnershipSnapshot<'a> {
    mount: &'a MountedBundle,
    pub(super) mode: ReconcileMode,
}

pub(in crate::runtime::mount) fn loop_identity(
    header: u64,
    instance: u64,
    parent: u64,
    projection: Option<u64>,
    ordinal: u32,
    duplicate_group: Option<&[u8]>,
) -> (u64, u64) {
    let mut identity = fret_loader::Blake3Hasher::new();
    identity.update(&instance.to_le_bytes());
    identity.update(&parent.to_le_bytes());
    identity.update(&header.to_le_bytes());
    if let Some(projection) = projection {
        identity.update(&projection.to_le_bytes());
    }
    let [a, b, c, d, e, f, g, h, ..] = identity.finalize();
    let group = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
    let Some(correspondence) = duplicate_group else {
        return (group, group);
    };
    let mut identity = fret_loader::Blake3Hasher::new();
    identity.update(b"loop-group");
    identity.update(&group.to_le_bytes());
    identity.update(&ordinal.to_le_bytes());
    identity.update(correspondence);
    let [a, b, c, d, e, f, g, h, ..] = identity.finalize();
    (group, u64::from_le_bytes([a, b, c, d, e, f, g, h]))
}

impl<'a> PriorOwnershipSnapshot<'a> {
    pub(in crate::runtime::mount) fn new(mount: &'a MountedBundle) -> Self {
        Self {
            mount,
            mode: ReconcileMode::Update,
        }
    }

    pub(super) fn mount(self) -> &'a MountedBundle {
        self.mount
    }

    pub(in crate::runtime::mount) fn matches_package(self, package: Option<&str>) -> bool {
        self.mount.host.inputs.entry.package_name.as_deref() == package
    }

    // Equal serialized ROM bytes alone do not prove owner identity across images.
    pub(in crate::runtime::mount) fn same_global_provenance(
        self,
        bundle: &super::super::FretBundle,
    ) -> bool {
        self.mount.bundle.program.same_image(bundle)
            || self.mount.bundle.rom.global_owners.values().all(|&owner| {
                self.mount
                    .bundle
                    .program
                    .global_module(owner)
                    .is_some_and(|module| bundle.global_module(owner) == Some(module))
            })
    }

    pub(super) fn host_attachments(
        self,
        tree: &UiTree,
        retiring: impl Iterator<Item = usize>,
    ) -> BTreeSet<NodeId> {
        let mount = self.mount;
        let mut exits = None;
        retiring
            .filter_map(|index| {
                let old = &mount.bundle.nodes[index];
                if !old.host_container {
                    return None;
                }
                tree.children(old.node)
                    .iter()
                    .any(|&child| {
                        mount.node_index(child).is_none()
                            && !exits
                                .get_or_insert_with(|| {
                                    mount
                                        .scratch
                                        .exit_removals
                                        .iter()
                                        .copied()
                                        .chain(mount.scratch.row_exits.iter().map(|exit| exit.root))
                                        .collect::<FxHashSet<_>>()
                                })
                                .contains(&child)
                    })
                    .then_some(old.node)
            })
            .collect()
    }

    fn indices(
        self,
        selection: Option<super::super::build::ScopeSelection<'_>>,
        adapters: &VirtualAdapters,
        settled: Option<&std::collections::BTreeMap<(u64, usize), u32>>,
        allow_disjoint: bool,
    ) -> PriorIndices {
        let mount = self.mount;
        let instance_key = |index: usize| mount.bundle.instances[index].identity.key(self.mode);
        let node_key =
            |index: usize| mount.bundle.nodes[index].identity_key(&mount.bundle, self.mode);
        // During a same-image update, an anonymous row site can only
        // survive in the same frame. Wait for the candidate before indexing
        // those sites. Controllers and container queries need their keys now.
        let add_node = |indices: &mut PriorIndices, index| {
            #[cfg(test)]
            PRIOR_NODE_INDEXES.with(|count| count.set(count.get() + 1));
            let node = &mount.bundle.nodes[index];
            if self.mode == ReconcileMode::Update && node.keyed_row && node.is_display_site() {
                // Dense rows share a single range, even for a whole retiring page.
                if let Some(last) = indices.pending_display.last_mut()
                    && last.end == index
                {
                    last.end += 1;
                } else {
                    indices.pending_display.push(index..index + 1);
                }
            } else {
                insert_unique(&mut indices.nodes, node_key(index), index);
            }
        };
        let mut indices = if let Some(selection) = selection {
            let scopes = if selection.entering.is_some() {
                &[][..]
            } else {
                selection.indices
            };
            let mut indices = PriorIndices {
                mode: self.mode,
                ..Default::default()
            };
            // When multiple scopes change together, duplicate handles on
            // non-sibling ancestor component calls can give distinct context
            // frames the same reload identity, letting one scope's descendant
            // survive inside another scope's newly opened branch.
            let has_duplicate_context_frame = if scopes.len() > 1 {
                let mut seen =
                    FxHashMap::with_capacity_and_hasher(selection.frames.len(), Default::default());
                selection.frames.iter().any(|&frame_index| {
                    let id = mount.bundle.instances[frame_index].identity.reload;
                    seen.insert(id, frame_index)
                        .is_some_and(|prior| prior != frame_index)
                })
            } else {
                false
            };
            let settled = settled.filter(|_| {
                allow_disjoint
                    && self.mode == ReconcileMode::Update
                    && !scopes.is_empty()
                    && !has_duplicate_context_frame
                    && mount.scratch.row_exits.is_empty()
            });
            let mut all_disjoint = settled.is_some();
            for &index in scopes {
                if settled.is_some_and(|map| is_disjoint_branch_scope(mount, index, map)) {
                    continue;
                }
                all_disjoint = false;
                let expansion = mount.scope_members(index);
                for index in expansion.frames {
                    #[cfg(test)]
                    PRIOR_FRAME_INDEXES.with(|count| count.set(count.get() + 1));
                    insert_unique(&mut indices.instances, instance_key(index), index);
                }
                for index in expansion.nodes {
                    add_node(&mut indices, index);
                }
            }
            indices.disjoint_branch_switch = all_disjoint;
            indices
        } else {
            #[cfg(test)]
            INDEX_BUILDS.with(|count| count.set(count.get() + 1));
            let mut indices = PriorIndices {
                mode: self.mode,
                ..Default::default()
            };
            for (i, _) in mount.bundle.instances.indexed() {
                if mount.bundle.parked_frames.contains(&i) {
                    continue;
                }
                #[cfg(test)]
                PRIOR_FRAME_INDEXES.with(|count| count.set(count.get() + 1));
                insert_unique(&mut indices.instances, instance_key(i), i);
            }
            for (i, node) in mount.bundle.nodes.indexed() {
                if mount.bundle.parked_frames.contains(&node.instance) {
                    continue;
                }
                add_node(&mut indices, i);
            }
            indices
        };
        if !indices.instances.is_empty() || !indices.nodes.is_empty() {
            for row in mount.revoked_virtual_rows(adapters) {
                for index in row.frames.clone() {
                    indices.instances.remove(&instance_key(index));
                }
                for index in row.nodes.clone() {
                    indices.nodes.remove(&node_key(index));
                }
            }
        }
        indices
    }
}

fn is_disjoint_branch_scope(
    mount: &MountedBundle,
    scope_index: usize,
    settled: &std::collections::BTreeMap<(u64, usize), u32>,
) -> bool {
    let scope = &mount.bundle.scopes[scope_index];
    let Some(&branch_ordinal) = scope.members.branches.first() else {
        return false;
    };
    let branch = mount.bundle.branches[branch_ordinal];
    if branch.scope != Some(scope_index)
        || branch.record != scope.record
        || branch.instance != scope.instance()
        || branch.parent != scope.parent
    {
        return false;
    }
    let key = branch.selection_key(mount);
    let Some(&incoming) = settled.get(&key) else {
        return false;
    };
    let owner_id = mount.bundle.instances[branch.instance].owner;
    let Some(owner) = mount.bundle.rom.owners.get(&owner_id) else {
        return false;
    };
    owner.has_disjoint_branch_arms(key.1, branch.selected, incoming)
}

impl PriorIndices {
    pub(super) fn has_no_nodes(&self) -> bool {
        self.nodes.is_empty() && self.pending_display.is_empty()
    }

    pub(super) fn has_no_instances(&self) -> bool {
        self.instances.is_empty()
    }

    pub(super) fn is_disjoint_branch_switch(&self) -> bool {
        self.disjoint_branch_switch
    }

    pub(super) fn node_index(&self, key: u64) -> Option<usize> {
        #[cfg(test)]
        PRIOR_NODE_PROBES.with(|count| count.set(count.get() + 1));
        let display = self.display_nodes.get().and_then(|nodes| nodes.get(&key));
        // A key present in both sets is as ambiguous as a duplicate in one.
        match (self.nodes.get(&key), display) {
            (Some(index), None) | (None, Some(index)) => *index,
            _ => None,
        }
    }
}

impl<'a> PriorState<'a> {
    // Early readers may request a canonical match before the candidate is
    // complete. Otherwise, index only rows whose frame can still survive.
    pub(super) fn index_display(&self, candidate: Option<&MountedBundle>) {
        if self.indices.pending_display.is_empty() {
            return;
        }
        self.indices.display_nodes.get_or_init(|| {
            let frames = candidate.map(|mount| {
                mount
                    .bundle
                    .instances
                    .iter()
                    .map(|f| f.identity.reload)
                    .collect::<FxHashSet<_>>()
            });
            let image = &self.mount().bundle;
            let mut nodes = FxHashMap::default();
            for index in self.indices.pending_display.iter().cloned().flatten() {
                let node = &image.nodes[index];
                if frames
                    .as_ref()
                    .is_none_or(|set| set.contains(&image.instances[node.instance].identity.reload))
                {
                    insert_unique(&mut nodes, node.reload_identity(image), index);
                }
            }
            nodes
        });
    }

    pub(in crate::runtime::mount) fn borrow(
        mount: &'a MountedBundle,
        indices: &Arc<PriorIndices>,
    ) -> Self {
        Self {
            ownership: PriorOwnershipSnapshot {
                mount,
                mode: indices.mode,
            },
            indices: Arc::clone(indices),
            retained_output: None,
            controller_outputs: None,
        }
    }

    pub(in crate::runtime::mount) fn capture(
        mount: &'a MountedBundle,
        reconcile: BundleReconcile<'a>,
        adapters: &VirtualAdapters,
    ) -> Self {
        Self::capture_with_settled(mount, reconcile, adapters, None)
    }

    pub(in crate::runtime::mount) fn capture_with_settled(
        mount: &'a MountedBundle,
        reconcile: BundleReconcile<'a>,
        adapters: &VirtualAdapters,
        settled: Option<&std::collections::BTreeMap<(u64, usize), u32>>,
    ) -> Self {
        let ownership = PriorOwnershipSnapshot {
            mount,
            mode: reconcile.mode,
        };
        Self {
            ownership,
            indices: Arc::new(ownership.indices(
                reconcile.scopes,
                adapters,
                settled,
                !reconcile.reset && !reconcile.force && reconcile.mode == ReconcileMode::Update,
            )),
            retained_output: reconcile.retained_output,
            controller_outputs: reconcile.controller_outputs,
        }
    }

    pub(super) fn ownership(&self) -> PriorOwnershipSnapshot<'a> {
        self.ownership
    }

    pub(in crate::runtime::mount) fn target(
        &self,
        next: &MountedBundle,
        target: WriteTarget,
    ) -> Option<WriteTarget> {
        Some(match target {
            WriteTarget::Extern(_) => target,
            WriteTarget::State {
                instance: usize::MAX,
                slot,
            } => {
                let &owner = next.bundle.rom.global_owners.get(&slot)?;
                let slot = self.global_slot(next, owner, slot)?;
                WriteTarget::State {
                    instance: usize::MAX,
                    slot,
                }
            }
            WriteTarget::State { instance, slot } => {
                let (instance, slot) = self.slots().component_slot(next, instance, slot)?;
                WriteTarget::State { instance, slot }
            }
            WriteTarget::Backing { instance, slot } => {
                let (instance, slot) = self.slots().backing_slot(next, instance, slot)?;
                WriteTarget::Backing { instance, slot }
            }
        })
    }

    pub(in crate::runtime::mount) fn component_value<'s>(
        &'s self,
        next: &MountedBundle,
        store: &'s DataStore,
        index: usize,
        slot: u16,
    ) -> Option<&'s super::super::UiValue> {
        let (index, slot) = self.slots().component_slot(next, index, slot)?;
        let target = WriteTarget::State {
            instance: index,
            slot,
        };
        if let Some(path) = self.mount().diagnostic_target_path(target) {
            return store.public_value(path);
        }
        self.mount().bundle.instances[index].values.get(&slot)
    }

    pub(in crate::runtime::mount) fn backing_value<'s>(
        &'s self,
        next: &MountedBundle,
        store: &'s DataStore,
        index: usize,
        slot: u16,
    ) -> Option<&'s super::super::UiValue> {
        let (prior, slot) = self.slots().backing_slot(next, index, slot)?;
        let target = WriteTarget::Backing {
            instance: prior,
            slot,
        };
        if let Some(path) = self.mount().diagnostic_target_path(target) {
            return store.public_value(path);
        }
        self.mount().bundle.instances[prior].parameters.get(&slot)
    }

    pub(in crate::runtime::mount) fn surviving_path(
        &self,
        next: &MountedBundle,
        target: WriteTarget,
    ) -> Option<crate::PathId> {
        let prior_target = match target {
            WriteTarget::Extern(path) => return Some(path),
            WriteTarget::State {
                instance: usize::MAX,
                slot,
            } => {
                let &owner = next.bundle.rom.global_owners.get(&slot)?;
                let prior = self.global_slot(next, owner, slot)?;
                WriteTarget::State {
                    instance: usize::MAX,
                    slot: prior,
                }
            }
            WriteTarget::State { instance, slot } => {
                let (prior, slot) = self.slots().component_slot(next, instance, slot)?;
                WriteTarget::State {
                    instance: prior,
                    slot,
                }
            }
            WriteTarget::Backing { instance, slot } => {
                let (prior, slot) = self.slots().backing_slot(next, instance, slot)?;
                WriteTarget::Backing {
                    instance: prior,
                    slot,
                }
            }
        };
        self.mount().diagnostic_target_path(prior_target)
    }

    pub(in crate::runtime::mount) fn global_slot(
        &self,
        next: &MountedBundle,
        owner: u16,
        slot: u16,
    ) -> Option<u16> {
        self.mount().bundle.global_slot(next, owner, slot)
    }

    fn slots(&self) -> PriorSlots<'_> {
        PriorSlots {
            image: &self.mount().bundle,
            indices: &self.indices,
        }
    }

    pub(in crate::runtime::mount) fn seed_globals(
        &self,
        next: &mut MountedBundle,
        store: &DataStore,
    ) {
        if next.bundle.program.same_image(&self.mount().bundle.program) {
            for &owner in &next.bundle.rom.globals {
                let owner = &next.bundle.rom.owners[&owner];
                let decl = &owner.records[0];
                if decl.tag == rom::COMPUTED {
                    for slot in owner.refs(decl).filter_map(|binding| binding.slot) {
                        if let Some(value) = self.mount().bundle.globals.get(&slot) {
                            next.bundle.globals.insert(slot, value.clone());
                        }
                    }
                }
            }
        }
        for (&slot, &owner) in &next.bundle.rom.global_owners {
            if let Some(prior) = self.global_slot(next, owner, slot) {
                let target = WriteTarget::State {
                    instance: usize::MAX,
                    slot: prior,
                };
                let value = match self.mount().diagnostic_target_path(target) {
                    Some(path) => store.public_value(path),
                    None => self.mount().bundle.globals.get(&prior),
                };
                if let Some(value) = value {
                    next.bundle.globals.insert(slot, value.clone());
                }
            }
        }
    }

    pub(in crate::runtime::mount) fn mount(&self) -> &MountedBundle {
        self.ownership.mount()
    }

    pub(in crate::runtime::mount) fn native_site(
        &self,
        image: &super::super::MountedImage,
        next: &super::super::Retained,
    ) -> Option<u64> {
        Some(match self.indices.mode {
            ReconcileMode::Update | ReconcileMode::Reload => next.reload_identity(image),
            ReconcileMode::Streaming => self
                .matched_node(image, next)?
                .reload_identity(&self.mount().bundle),
        })
    }

    // Container extents are read before the candidate is complete. The
    // @container directive precludes an anonymous display plan.
    pub(in crate::runtime::mount) fn node(&self, next: &super::super::Retained) -> Option<NodeId> {
        let id = next.eager_identity()?;
        let previous = self.lookup_node(id.key(self.indices.mode), next)?;
        previous.visible.then_some(previous.node)
    }

    pub(in crate::runtime::mount) fn node_in(
        &self,
        image: &super::super::MountedImage,
        next: &super::super::Retained,
    ) -> Option<NodeId> {
        let previous = self.matched_node(image, next)?;
        previous.visible.then_some(previous.node)
    }

    fn matched_node(
        &self,
        image: &super::super::MountedImage,
        next: &super::super::Retained,
    ) -> Option<&super::super::Retained> {
        // Materialize deferred display rows before any early lookup so eager
        // and lazy candidates observe the same set and cross-map ambiguity.
        if !self.indices.pending_display.is_empty() {
            self.index_display(None);
        }
        self.lookup_node(next.identity_key(image, self.indices.mode), next)
    }

    fn lookup_node(
        &self,
        key: u64,
        next: &super::super::Retained,
    ) -> Option<&super::super::Retained> {
        let index = self.indices.node_index(key)?;
        let previous = &self.mount().bundle.nodes[index];
        (previous.tag == next.tag && previous.secret == next.secret).then_some(previous)
    }
}

impl super::super::MountedImage {
    pub(in crate::runtime::mount) fn global_slot(
        &self,
        next: &MountedBundle,
        owner: u16,
        slot: u16,
    ) -> Option<u16> {
        #[cfg(test)]
        GLOBAL_PROBES.with(|count| count.set(count.get() + 1));
        let mount = self;
        let key = &next.bundle.rom.survivor_keys.get(&(owner, slot))?.key;
        if mount.program.same_image(&next.bundle.program) {
            return Some(slot);
        }
        let module = next.bundle.program.global_module(owner)?;
        let rom::GlobalTarget::Unique(old_owner, old_slot) =
            *mount.rom.global_targets.get(module)?.get(key)?
        else {
            return None;
        };
        if next.bundle.rom.global_targets.get(module)?.get(key)?
            != &rom::GlobalTarget::Unique(owner, slot)
        {
            return None;
        }
        compatible_slot(
            mount,
            &next.bundle.program,
            &next.bundle.rom,
            old_owner,
            owner,
            old_slot,
            slot,
        )
        .then_some(old_slot)
    }
}

/// Only image-local identity and type information is needed after the swap.
pub(in crate::runtime::mount) struct PriorSlots<'a> {
    pub(in crate::runtime::mount) image: &'a super::super::MountedImage,
    pub(in crate::runtime::mount) indices: &'a PriorIndices,
}

impl PriorSlots<'_> {
    fn slot(&self, next: &MountedBundle, owner: u16, slot: u16, old_owner: u16) -> Option<u16> {
        let (name, ty) = next.bundle.rom.survivor_keys.get(&(owner, slot))?.key;
        let &old_slot = self.image.rom.survivors.get(&(old_owner, name, ty))?;
        compatible_slot(
            self.image,
            &next.bundle.program,
            &next.bundle.rom,
            old_owner,
            owner,
            old_slot,
            slot,
        )
        .then_some(old_slot)
    }

    pub(in crate::runtime::mount) fn component_slot(
        &self,
        next: &MountedBundle,
        index: usize,
        slot: u16,
    ) -> Option<(usize, u16)> {
        let instance = &next.bundle.instances[index];
        let index = (*self
            .indices
            .instances
            .get(&instance.identity.key(self.indices.mode))?)?;
        let previous = &self.image.instances[index];
        Some((
            index,
            self.slot(next, instance.owner, slot, previous.owner)?,
        ))
    }

    pub(in crate::runtime::mount) fn backing_slot(
        &self,
        next: &MountedBundle,
        index: usize,
        slot: u16,
    ) -> Option<(usize, u16)> {
        let instance = &next.bundle.instances[index];
        let prior = (*self
            .indices
            .instances
            .get(&instance.identity.key(self.indices.mode))?)?;
        let previous = &self.image.instances[prior];
        let old_slot = compatible_backing(
            self.image,
            previous.owner,
            &next.bundle,
            instance.owner,
            slot,
        )?;
        previous.channels.get(&old_slot).filter(|channel| {
            channel.target
                == WriteTarget::Backing {
                    instance: prior,
                    slot: old_slot,
                }
        })?;
        Some((prior, old_slot))
    }
}

pub(super) fn unique_indices(values: impl Iterator<Item = u64>) -> FxHashMap<u64, Option<usize>> {
    let mut index = FxHashMap::default();
    for (ordinal, value) in values.enumerate() {
        insert_unique(&mut index, value, ordinal);
    }
    index
}

pub(super) fn insert_unique(index: &mut FxHashMap<u64, Option<usize>>, value: u64, ordinal: usize) {
    index
        .entry(value)
        .and_modify(|prior| *prior = None)
        .or_insert(Some(ordinal));
}
