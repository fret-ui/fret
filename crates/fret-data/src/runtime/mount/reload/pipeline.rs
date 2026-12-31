//! Shared staging, admission, and publication order for mounted trees.

use super::super::{
    AttachMode, BundleError, DataStore, GpuAdmissionBudget, MountedBundle, MountedImage, NodeId,
    RetireMode, UiTree,
    controls::StructureChanges,
    events::{self, EventSurvivors, PreparedEvents, PreservedRoutes},
    rom, tree_error,
};
use super::{PreparedReload, ReconcileAdmission, ReloadPlan, ThemeTopology};
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;
use std::collections::{BTreeMap, BTreeSet};

/// Each variant carries exactly the work left after successful admission.
pub(super) enum MountCommitEnvelope<'a> {
    Cold {
        surface: NodeId,
        events: Option<PreparedEvents>,
        row_active: Option<bool>,
    },
    Full {
        admitted: AdmittedImage<'a>,
        events: Option<PreparedEvents>,
        plan: &'a mut ReloadPlan,
        reset_focus: Vec<(fret_core::SeatId, NodeId)>,
        query_hosts: Vec<NodeId>,
        routes: Option<&'a PreservedRoutes>,
        prune_portals: bool,
    },
    Scoped {
        events: Option<PreparedEvents>,
        previous: Option<events::Scope>,
        prior_frames: &'a [Option<usize>],
        old_nodes: &'a [Option<usize>],
        old_frames: &'a [Option<usize>],
        nodes: &'a [usize],
        parents: &'a [NodeId],
        query_hosts: Vec<NodeId>,
        routes: &'a PreservedRoutes,
    },
    KeyedLoops(super::keyed_loop::KeyedLoopPlan),
    Presentation(
        super::super::presentation_reload::PresentationReload,
        Option<&'a super::VirtualAdapters>,
    ),
    Window(super::PreparedVirtualUpdate),
    Themes(super::ThemeUpdate),
    Projection,
}

pub(super) enum ControlUpdate<'a> {
    Full {
        previous: &'a mut MountedBundle,
        managed: &'a FxHashSet<NodeId>,
        exiting_portals: &'a FxHashSet<NodeId>,
        plan: &'a ReloadPlan,
    },
    Scoped {
        removed: &'a FxHashSet<NodeId>,
        closing: &'a [super::RowExit],
    },
}

/// Publication and settlement of all admitted updates.
/// Reap only old exits, before the new closing layers enter the removal queue.
pub(in crate::runtime::mount) struct MountCommitPipeline;
impl MountCommitPipeline {
    #[inline(never)]
    pub(in crate::runtime::mount) fn new_staging(
        tree: &UiTree,
        store: &DataStore,
        anchor: NodeId,
    ) -> Box<UiTree> {
        let mut staged = Box::new(UiTree::new());
        Self::stage_for_root(tree, store, anchor, &mut staged);
        staged
    }

    #[inline(never)]
    pub(in crate::runtime::mount) fn new_row_staging(
        tree: &UiTree,
        direction: fret_core::Direction,
    ) -> Box<UiTree> {
        let mut staged = Box::new(UiTree::new());
        staged.set_root_language(direction, tree.root_locale().map(SmolStr::new));
        staged
    }

    pub(in crate::runtime::mount) fn direction(
        tree: &UiTree,
        store: &DataStore,
        root: NodeId,
    ) -> fret_core::Direction {
        tree.layout_direction_for(
            root,
            store
                .locale_direction()
                .unwrap_or_else(|| tree.root_direction()),
        )
    }
    pub(in crate::runtime::mount) fn stage_for_root(
        tree: &UiTree,
        store: &DataStore,
        anchor: NodeId,
        staged: &mut UiTree,
    ) {
        staged.set_reduced_motion(tree.reduced_motion());
        staged.set_root_language(
            Self::direction(tree, store, anchor),
            store
                .catalog_locale()
                .or_else(|| tree.root_locale())
                .map(SmolStr::new),
        );
    }
    pub(in crate::runtime::mount) fn begin(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        mount.reap_exit_removals(tree, store);
    }
    pub(in crate::runtime::mount) fn publish_cold(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        let surface = mount.sandbox_presentation_surface(tree);
        if mount.host.sandbox_gpu_lease.is_none() {
            mount.prepare_sandbox_gpu(None, tree, store, surface, GpuAdmissionBudget::default())?;
        }
        let events = mount.prepare_events(tree, store)?;
        mount.update_choreography(tree, store, None)?;
        Self::begin(mount, tree, store);
        #[cfg(feature = "source")]
        if let Some((owner, record)) = mount.entry_source_key() {
            mount.bind_source(tree, mount.bundle.root, owner, record);
        }
        for index in 0..mount.bundle.nodes.len() {
            mount.attach_node(tree, store, index, AttachMode::Fresh);
        }
        Self::publish(
            mount,
            tree,
            store,
            MountCommitEnvelope::Cold {
                surface,
                events,
                row_active: None,
            },
        )
    }

    pub(in crate::runtime::mount) fn publish_row(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
        events: Option<PreparedEvents>,
        active: bool,
    ) -> Result<(), BundleError> {
        let surface = mount.sandbox_presentation_surface(tree);
        Self::begin(mount, tree, store);
        Self::publish(
            mount,
            tree,
            store,
            MountCommitEnvelope::Cold {
                surface,
                events,
                row_active: Some(active),
            },
        )
    }

    pub(super) fn bind(
        current: &mut MountedBundle,
        candidate: &mut MountedBundle,
        plan: &ReloadPlan,
        staging: &UiTree,
        tree: &mut UiTree,
        anchors: super::StagedAnchors,
    ) -> Result<FxHashMap<NodeId, NodeId>, BundleError> {
        let ids = candidate.bind_staged_nodes(current, plan, staging, tree, anchors)?;
        if plan.scoped.is_none() {
            current.transfer_survivors(candidate, plan, tree);
            if plan.mode.replaces_image() {
                candidate.rebind_virtual_geometry(|node| ids[&node]);
            }
        }
        Ok(ids)
    }

    pub(super) fn controls(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
        structure: StructureChanges,
        retiring: BTreeSet<NodeId>,
        update: ControlUpdate<'_>,
    ) {
        match update {
            ControlUpdate::Full {
                previous,
                managed,
                exiting_portals,
                plan,
            } => {
                mount.inherit_control_changes(previous, structure);
                mount.retire_nodes(
                    tree,
                    store,
                    previous
                        .bundle
                        .nodes
                        .iter()
                        .filter(|n| !managed.contains(&n.node))
                        .map(|n| {
                            (
                                n.node,
                                if exiting_portals.contains(&n.node) {
                                    RetireMode::BeginExit
                                } else {
                                    RetireMode::Remove
                                },
                            )
                        }),
                    &retiring,
                );
                #[cfg(feature = "source")]
                if let Some((owner, record)) = mount.entry_source_key() {
                    mount.bind_source(tree, mount.bundle.root, owner, record);
                }
                for (index, &prior) in plan.previous.iter().enumerate() {
                    let parent = mount.bundle.nodes[index]
                        .parent
                        .map_or(mount.bundle.root, |i| mount.bundle.nodes[i].node);
                    let before = prior.map(|old| {
                        previous.bundle.nodes[old]
                            .parent
                            .map_or(previous.bundle.root, |i| previous.bundle.nodes[i].node)
                    });
                    let mode =
                        AttachMode::reconcile(before, parent, plan.reopening.contains_key(&index));
                    mount.attach_node(tree, store, index, mode);
                }
            }
            ControlUpdate::Scoped { removed, closing } => {
                mount
                    .bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .structure
                    .merge(structure);
                let exiting: FxHashSet<_> = closing
                    .iter()
                    .flat_map(|exit| exit.nodes.iter().map(|node| node.node))
                    .collect();
                mount.retire_nodes(
                    tree,
                    store,
                    removed.iter().map(|&id| {
                        (
                            id,
                            if exiting.contains(&id) {
                                RetireMode::BeginExit
                            } else {
                                RetireMode::Remove
                            },
                        )
                    }),
                    &retiring,
                );
            }
        }
    }

    pub(super) fn restore_projections(
        current: &mut MountedBundle,
        candidate: &mut MountedBundle,
        tree: &UiTree,
        plan: &ReloadPlan,
        mut reopened_motion: BTreeMap<NodeId, Box<super::super::motion::Projection>>,
    ) {
        for (index, node) in candidate.bundle.nodes.iter_mut().enumerate() {
            node.restore_projection(
                tree,
                plan.previous[index].map(|prior| &mut current.bundle.nodes[prior]),
                plan.reopening.get(&index),
                plan.reset || plan.reset_sessions.contains(&node.node),
                reopened_motion.remove(&node.node),
            );
        }
    }

    pub(super) fn rebind_queries(
        candidate: &mut MountedBundle,
        tree: &mut UiTree,
        ids: &FxHashMap<NodeId, NodeId>,
        previous: &super::super::queries::Queries,
        faults: &mut super::super::style::LowerFaults,
        scoped_nodes: Option<&[usize]>,
    ) -> Result<Vec<NodeId>, BundleError> {
        let hosts = candidate
            .bundle
            .lifecycle
            .queries
            .rebind(|node| ids[&node], previous, tree)?;
        candidate
            .bundle
            .lifecycle
            .queries
            .publish_guard_faults(&candidate.bundle.nodes, faults);
        if let Some(nodes) = scoped_nodes {
            candidate
                .bundle
                .lifecycle
                .queries
                .rebase(|index| nodes[index]);
        }
        Ok(hosts)
    }

    pub(super) fn preserve_routes(
        tree: &UiTree,
        store: &DataStore,
        nodes: impl Iterator<Item = NodeId>,
    ) -> PreservedRoutes {
        let mut routes = PreservedRoutes::new();
        for node in nodes {
            if let Some(fingerprints) = store.bundle_route_fingerprints(tree.id(), node) {
                routes.insert(node, fingerprints);
            }
        }
        routes
    }

    pub(super) fn publish(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
        publication: MountCommitEnvelope<'_>,
    ) -> Result<(), BundleError> {
        use MountCommitEnvelope::*;
        let generation = mount.structure_generation();
        match publication {
            Cold {
                events,
                surface,
                row_active,
            } => {
                mount.activate_events(tree, store, events, None, false, None);
                mount.publish_sandbox_gpu(store, surface);
                mount.bind_invalidation(tree, store);
                if row_active.is_none() {
                    mount.publish_scroll_progress(tree, store)?;
                }
                if row_active != Some(false) {
                    mount.observe_focus_requests(tree, store);
                }
                mount.publish_motion_faults(store);
                // A new mount has no prior subscriptions or staged requests.
                return Ok(());
            }
            Full {
                admitted,
                events,
                plan,
                routes,
                reset_focus,
                query_hosts,
                prune_portals,
            } => {
                let surface = mount.sandbox_presentation_surface(tree);
                let previous = admitted.install(mount);
                mount.host.staged_virtual.dirty = false;
                mount.publish_sandbox_gpu(store, surface);
                if prune_portals {
                    tree.retain_declarative_portals(mount.bundle.root, |id| {
                        mount.node_index(id).is_some_and(|index| {
                            mount.bundle.nodes[index]
                                .features
                                .has(super::super::dirty::Features::PORTAL)
                        })
                    });
                }
                mount.refresh_values(tree, store)?;
                let replacement = plan.mode.replaces_image();
                mount.update_choreography_with(
                    tree,
                    store,
                    Some((previous, replacement)),
                    replacement.then(|| std::mem::take(&mut plan.choreography)),
                )?;
                mount.start_closing_rows(previous, std::mem::take(&mut plan.closing), tree, store);
                mount.activate_events(
                    tree,
                    store,
                    events,
                    EventSurvivors::reload(previous, &plan.indices),
                    plan.reset,
                    routes,
                );
                if plan.window_nodes.is_none() {
                    if plan.mode == super::ReconcileMode::Streaming {
                        mount.publish_streaming_nodes(tree, store, &plan.previous)?;
                    } else {
                        mount.publish_nodes(tree, store)?;
                    }
                    mount.bundle.lifecycle.queries.record_projected_layout(tree);
                }
                // Portals sample ancestor endpoints and queries bind to their published hosts.
                let rebind = plan.window_nodes.is_none()
                    || !mount.bundle.lifecycle.structure.portal_sites.is_empty()
                    || !mount.bundle.lifecycle.structure.focus_sites.is_empty()
                    || mount.bundle.lifecycle.queries.has_subscribers();
                if let Some(nodes) = plan.window_nodes.take() {
                    mount.bind_invalidation(tree, store);
                    if let Some(dirty) = &mut mount.bundle.lifecycle.invalidation {
                        for index in nodes {
                            dirty.mark_node(index);
                        }
                    }
                    mount.refresh_dirty(tree, store)?;
                }
                if plan.mode.replaces_image() {
                    mount.publish_virtual_extents(tree)?;
                } else {
                    mount.refresh_virtual_geometry(tree, store)?;
                }
                mount.publish_shortcuts(tree, std::mem::take(&mut plan.shortcuts));
                mount.install_focus_scopes(tree, store);
                mount.refresh_portals(tree, store)?;
                mount
                    .bundle
                    .lifecycle
                    .queries
                    .publish_rebound(tree, query_hosts)?;
                if let Some(scope) = previous.lifecycle.events.event_scope.take() {
                    scope.retire(tree, store);
                }
                if rebind {
                    mount.bind_invalidation(tree, store);
                }
                mount.recover_sessions(tree, plan, reset_focus);
                mount.publish_scroll_progress(tree, store)?;
                Self::finish(mount, tree, store);
            }
            Scoped {
                previous,
                prior_frames,
                events,
                routes,
                nodes,
                old_nodes,
                old_frames,
                parents,
                query_hosts,
            } => {
                mount.bundle.structure_generation = generation.wrapping_add(1);
                mount.link_structure()?;
                if events.is_none() {
                    for &index in nodes {
                        mount.install_node_write_bindings(tree, index);
                    }
                } else {
                    let prior = previous
                        .as_ref()
                        .map(|scope| EventSurvivors::same_image(scope, prior_frames));
                    mount.activate_events(tree, store, events, prior, false, Some(routes));
                }
                if let Some(scope) = previous {
                    scope.retire(tree, store);
                }
                let pending = mount.bundle.lifecycle.invalidation.take();
                mount.bind_invalidation(tree, store);
                let dirty = mount
                    .bundle
                    .lifecycle
                    .invalidation
                    .as_mut()
                    .ok_or(rom::INVALID)?;
                if let Some(pending) = pending {
                    dirty.inherit_scope_work(
                        store,
                        pending,
                        |index| old_nodes[index],
                        |index| old_frames[index],
                    );
                }
                for &index in nodes {
                    dirty.mark_node(index);
                }
                mount.flush_projection(tree, store)?;
                mount
                    .bundle
                    .lifecycle
                    .queries
                    .publish_rebound(tree, query_hosts)?;
                if !mount
                    .bundle
                    .lifecycle
                    .structure
                    .focus_policy_sites
                    .is_empty()
                {
                    let ancestors: FxHashSet<_> = parents
                        .iter()
                        .copied()
                        .flat_map(|parent| {
                            std::iter::successors(Some(parent), |&id| tree.parent(id))
                        })
                        .collect();
                    mount.refresh_focus_policies(
                        tree,
                        store,
                        |node| ancestors.contains(&node),
                        &Default::default(),
                    );
                }
                Self::finish(mount, tree, store);
            }
            KeyedLoops(plan) => {
                mount.commit_keyed(plan, tree, store)?;
                Self::finish(mount, tree, store);
            }
            Presentation(plan, adapters) => {
                mount.release_preview_paint(tree);
                mount.publish_presentation_reload(plan, tree, store)?;
                // Inactive providers are outside presentation compatibility checks.
                if let Some(adapters) = adapters {
                    mount.host.virtual_adapters.copy_from(adapters);
                    mount.host.staged_virtual.dirty = false;
                }
            }
            Window(plan) => mount.publish_virtual_update(tree, store, plan)?,
            Themes(plan) => mount.publish_theme_update(tree, store, plan)?,
            Projection => mount.flush_admitted(tree, store)?,
        }
        // Full images own admitted leases. Windows publish before recycling rows.
        // Only in-place updates can still have unpublished inactive providers.
        if mount.host.staged_virtual.dirty {
            mount.publish_staged_adapters()?;
        }
        mount.scratch.children_dirty = false;
        mount.sync_after_structural_update(tree, store, generation);
        Ok(())
    }

    fn finish(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore) {
        mount.observe_focus_requests(tree, store);
        mount.publish_motion_faults(store);
    }
}

pub(super) struct AdmittedImage<'a> {
    image: &'a mut Box<MountedImage>,
    inputs: &'a mut super::super::MountInputs,
    environment: Option<crate::SurfaceEnvironment>,
    gpu_lease: Option<super::super::MountRegistration>,
    mods: &'a mut Vec<super::super::ModLayer>,
    adapters: &'a mut super::VirtualAdapters,
    closing_layers: &'a [NodeId],
    presence_changes: &'a [NodeId],
    computed_readbacks: &'a [u16],
    computed_faults: &'a mut FxHashMap<u16, crate::runtime::vm::VmFault>,
    branch_probe: &'a mut super::super::ports::BranchProbe,
    scoped_tree: Option<super::ScopeScratch>,
}

impl<'a> AdmittedImage<'a> {
    pub(super) fn from_staging(staged: &'a mut MountedBundle) -> Self {
        Self {
            image: &mut staged.bundle,
            inputs: &mut staged.host.inputs,
            environment: staged.host.environment,
            gpu_lease: staged.host.sandbox_gpu_lease.take(),
            mods: &mut staged.host.mods,
            adapters: &mut staged.host.virtual_adapters,
            closing_layers: &staged.scratch.closing_layers,
            presence_changes: &staged.scratch.presence_changes,
            computed_readbacks: &staged.scratch.computed_readbacks_dirty,
            computed_faults: &mut staged.scratch.computed_faults,
            branch_probe: &mut staged.scratch.branch_probe,
            scoped_tree: staged.scratch.scoped_tree.take(),
        }
    }

    fn install(self, mount: &mut MountedBundle) -> &'a mut MountedImage {
        use std::mem::swap;
        let Self {
            image,
            inputs,
            environment,
            gpu_lease,
            mods,
            adapters,
            closing_layers,
            presence_changes,
            computed_readbacks,
            computed_faults,
            branch_probe,
            scoped_tree,
        } = self;
        swap(&mut mount.bundle, image);
        swap(&mut mount.host.inputs, inputs);
        mount.host.environment = environment;
        if mount.host.sandbox_gpu_lease.is_none() {
            mount.host.sandbox_gpu_lease = gpu_lease;
        }
        swap(&mut mount.host.mods, mods);
        mount
            .host
            .mod_frame_usage
            .resize(mount.host.mods.len(), Default::default());
        swap(&mut mount.host.virtual_adapters, adapters);
        let scratch = &mut mount.scratch;
        scratch.staged_text_hashes.clear();
        scratch.closing_layers.clear();
        scratch.closing_layers.extend_from_slice(closing_layers);
        scratch.presence_changes.extend_from_slice(presence_changes);
        scratch.computed_readbacks_dirty.clear();
        scratch
            .computed_readbacks_dirty
            .extend_from_slice(computed_readbacks);
        scratch.computed_faults.clear();
        scratch.computed_faults.extend(computed_faults.drain());
        swap(&mut scratch.branch_probe, branch_probe);
        scratch.scoped_tree = scoped_tree;
        scratch.last_flush_nodes = 0;
        scratch.token_readbacks.reset();
        image
    }
}

impl ReloadPlan {
    pub(super) fn retained(&self, current: &MountedBundle, index: usize) -> Option<NodeId> {
        self.previous[index]
            .map(|prior| current.bundle.nodes[prior].node)
            .or_else(|| self.reopening.get(&index).map(|exit| exit.node))
    }
}

impl PreparedReload {
    pub(crate) fn theme_scope_additions(&self) -> usize {
        self.plan.scope_additions
    }

    pub(crate) fn retiring_theme_anchors<'a>(
        &'a self,
        topology: &'a ThemeTopology,
        tree: &'a UiTree,
        order: usize,
    ) -> impl Iterator<Item = NodeId> + 'a {
        self.plan.retiring_nodes.iter().copied().chain(
            self.plan
                .retiring_scopes
                .iter()
                .copied()
                .filter(move |&node| !topology.is_exiting(tree, node, order)),
        )
    }

    pub(crate) fn record_theme_topology(
        &self,
        current: &MountedBundle,
        tree: &UiTree,
        topology: &mut ThemeTopology,
        order: usize,
    ) {
        topology.reopened.extend(&self.plan.reversing_exits);
        // Pre-releasing a synchronous portal can start descendant exits before
        // any mount installs its scopes, including the mount that closes it.
        for &root in &self.plan.immediate_layer_closes {
            for child in tree.child_layers_starting_exit(root) {
                topology.record_exit(child, 0);
            }
        }
        // A parent mount can start an exit before its child mounts install scopes.
        // Within one mount, scope installation precedes exit projection.
        for node in self
            .plan
            .closing
            .iter()
            .map(|exit| exit.root)
            .chain(self.plan.entering_exits.iter().copied())
        {
            topology.record_exit(node, order + 1);
            for child in tree.child_layers_starting_exit(node) {
                topology.record_exit(child, order + 1);
            }
        }
        let Some(candidate) = self.candidate() else {
            return;
        };
        let mut real_ancestors = Vec::with_capacity(candidate.bundle.nodes.len());
        for (index, node) in candidate.bundle.nodes.indexed() {
            // New nodes have no snapshot of their own. Follow the final parentage
            // through them to the first real ancestor, including the mount root.
            let parent = node.parent.map_or_else(
                || {
                    self.plan
                        .scoped
                        .as_ref()
                        .map_or(current.bundle.root, |scoped| scoped.parent(current, index))
                },
                |parent| real_ancestors[parent],
            );
            let prior = self.plan.previous[index].map(|prior| &current.bundle.nodes[prior]);
            let live = self.plan.retained(current, index);
            if let Some(live) = live.filter(|&live| tree.parent(live) != Some(parent)) {
                topology.parents.insert(live, parent);
            }
            let ancestor = live.unwrap_or(parent);
            real_ancestors.push(ancestor);
            if node.theme_scope.is_some()
                && !(self.plan.same_schemas && prior.is_some_and(|old| old.theme_scope.is_some()))
            {
                topology.record_anchor(ancestor, order);
            }
        }
    }

    pub(crate) fn reverse_exits(&mut self, current: &mut MountedBundle, tree: &mut UiTree) {
        self.plan.reverse_exits(current, tree);
    }

    pub(crate) fn admit_overlays(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        use crate::store::OverlayRelease;
        self.plan_portal_closes(current, tree, store);
        self.plan.released_openings = self
            .plan
            .immediate_layer_closes
            .iter()
            .flat_map(|&root| tree.layers_released_on_retire(root))
            .collect();
        let openings = self.new_overlays(current, tree, false);
        if openings != 0
            || !self.plan.removed_openings.is_empty()
            || !self.plan.released_openings.is_empty()
        {
            // Reserve only the roots that drive the closure. A descendant can be
            // released by that operation without initiating a second retirement.
            store
                .admit_overlay_changes(tree, current.bundle.root, openings, |node| {
                    if self.plan.removed_openings.contains(&node) {
                        Some(OverlayRelease::Remove)
                    } else {
                        self.plan
                            .immediate_layer_closes
                            .contains(&node)
                            .then_some(OverlayRelease::Close)
                    }
                })
                .map_err(super::super::sandbox_interaction_error)?;
        }
        Ok(())
    }

    pub(super) fn plan_portal_closes(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) {
        let super::ReloadPayload::Staged { candidate, staging } = &mut self.payload else {
            return;
        };
        for &index in &candidate.bundle.lifecycle.structure.portal_sites {
            let Some(prior) = self.plan.previous[index] else {
                continue;
            };
            let node = current.bundle.nodes[prior].node;
            if tree.opening_id(node).is_none()
                || current.foreign_portal_opening(node, tree)
                || tree.is_exiting_snapshot(node)
            {
                continue;
            }
            let hidden = !candidate.bundle.nodes[index].visible;
            let closed = staging.tree_mut().ok().is_some_and(|staging| {
                candidate.portal_bool(index, "open", staging, store) == Some(false)
            });
            // A live busy modal may need to outlast an exiting child. Its
            // presence can only be settled after child exits are installed.
            if hidden || (closed && !current.is_open_modal_barrier(tree, node)) {
                if tree.can_retain_exit(node) {
                    self.plan.entering_exits.push(node);
                } else {
                    self.plan.immediate_layer_closes.push(node);
                }
            }
        }
    }

    pub(super) fn new_overlays(
        &self,
        current: &MountedBundle,
        tree: &UiTree,
        rebind: bool,
    ) -> usize {
        let super::ReloadPayload::Staged { candidate, staging } = &self.payload else {
            return 0;
        };
        candidate
            .bundle
            .lifecycle
            .structure
            .portal_sites
            .iter()
            .filter(|&&index| {
                staging
                    .layer_surface(candidate.bundle.nodes[index].node)
                    .is_some()
                    && (rebind || {
                        let prior = self.plan.retained(current, index);
                        prior.is_none_or(|node| {
                            tree.layer_surface(node).is_none()
                                || self.plan.removed_openings.contains(&node)
                                || self.plan.released_openings.contains(&node)
                        })
                    })
            })
            .count()
    }

    pub(super) fn admit_retained_boundaries(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let super::ReloadPayload::Staged { candidate, staging } = &mut self.payload else {
            return Ok(());
        };
        let plan = &self.plan;
        let staging = staging.tree_mut()?;
        let retained = |index| plan.retained(current, index);
        if candidate.bundle.lifecycle.queries.has_subscribers() {
            let mut routes = Vec::with_capacity(candidate.bundle.nodes.len());
            for (index, node) in candidate.bundle.nodes.indexed() {
                let retains_boundary = retained(index).is_some_and(|live| {
                    tree.layers().is_layer_root(live) && !plan.unregistering_layers.contains(&live)
                });
                let route = if retains_boundary || staging.layers().is_layer_root(node.node) {
                    Some(node.node)
                } else {
                    node.parent.and_then(|parent| routes[parent])
                };
                routes.push(route);
            }
            let frozen_contents = |staged| {
                candidate
                    .node_index(staged)
                    .and_then(retained)
                    .is_some_and(|live| {
                        (tree.is_exiting_snapshot(live)
                            || crate::store::in_closing_layer(tree, live, &plan.closing_layers))
                            && tree.style(live).is_some_and(|style| {
                                style.display == fret_core::layout::Display::Contents
                            })
                    })
            };
            candidate.bundle.lifecycle.queries.admit_rebind(
                |index| candidate.bundle.nodes[index].node,
                |node| candidate.node_index(node).and_then(|index| routes[index]),
                frozen_contents,
            )?;
        }
        if !candidate.bundle.lifecycle.structure.portal_sites.is_empty() {
            use super::super::portal_binding::PortalScope;

            let releases = |node| {
                plan.removed_openings.contains(&node) || plan.released_openings.contains(&node)
            };
            let keeps_host_opening = |node| current.foreign_portal_opening(node, tree);
            let root = PortalScope {
                mount: if candidate.bundle.sandbox.is_some() {
                    Some(current.bundle.root)
                } else {
                    tree.interaction_mount_owner(current.bundle.root)
                },
                command: tree.command_scope_owner(current.bundle.root),
                surface: tree.interaction_root(current.bundle.root),
            };
            let mut scopes = Vec::with_capacity(candidate.bundle.nodes.len());
            for (index, node) in candidate.bundle.nodes.indexed() {
                let mut scope = node.parent.map_or(root, |parent| scopes[parent]);
                if let Some(live) = retained(index) {
                    if tree
                        .scope_tree()
                        .scope_for(live, fret_core::ScopeKind::Mount)
                        .is_some()
                    {
                        scope.mount = Some(live);
                    }
                    if tree.command_scope_owner(live) == Some(live) {
                        scope.command = Some(live);
                    }
                    if !releases(live)
                        && keeps_host_opening(live)
                        && let Some(surface) = tree.layer_surface(live)
                    {
                        scope.surface = surface;
                    }
                }
                scopes.push(scope);
            }
            candidate.admit_portal_rebind(
                staging,
                store,
                |index| scopes[index],
                |index| {
                    retained(index).is_some_and(|live| !releases(live) && keeps_host_opening(live))
                },
            )?;
            tree.check_rebound_layer_placements(
                staging,
                std::iter::once((candidate.bundle.root, current.bundle.root)).chain(
                    candidate
                        .bundle
                        .nodes
                        .indexed()
                        .filter_map(|(index, node)| Some((node.node, retained(index)?))),
                ),
                releases,
                |node| plan.unregistering_layers.contains(&node),
                keeps_host_opening,
            )
            .map_err(tree_error)?;
        }
        Ok(())
    }
}

impl PreparedReload {
    pub(crate) fn closing_layers(&self) -> &[NodeId] {
        &self.plan.closing_layers
    }
}

impl MountedBundle {
    pub(crate) fn admit_mount_reconciliation(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: &mut PreparedReload,
        admission: ReconcileAdmission,
    ) -> Result<(), BundleError> {
        // The row window accounts for the enclosing interaction mount's overlays.
        if admission == ReconcileAdmission::Standalone {
            prepared.admit_overlays(self, tree, store)?;
        }
        self.admit_reconciliation(tree, store, prepared)?;
        let additions = prepared.theme_scope_additions();
        if additions != 0 {
            let mut topology = ThemeTopology::default();
            prepared.record_theme_topology(self, tree, &mut topology, 0);
            topology.validate(tree)?;
            let retiring: BTreeSet<_> = prepared
                .retiring_theme_anchors(&topology, tree, 0)
                .collect();
            if !tree.reserve_theme_scope_replacement(additions, |node| retiring.contains(&node)) {
                return Err(super::super::theme_scope_quota());
            }
        }
        Ok(())
    }

    pub(crate) fn admit_reconciliation(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: &mut PreparedReload,
    ) -> Result<(), BundleError> {
        if prepared.candidate().is_none() {
            return Ok(());
        }
        let openings = prepared.new_overlays(self, tree, false);
        if prepared.plan.scoped.is_none() {
            prepared.admit_retained_boundaries(self, tree, store)?;
        }
        let PreparedReload {
            payload: super::ReloadPayload::Staged { candidate, staging },
            plan,
            events,
            ..
        } = prepared
        else {
            return Ok(());
        };
        if let Some(scoped) = &plan.scoped {
            *events = scoped.prepare_events(self, candidate, tree, store)?;
            return Ok(());
        }
        let retained = |index| plan.retained(self, index);
        let parents: Vec<_> = candidate
            .bundle
            .nodes
            .indexed()
            .map(|(index, node)| (retained(index), node.parent))
            .collect();
        tree.check_mount_reparenting(self.bundle.root, &parents, |node| {
            plan.unregistering_layers.contains(&node)
        })
        .map_err(tree_error)?;
        candidate.check_mount_nodes(candidate.bundle.nodes.live_len())?;
        candidate.check_mount_frames(candidate.bundle.instances.len())?;
        for window in candidate.bundle.virtual_windows.values().flatten() {
            super::super::MountLimitResource::VirtualCapacity
                .check(window.budget.cells, candidate.max_mount_nodes())?;
        }
        candidate.check_sandbox_expansion()?;
        candidate.bundle.sandbox_gpu = candidate.preflight_sandbox_gpu()?;
        candidate.check_sandbox_scope_replacement(tree, self.bundle.root, openings, |node| {
            plan.removed_openings.contains(&node) || plan.released_openings.contains(&node)
        })?;
        let staging = staging.tree_mut()?;
        if plan.mode.replaces_image() {
            candidate.prepare_virtual_reload(staging, tree, store, retained)?;
        }
        let shortcuts = candidate.prepare_shortcuts(staging, store)?;
        plan.choreography = candidate.admit_choreography(
            self,
            (tree, staging),
            store,
            (
                plan.mode.replaces_image(),
                (plan.mode == super::ReconcileMode::Streaming).then_some(&plan.indices.instances),
            ),
            (retained, |node| {
                plan.closing
                    .iter()
                    .any(|exit| exit.nodes.iter().any(|exiting| exiting.node == node))
                    || plan.exit_removals.contains(&node)
            }),
        )?;
        plan.shortcuts = shortcuts;
        *events = candidate.prepare_events(tree, store)?;
        candidate.bundle.sandbox_surface = self.bundle.sandbox_surface;
        if candidate.bundle.sandbox.is_some() {
            let retained = if !plan.closing.is_empty()
                || !plan.closing_layers.is_empty()
                || !plan.exit_removals.is_empty()
            {
                self.sandbox_gpu_budget()
            } else if self.scratch.row_exits.iter().any(|exit| {
                !plan.reopened_roots.contains(&exit.root)
                    && !plan.retiring_roots.contains(&exit.root)
                    && exit.is_running(tree, store, (self.host.tree, self.bundle.root))
            }) || self.has_portal_exit(tree)
                || !self.scratch.exit_removals.is_empty()
                || !self.bundle.lifecycle.tables.frozen_bindings.is_empty()
            {
                self.bundle.sandbox_retained_gpu
            } else {
                Default::default()
            };
            candidate.prepare_sandbox_gpu(
                Some(self),
                tree,
                store,
                self.sandbox_presentation_surface(tree),
                retained,
            )?;
        }
        Ok(())
    }
}
