//! Cold candidate admission and retained survivor reconciliation.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::patch::{AdmittedWindow, VirtualAdmission};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    BundleError, BundleMountOptions, DataStore, FretBundle, Instance, MountedBundle, NodeId,
    UiTree, UiValue, VirtualAdapterSnapshot, VirtualAdapters, WriteTarget,
    build::{ScopeSelection, VirtualRow, VirtualWindow, site_identity, virtual_row_identity},
    rom, tree_error,
    virtual_window::{
        AdmittedItems, EditPin, EditPins, ReadingView, WindowGeometry, WindowTracks, admit_window,
        occupant_value,
    },
};

mod scoped;
pub(super) use scoped::ScopeScratch;

/// Common publication order for cold, full and scoped structural updates.
/// Reap only old exits, before the new closing layers enter the removal queue.
pub(super) struct MountCommitPipeline;
impl MountCommitPipeline {
    pub(super) fn direction(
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
    pub(super) fn stage_for_root(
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
    pub(super) fn begin(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore) {
        mount.reap_exit_removals(tree, store);
    }
    fn has_host_children(mount: &MountedBundle, tree: &UiTree, node: NodeId) -> bool {
        mount
            .node_index(node)
            .is_some_and(|i| mount.nodes[i].host_container)
            && tree.children(node).iter().any(|&child| {
                mount.node_index(child).is_none()
                    && !mount.exit_removals.contains(&child)
                    && !mount.row_exits.iter().any(|exit| exit.root == child)
            })
    }
    pub(super) fn structure(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        indices: impl IntoIterator<Item = usize>,
    ) {
        for index in indices {
            mount.sync_theme_parent(index, tree);
        }
        let mut drag = std::mem::take(&mut mount.drag);
        drag.retain(|&node, config| {
            if mount.node_index(node).is_some() {
                return true;
            }
            crate::patch::configuration::DragConfig::default().apply(
                tree,
                node,
                config,
                Arc::downgrade(&mount.lifetime),
            );
            false
        });
        mount.drag = drag;
    }
    pub(super) fn finish(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore) {
        mount.observe_focus_requests(tree, store);
        mount.publish_motion_faults(store);
    }
}

fn reads_lexical_direction(
    bundle: &FretBundle,
    frame: &Instance,
    crosses_boundary: impl Fn(Option<usize>) -> bool,
) -> bool {
    frame
        .actuals
        .iter()
        .map(|actual| (actual.theme_parent, actual.binding))
        .chain(frame.live_bindings.iter().map(|live| {
            let (_, anchor, binding) = live.input(None);
            (anchor, binding)
        }))
        .any(|(anchor, binding)| {
            crosses_boundary(anchor)
                && bundle.dag(binding.dag).is_some_and(|dag| {
                    dag.sources().any(|source| {
                        source.opcode == fret_loader::OP_LOAD_TOKEN
                            && source.a == 0
                            && matches!(source.b, 4 | 5 | 8)
                    })
                })
        })
}

#[derive(Default)]
struct ReloadPlan {
    scoped: Option<scoped::ScopedPlan>,
    scope_parents: SmallVec<[NodeId; 4]>,
    // New-node ordinal to previous-node ordinal.
    previous: Vec<Option<usize>>,
    next_by_old: FxHashMap<usize, usize>,
    indices: Arc<PriorIndices>,
    retiring_roots: Vec<NodeId>,
    retiring_scopes: BTreeSet<NodeId>,
    scope_additions: usize,
    retiring_nodes: BTreeSet<NodeId>,
    reversing_exits: SmallVec<[NodeId; 4]>,
    entering_exits: SmallVec<[NodeId; 4]>,
    closing_layers: SmallVec<[NodeId; 4]>,
    immediate_layer_closes: SmallVec<[NodeId; 4]>,
    unregistering_layers: BTreeSet<NodeId>,
    removed_openings: SmallVec<[NodeId; 4]>,
    released_openings: SmallVec<[NodeId; 4]>,
    exit_removals: Vec<NodeId>,
    closing: Vec<RowExit>,
    reopening: BTreeMap<usize, ExitingNode>,
    reopened_roots: BTreeSet<NodeId>,
    same_schemas: bool,
    replacement: bool,
    reset: bool,
    reset_sessions: BTreeSet<NodeId>,
    rebind_parts: BTreeSet<NodeId>,
    window_nodes: Option<Vec<usize>>,
    shortcuts: Vec<fret_core::input::KeyBinding>,
    choreography: super::choreography::PreparedChoreography,
}

pub(crate) type RetainedOutput<'a> = dyn Fn(NodeId, &str) -> Option<UiValue> + 'a;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReconcileAdmission {
    #[default]
    Standalone,
    Deferred,
    RowWindow,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct BundleReconcile<'a> {
    pub(crate) replacement: bool,
    pub(crate) reset: bool,
    pub(crate) force: bool,
    pub(crate) inherited_themes: Option<&'a [u64]>,
    pub(crate) dormant_children: Option<&'a FxHashSet<u64>>,
    pub(crate) retained_output: Option<&'a RetainedOutput<'a>>,
    pub(crate) controller_outputs: Option<&'a super::ControllerOutputs>,
    pub(crate) admission: ReconcileAdmission,
    pub(crate) restricted_interaction: bool,
    pub(crate) edit_pins: Option<&'a EditPins>,
    pub(crate) window_only: bool,
    pub(crate) prior_tree: Option<&'a UiTree>,
    pub(crate) scopes: Option<super::build::ScopeSelection<'a>>,
}

pub(crate) struct PreparedReload {
    candidate: MountedBundle,
    staging: scoped::Staging,
    plan: ReloadPlan,
    events: Option<super::events::PreparedEvents>,
    anchors: std::sync::Mutex<BTreeMap<NodeId, Arc<std::sync::OnceLock<NodeId>>>>,
}

#[derive(Default)]
pub(crate) struct ThemeTopology {
    parents: BTreeMap<NodeId, NodeId>,
    reopened: BTreeSet<NodeId>,
    entering: BTreeMap<NodeId, usize>,
    anchors: Vec<(NodeId, usize)>,
}

impl ThemeTopology {
    pub(crate) fn record_anchor(&mut self, parent: NodeId, order: usize) {
        self.anchors.push((parent, order));
    }

    fn record_exit(&mut self, node: NodeId, before: usize) {
        self.entering
            .entry(node)
            .and_modify(|prior| *prior = (*prior).min(before))
            .or_insert(before);
    }

    fn is_exiting(&self, tree: &UiTree, node: NodeId, order: usize) -> bool {
        std::iter::successors(Some(node), |&node| {
            self.parents
                .get(&node)
                .copied()
                .or_else(|| tree.parent(node))
        })
        .any(|node| {
            tree.is_exit_snapshot_root(node) && !self.reopened.contains(&node)
                || self.entering.get(&node).is_some_and(|&exit| exit <= order)
        })
    }

    pub(crate) fn validate(&self, tree: &UiTree) -> Result<(), BundleError> {
        if self
            .anchors
            .iter()
            .any(|&(node, order)| self.is_exiting(tree, node, order))
        {
            return Err(super::mount_error(
                "E310",
                "theme anchor is inside an exiting snapshot",
            ));
        }
        Ok(())
    }
}

pub(crate) enum PreparedBundleUpdate {
    Structure(Box<PreparedReload>),
    Presentation(super::presentation_reload::PresentationReload),
    Window(Box<PreparedVirtualUpdate>),
    Themes(ThemeUpdate),
}

pub(crate) struct ThemeUpdate {
    names: SmallVec<[u64; 4]>,
    changed: SmallVec<[super::pools::Address; 8]>,
}

impl PreparedBundleUpdate {
    pub(crate) fn structure(&self) -> Option<&PreparedReload> {
        match self {
            Self::Structure(plan) => Some(plan),
            Self::Presentation(_) | Self::Window(_) | Self::Themes(_) => None,
        }
    }
}

pub(crate) struct PreparedVirtualUpdate {
    adapters: VirtualAdapters,
    id: SmolStr,
    plan: VirtualUpdate,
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
        let mut real_ancestors = Vec::with_capacity(self.candidate.nodes.len());
        for (index, node) in self.candidate.nodes.iter().enumerate() {
            // New nodes have no snapshot of their own. Follow the final parentage
            // through them to the first real ancestor, including the mount root.
            let parent = node.parent.map_or_else(
                || {
                    self.plan
                        .scoped
                        .as_ref()
                        .map_or(current.root, |scoped| scoped.parent(current, index))
                },
                |parent| real_ancestors[parent],
            );
            let prior = self.plan.previous[index].map(|prior| &current.nodes[prior]);
            let live = prior
                .map(|prior| prior.node)
                .or_else(|| self.plan.reopening.get(&index).map(|exit| exit.node));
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
                .admit_overlay_changes(tree, current.root, openings, |node| {
                    if self.plan.removed_openings.contains(&node) {
                        Some(OverlayRelease::Remove)
                    } else {
                        self.plan
                            .immediate_layer_closes
                            .contains(&node)
                            .then_some(OverlayRelease::Close)
                    }
                })
                .map_err(super::sandbox_interaction_error)?;
        }
        Ok(())
    }

    fn plan_portal_closes(&mut self, current: &MountedBundle, tree: &UiTree, store: &DataStore) {
        for &index in &self.candidate.portal_sites {
            let Some(prior) = self.plan.previous[index] else {
                continue;
            };
            let node = current.nodes[prior].node;
            if tree.opening_id(node).is_none()
                || current.foreign_portal_opening(node, tree)
                || tree.is_exiting_snapshot(node)
            {
                continue;
            }
            let hidden = !self.candidate.nodes[index].visible;
            let closed = self.staging.tree_mut().ok().is_some_and(|staging| {
                self.candidate.portal_bool(index, "open", staging, store) == Some(false)
            });
            if hidden || closed {
                if tree.can_retain_exit(node) {
                    self.plan.entering_exits.push(node);
                } else {
                    self.plan.immediate_layer_closes.push(node);
                }
            }
        }
    }

    fn new_overlays(&self, current: &MountedBundle, tree: &UiTree, rebind: bool) -> usize {
        self.candidate
            .portal_sites
            .iter()
            .filter(|&&index| {
                self.staging
                    .layer_surface(self.candidate.nodes[index].node)
                    .is_some()
                    && (rebind || {
                        let prior = self.plan.previous[index]
                            .map(|prior| current.nodes[prior].node)
                            .or_else(|| self.plan.reopening.get(&index).map(|exit| exit.node));
                        prior.is_none_or(|node| {
                            tree.layer_surface(node).is_none()
                                || self.plan.removed_openings.contains(&node)
                                || self.plan.released_openings.contains(&node)
                        })
                    })
            })
            .count()
    }

    fn admit_retained_boundaries(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let candidate = &self.candidate;
        let plan = &self.plan;
        let staging = self.staging.tree_mut()?;
        let retained = |index: usize| {
            plan.previous[index]
                .map(|prior| current.nodes[prior].node)
                .or_else(|| plan.reopening.get(&index).map(|exit| exit.node))
        };
        if candidate.queries.has_subscribers() {
            let mut routes = Vec::with_capacity(candidate.nodes.len());
            for (index, node) in candidate.nodes.iter().enumerate() {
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
            candidate.queries.admit_rebind(
                |index| candidate.nodes[index].node,
                |node| candidate.node_index(node).and_then(|index| routes[index]),
                frozen_contents,
            )?;
        }
        if !candidate.portal_sites.is_empty() {
            use super::portal_binding::PortalScope;

            let releases = |node| {
                plan.removed_openings.contains(&node) || plan.released_openings.contains(&node)
            };
            let keeps_host_opening = |node| current.foreign_portal_opening(node, tree);
            let root = PortalScope {
                mount: if candidate.sandbox.is_some() {
                    Some(current.root)
                } else {
                    tree.interaction_mount_owner(current.root)
                },
                command: tree.command_scope_owner(current.root),
                surface: tree.interaction_root(current.root),
            };
            let mut scopes = Vec::with_capacity(candidate.nodes.len());
            for (index, node) in candidate.nodes.iter().enumerate() {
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
                std::iter::once((candidate.root, current.root)).chain(
                    candidate
                        .nodes
                        .iter()
                        .enumerate()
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

impl ReloadPlan {
    fn reverse_exits(&mut self, current: &mut MountedBundle, tree: &mut UiTree) {
        for node in self.reversing_exits.drain(..) {
            current.cancel_portal_exit(tree, node);
        }
    }
}

impl PreparedReload {
    pub(crate) fn closing_layers(&self) -> &[NodeId] {
        &self.plan.closing_layers
    }
}

impl PreparedReload {
    pub(crate) fn next_dormancy(
        &self,
        decisions: rustc_hash::FxHashMap<u64, bool>,
    ) -> Option<FxHashSet<u64>> {
        let dormant = &self.candidate.dormant_children;
        if decisions.is_empty() && dormant.is_empty() {
            return None;
        }
        let next: FxHashSet<_> = decisions
            .into_iter()
            .filter_map(|(id, dormant)| dormant.then_some(id))
            .collect();
        (&next != dormant).then_some(next)
    }

    pub(crate) fn controller_view<'a>(&'a self, current: &'a MountedBundle) -> BundleCandidate<'a> {
        BundleCandidate {
            prepared: Some(self),
            current,
            tree: &self.staging,
        }
    }

    pub(super) fn candidate(&self) -> &MountedBundle {
        &self.candidate
    }

    pub(super) fn retains_all_nodes(&self, count: usize) -> bool {
        self.plan.previous.len() == count
            && self.plan.previous.iter().all(Option::is_some)
            && self.plan.retiring_roots.is_empty()
            && self.plan.reset_sessions.is_empty()
    }

    pub(crate) fn row_parent_overlay_changes(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
        rebind: bool,
    ) -> (usize, &[NodeId]) {
        if self.candidate.sandbox.is_some() {
            return (0, &[]);
        }
        if !rebind {
            self.plan_portal_closes(current, tree, store);
        }
        (
            self.new_overlays(current, tree, rebind),
            &self.plan.immediate_layer_closes,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BundleCandidate<'a> {
    prepared: Option<&'a PreparedReload>,
    current: &'a MountedBundle,
    tree: &'a UiTree,
}

impl<'a> BundleCandidate<'a> {
    pub(crate) fn retained(current: &'a MountedBundle, tree: &'a UiTree) -> Self {
        Self {
            prepared: None,
            current,
            tree,
        }
    }

    pub(crate) fn is_rebuilt(self) -> bool {
        self.prepared.is_some()
    }

    pub(crate) fn mount(self) -> &'a MountedBundle {
        self.prepared
            .map_or(self.current, |prepared| &prepared.candidate)
    }

    pub(crate) fn tree(self) -> &'a UiTree {
        self.tree
    }

    pub(crate) fn retained_root(self) -> NodeId {
        self.current.root
    }

    pub(crate) fn previous(self, staged: NodeId) -> Option<NodeId> {
        let Some(prepared) = self.prepared else {
            return self.current.is_live_node(staged).then_some(staged);
        };
        let index = self.mount().node_index(staged)?;
        prepared.plan.previous[index]
            .map(|prior| self.current.nodes[prior].node)
            .or_else(|| prepared.plan.reopening.get(&index).map(|exit| exit.node))
    }

    pub(crate) fn staged(self, previous: NodeId) -> Option<NodeId> {
        let old = self.current.node_index(previous)?;
        let Some(prepared) = self.prepared else {
            return self.current.is_live_node(previous).then_some(previous);
        };
        prepared
            .plan
            .next_by_old
            .get(&old)
            .copied()
            .map(|index| self.mount().nodes[index].node)
    }

    pub(crate) fn identity(self, staged: NodeId) -> Option<u64> {
        let mount = self.mount();
        Some(mount.nodes[mount.node_index(staged)?].identity)
    }

    pub(crate) fn anchor(self, staged: NodeId) -> Arc<std::sync::OnceLock<NodeId>> {
        let Some(prepared) = self.prepared else {
            return Arc::new(std::sync::OnceLock::from(staged));
        };
        Arc::clone(
            prepared
                .anchors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(staged)
                .or_default(),
        )
    }

    pub(crate) fn property(self, store: &DataStore, staged: NodeId, name: &str) -> Option<UiValue> {
        if let Some(prepared) = self.prepared {
            self.mount()
                .candidate_property(Some(&prepared.prior(self.current)), store, staged, name)
                .cloned()
        } else {
            self.current
                .projected_property(self.tree, store, staged, name)
        }
    }

    pub(crate) fn evaluated_properties(
        self,
        store: &DataStore,
        staged: NodeId,
    ) -> SmallVec<[(&'a str, UiValue); 16]> {
        self.mount()
            .control_property_names(staged)
            .filter_map(|name| Some((name, self.property(store, staged, name)?)))
            .collect()
    }
}

pub(crate) struct ReloadImpact {
    report: crate::patch::PatchImpactReport,
    route_generations: Vec<SmallVec<[u64; 2]>>,
    focused: SmallVec<[(fret_core::SeatId, NodeId); 1]>,
}

impl ReloadImpact {
    pub(crate) fn prepare(
        mount: &MountedBundle,
        update: Option<&PreparedBundleUpdate>,
        tree: &UiTree,
        store: &DataStore,
        root_instance: Option<crate::InstanceId>,
        old_span: impl Fn((u16, u32)) -> Option<crate::SourceSpan>,
        new_span: impl Fn((u16, u32)) -> Option<crate::SourceSpan>,
    ) -> Self {
        use crate::patch::{
            PatchImpactReport, ReloadDecision, ReloadResetReason, ReloadResources, ReloadSurvivor,
        };

        let structure = update.and_then(PreparedBundleUpdate::structure);
        let recycled: FxHashSet<_> = match update {
            Some(PreparedBundleUpdate::Window(window)) => window
                .plan
                .recycled
                .iter()
                .flat_map(|row| row.nodes.iter().map(|&(index, _)| index))
                .collect(),
            _ => FxHashSet::default(),
        };
        let route_reset = ReloadDecision::Reset(ReloadResetReason::RouteChanged);
        let occupant_reset = ReloadDecision::Reset(ReloadResetReason::OccupantChanged);
        let mut sibling_ordinals = rustc_hash::FxHashMap::default();
        let mut entries: Vec<_> = mount
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let old_site = (mount.instances[node.instance].owner, node.record);
                let next_site = match structure {
                    Some(prepared) => prepared
                        .plan
                        .next_by_old
                        .get(&index)
                        .and_then(|&next| prepared.candidate.nodes.get(next))
                        .map(|next| {
                            (
                                prepared.candidate.instances[next.instance].owner,
                                next.record,
                            )
                        })
                        .or_else(|| {
                            prepared
                                .plan
                                .scoped
                                .as_ref()
                                .is_some_and(|scope| scope.leaves_node_untouched(index))
                                .then_some(old_site)
                        }),
                    None => Some(old_site),
                };
                let retained = if next_site.is_some() {
                    ReloadDecision::Preserve
                } else {
                    ReloadDecision::Remove
                };
                let decision = if recycled.contains(&index) {
                    occupant_reset
                } else if next_site.is_some()
                    && structure
                        .is_some_and(|prepared| prepared.plan.reset_sessions.contains(&node.node))
                {
                    route_reset
                } else {
                    retained
                };
                let retires_positional_drags =
                    update.is_none() || structure.is_some_and(|prepared| prepared.plan.replacement);
                let capture = if decision == ReloadDecision::Preserve
                    && retires_positional_drags
                    && node.positional
                    && !node.keyed_row
                    && tree.drag_source_active(node.node)
                {
                    route_reset
                } else {
                    decision
                };
                let survivor = ReloadSurvivor {
                    previous: node.node,
                    current: next_site.map(|_| node.node),
                    site: old_span(old_site).unwrap_or_default(),
                    current_site: next_site.and_then(&new_span),
                    evidence: mount.node_reload_evidence(
                        node,
                        tree,
                        root_instance,
                        &mut sibling_ordinals,
                    ),
                    decision,
                    resources: ReloadResources {
                        retained_state: if decision == occupant_reset {
                            occupant_reset
                        } else {
                            retained
                        },
                        editor: decision,
                        ime: decision,
                        focus: decision,
                        capture,
                        host_children: retained,
                        presence: retained,
                        event_route: decision,
                    },
                };
                (
                    survivor,
                    store.bundle_route_generations(mount.tree, node.node),
                )
            })
            .collect();
        entries.sort_unstable_by_key(|(entry, _)| entry.previous);
        let (survivors, route_generations) = entries.into_iter().unzip();
        Self {
            report: PatchImpactReport {
                survivors,
                entering: Vec::new(),
            },
            route_generations,
            focused: tree.focused_seats().collect(),
        }
    }

    pub(crate) fn finish(
        mut self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) -> crate::patch::PatchImpactReport {
        use crate::patch::{ReloadDecision, ReloadResetReason};

        let mut retained = FxHashSet::default();
        for (entry, previous) in self.report.survivors.iter_mut().zip(self.route_generations) {
            if let Some(node) = entry.current {
                retained.insert(node);
                if entry.resources.event_route == ReloadDecision::Preserve
                    && store.bundle_route_generations(mount.tree, node) != previous
                {
                    entry.resources.event_route =
                        ReloadDecision::Reset(ReloadResetReason::RouteChanged);
                }
            }
        }
        for (seat, node) in self.focused {
            if tree.focused_for_seat(seat) != Some(node)
                && let Ok(index) = self
                    .report
                    .survivors
                    .binary_search_by_key(&node, |entry| entry.previous)
            {
                let focus = &mut self.report.survivors[index].resources.focus;
                if *focus == ReloadDecision::Preserve {
                    *focus = ReloadDecision::Reset(ReloadResetReason::RouteChanged);
                }
            }
        }
        self.report
            .entering
            .extend(mount.live_nodes().filter(|node| !retained.contains(node)));
        self.report.entering.sort_unstable();
        self.report
    }
}

impl MountedBundle {
    pub(crate) fn set_children_mounted(&mut self, node: NodeId, mounted: bool) -> bool {
        let Some(index) = self.live_node_index(node) else {
            return false;
        };
        let identity = self.nodes[index].identity;
        if mounted {
            self.dormant_children.remove(&identity)
        } else {
            self.dormant_children.insert(identity)
        }
    }
}

impl MountedBundle {
    fn node_reload_evidence(
        &self,
        node: &super::Retained,
        tree: &UiTree,
        root_instance: Option<crate::InstanceId>,
        ordinals: &mut rustc_hash::FxHashMap<NodeId, usize>,
    ) -> crate::patch::ReloadEvidence {
        let instance = &self.instances[node.instance];
        let handle = self.rom.owners[&instance.owner]
            .records
            .get(node.record as usize)
            .and_then(|record| self.bundle.string(record.handle));
        let key = tree.key(node.node);
        let ordinal = if key.is_none() && handle.is_none() {
            if !ordinals.contains_key(&node.node)
                && let Some(parent) = tree.parent(node.node)
            {
                ordinals.extend(
                    tree.children(parent)
                        .iter()
                        .copied()
                        .enumerate()
                        .map(|(ordinal, child)| (child, ordinal)),
                );
            }
            ordinals.get(&node.node).copied()
        } else {
            None
        };
        crate::patch::ReloadEvidence {
            key: key.map(Into::into),
            handle: handle.map(Into::into),
            instance: root_instance.and_then(|root| self.instance_id(root, node.node)),
            ordinal,
        }
    }
}

#[derive(Debug)]
pub(super) struct RowExit {
    root: NodeId,
    identity: u64,
    nodes: Vec<ExitingNode>,
    participants: Vec<NodeId>,
    motion: BTreeMap<NodeId, Box<super::motion::Projection>>,
}

#[derive(Clone, Copy, Debug)]
struct ExitingNode {
    identity: u64,
    node: NodeId,
    owned_scope: Option<fret_core::runtime::ThemeScopeId>,
    projection: ProjectionOwnership,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProjectionOwnership {
    authored_semantics_mask: u32,
    authored_pseudo_mask: fret_core::PseudoState,
    authored_display: Option<fret_core::layout::DisplayMode>,
    media_mask: u16,
    text_reveal_mask: u8,
    transform: bool,
    gradient: bool,
}

impl ProjectionOwnership {
    fn capture(node: &super::Retained) -> Self {
        Self {
            authored_semantics_mask: node.authored_semantics_mask,
            authored_pseudo_mask: node.authored_pseudo_mask,
            authored_display: node.authored_display,
            media_mask: node.media_mask,
            text_reveal_mask: node.text_reveal_mask,
            transform: node.transform,
            gradient: node.gradient,
        }
    }

    fn restore(self, node: &mut super::Retained) {
        node.authored_semantics_mask = self.authored_semantics_mask;
        node.authored_pseudo_mask = self.authored_pseudo_mask;
        node.authored_display = self.authored_display;
        node.media_mask = self.media_mask;
        node.text_reveal_mask = self.text_reveal_mask;
        node.transform = self.transform;
        node.gradient = self.gradient;
    }
}

impl RowExit {
    fn is_running(&self, tree: &UiTree, store: &DataStore, owner: (super::TreeId, NodeId)) -> bool {
        tree.kind(self.root).is_some()
            && (self
                .participants
                .iter()
                .any(|&node| tree.animation_running(node))
                || self.nodes.iter().any(|node| {
                    store
                        .bundle_choreography
                        .holds_exit(owner.0, owner.1, node.node)
                }))
    }
}

#[derive(Default)]
struct VirtualUpdate {
    windows: SmallVec<[WindowUpdate; 1]>,
    writes: Vec<(usize, u16, UiValue)>,
    orders: BTreeMap<NodeId, rustc_hash::FxHashMap<NodeId, NodeId>>,
    recycled: Vec<RecycledRow>,
}

struct WindowUpdate {
    admitted: Arc<AdmittedWindow>,
    rows: Vec<VirtualRow>,
    geometry: WindowGeometry,
    grid_placements: Option<Vec<super::virtual_window::Placement>>,
    edit_pins: SmallVec<[EditPin; 1]>,
}

struct KeyedRows {
    survivors: Vec<Option<usize>>,
    departing: Vec<usize>,
}

impl KeyedRows {
    fn new(
        window: &VirtualWindow,
        occupants: &[super::virtual_window::Occupant],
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

struct RecycledRow {
    frame: usize,
    identity: u64,
    nodes: Vec<(usize, u64)>,
    roots: SmallVec<[usize; 1]>,
}

#[cfg(test)]
thread_local! {
    static GLOBAL_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SLOT_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default, Clone)]
pub(super) struct PriorIndices {
    instances: BTreeMap<u64, Option<usize>>,
    nodes: BTreeMap<u64, Option<usize>>,
}

impl PreparedReload {
    pub(super) fn prior<'a>(&self, mount: &'a MountedBundle) -> PriorState<'a> {
        PriorState::borrow(mount, &self.plan.indices)
    }
}

pub(super) struct PriorState<'a> {
    mount: &'a MountedBundle,
    pub(super) indices: Arc<PriorIndices>,
    pub(super) retained_output: Option<&'a RetainedOutput<'a>>,
    pub(super) controller_outputs: Option<&'a super::ControllerOutputs>,
}

pub(super) fn prior_diagnostic_path(
    next: &MountedBundle,
    prior: &PriorState<'_>,
    target: WriteTarget,
) -> Option<crate::PathId> {
    let previous = match target {
        WriteTarget::Extern(path) => return Some(path),
        WriteTarget::State {
            instance: usize::MAX,
            slot,
        } => {
            let &owner = next.rom.global_owners.get(&slot)?;
            let slot = prior.global_slot(next, owner, slot)?;
            WriteTarget::State {
                instance: usize::MAX,
                slot,
            }
        }
        WriteTarget::State { instance, slot } => {
            let (instance, slot) = prior.component_slot(next, instance, slot)?;
            WriteTarget::State { instance, slot }
        }
        WriteTarget::Backing { instance, slot } => {
            let (instance, slot) = prior.backing_slot(next, instance, slot)?;
            WriteTarget::Backing { instance, slot }
        }
    };
    prior.mount.diagnostic_target_path(previous)
}

impl<'a> PriorState<'a> {
    pub(super) fn borrow(mount: &'a MountedBundle, indices: &Arc<PriorIndices>) -> Self {
        Self {
            mount,
            indices: Arc::clone(indices),
            retained_output: None,
            controller_outputs: None,
        }
    }
    pub(super) fn new(mount: &'a MountedBundle) -> Self {
        #[cfg(test)]
        INDEX_BUILDS.with(|count| count.set(count.get() + 1));
        Self {
            mount,
            indices: Arc::new(PriorIndices {
                instances: unique_indices(mount.instances.iter().map(|instance| instance.identity)),
                nodes: unique_indices(mount.nodes.iter().map(|node| node.identity)),
            }),
            retained_output: None,
            controller_outputs: None,
        }
    }

    pub(super) fn for_scopes(mount: &'a MountedBundle, scopes: &[usize]) -> Self {
        let mut instances = BTreeMap::new();
        let mut nodes = BTreeMap::new();
        for &index in scopes {
            let expansion = &mount.scopes[index].expansion;
            for index in expansion.frames.clone() {
                insert_unique(&mut instances, mount.instances[index].identity, index);
            }
            for index in expansion.nodes.clone() {
                insert_unique(&mut nodes, mount.nodes[index].identity, index);
            }
        }
        Self {
            mount,
            indices: Arc::new(PriorIndices { instances, nodes }),
            retained_output: None,
            controller_outputs: None,
        }
    }

    pub(super) fn forget_revoked_rows(&mut self, adapters: &VirtualAdapters) {
        let indices = Arc::make_mut(&mut self.indices);
        for row in self.mount.revoked_virtual_rows(adapters) {
            for index in row.frames.clone() {
                indices
                    .instances
                    .remove(&self.mount.instances[index].identity);
            }
            for index in row.nodes.clone() {
                indices.nodes.remove(&self.mount.nodes[index].identity);
            }
        }
    }

    fn slot(&self, next: &MountedBundle, owner: u16, slot: u16, old_owner: u16) -> Option<u16> {
        let (name, ty) = next.rom.survivor_keys.get(&(owner, slot))?.key;
        let &old_slot = self.mount.rom.survivors.get(&(old_owner, name, ty))?;
        compatible_slot(
            self.mount,
            &next.bundle,
            &next.rom,
            old_owner,
            owner,
            old_slot,
            slot,
        )
        .then_some(old_slot)
    }

    pub(super) fn component_slot(
        &self,
        next: &MountedBundle,
        index: usize,
        slot: u16,
    ) -> Option<(usize, u16)> {
        let instance = &next.instances[index];
        let index = (*self.indices.instances.get(&instance.identity)?)?;
        let previous = &self.mount.instances[index];
        Some((
            index,
            self.slot(next, instance.owner, slot, previous.owner)?,
        ))
    }

    pub(super) fn component_value<'s>(
        &'s self,
        next: &MountedBundle,
        store: &'s DataStore,
        index: usize,
        slot: u16,
        taint: u8,
    ) -> Option<&'s super::UiValue> {
        let (index, slot) = self.component_slot(next, index, slot)?;
        let target = WriteTarget::State {
            instance: index,
            slot,
        };
        self.retained_value(store, target, taint)
            .or_else(|| self.mount.instances[index].values.get(&slot))
    }

    pub(super) fn backing_slot(
        &self,
        next: &MountedBundle,
        index: usize,
        slot: u16,
    ) -> Option<(usize, u16)> {
        let instance = &next.instances[index];
        let prior = (*self.indices.instances.get(&instance.identity)?)?;
        let previous = &self.mount.instances[prior];
        let old_slot = compatible_backing(self.mount, previous.owner, next, instance.owner, slot)?;
        previous.channels.get(&old_slot).filter(|channel| {
            channel.target
                == WriteTarget::Backing {
                    instance: prior,
                    slot: old_slot,
                }
        })?;
        Some((prior, old_slot))
    }

    pub(super) fn backing_value<'s>(
        &'s self,
        next: &MountedBundle,
        store: &'s DataStore,
        index: usize,
        slot: u16,
        taint: u8,
    ) -> Option<&'s super::UiValue> {
        let (prior, slot) = self.backing_slot(next, index, slot)?;
        let target = WriteTarget::Backing {
            instance: prior,
            slot,
        };
        self.retained_value(store, target, taint)
            .or_else(|| self.mount.instances[prior].parameters.get(&slot))
    }

    fn retained_value<'s>(
        &self,
        store: &'s DataStore,
        target: WriteTarget,
        taint: u8,
    ) -> Option<&'s UiValue> {
        let path = self.mount.diagnostic_target_path(target)?;
        if taint == fret_loader::TAINT_PUBLIC {
            Some(store.public_value(path).unwrap_or(&UiValue::Null))
        } else {
            store.get(path)
        }
    }

    pub(super) fn global_slot(&self, next: &MountedBundle, owner: u16, slot: u16) -> Option<u16> {
        self.mount.prior_global_slot(next, owner, slot)
    }

    pub(super) fn seed_globals(&self, next: &mut MountedBundle, store: &DataStore) {
        if next.bundle.same_image(&self.mount.bundle) {
            for &owner in &next.rom.globals {
                let owner = &next.rom.owners[&owner];
                let decl = &owner.records[0];
                if decl.tag == rom::COMPUTED {
                    for slot in owner.refs(decl).filter_map(|binding| binding.slot) {
                        if let Some(value) = self.mount.globals.get(&slot) {
                            next.globals.insert(slot, value.clone());
                        }
                    }
                }
            }
        }
        for (&slot, &owner) in &next.rom.global_owners {
            if let Some(prior) = self.global_slot(next, owner, slot)
                && let Some(value) = self
                    .retained_value(
                        store,
                        WriteTarget::State {
                            instance: usize::MAX,
                            slot: prior,
                        },
                        next.rom.survivor_keys[&(owner, slot)].taint,
                    )
                    .or_else(|| self.mount.globals.get(&prior))
            {
                next.globals.insert(slot, value.clone());
            }
        }
    }

    pub(super) fn mount(&self) -> &MountedBundle {
        self.mount
    }

    pub(super) fn node(&self, next: &super::Retained) -> Option<NodeId> {
        let index = (*self.indices.nodes.get(&next.identity)?)?;
        let previous = &self.mount.nodes[index];
        (previous.tag == next.tag && previous.secret == next.secret && previous.visible)
            .then_some(previous.node)
    }
}

impl MountedBundle {
    fn revoked_virtual_rows<'a>(
        &'a self,
        adapters: &'a VirtualAdapters,
    ) -> impl Iterator<Item = &'a VirtualRow> {
        self.virtual_windows
            .iter()
            .filter(move |(adapter, _)| {
                self.virtual_revisions.get(*adapter).copied().flatten()
                    != adapters.get(adapter).map(super::adapter_revision)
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
            return Err(super::mount_error("E410", "unknown virtual adapter"));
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

    pub(crate) fn prepare_bundle_structure(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        adapters: Option<&VirtualAdapters>,
        environment: Option<crate::SurfaceEnvironment>,
        mut reconcile: BundleReconcile<'_>,
    ) -> Result<Option<PreparedBundleUpdate>, BundleError> {
        if let Some(names) = reconcile.inherited_themes {
            if !reconcile.reset
                && !reconcile.force
                && let Some(update) = self.prepare_theme_update(names)
                && !self.needs_projection_admission(tree, store, environment, reconcile)
                && !self.needs_portal_admission(tree, store, environment, reconcile)
                && self.structure_is_current(
                    tree,
                    store,
                    adapters.unwrap_or(&self.virtual_adapters),
                    environment,
                )
            {
                self.admit_live_choreography(tree, store, environment)?;
                return Ok(Some(PreparedBundleUpdate::Themes(update)));
            }
            reconcile.force = true;
        }
        if !reconcile.reset
            && !reconcile.force
            && let Some(adapters) = adapters
            && !self.needs_projection_admission(tree, store, environment, reconcile)
            && !self.needs_portal_admission(tree, store, environment, reconcile)
            && let Some((id, plan)) =
                self.plan_virtual_update(tree, store, adapters, environment)?
        {
            self.admit_live_choreography(tree, store, environment)?;
            return Ok(Some(PreparedBundleUpdate::Window(Box::new(
                PreparedVirtualUpdate {
                    adapters: adapters.clone(),
                    id,
                    plan,
                },
            ))));
        }
        self.prepare_structure(tree, store, adapters, environment, reconcile)
            .map(|plan| plan.map(PreparedBundleUpdate::Structure))
    }

    fn prepare_theme_update(&self, names: &[u64]) -> Option<ThemeUpdate> {
        let changed = self.pools.theme_delta(&self.inherited_row_themes, names);
        if changed.iter().any(|&(schema, _)| {
            let schema = usize::from(schema);
            self.structural_theme_schemas[schema / 64] & (1 << (schema % 64)) != 0
        }) || self
            .invalidation
            .as_ref()
            .is_none_or(|dirty| dirty.theme_needs_projection_admission(&changed))
        {
            return None;
        }
        Some(ThemeUpdate {
            names: SmallVec::from_slice(names),
            changed,
        })
    }

    pub(crate) fn publish_theme_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        update: ThemeUpdate,
    ) -> Result<(), BundleError> {
        self.inherited_row_themes = update.names;
        self.refresh_event_inherited_themes();
        if !update.changed.is_empty() {
            self.motion_generation = self.motion_generation.wrapping_add(1);
            if let Some(mut dirty) = self.invalidation.take() {
                dirty.inherited_theme_changed(self, &update.changed);
                self.invalidation = Some(dirty);
            }
        }
        self.flush_admitted(tree, store, None)
    }

    fn plan_virtual_update(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<Option<(SmolStr, VirtualUpdate)>, BundleError> {
        let mut changed = self.virtual_revisions.iter().filter_map(|(id, &old)| {
            let next = adapters.get(id);
            (next.map(super::adapter_revision) != old).then_some((id, old, next))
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
        self.capture_edit_pins(tree, id, adapters, &mut edit_pins)?;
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
                edit_pins.get(&window.identity).cloned().unwrap_or_default(),
            )?;
            if occupants.len() as u64 > window.max_items {
                return Err(super::mount_error(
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
            || self.port_schedule.has_native_outputs()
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
                super::style::StagedEditorText::Public(text) => {
                    tree.set_text_authoritative(node, text)
                        .map_err(tree_error)?;
                }
                super::style::StagedEditorText::Secret(text) => {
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
            .insert(id, Some(super::adapter_revision(next)));
        self.virtual_adapters = adapters;
        if self.refresh_virtual_geometry(tree, store)? {
            self.refresh_dirty(tree, store)?;
        }
        for (parent, before, after) in orders {
            self.record_virtual_reorder(parent, &before, &after);
        }
        Ok(())
    }

    pub(super) fn reap_row_exits(&mut self, tree: &mut UiTree, store: &mut DataStore) {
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
        for id in retired {
            self.portal_bindings.remove(&id);
        }
    }

    pub(super) fn reap_exit_removals(&mut self, tree: &mut UiTree, store: &mut DataStore) {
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

    fn needs_projection_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> bool {
        self.sandbox.is_some()
            && reconcile.admission == ReconcileAdmission::Deferred
            && self.invalidation.as_ref().is_some_and(|dirty| {
                dirty.needs_projection_admission(self, tree, store, environment)
            })
    }

    fn needs_portal_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> bool {
        // A host interaction scope can share its overlay budget across trusted bundles.
        reconcile.admission == ReconcileAdmission::Deferred
            && self
                .invalidation
                .as_ref()
                .is_some_and(|dirty| dirty.needs_portal_admission(self, tree, store, environment))
    }

    pub(crate) fn prepare_structure(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        adapters: Option<&VirtualAdapters>,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<Option<Box<PreparedReload>>, BundleError> {
        let adapters = adapters.unwrap_or(&self.virtual_adapters);
        // These projections can reject an update without a change in topology.
        let project_in_staging =
            self.needs_projection_admission(tree, store, environment, reconcile)
                || self.needs_portal_admission(tree, store, environment, reconcile);
        let dependencies_current = self.structure_dependencies_current(tree, store, environment);
        let adapters_current = self.virtual_revisions.iter().all(|(adapter, &revision)| {
            adapters.get(adapter).map(super::adapter_revision) == revision
        }) && !self.edit_pins_expired(tree);
        if !reconcile.reset
            && !reconcile.force
            && !project_in_staging
            && dependencies_current
            && adapters_current
        {
            self.admit_live_choreography(tree, store, environment)?;
            return Ok(None);
        }
        let scopes = if self.scoped_tree.is_some()
            && self.mods.is_empty()
            && !reconcile.reset
            && !reconcile.force
            && !project_in_staging
            && !dependencies_current
            && adapters_current
            && reconcile.inherited_themes.is_none()
        {
            self.invalidation.as_ref().and_then(|dirty| {
                (!dirty.has_missing_visible(self, tree, store))
                    .then(|| dirty.changed_scopes(self))
                    .flatten()
            })
        } else {
            None
        };
        let fields: Vec<_> = self
            .record_fields
            .iter()
            .map(|(&ty, fields)| {
                (
                    ty,
                    fields
                        .iter()
                        .map(|field| field.as_str())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let options = BundleMountOptions {
            extern_paths: &self
                .bus
                .externs
                .values()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            actions: &self
                .bus
                .action_keys
                .keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            tags: &self.tags,
            allow_incomplete_parameters: self.entry.allow_incomplete_parameters,
            parameters: &self
                .entry
                .parameters
                .iter()
                .map(|(name, value)| (name.as_str(), value.clone()))
                .collect::<Vec<_>>(),
            record_fields: &fields
                .iter()
                .map(|(ty, fields)| (*ty, fields.as_slice()))
                .collect::<Vec<_>>(),
            package: self.entry.package_name.as_deref(),
            schema_names: &self
                .entry
                .schema_names
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            environment: environment.or(self.host_environment),
            input_roles: &self.input_roles,
            presentation_seat: self.presentation_seat,
            virtual_adapters: Some(adapters),
            textures: &self
                .textures
                .iter()
                .map(|(&digest, &texture)| (digest, texture))
                .collect::<Vec<_>>(),
            icons: &self
                .icons
                .iter()
                .map(|(&digest, icon)| (digest, icon.clone()))
                .collect::<Vec<_>>(),
            cursors: &self
                .cursors
                .iter()
                .map(|(&digest, &cursor)| (digest, cursor))
                .collect::<Vec<_>>(),
            materials: &self
                .bus
                .material_bindings
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            profile: self.profile,
            inherited_row_themes: reconcile
                .inherited_themes
                .unwrap_or(&self.inherited_row_themes),
            sandbox: self.sandbox.as_ref().map(|sandbox| sandbox.policy.as_ref()),
            namespace: self.sandbox.as_ref().map(|sandbox| &sandbox.namespace),
            capture_properties: self.capture_properties,
            ..Default::default()
        };
        let window_only = !reconcile.force
            && !reconcile.reset
            && !project_in_staging
            && self.mods.is_empty()
            && self.sandbox.is_none()
            && !self.port_schedule.has_native_outputs()
            && environment.or(self.host_environment) == self.environment
            && self.structure_dependencies_current(tree, store, environment)
            && self.invalidation.as_ref().is_some_and(|dirty| {
                !dirty.paths_changed(self) && !dirty.environment_changed(self, tree, store)
            })
            && (self.edit_pins_expired(tree)
                || self.virtual_revisions.iter().any(|(id, &revision)| {
                    adapters.get(id).map(super::adapter_revision) != revision
                }));
        let frames = scopes
            .as_ref()
            .map(|scopes| self.scope_context_frames(scopes));
        self.prepare_reconciliation(
            &self.bundle,
            &self.entry.name,
            (tree, store),
            options,
            BundleReconcile {
                scopes: scopes
                    .as_deref()
                    .zip(frames.as_deref())
                    .map(|(indices, frames)| super::build::ScopeSelection { indices, frames }),
                window_only,
                ..reconcile
            },
        )
        .map(Some)
    }

    pub(super) fn structure_is_current(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        self.structure_dependencies_current(tree, store, environment)
            && self.virtual_revisions.iter().all(|(adapter, &revision)| {
                adapters.get(adapter).map(super::adapter_revision) == revision
            })
            && !self.edit_pins_expired(tree)
    }

    fn structure_dependencies_current(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        let environment = environment.or(self.host_environment);
        let direction = MountCommitPipeline::direction(tree, store, self.root);
        let same_view =
            self.structure_environment == environment && self.structure_direction == direction;
        (match &self.invalidation {
            Some(dirty) => dirty.branches_match(self, store, tree, environment),
            None => {
                (self.loop_dags.is_empty()
                    || same_view
                        && self
                            .loop_revisions
                            .iter()
                            .all(|(&path, &revision)| store.revision(path) == revision))
                    && self.branch_probe.matches(self, store, tree, environment)
            }
        }) && self
            .invalidation
            .as_ref()
            .is_none_or(|dirty| !dirty.has_missing_visible(self, tree, store))
    }

    /// Admits a replacement App image before reconciling its retained nodes.
    /// Compatible state slots and node identities survive the reload, and active
    /// Mods are re-admitted in their original order against the replacement.
    pub fn reload(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<(), BundleError> {
        self.reload_image(bundle, entry, tree, store, options, false)
            .map(|_| ())
    }

    /// Reloads a verified image and reports retained identities and session changes.
    pub fn reload_with_impact(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<crate::patch::PatchImpactReport, BundleError> {
        self.reload_image(bundle, entry, tree, store, options, true)
    }

    fn reload_image(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        capture_impact: bool,
    ) -> Result<crate::patch::PatchImpactReport, BundleError> {
        let host_environment = options.environment;
        let surface = self.sandbox_presentation_surface(tree);
        let environment = store
            .surface_environment(tree.id(), surface)
            .or(host_environment);
        let prepared = self.prepare_replacement(
            bundle,
            entry,
            tree,
            store,
            BundleMountOptions {
                environment,
                ..options
            },
            BundleReconcile::default(),
        )?;
        let impact = capture_impact.then(|| {
            ReloadImpact::prepare(self, Some(&prepared), tree, store, None, |_| None, |_| None)
        });
        let result = tree.defer_observer_invalidations(|tree| {
            self.publish_replacement(prepared, tree, store, host_environment)
        });
        tree.flush_observer_invalidations();
        result?;
        Ok(impact.map_or_else(Default::default, |impact| impact.finish(self, tree, store)))
    }

    pub(crate) fn publish_replacement(
        &mut self,
        prepared: PreparedBundleUpdate,
        tree: &mut UiTree,
        store: &mut DataStore,
        host_environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<(), BundleError> {
        match prepared {
            PreparedBundleUpdate::Structure(prepared) => {
                self.publish_reconciliation(*prepared, tree, store)
            }
            PreparedBundleUpdate::Presentation(prepared) => {
                self.publish_presentation_reload(prepared, tree, store)
            }
            PreparedBundleUpdate::Window(_) | PreparedBundleUpdate::Themes(_) => {
                Err(rom::INVALID.into())
            }
        }?;
        self.host_environment = host_environment;
        Ok(())
    }

    pub(crate) fn prepare_replacement(
        &self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<PreparedBundleUpdate, BundleError> {
        self.check_owner(tree, store)?;
        self.check_reload_header(bundle, options)?;
        if !reconcile.force
            && !store
                .staged_paths_since(0)
                .any(|path| self.reads_path(path))
            && !self.needs_portal_admission(tree, store, options.environment, reconcile)
            && let Some(prepared) =
                self.prepare_presentation_reload(bundle, entry, tree, store, options)
        {
            return Ok(PreparedBundleUpdate::Presentation(prepared));
        }
        self.prepare_reconciliation(
            bundle,
            entry,
            (tree, store),
            options,
            BundleReconcile {
                replacement: true,
                ..reconcile
            },
        )
        .map(PreparedBundleUpdate::Structure)
    }

    fn check_reload_header(
        &self,
        bundle: &FretBundle,
        options: BundleMountOptions<'_>,
    ) -> Result<(), BundleError> {
        if let Some(pin) = self.host_schema_pin
            && bundle.host_schema_hash() != Some(pin)
        {
            return Err(fret_loader::LoadError::BindingOrVersionMismatch.into());
        }
        bundle.check_app_header(options)
    }

    pub(super) fn prepare_reconciliation(
        &self,
        bundle: &FretBundle,
        entry: &str,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<Box<PreparedReload>, BundleError> {
        self.check_owner(tree, store)?;
        self.check_reload_header(bundle, options)?;
        let checkpoint = store.action_interner().checkpoint();
        if let Some(scopes) = reconcile.scopes
            && self.scope_boundaries_allow_staging(scopes, tree, store, options.environment)
        {
            let scoped = self
                .prepare_scoped((tree, store), options, reconcile, scopes)
                .and_then(|mut prepared| {
                    if prepared.as_ref().is_some_and(|prepared| {
                        self.scope_changes_external_links(scopes, &prepared.candidate)
                    }) {
                        return Ok(None);
                    }
                    if reconcile.admission != ReconcileAdmission::Deferred
                        && let Some(prepared) = &mut prepared
                    {
                        self.admit_mount_reconciliation(
                            tree,
                            store,
                            prepared,
                            reconcile.admission,
                        )?;
                    }
                    Ok(prepared)
                });
            if !matches!(scoped, Ok(Some(_))) {
                store.action_interner_mut().rollback(checkpoint);
            }
            if let Some(prepared) = scoped? {
                return Ok(Box::new(prepared));
            }
        }
        let reconcile = BundleReconcile {
            scopes: None,
            ..reconcile
        };
        let prepared = self
            .prepare_reload(bundle, entry, store, options, tree, reconcile)
            .and_then(|(mut candidate, mut staging)| {
                let plan = self.plan_reload(&mut candidate, &staging, tree, store, reconcile)?;
                candidate.admit_virtual_extents(&mut staging, tree, store, |index| {
                    plan.previous[index]
                        .map(|prior| self.nodes[prior].node)
                        .or_else(|| plan.reopening.get(&index).map(|exit| exit.node))
                })?;
                let mut prepared = Box::new(PreparedReload {
                    candidate,
                    staging: scoped::Staging::owned(staging),
                    plan,
                    events: None,
                    anchors: Default::default(),
                });
                if reconcile.admission != ReconcileAdmission::Deferred {
                    self.admit_mount_reconciliation(
                        tree,
                        store,
                        &mut prepared,
                        reconcile.admission,
                    )?;
                }
                Ok(prepared)
            });
        if prepared.is_err() {
            store.action_interner_mut().rollback(checkpoint);
        }
        prepared
    }

    fn scope_boundaries_allow_staging(
        &self,
        selection: ScopeSelection<'_>,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        let dirty = self.invalidation.as_ref();
        if dirty.is_some_and(|dirty| {
            // Standalone flushes can close a layer in the same update as a
            // structural change, before any exit snapshot exists.
            dirty.has_dynamic_attachment()
                || dirty.needs_portal_admission(self, tree, store, environment)
        }) || selection.frames.iter().any(|&frame| {
            let instance = &self.instances[frame];
            reads_lexical_direction(&self.bundle, instance, |anchor| anchor.is_some())
        }) {
            return false;
        }
        selection.indices.iter().all(|&scope| {
            let parent = self.scopes[scope].parent;
            let node = parent.map_or(self.root, |parent| self.nodes[parent].node);
            // The staged range lacks its controller's other parts, a live
            // exit ancestor's snapshot, and pending lexical direction overrides.
            self.part_owner_index(parent).is_none()
                && !tree.is_exiting_snapshot(node)
                && !crate::store::in_closing_layer(tree, node, &self.closing_layers)
                && !crate::store::in_closing_layer(tree, node, store.closing_layers())
                && std::iter::successors(Some(node), |&node| tree.parent(node)).all(|node| {
                    tree.authored_layout_direction(node)
                        .is_none_or(|direction| {
                            direction == fret_core::layout::LayoutDirection::Inherit
                        })
                        && self.node_index(node).is_none_or(|index| {
                            dirty.is_none_or(|dirty| !dirty.projects_direction(index))
                        })
                })
        })
    }

    fn scope_changes_external_links(
        &self,
        selection: ScopeSelection<'_>,
        candidate: &Self,
    ) -> bool {
        // A new handle in a surviving lexical frame can resolve an attachment
        // whose directive lies outside the staged range, including a parked portal.
        self.invalidation.as_ref().is_some_and(|dirty| {
            selection
                .frames
                .iter()
                .zip(&candidate.instances)
                .any(|(&live, staged)| {
                    staged
                        .handles
                        .keys()
                        .any(|&hash| dirty.attachment_reads_handle(live, hash))
                })
        }) || selection
            .indices
            .iter()
            .any(|&scope| self.scopes[scope].parent.is_some())
            && candidate.instances[selection.frames.len()..]
                .iter()
                .any(|instance| {
                    // A missing staged anchor here represents the lexical boundary.
                    // Keep value bindings that read it in the complete candidate.
                    reads_lexical_direction(&candidate.bundle, instance, |anchor| anchor.is_none())
                })
    }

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
                return Err(super::theme_scope_quota());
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
        let openings = prepared.new_overlays(self, tree, false);
        if prepared.plan.scoped.is_none() {
            prepared.admit_retained_boundaries(self, tree, store)?;
        }
        let PreparedReload {
            candidate,
            staging,
            plan,
            events,
            ..
        } = prepared;
        if let Some(scoped) = &plan.scoped {
            *events = scoped.prepare_events(self, candidate, tree, store)?;
            return Ok(());
        }
        let retained = |index: usize| {
            plan.previous[index]
                .map(|prior| self.nodes[prior].node)
                .or_else(|| plan.reopening.get(&index).map(|exit| exit.node))
        };
        let parents: Vec<_> = candidate
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (retained(index), node.parent))
            .collect();
        tree.check_mount_reparenting(self.root, &parents, |node| {
            plan.unregistering_layers.contains(&node)
        })
        .map_err(tree_error)?;
        candidate.check_sandbox_expansion()?;
        candidate.sandbox_gpu = candidate.preflight_sandbox_gpu()?;
        candidate.check_sandbox_scope_replacement(tree, self.root, openings, |node| {
            plan.removed_openings.contains(&node) || plan.released_openings.contains(&node)
        })?;
        let staging = staging.tree_mut()?;
        if plan.replacement {
            candidate.prepare_virtual_reload(staging, tree, store, retained)?;
        }
        plan.shortcuts = candidate.prepare_shortcuts(staging, store)?;
        plan.choreography = candidate.admit_choreography(
            self,
            (tree, staging),
            store,
            plan.replacement,
            (retained, |node| {
                plan.closing
                    .iter()
                    .any(|exit| exit.nodes.iter().any(|exiting| exiting.node == node))
                    || plan.exit_removals.contains(&node)
            }),
        )?;
        *events = candidate.prepare_events(tree, store)?;
        candidate.sandbox_surface = self.sandbox_surface;
        if candidate.sandbox.is_some() {
            let retained = if !plan.closing.is_empty()
                || !plan.closing_layers.is_empty()
                || !plan.exit_removals.is_empty()
            {
                self.sandbox_gpu_budget()
            } else if self.row_exits.iter().any(|exit| {
                !plan.reopened_roots.contains(&exit.root)
                    && !plan.retiring_roots.contains(&exit.root)
                    && exit.is_running(tree, store, (self.tree, self.root))
            }) || self.has_portal_exit(tree)
                || !self.exit_removals.is_empty()
                || !self.frozen_bindings.is_empty()
            {
                self.sandbox_retained_gpu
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

    pub(super) fn publish_reconciliation(
        &mut self,
        mut prepared: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        if prepared.plan.scoped.is_some() {
            let parents = std::mem::take(&mut prepared.plan.scope_parents);
            if let Some(dirty) = &mut self.invalidation {
                dirty.scoped_handles_changed();
            }
            self.commit_scoped(prepared, tree, store)?;
            if !self.focus_policy_sites.is_empty() {
                let ancestors: FxHashSet<_> = parents
                    .into_iter()
                    .flat_map(|parent| std::iter::successors(Some(parent), |&id| tree.parent(id)))
                    .collect();
                self.refresh_focus_policies(
                    tree,
                    store,
                    |node| ancestors.contains(&node),
                    &Default::default(),
                );
            }
        } else {
            self.commit_reload(prepared, tree, store)?;
        }
        MountCommitPipeline::finish(self, tree, store);
        Ok(())
    }

    fn prepare_reload(
        &self,
        bundle: &FretBundle,
        entry: &str,
        store: &mut DataStore,
        mut options: BundleMountOptions<'_>,
        tree: &UiTree,
        reconcile: BundleReconcile<'_>,
    ) -> Result<(Self, UiTree), BundleError> {
        options.parent = None;
        let adapters = options.virtual_adapters.cloned().unwrap_or_default();
        let mut edit_pins = EditPins::default();
        if !reconcile.reset {
            for (adapter, windows) in &self.virtual_windows {
                if self.virtual_revisions.get(adapter).copied().flatten()
                    != adapters.get(adapter).map(super::adapter_revision)
                {
                    self.capture_edit_pins(tree, adapter, &adapters, &mut edit_pins)?;
                } else {
                    for window in windows.iter().filter(|window| !window.edit_pins.is_empty()) {
                        let pins: SmallVec<_> = window
                            .edit_pins
                            .iter()
                            .filter(|pin| pin.active(tree))
                            .cloned()
                            .collect();
                        if !pins.is_empty() {
                            edit_pins.insert(window.identity, pins);
                        }
                    }
                }
            }
        }
        let reconcile = BundleReconcile {
            edit_pins: Some(&edit_pins),
            prior_tree: Some(tree),
            restricted_interaction: options.sandbox.is_some()
                || !tree.same_interaction_mount(self.root, NodeId::default()),
            ..reconcile
        };
        let options = BundleMountOptions {
            virtual_adapters: Some(&adapters),
            ..options
        };
        let mut staging = UiTree::new();
        MountCommitPipeline::stage_for_root(tree, store, self.root, &mut staging);
        let mut candidate =
            bundle.mount_candidate(entry, &mut staging, store, options, Some((self, reconcile)))?;
        candidate.host_environment = self.host_environment;
        candidate.virtual_placements.clear();
        candidate.virtual_scrolls.clear();
        for (adapter, windows) in &mut candidate.virtual_windows {
            let next = candidate
                .virtual_adapters
                .get(adapter)
                .ok_or(rom::INVALID)?;
            for window in windows {
                window.geometry = WindowGeometry::default();
                if let Some((prior, old)) = self
                    .virtual_windows
                    .get(adapter)
                    .and_then(|windows| {
                        windows
                            .iter()
                            .find(|prior| prior.identity == window.identity)
                    })
                    .zip(self.virtual_adapters.get(adapter))
                    && let Some(parent) = prior.parent
                {
                    let parent = self.nodes[parent].node;
                    window.geometry.restore_from(
                        prior,
                        old,
                        WindowTracks {
                            snapshot: next,
                            admitted: &window.admitted,
                            budget: window.budget,
                        },
                        ReadingView {
                            scroll: tree.scroll_offset(parent),
                            axes: prior.scroll_axes(&self.nodes, tree),
                            layout: tree.surface_geometry_revision(parent),
                        },
                    )?;
                }
            }
        }
        for (&seat, &generation) in &self.seat_generations {
            if let Some(next) = candidate.seat_generations.get_mut(&seat) {
                *next = generation;
            }
        }
        let mut prior_ids = Vec::new();
        for layer in &self.mods {
            if !layer.active
                || tree.mod_runtime_state(layer.id) != Some(super::ModRuntimeState::Active)
            {
                continue;
            }
            if let Ok(admission) = candidate.mount_mod(&layer.archive, &mut staging, store)
                && let Some(id) = admission.id
            {
                prior_ids.push((id, layer.id));
            }
        }
        candidate.refresh(&mut staging, store)?;
        candidate.install_layout_scopes(&mut staging, store, Some(self))?;
        // The staged topology must admit every query scope before the live tree is edited.
        candidate.install_queries(&mut staging, store)?;
        candidate.link_choreography(&mut staging, store)?;
        for (role, seat) in &candidate.input_roles {
            let generation = self
                .input_roles
                .iter()
                .any(|(prior_role, prior_seat)| (prior_role, prior_seat) == (role, seat))
                .then(|| self.role_generations.get(role).copied())
                .flatten();
            if let Some(next) = candidate.role_generations.get_mut(role) {
                *next = generation.unwrap_or_else(|| tree.input_seat_generation(*seat));
            }
        }
        candidate.presentation_seat_generation =
            if candidate.presentation_seat == self.presentation_seat {
                self.presentation_seat_generation
            } else {
                tree.input_seat_generation(candidate.presentation_seat)
            };
        for (layer, (staged, prior)) in candidate.mods.iter_mut().zip(prior_ids) {
            if layer.id != staged {
                return Err(rom::INVALID.into());
            }
            layer.id = prior;
        }
        Ok((candidate, staging))
    }

    fn plan_reload(
        &self,
        candidate: &mut Self,
        staging: &UiTree,
        tree: &UiTree,
        store: &DataStore,
        BundleReconcile {
            replacement,
            reset,
            window_only,
            scopes: selected_scopes,
            ..
        }: BundleReconcile<'_>,
    ) -> Result<ReloadPlan, BundleError> {
        let mut reset_sessions = BTreeSet::new();
        let mut unregistering_layers = BTreeSet::new();
        let mut rebind_parts = BTreeSet::new();
        let affected = || {
            selected_scopes
                .into_iter()
                .flat_map(|scopes| scopes.indices)
                .flat_map(|&i| self.scopes[i].expansion.nodes.clone())
                .chain(
                    selected_scopes
                        .is_none()
                        .then_some(0..self.nodes.len())
                        .into_iter()
                        .flatten(),
                )
        };
        let indices = candidate.prior_indices.take().ok_or(rom::INVALID)?;
        let prior_state = PriorState::borrow(self, &indices);
        let old_indices = &prior_state.indices.nodes;
        let mut next_by_old = FxHashMap::default();
        let new_indices = unique_indices(candidate.nodes.iter().map(|node| node.identity));
        let same_schemas = theme_schemas(self) == theme_schemas(candidate);
        let mut previous = Vec::with_capacity(candidate.nodes.len());
        let mut key_changed = Vec::with_capacity(candidate.nodes.len());
        let mut retained = BTreeSet::new();
        let mut retiring_scopes = BTreeSet::new();
        let mut reopening = BTreeMap::new();
        let mut reopened_roots = BTreeSet::new();
        let mut retired_exit_nodes = Vec::new();
        let mut reversing_exits = SmallVec::new();
        let mut entering_exits = SmallVec::new();
        for exit in &self.row_exits {
            let running = exit.is_running(tree, store, (self.tree, self.root));
            let returns = new_indices.get(&exit.identity).is_some_and(Option::is_some);
            if !replacement && !reset && running && returns {
                reopened_roots.insert(exit.root);
                reversing_exits.extend(
                    exit.participants
                        .iter()
                        .copied()
                        .filter(|&node| node != exit.root)
                        .chain(std::iter::once(exit.root))
                        .filter(|&node| !self.foreign_portal_opening(node, tree)),
                );
                for &node in &exit.nodes {
                    if let Some(&Some(index)) = new_indices.get(&node.identity) {
                        reopening.insert(index, node);
                        retained.insert(node.node);
                        if node.owned_scope.is_some() {
                            retiring_scopes.insert(node.node);
                        }
                    } else {
                        retired_exit_nodes.push(node.node);
                    }
                }
            } else if reset || !running || replacement && returns {
                retired_exit_nodes.push(exit.root);
            }
        }
        let mut scopes = 0;
        for (next, node) in candidate.nodes.iter().enumerate() {
            let kind = staging.kind(node.node).ok_or(rom::INVALID)?;
            let parent_key_changed = node.parent.is_some_and(|parent| key_changed[parent]);
            let identity_match = old_indices
                .get(&node.identity)
                .copied()
                .flatten()
                .filter(|_| new_indices.get(&node.identity).is_some_and(Option::is_some));
            let self_key_changed = identity_match
                .is_some_and(|index| tree.key(self.nodes[index].node) != staging.key(node.node));
            let node_key_changed = parent_key_changed || self_key_changed;
            let prior = identity_match.filter(|&index| {
                let old = &self.nodes[index];
                !node_key_changed
                    && old.tag == node.tag
                    && old.secret == node.secret
                    && tree.kind(old.node).is_some_and(|live| {
                        let live = if old.material {
                            &old.defaults.kind
                        } else {
                            live
                        };
                        let kind = if node.material {
                            &node.defaults.kind
                        } else {
                            kind
                        };
                        matches!(node.tag.as_str(), "image" | "icon")
                            || std::mem::discriminant(live) == std::mem::discriminant(kind)
                    })
            });
            key_changed.push(node_key_changed);
            let retained_scope = prior.filter(|&index| self.nodes[index].theme_scope.is_some());
            let keep_scope = retained_scope.is_some() && node.theme_scope.is_some() && same_schemas;
            if let Some(index) = prior {
                reopening.remove(&next);
                let old = &self.nodes[index];
                retained.insert(old.node);
                if node.part_name.is_some()
                    && self.part_owner_index(old.parent).map(Some)
                        != candidate
                            .part_owner_index(node.parent)
                            .map(|owner| previous[owner])
                {
                    rebind_parts.insert(old.node);
                }
                let writebacks_changed = !self.same_writebacks(candidate, old, node);
                let editor_config_changed = (old.defaults.editor.is_some()
                    || node.defaults.editor.is_some())
                    && tree.text_edit(old.node).is_some_and(|edit| {
                        edit.config()
                            != staging
                                .text_edit(node.node)
                                .and_then(fret_core::text::TextEditState::config)
                    });
                if writebacks_changed || editor_config_changed {
                    reset_sessions.insert(old.node);
                }
                if resets_portal(old, node, reset || reset_sessions.contains(&old.node))
                    && !self.foreign_portal_opening(old.node, tree)
                {
                    unregistering_layers.insert(old.node);
                }
                if retained_scope.is_some() && !keep_scope {
                    retiring_scopes.insert(self.nodes[index].node);
                }
                if tree.is_exit_snapshot_root(old.node)
                    && !self.foreign_portal_opening(old.node, tree)
                    && (old.exiting && node.visible || staging.layer_surface(node.node).is_some())
                {
                    reversing_exits.push(old.node);
                }
                if old.visible
                    && !node.visible
                    && !node.gates.is_empty()
                    && tree.bounds(old.node).is_some()
                    && tree.can_retain_exit(old.node)
                {
                    entering_exits.push(old.node);
                }
            }
            if node.theme_scope.is_some() && !keep_scope {
                let live = prior
                    .map(|index| {
                        let old = &self.nodes[index];
                        (old.node, old.theme_scope)
                    })
                    .or_else(|| {
                        reopening
                            .get(&next)
                            .map(|exit| (exit.node, exit.owned_scope))
                    });
                if live
                    .is_some_and(|(root, previous)| !tree.can_replace_theme_anchor(root, previous))
                {
                    return Err(super::mount_error(
                        "E310",
                        "theme anchor cannot be replaced",
                    ));
                }
                scopes += 1;
            }
            if let Some(old) = prior {
                next_by_old.insert(old, next);
            }
            previous.push(prior);
        }

        let mut closing_layers = SmallVec::new();
        // An authored close can freeze a retained portal in this commit,
        // before any of its removed descendants are eligible for retirement.
        for &index in &candidate.portal_sites {
            if matches!(
                candidate.portal_bindings.get(&candidate.nodes[index].node),
                Some(super::portal_binding::PortalBinding::Closed)
            ) && let Some(prior) = previous[index]
            {
                let root = self.nodes[prior].node;
                if tree.layer_open_generation(root).is_some()
                    && tree.can_retain_exit(root)
                    && !self.foreign_portal_opening(root, tree)
                {
                    closing_layers.push(root);
                }
            }
        }
        for layer in tree.layers().paint_order() {
            let root = layer.root;
            if tree.layer_open_generation(root).is_none() || !tree.can_retain_exit(root) {
                continue;
            }
            let Some(owner) = self
                .node_index(root)
                .and_then(|index| self.layer_part_owner(index))
            else {
                continue;
            };
            let Some(property) = self.presence_property(owner) else {
                continue;
            };
            let old = self.nodes[owner].node;
            if self
                .active_property(store, old, property)
                .and_then(UiValue::as_bool)
                != Some(true)
            {
                continue;
            }
            if let Some(index) = next_by_old.get(&owner).copied()
                && candidate.presence_property(index) == Some(property)
                && candidate
                    .candidate_property(
                        Some(&prior_state),
                        store,
                        candidate.nodes[index].node,
                        property,
                    )
                    .and_then(UiValue::as_bool)
                    == Some(false)
            {
                closing_layers.push(root);
            }
        }

        let mut retiring = BTreeSet::new();
        let mut retiring_roots = Vec::new();
        let mut exit_removals = Vec::new();
        let mut pending = Vec::new();
        let mut closing = Vec::new();
        let mut frozen = BTreeSet::new();
        let choreography_targets: BTreeSet<_> = self.choreography_targets().collect();
        let indices_by_id: BTreeMap<_, _> = affected()
            .map(|index| {
                let node = &self.nodes[index];
                (node.node, node)
            })
            .collect();
        for id in affected()
            .map(|index| self.nodes[index].node)
            .chain(retired_exit_nodes)
        {
            if retained.contains(&id)
                || retiring.contains(&id)
                || frozen.contains(&id)
                || tree.kind(id).is_none()
            {
                continue;
            }
            // An admitted candidate can remove children while their retained parent
            // is still painting an exit snapshot. Retire the authored routes now and
            // leave the physical children until the snapshot settles or reverses.
            if std::iter::successors(tree.parent(id), |&node| tree.parent(node)).any(|node| {
                retained.contains(&node)
                    && (closing_layers.contains(&node)
                        || tree.is_exiting_snapshot(node)
                            && tree
                                .pseudo_state(node)
                                .contains(fret_core::PseudoState::EXITING))
            }) {
                exit_removals.push(id);
                pending.push(id);
                while let Some(node) = pending.pop() {
                    if !retained.contains(&node) && frozen.insert(node) {
                        pending.extend_from_slice(tree.children(node));
                    }
                }
                continue;
            }
            if !replacement
                && !reset
                && let Some(old) = indices_by_id.get(&id)
                && (old.keyed_row || old.structural_branch)
                && old.visible
                && tree.bounds(id).is_some()
            {
                let mut branch = vec![id];
                let mut cursor = 0;
                while let Some(&node) = branch.get(cursor) {
                    branch.extend_from_slice(tree.children(node));
                    cursor += 1;
                }
                let participants = branch
                    .iter()
                    .copied()
                    .filter(|&node| {
                        tree.is_painted(node)
                            && !tree.is_exiting_snapshot(node)
                            && tree.can_retain_exit(node)
                    })
                    .collect::<Vec<_>>();
                if (!participants.is_empty()
                    || branch
                        .iter()
                        .any(|node| choreography_targets.contains(node)))
                    && branch.iter().all(|node| !retained.contains(node))
                {
                    let nodes = branch
                        .iter()
                        .filter_map(|node| indices_by_id.get(node))
                        .map(|node| ExitingNode {
                            identity: node.identity,
                            node: node.node,
                            owned_scope: node.theme_scope,
                            projection: ProjectionOwnership::capture(node),
                        })
                        .collect();
                    frozen.extend(branch);
                    closing.push(RowExit {
                        root: id,
                        identity: old.identity,
                        nodes,
                        participants,
                        motion: BTreeMap::new(),
                    });
                    continue;
                }
            }
            retiring_roots.push(id);
            pending.push(id);
            while let Some(id) = pending.pop() {
                if !retained.contains(&id) && retiring.insert(id) {
                    pending.extend_from_slice(tree.children(id));
                }
            }
        }
        let removed_openings = if retiring.is_empty() && unregistering_layers.is_empty() {
            SmallVec::new()
        } else {
            tree.layers_removed_with(|node| {
                retiring.contains(&node) || unregistering_layers.contains(&node)
            })
        };
        Ok(ReloadPlan {
            scoped: None,
            scope_parents: selected_scopes
                .into_iter()
                .flat_map(|selection| selection.indices)
                .map(|&index| {
                    self.scopes[index]
                        .parent
                        .map_or(self.root, |parent| self.nodes[parent].node)
                })
                .collect(),
            window_nodes: window_only.then(|| self.changed_window_nodes(candidate, &previous)),
            previous,
            next_by_old,
            indices,
            retiring_roots,
            retiring_scopes,
            scope_additions: scopes,
            retiring_nodes: retiring,
            reversing_exits,
            entering_exits,
            closing_layers,
            immediate_layer_closes: SmallVec::new(),
            unregistering_layers,
            removed_openings,
            released_openings: SmallVec::new(),
            exit_removals,
            closing,
            reopening,
            reopened_roots,
            same_schemas,
            replacement,
            reset,
            reset_sessions,
            rebind_parts,
            shortcuts: Vec::new(),
            choreography: Default::default(),
        })
    }

    fn changed_window_nodes(&self, candidate: &Self, previous: &[Option<usize>]) -> Vec<usize> {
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
                    .find(|earlier| earlier.identity == window.identity)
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

    fn commit_reload(
        &mut self,
        PreparedReload {
            mut candidate,
            staging,
            mut plan,
            events,
            anchors,
        }: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        let mut ids = BTreeMap::new();
        candidate.root = self.root;
        candidate.tree = self.tree;
        {
            candidate.binding_mount = self.binding_mount;
        }
        candidate.lifetime = self.lifetime.clone();
        for &node in &plan.unregistering_layers {
            tree.unregister_layer(node);
        }
        for node in plan.immediate_layer_closes.drain(..) {
            let _ = tree.retire_layer(node);
        }
        if candidate.sandbox.is_some() {
            tree.close_layers_for_mount_replacement(&plan.removed_openings);
        }
        candidate.install_sandbox_scope(tree)?;
        for &parent in self.virtual_scrolls.keys() {
            if tree.kind(parent).is_none() {
                continue;
            }
            tree.node_mut(parent)
                .map_err(tree_error)?
                .set_scroll_content_extent([0.0; 2])
                .map_err(tree_error)?;
        }
        self.release_preview_paint(tree);
        plan.reverse_exits(self, tree);
        // Reversals thaw existing snapshots here. This plan's pending removals
        // stay attached until its newly closing layers establish their snapshots.
        MountCommitPipeline::begin(self, tree, store);
        candidate.closing_layers = plan.closing_layers;
        let reset_sessions = plan.reset_sessions;
        let window_nodes = plan.window_nodes;
        if plan.reset {
            for node in &self.nodes {
                tree.reset_interactive_state(node.node);
            }
        }
        let reset_focus: Vec<_> = tree
            .focused_seats()
            .filter(|(_, id)| reset_sessions.contains(id))
            .collect();
        for &(seat, id) in &reset_focus {
            let _ = tree.cancel_text_editing(id);
            tree.clear_focus_for_seat(seat);
        }
        for &id in &reset_sessions {
            tree.reset_interactive_state(id);
            tree.retire_occupant(id).ok_or(rom::INVALID)?;
        }
        if plan.replacement {
            self.retire_positional_drags(tree);
            let owner = std::sync::Arc::downgrade(&self.lifetime);
            for (&node, config) in &self.drag {
                config.renew_source(tree, node, owner.clone());
            }
        }

        for (index, (node, &prior)) in candidate.nodes.iter_mut().zip(&plan.previous).enumerate() {
            let staged_node = node.node;
            if let Some(index) = prior {
                let old = &self.nodes[index];
                node.node = old.node;
                if old.features.has(super::dirty::Features::COMMAND_CONTEXT)
                    && !node.features.has(super::dirty::Features::COMMAND_CONTEXT)
                {
                    tree.set_owned_command_context_slots(
                        node.node,
                        [],
                        std::sync::Arc::downgrade(&self.lifetime),
                    );
                }
                if !plan.reset
                    && !reset_sessions.contains(&old.node)
                    && old.input_role == node.input_role
                    && let Some(observation) = self.focus_observations.remove(&old.node)
                {
                    candidate.focus_observations.insert(node.node, observation);
                }
                if plan.rebind_parts.contains(&node.node)
                    || plan.replacement
                        && match (
                            crate::schema::registered_tag(&self.tags, &old.tag),
                            crate::schema::registered_tag(&candidate.tags, &node.tag),
                        ) {
                            (Some(old), Some(next)) => !old.is_compatible_with(next),
                            (None, None) => false,
                            _ => true,
                        }
                    || old.part_name != node.part_name
                    || old.self_part != node.self_part
                    || old.parts != node.parts
                {
                    candidate.changed_parts.insert(node.node);
                }
                if resets_portal(old, node, plan.reset || reset_sessions.contains(&old.node))
                    && self
                        .portal_bindings
                        .remove(&old.node)
                        .is_some_and(|binding| binding.controlled_placement().is_some())
                {
                    self.changed_properties.insert(old.node);
                }
            } else if let Some(exit) = plan.reopening.get(&index) {
                node.node = exit.node;
            } else {
                let kind = staging.kind(staged_node).ok_or(rom::INVALID)?;
                node.node = tree.spawn(kind.clone(), node.defaults.style.clone());
                if node.defaults.semantics.is_some() {
                    tree.node_mut(node.node)
                        .map_err(tree_error)?
                        .set_semantics(node.defaults.semantics.clone())
                        .map_err(tree_error)?;
                }
            }
            if let Some(key) = staging
                .key(staged_node)
                .filter(|key| tree.key(node.node) != Some(key))
            {
                tree.node_mut(node.node)
                    .map_err(tree_error)?
                    .set_key(key)
                    .map_err(tree_error)?;
            }
            ids.insert(staged_node, node.node);
        }
        if plan.replacement {
            candidate.rebind_virtual_geometry(|node| ids[&node]);
        }
        for (staged, anchor) in anchors
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            if let Some(&node) = ids.get(&staged) {
                let _ = anchor.set(node);
            }
        }

        let managed: BTreeSet<_> = ids.values().copied().collect();
        let parent_of = |mount: &Self, node: &super::Retained| {
            node.parent
                .map_or(mount.root, |index| mount.nodes[index].node)
        };
        let mut order: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
        let mut structure = super::controls::StructureChanges::default();
        for (node, &prior) in candidate.nodes.iter().zip(&plan.previous) {
            let parent = parent_of(&candidate, node);
            let original = prior.map(|index| parent_of(self, &self.nodes[index]));
            structure.record_parent(node.node, original, Some(parent));
            if let Some(original) = original.filter(|&id| id != parent) {
                order.entry(original).or_default();
            }
            order.entry(parent).or_default().push(node.node);
        }
        let mut removed_host_attachments = BTreeSet::new();
        for node in self
            .nodes
            .iter()
            .filter(|node| !managed.contains(&node.node))
        {
            let parent = parent_of(self, node);
            structure.record_parent(node.node, Some(parent), None);
            order.entry(parent).or_default();
            // A slot used for Rust children has an observable lifetime even if
            // the host attached those children before its first delta drain.
            if MountCommitPipeline::has_host_children(self, tree, node.node) {
                removed_host_attachments.insert(node.node);
            }
        }
        order.retain(|parent, _| *parent == self.root || managed.contains(parent));
        for (&parent, children) in &order {
            structure.record_order(
                parent,
                tree.children(parent)
                    .iter()
                    .copied()
                    .filter(|&child| self.node_index(child).is_some()),
                children.iter().copied(),
            );
        }
        for node in &candidate.nodes {
            let parent = parent_of(&candidate, node);
            if tree.parent(node.node) != Some(parent) {
                tree.append_child(parent, node.node).map_err(tree_error)?;
            }
        }
        // Reparenting rescues retained children of obsolete containers. Retire the
        // old scopes before using the slots reserved for their replacements.
        for old in plan.retiring_roots {
            retire_subtree(tree, store, old);
        }
        candidate.exit_removals = std::mem::take(&mut self.exit_removals);
        candidate.exit_removals.extend(plan.exit_removals);
        let mut reopened_motion = BTreeMap::new();
        for mut exit in std::mem::take(&mut self.row_exits) {
            if plan.reopened_roots.contains(&exit.root) {
                reopened_motion.append(&mut exit.motion);
            } else if tree.kind(exit.root).is_some() {
                candidate.row_exits.push(exit);
            }
        }
        for id in &plan.retiring_scopes {
            tree.unmount_theme_scope(*id);
        }
        // Use the staged lexical themes before reevaluating component arguments
        // against the live tree. Retain the installed scope for unchanged masks.
        for (node, &prior) in candidate.nodes.iter_mut().zip(&plan.previous) {
            if node.theme_scope.is_none() {
                continue;
            }
            if let Some(old) = prior
                .map(|index| &self.nodes[index])
                .filter(|old| plan.same_schemas && old.theme_scope.is_some())
            {
                node.theme_scope = old.theme_scope;
                node.theme_context = old.theme_context;
                let themes = std::mem::replace(&mut node.themes, old.themes.clone());
                if !tree.is_exiting_snapshot(node.node)
                    && !crate::store::in_closing_layer(tree, node.node, &candidate.closing_layers)
                {
                    node.publish_theme_selection(
                        themes,
                        &candidate.pools,
                        self.pools.theme_coverage(&old.themes),
                        tree,
                    )?;
                }
            } else {
                node.theme_scope = Some(
                    tree.mount_theme_scope(
                        node.node,
                        super::ThemeContextId(node.theme_context),
                        candidate.pools.theme_coverage(&node.themes),
                    )
                    .ok_or(rom::QUOTA)?,
                );
            }
        }
        let containers: BTreeSet<_> = candidate
            .nodes
            .iter()
            .filter(|node| node.host_container)
            .map(|node| node.node)
            .collect();
        for (parent, children) in order {
            let current = tree.children(parent);
            let mut next = Vec::with_capacity(current.len());
            if containers.contains(&parent) {
                let mut authored = children.into_iter();
                for &id in current {
                    if managed.contains(&id) {
                        next.extend(authored.next());
                    } else {
                        next.push(id);
                    }
                }
                next.extend(authored);
            } else {
                next.extend(children);
                next.extend(current.iter().copied().filter(|id| !managed.contains(id)));
            }
            if current != next {
                tree.reorder_children(parent, &next).map_err(tree_error)?;
            }
        }
        for instance in &mut candidate.instances {
            instance.handles.retain(|_, (_, node)| {
                if let Some(&live) = ids.get(node) {
                    *node = live;
                    true
                } else {
                    false
                }
            });
        }
        for attachment in &mut candidate.decorators {
            attachment.decorator = ids[&attachment.decorator];
            attachment.primary = ids[&attachment.primary];
        }
        for layer in &self.mods {
            if !candidate.mods.iter().any(|next| next.id == layer.id) {
                tree.rollback_mod_runtime(layer.id);
            }
        }
        for layer in &mut candidate.mods {
            layer.node_usage = self
                .mods
                .iter_mut()
                .find(|old| old.id == layer.id)
                .map_or_else(Default::default, |old| std::mem::take(&mut old.node_usage));
            layer
                .node_usage
                .retain(|&node, _| tree.kind(node).is_some());
            layer.usage = None;
        }
        candidate.mod_removals = None;
        // Staging validated the candidate but its playheads belong to a different tree.
        // Rebuild cached tracks with the newly bound action grants and token scopes.
        candidate.motion_generation = self
            .motion_generation
            .wrapping_add(u64::from(plan.replacement));
        candidate.structure_generation = self.structure_generation.wrapping_add(1);
        for (index, (node, &prior)) in candidate.nodes.iter_mut().zip(&plan.previous).enumerate() {
            let mut old = prior.map(|index| &mut self.nodes[index]);
            let reopening = plan.reopening.get(&index);
            node.exiting =
                old.as_ref().is_some_and(|old| old.exiting) && tree.is_exiting_snapshot(node.node);
            node.visible = old.as_ref().is_some_and(|old| old.visible) || reopening.is_some();
            let projection = old.as_deref().map_or_else(
                || reopening.map_or_else(ProjectionOwnership::default, |exit| exit.projection),
                ProjectionOwnership::capture,
            );
            projection.restore(node);
            // Reopening reuses the snapshot's kind, even when the staged
            // material no longer resolves. Clear that projection during publish.
            node.material = matches!(node.defaults.kind, super::NodeKind::Box)
                && matches!(tree.kind(node.node), Some(super::NodeKind::Custom { .. }));
            let reset_node = plan.reset || reset_sessions.contains(&node.node);
            if reset_node {
                node.authored_display = None;
            }
            node.projected_text_hash = if !reset_node {
                old.as_ref().and_then(|old| old.projected_text_hash)
            } else {
                None
            };
            node.host_slot_style = if !reset_node && node.host_slot.is_some() {
                old.as_mut().and_then(|old| old.host_slot_style.take())
            } else {
                None
            };
            node.motion = old
                .and_then(|old| old.motion.take())
                .or_else(|| reopened_motion.remove(&node.node));
        }
        candidate.drag = std::mem::take(&mut self.drag);
        candidate.properties = std::mem::take(&mut self.properties);
        candidate.transition_values = std::mem::take(&mut self.transition_values);
        candidate
            .transition_values
            .retain(|id, _| managed.contains(id));
        candidate.property_scratch = std::mem::take(&mut self.property_scratch);
        candidate.frozen_bindings = std::mem::take(&mut self.frozen_bindings);
        candidate.frozen_bindings.retain(|id| managed.contains(id));
        if window_nodes.is_some() {
            candidate.computed_styles = std::mem::take(&mut self.computed_styles);
            candidate
                .computed_styles
                .retain(|id, _| managed.contains(id));
            candidate.node_cursors = std::mem::take(&mut self.node_cursors);
            candidate.node_cursors.retain(|id, _| managed.contains(id));
        } else {
            candidate.computed_styles.clear();
            candidate.node_cursors.clear();
        }
        candidate.control_properties = std::mem::take(&mut self.control_properties);
        candidate
            .control_properties
            .retain(|id, _| managed.contains(id));
        candidate.scroll_reveals = std::mem::take(&mut self.scroll_reveals);
        candidate
            .scroll_reveals
            .retain(|id, _| managed.contains(id));
        candidate.properties.retain(|id, _| managed.contains(id));
        candidate.published_textures.clear();
        if self.bundle.same_image(&candidate.bundle) {
            candidate.published_textures = std::mem::take(&mut self.published_textures);
            candidate
                .published_textures
                .retain(|id, _| managed.contains(id));
        }
        candidate.inspected_node = self
            .inspected_node
            .filter(|id| managed.contains(&id.node) && id.is_live_in(tree));
        candidate.pseudo_previews = std::mem::take(&mut self.pseudo_previews);
        candidate
            .pseudo_previews
            .retain(|id, (occupant, _)| managed.contains(id) && occupant.is_live_in(tree));
        let exiting_portals: BTreeSet<_> = candidate
            .row_exits
            .iter()
            .chain(&plan.closing)
            .flat_map(|exit| exit.nodes.iter().map(|node| node.node))
            .collect();
        candidate.portal_bindings = std::mem::take(&mut self.portal_bindings);
        candidate
            .portal_bindings
            .retain(|&id, _| managed.contains(&id) || exiting_portals.contains(&id));
        candidate.changed_properties.clear();
        candidate.presence_changes.clear();
        let prune_portals = plan.replacement || !structure.is_empty();
        candidate.inherit_control_changes(self, &managed, structure, removed_host_attachments);
        let indices = 0..candidate.nodes.len();
        MountCommitPipeline::structure(&mut candidate, tree, indices);

        for (index, &prior) in plan.previous.iter().enumerate() {
            let Some(old_index) = prior else { continue };
            let next = &candidate.nodes[index];
            let old = &self.nodes[old_index];
            let next_parent_role = next
                .parent
                .and_then(|parent| candidate.nodes[parent].input_role.as_deref());
            let old_parent_role = old
                .parent
                .and_then(|parent| self.nodes[parent].input_role.as_deref());
            // A replacement can change subscriptions or action routes while its
            // evaluated properties stay equal.
            if plan.replacement && next.host_container && next.host_slot.is_none()
                || next.input_role != old.input_role
                || next_parent_role != old_parent_role
            {
                candidate.changed_properties.insert(next.node);
            }
        }
        let preserved_routes = if !plan.reset {
            let mut map = super::events::PreservedRoutes::new();
            for &id in &managed {
                if !reset_sessions.contains(&id)
                    && let Some(routes) = store.bundle_route_fingerprints(tree.id(), id)
                {
                    map.insert(id, routes);
                }
            }
            (!map.is_empty()).then_some(map)
        } else {
            None
        };
        let query_hosts = candidate
            .queries
            .rebind(|id| ids[&id], &self.queries, tree)?;
        self.clear_event_routes(tree, store);
        let surface = self.sandbox_presentation_surface(tree);
        candidate.publish_sandbox_gpu(Some(self), store, surface);
        let mut previous = std::mem::replace(self, candidate);
        if prune_portals {
            tree.retain_declarative_portals(self.root, |id| {
                self.node_index(id).is_some_and(|index| {
                    self.nodes[index]
                        .features
                        .has(super::dirty::Features::PORTAL)
                })
            });
        }
        self.refresh_values(tree, store)?;
        self.update_choreography_with(
            tree,
            store,
            Some((&previous, plan.replacement)),
            plan.replacement.then_some(plan.choreography),
        )?;
        let mut closing = plan.closing;
        let closing_nodes: BTreeMap<_, _> = closing
            .iter()
            .enumerate()
            .flat_map(|(index, exit)| exit.nodes.iter().map(move |node| (node.node, index)))
            .collect();
        for node in &mut previous.nodes {
            if let Some(&index) = closing_nodes.get(&node.node)
                && let Some(motion) = node.motion.take()
            {
                closing[index].motion.insert(node.node, motion);
            }
        }
        for exit in closing {
            let held = exit
                .nodes
                .iter()
                .any(|node| self.holds_choreography_exit(store, node.node));
            let mut running = false;
            for &node in exit.participants.iter().rev() {
                running |= tree.start_branch_exit(node);
            }
            if held || running {
                tree.set_pseudo_state(
                    exit.root,
                    fret_core::PseudoState::EXITING | fret_core::PseudoState::ENDING,
                    true,
                );
                self.row_exits.push(exit);
            } else {
                for node in &exit.nodes {
                    self.portal_bindings.remove(&node.node);
                }
                retire_subtree(tree, store, exit.root);
            }
        }
        if let Some(nodes) = window_nodes {
            self.activate_events(
                tree,
                store,
                events,
                super::events::EventSurvivors::reload(
                    &previous,
                    PriorState::borrow(&previous, &plan.indices),
                ),
                plan.reset,
                preserved_routes.as_ref(),
            );
            self.bind_invalidation(tree, store);
            if let Some(dirty) = &mut self.invalidation {
                for index in nodes {
                    dirty.mark_node(index);
                }
            }
            self.refresh_dirty(tree, store)?;
        } else {
            self.publish_nodes(tree, store)?;
            self.queries.record_projected_layout(tree);
            self.activate_events(
                tree,
                store,
                events,
                super::events::EventSurvivors::reload(
                    &previous,
                    PriorState::borrow(&previous, &plan.indices),
                ),
                plan.reset,
                preserved_routes.as_ref(),
            );
        }
        if plan.replacement {
            self.publish_virtual_extents(tree)?;
        } else {
            self.refresh_virtual_geometry(tree, store)?;
        }
        self.publish_shortcuts(tree, plan.shortcuts);
        self.install_focus_scopes(tree, store);
        self.refresh_portals(tree, store)?;
        // The staged definitions use the candidate's base style and portal layout roots.
        self.queries.publish_rebound(tree, query_hosts)?;
        previous.retire_events(tree, store);
        self.bind_invalidation(tree, store);
        let remaining_positional: BTreeSet<_> = self
            .nodes
            .iter()
            .filter(|node| node.positional && !node.keyed_row)
            .map(|node| node.node)
            .collect();
        for (seat, id) in reset_focus {
            tree.recover_reset_focus(seat, id, |target| {
                reset_sessions.contains(&target)
                    || plan.replacement && remaining_positional.contains(&target)
            });
        }
        if plan.reset {
            self.reset_sessions
                .extend(self.nodes.iter().map(|node| node.node));
        } else {
            self.reset_sessions.extend(reset_sessions);
        }
        Ok(())
    }

    pub(super) fn part_owner_index(&self, parent: Option<usize>) -> Option<usize> {
        std::iter::successors(parent, |&index| self.nodes[index].parent).find(|&index| {
            crate::schema::registered_tag(&self.tags, &self.nodes[index].tag)
                .is_some_and(crate::patch::TagSpec::is_part_boundary)
        })
    }

    pub(crate) fn retire_positional_drags(&self, tree: &mut UiTree) {
        for node in &self.nodes {
            if node.positional
                && !node.keyed_row
                && tree.drag_source_active(node.node)
                && let Some(occupant) = tree.occupant_id(node.node)
            {
                tree.cancel_gestures_for_occupant(occupant);
            }
        }
    }

    fn same_writebacks(&self, next: &Self, old: &super::Retained, new: &super::Retained) -> bool {
        old.writebacks.len() == new.writebacks.len()
            && old.writebacks.iter().all(|(name, old)| {
                new.writebacks.iter().any(|(other, new)| {
                    name == other
                        && old.commit == new.commit
                        && old.fields == new.fields
                        && self.same_write_target(old.target, next, new.target)
                })
            })
    }

    fn prior_global_slot(&self, next: &Self, owner: u16, slot: u16) -> Option<u16> {
        #[cfg(test)]
        GLOBAL_PROBES.with(|count| count.set(count.get() + 1));
        let key = &next.rom.survivor_keys.get(&(owner, slot))?.key;
        if self.bundle.same_image(&next.bundle) {
            return Some(slot);
        }
        let module = next.bundle.global_module(owner)?;
        let rom::GlobalTarget::Unique(old_owner, old_slot) =
            *self.rom.global_targets.get(module)?.get(key)?
        else {
            return None;
        };
        if next.rom.global_targets.get(module)?.get(key)? != &rom::GlobalTarget::Unique(owner, slot)
        {
            return None;
        }
        compatible_slot(
            self,
            &next.bundle,
            &next.rom,
            old_owner,
            owner,
            old_slot,
            slot,
        )
        .then_some(old_slot)
    }

    pub(super) fn same_write_target(
        &self,
        old: WriteTarget,
        next: &Self,
        new: WriteTarget,
    ) -> bool {
        let (old_instance, old_slot, new_instance, new_slot) = match (old, new) {
            (WriteTarget::Extern(old), WriteTarget::Extern(new)) => return old == new,
            (
                WriteTarget::State {
                    instance: left,
                    slot: a,
                },
                WriteTarget::State {
                    instance: right,
                    slot: b,
                },
            )
            | (
                WriteTarget::Backing {
                    instance: left,
                    slot: a,
                },
                WriteTarget::Backing {
                    instance: right,
                    slot: b,
                },
            ) => (left, a, right, b),
            _ => return false,
        };
        let left = self.instances.get(old_instance);
        let right = next.instances.get(new_instance);
        let same_instance = left
            .zip(right)
            .filter(|(left, right)| left.identity == right.identity);
        match old {
            WriteTarget::State { .. } => {
                let old_local = left
                    .filter(|left| self.rom.survivor_keys.contains_key(&(left.owner, old_slot)));
                let new_local = right.filter(|right| {
                    next.rom
                        .survivor_keys
                        .contains_key(&(right.owner, new_slot))
                });
                match (old_local, new_local) {
                    (None, None) => {
                        self.rom.global_owners.contains_key(&old_slot)
                            && next.rom.global_owners.get(&new_slot).is_some_and(|&owner| {
                                self.prior_global_slot(next, owner, new_slot) == Some(old_slot)
                            })
                    }
                    (Some(_), Some(_)) => same_instance.is_some_and(|(left, right)| {
                        compatible_slot(
                            self,
                            &next.bundle,
                            &next.rom,
                            left.owner,
                            right.owner,
                            old_slot,
                            new_slot,
                        )
                    }),
                    _ => false,
                }
            }
            WriteTarget::Backing { .. } => same_instance.is_some_and(|(left, right)| {
                compatible_backing(self, left.owner, next, right.owner, new_slot) == Some(old_slot)
            }),
            WriteTarget::Extern(_) => false,
        }
    }
}

fn resets_portal(old: &super::Retained, next: &super::Retained, resets_session: bool) -> bool {
    let portal = super::dirty::Features::PORTAL;
    old.features.has(portal) && (resets_session || !next.features.has(portal))
}

fn retire_subtree(tree: &mut UiTree, store: &mut DataStore, root: NodeId) {
    let mut pending = vec![root];
    let mut mounts = Vec::new();
    while let Some(node) = pending.pop() {
        if let Some(token) = store.mount_at_root(tree.id(), node) {
            mounts.push((node, token));
        }
        pending.extend_from_slice(tree.children(node));
    }
    let _ = tree.remove_subtree(root);
    for (root, token) in mounts {
        store.retire_removed_mount(tree, root, token);
    }
}

fn compatible_backing(
    old: &MountedBundle,
    old_owner: u16,
    new: &MountedBundle,
    new_owner: u16,
    new_slot: u16,
) -> Option<u16> {
    let (_, name, default, mode) =
        super::build::parameters(&new.bundle, new.rom.owners.get(&new_owner)?)
            .ok()?
            .into_iter()
            .find(|&(slot, ..)| slot == new_slot)?;
    let (slot, _, previous, old_mode) =
        super::build::parameters(&old.bundle, old.rom.owners.get(&old_owner)?)
            .ok()?
            .into_iter()
            .find(|&(_, old_name, ..)| old_name == name)?;
    let old_ty = old.bundle.dag(previous?.dag)?.result_ty;
    let new_ty = new.bundle.dag(default?.dag)?.result_ty;
    (mode != 0 && mode == old_mode && same_type(&old.bundle, old_ty, &new.bundle, new_ty))
        .then_some(slot)
}

fn unique_indices(values: impl Iterator<Item = u64>) -> BTreeMap<u64, Option<usize>> {
    let mut index = BTreeMap::new();
    for (ordinal, value) in values.enumerate() {
        insert_unique(&mut index, value, ordinal);
    }
    index
}

fn insert_unique(index: &mut BTreeMap<u64, Option<usize>>, value: u64, ordinal: usize) {
    index
        .entry(value)
        .and_modify(|prior| *prior = None)
        .or_insert(Some(ordinal));
}

pub(super) fn theme_schemas(mount: &MountedBundle) -> [u64; 4] {
    let mut mask = [0; 4];
    for theme in mount.pools.themes.values() {
        let schema = usize::from(theme.schema);
        mask[schema / 64] |= 1 << (schema % 64);
    }
    mask
}

fn compatible_slot(
    prior: &MountedBundle,
    next: &FretBundle,
    rom: &rom::Templates,
    old_owner: u16,
    owner: u16,
    old_slot: u16,
    slot: u16,
) -> bool {
    let Some(old) = prior.rom.survivor_keys.get(&(old_owner, old_slot)) else {
        return false;
    };
    let Some(new) = rom.survivor_keys.get(&(owner, slot)) else {
        return false;
    };
    #[cfg(test)]
    SLOT_COMPARISONS.with(|count| count.set(count.get() + 1));
    old.key == new.key && same_type(&prior.bundle, old.slot_type, next, new.slot_type)
}

fn same_type(old: &FretBundle, old_ty: u16, new: &FretBundle, new_ty: u16) -> bool {
    use fret_loader::{FIRST_NOMINAL_TYPE_ID, NULLABLE_TYPE_BIT};
    if old_ty & !NULLABLE_TYPE_BIT < FIRST_NOMINAL_TYPE_ID {
        return old_ty == new_ty && old.taint(old_ty) == new.taint(new_ty);
    }
    let mut checked = BTreeSet::new();
    let mut pending = vec![(old_ty, new_ty)];
    while let Some((left, right)) = pending.pop() {
        if !checked.insert((left, right)) {
            continue;
        }
        let left_base = left & !NULLABLE_TYPE_BIT;
        let right_base = right & !NULLABLE_TYPE_BIT;
        if (left ^ right) & NULLABLE_TYPE_BIT != 0 || old.taint(left) != new.taint(right) {
            return false;
        }
        if left_base < FIRST_NOMINAL_TYPE_ID || right_base < FIRST_NOMINAL_TYPE_ID {
            if left != right {
                return false;
            }
            continue;
        }
        if old.nominal_kind(left) != new.nominal_kind(right)
            || old.child_count(left) != new.child_count(right)
        {
            return false;
        }
        for field in 0..old.child_count(left).unwrap_or_default() {
            match (old.child_type(left, field), new.child_type(right, field)) {
                (Some(left), Some(right)) => pending.push((left, right)),
                (None, None) => (),
                _ => return false,
            }
        }
    }
    true
}

#[cfg(all(test, feature = "source"))]
#[test]
fn global_survivors_build_one_index_and_probe_linearly() {
    use std::fmt::Write;
    for count in [128, 256, 512] {
        let mut source = String::from("@fret(1)\n");
        for n in 0..count {
            writeln!(source, "state value{n}: Int = {n}").unwrap();
        }
        source.push_str("export component Main(){row(value <=> value0)}");
        let image = || FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default();
        let mount = image()
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.rom.global_owners.len(), count);
        INDEX_BUILDS.set(0);
        GLOBAL_PROBES.set(0);
        SLOT_COMPARISONS.set(0);
        let next = image();
        let prepared = mount
            .prepare_reconciliation(
                &next,
                "Main",
                (&mut tree, &mut store),
                options,
                BundleReconcile {
                    replacement: true,
                    ..Default::default()
                },
            )
            .unwrap();
        for _ in 0..count {
            let prior = prepared.prior(&mount);
            assert!(Arc::ptr_eq(&prior.indices, &prepared.plan.indices));
        }
        assert_eq!(INDEX_BUILDS.get(), 1);
        assert!((count..=count * 4).contains(&GLOBAL_PROBES.get()));
        assert!((count..=count * 4).contains(&SLOT_COMPARISONS.get()));
        mount.unmount(&mut tree, &mut store).unwrap();
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn cold_full_and_scoped_commits_publish_the_same_structure() {
    use fret_core::{
        Direction, NodeKind,
        layout::{LayoutPass, ViewportMetrics},
    };
    let source = r#"@fret(1)
extern readonly open: Bool
extern readonly spacing: Duration
keyframes pulse { from {opacity:0} to {opacity:1} }
component Receiver() { row { slot body } }
export component Main() { col &panel {
    if open {
        button &target(focusable:true,w:32px,h:16px) @focus(request: 1)
        frame &drag(draggable:true,drag_kind:17,drag_handle:1)
        row &animated @animation(track:"pulse",frames:pulse,duration:100ms,delay:59901ms + spacing,curve:.linear);
        Receiver &receiver() { fill body { row &projected() } }
        host_slot &tools(key:"slot")
        host_slot &empty(key:"empty")
    }
    text("stable")
} }
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    for mode in ["cold", "full", "scoped"] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([200., 100.]))
                .for_root(parent, fret_core::layout::RootSizing::Surface)
                .with_direction(Direction::Rtl),
        );
        assert_eq!(tree.root_direction(), Direction::Ltr);
        let open = store.path("open");
        let spacing = store.path("spacing");
        assert!(store.set(open, (mode == "cold").into()));
        assert!(store.set(spacing, UiValue::F64(0.)));
        let paths = [open, spacing];
        let options = BundleMountOptions::default()
            .with_extern_paths(&paths)
            .with(|opts| opts.parent = Some(parent));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let change =
            |mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore, open_now| {
                assert!(store.set(open, UiValue::Bool(open_now)));
                let prepared = mount
                    .prepare_structure(
                        tree,
                        store,
                        None,
                        None,
                        BundleReconcile {
                            force: mode != "scoped",
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(prepared.plan.scoped.is_some(), mode == "scoped", "{mode}");
                mount
                    .publish_reconciliation(*prepared, tree, store)
                    .unwrap();
            };
        if mode != "cold" {
            change(&mut mount, &mut tree, &mut store, true);
        }
        assert_eq!(mount.structure_direction, Direction::Rtl, "{mode}");
        let target = mount.named_node("target").unwrap();
        assert!(mount.focus_observations.contains_key(&target), "{mode}");
        assert_eq!(
            store.evaluation_faults().animation_delay_out_of_range,
            1,
            "{mode}"
        );
        assert!(!tree.set_node_theme_parent(target, None));
        let projected = mount.named_node("projected").unwrap();
        let panel = mount.named_node("panel").unwrap();
        assert_ne!(tree.parent(projected), Some(panel));
        assert!(
            !tree.set_node_theme_parent(projected, Some(panel)),
            "{mode}"
        );
        let drag = mount.named_node("drag").unwrap();
        assert!(mount.drag.contains_key(&drag));
        let slot = mount.named_node("tools").unwrap();
        let exiting = tree.spawn(NodeKind::Box, Default::default());
        let empty = mount.named_node("empty").unwrap();
        tree.append_child(empty, exiting).unwrap();
        mount.exit_removals.push(exiting);
        assert!(!MountCommitPipeline::has_host_children(
            &mount, &tree, empty
        ));
        let host = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(slot, host).unwrap();
        assert!(MountCommitPipeline::has_host_children(&mount, &tree, slot));
        change(&mut mount, &mut tree, &mut store, false);
        assert!(!mount.drag.contains_key(&drag));
        assert!(tree.kind(exiting).is_none());
        assert!(!mount.exit_removals.contains(&exiting));
        let removed = mount.take_control_membership().2;
        assert!(removed.contains(&slot));
        assert!(!removed.contains(&empty));
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn sandboxed_cold_staging_uses_the_parent_direction_and_catalog_locale() {
    use crate::{GpuAdmissionLimits, MountId, SandboxPolicy};
    use fret_core::{
        Direction, NodeKind,
        layout::{LayoutPass, RootSizing, ViewportMetrics},
    };

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    if $view.is_rtl { text &rtl("RTL") } else { text &ltr("LTR") }
}"#,
    )
    .unwrap();
    let namespace = MountId("mod.language".into());
    let policy = SandboxPolicy::for_mount(namespace.clone());
    for use_parent in [false, true] {
        for sandboxed in [false, true] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            tree.set_root_language(Direction::Ltr, Some("en".into()));
            let parent = use_parent.then(|| {
                let parent = tree.spawn(NodeKind::Box, Default::default());
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([200.0, 100.0]))
                        .for_root(parent, RootSizing::Surface)
                        .with_direction(Direction::Rtl),
                );
                parent
            });
            let locale_direction = if use_parent {
                Direction::Ltr
            } else {
                Direction::Rtl
            };
            store.set_system_locale(Some("ar"), locale_direction);
            assert_eq!(tree.root_locale(), Some("en"));
            let mut staging = UiTree::new();
            MountCommitPipeline::stage_for_root(
                &tree,
                &store,
                parent.unwrap_or_default(),
                &mut staging,
            );
            assert_eq!(staging.root_locale(), Some("ar"));
            assert_eq!(staging.root_direction(), Direction::Rtl);

            if sandboxed {
                store
                    .set_gpu_device_limits(GpuAdmissionLimits::default())
                    .unwrap();
            } else {
                store.sync_tree_language(&mut tree);
            }
            let options = BundleMountOptions::default().with(|options| {
                options.parent = parent;
                options.sandbox = sandboxed.then_some(&policy);
                options.namespace = sandboxed.then_some(&namespace);
            });
            let mount = bundle
                .mount("Main", &mut tree, &mut store, options)
                .unwrap();
            assert_eq!(mount.sandbox_policy().is_some(), sandboxed);
            assert_eq!(mount.structure_direction, Direction::Rtl);
            assert!(
                mount.named_node("rtl").is_some(),
                "sandboxed={sandboxed}, parent={use_parent}"
            );
            assert!(
                mount.named_node("ltr").is_none(),
                "sandboxed={sandboxed}, parent={use_parent}"
            );
        }
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn full_reconciliation_drops_scroll_reveals_while_retaining_exit_paint() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col {
        scroll_view &kept(w: 100px, h: 40px, ensure_visible_key: "pending")
        if shown {
            scroll_view &outgoing(w: 100px, h: 40px, ensure_visible_key: "pending", bg: #123456)
                @animation(frames: leave, track: "leave", duration: 1s, curve: .linear, phase: .exit)
        }
    }
}"#,
    ).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown]),
        )
        .unwrap();
    let kept = mount.named_node("kept").unwrap();
    let outgoing = mount.named_node("outgoing").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    assert_eq!(mount.scroll_reveals.len(), 2);

    assert!(store.set(shown, false.into()));
    let prepared = mount
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile {
                force: true,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert!(prepared.plan.scoped.is_none());
    mount
        .publish_reconciliation(*prepared, &mut tree, &mut store)
        .unwrap();
    assert!(tree.is_exiting_snapshot(outgoing));
    assert!(!mount.scroll_reveals.contains_key(&outgoing));
    assert!(mount.scroll_reveals.contains_key(&kept));
}

#[cfg(all(test, feature = "source"))]
#[test]
fn full_and_scoped_removals_distinguish_host_exits_from_authored_children() {
    use fret_core::{
        NodeKind,
        layout::{LayoutPass, ViewportMetrics},
    };

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col &parent {
        if shown {
            host_slot &attached(key: "attached") { frame &authored }
            host_slot &authored_only(key: "authored_only") {
                frame &a
                frame &b
                frame &c
                frame &d
            }
        }
    }
}"#,
    )
    .unwrap();
    let deltas = [true, false].map(|force| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown]),
            )
            .unwrap();
        let _ = mount.take_delta();
        let reconcile =
            |mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore, open| {
                assert!(store.set(shown, UiValue::Bool(open)));
                let prepared = mount
                    .prepare_structure(
                        tree,
                        store,
                        None,
                        None,
                        BundleReconcile {
                            force,
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(prepared.plan.scoped.is_none(), force);
                mount
                    .publish_reconciliation(*prepared, tree, store)
                    .unwrap();
            };
        reconcile(&mut mount, &mut tree, &mut store, true);
        let slot = mount.named_node("attached").unwrap();
        let authored_only = mount.named_node("authored_only").unwrap();
        let child = tree
            .spawn_child(slot, NodeKind::Box, Default::default())
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
        assert!(tree.reserve_exit_snapshots(1));
        assert!(tree.begin_exit_snapshot(child, 1).is_some());
        assert!(tree.is_exiting_snapshot(child));
        assert_eq!(tree.parent(child), Some(slot));
        assert_eq!(tree.children(authored_only).len(), 4);

        // A host attachment makes the slot observable even before a spawn delta is drained.
        reconcile(&mut mount, &mut tree, &mut store, false);
        assert!(tree.kind(child).is_none());
        assert!(tree.kind(authored_only).is_none());
        let delta = mount.take_delta();
        assert_eq!(delta.removed, [slot]);
        assert!(delta.spawned.is_empty());
        delta
    });
    assert_eq!(deltas[0], deltas[1]);
}

#[cfg(all(test, feature = "source"))]
#[test]
fn global_state_writebacks_preserve_sessions_across_structural_reloads() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
state draft: String = "hello"
export component Main() {
    col {
        text_input &editor(value <=> draft, w: 120px, h: 24px)
        if shown {
            text("extra")
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown]),
            )
            .unwrap();
        let editor = mount.named_node("editor").unwrap();
        let epoch = tree.occupant_epoch(editor).unwrap();

        assert!(store.set(shown, true.into()));
        let prepared = mount
            .prepare_structure(
                &mut tree,
                &mut store,
                None,
                None,
                BundleReconcile {
                    force,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(prepared.plan.scoped.is_none(), force);
        assert!(
            prepared.plan.reset_sessions.is_empty(),
            "global state writeback must not trigger reset_sessions (force={force})"
        );
        mount
            .publish_reconciliation(*prepared, &mut tree, &mut store)
            .unwrap();
        assert_eq!(tree.occupant_epoch(editor), Some(epoch));
    }
}
