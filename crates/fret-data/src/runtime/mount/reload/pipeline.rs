//! Shared staging, admission, and publication order for mounted trees.

use super::super::{BundleError, DataStore, MountedBundle, NodeId, UiTree, tree_error};
use super::{PreparedReload, ReconcileAdmission, ThemeTopology};
use smol_str::SmolStr;
use std::collections::BTreeSet;

/// Common publication order for cold, full and scoped structural updates.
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
    pub(in crate::runtime::mount) fn structure(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        indices: impl IntoIterator<Item = usize>,
    ) {
        for index in indices {
            let node = &mount.nodes[index];
            if !node.captures_control_properties() {
                mount.tables.control_properties.remove(&node.node);
            }
            mount.sync_theme_parent(index, tree);
        }
    }
    pub(in crate::runtime::mount) fn finish(
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        mount.observe_focus_requests(tree, store);
        mount.publish_motion_faults(store);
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

    pub(super) fn admit_retained_boundaries(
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
            use super::super::portal_binding::PortalScope;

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
                || !self.tables.frozen_bindings.is_empty()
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
}
