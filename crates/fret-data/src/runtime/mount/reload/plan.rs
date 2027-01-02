//! Survivor matching, retirement planning, and reload impact.

use super::super::{
    BundleError, DataStore, FretBundle, MountedBundle, NodeId, UiTree, UiValue, WriteTarget, rom,
    same_type,
};
use super::commit::{ExitingNode, ProjectionOwnership, RowExit, resets_portal};
#[cfg(test)]
use super::prior::{NEW_NODE_INDEXES, PRIOR_NODE_PROBES, SLOT_COMPARISONS};
use super::{
    BundleReconcile, PreparedBundleUpdate, ReconcileMode,
    prior::{PriorIndices, PriorOwnershipSnapshot, PriorState, insert_unique},
    scoped,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct ReloadPlan {
    pub(super) scoped: Option<scoped::ScopedPlan>,
    pub(super) scope_parents: SmallVec<[NodeId; 4]>,
    // New-node ordinal to previous-node ordinal.
    pub(super) previous: Vec<Option<usize>>,
    pub(super) next_by_old: FxHashMap<usize, usize>,
    pub(super) indices: Arc<PriorIndices>,
    pub(super) retiring_roots: Vec<NodeId>,
    pub(super) retiring_scopes: BTreeSet<NodeId>,
    pub(super) scope_additions: usize,
    pub(super) retiring_nodes: FxHashSet<NodeId>,
    pub(super) all_retiring_subtrees: bool,
    pub(super) retiring_host_attachments: BTreeSet<NodeId>,
    pub(super) reversing_exits: SmallVec<[NodeId; 4]>,
    pub(super) entering_exits: SmallVec<[NodeId; 4]>,
    pub(super) closing_layers: SmallVec<[NodeId; 4]>,
    pub(super) immediate_layer_closes: SmallVec<[NodeId; 4]>,
    pub(super) unregistering_layers: BTreeSet<NodeId>,
    pub(super) removed_openings: SmallVec<[NodeId; 4]>,
    pub(super) released_openings: SmallVec<[NodeId; 4]>,
    pub(super) exit_removals: Vec<NodeId>,
    pub(super) closing: Vec<RowExit>,
    pub(super) reopening: BTreeMap<usize, ExitingNode>,
    pub(super) reopened_roots: BTreeSet<NodeId>,
    pub(super) same_schemas: bool,
    pub(super) mode: ReconcileMode,
    pub(super) reset: bool,
    pub(super) reset_sessions: BTreeSet<NodeId>,
    pub(super) rebind_parts: BTreeSet<NodeId>,
    pub(super) window_nodes: Option<Vec<usize>>,
    pub(super) shortcuts: Vec<fret_core::input::KeyBinding>,
    pub(super) choreography: super::super::choreography::PreparedChoreography,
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
            Some(PreparedBundleUpdate::Window(plan)) => plan.recycled_nodes().collect(),
            _ => match structure {
                Some(super::PreparedReload {
                    payload: super::ReloadPayload::KeyedLoops(plan),
                    ..
                }) => plan.recycled_nodes().collect(),
                _ => FxHashSet::default(),
            },
        };
        let route_reset = ReloadDecision::Reset(ReloadResetReason::RouteChanged);
        let occupant_reset = ReloadDecision::Reset(ReloadResetReason::OccupantChanged);
        let mut sibling_ordinals = rustc_hash::FxHashMap::default();
        let mut entries: Vec<_> = mount
            .bundle
            .nodes
            .indexed()
            .map(|(index, node)| {
                let old_site = (mount.bundle.instances[node.instance].owner, node.record);
                let next_site = match structure {
                    Some(super::PreparedReload {
                        payload: super::ReloadPayload::KeyedLoops(plan),
                        ..
                    }) => (!plan.removes(index)).then_some(old_site),
                    Some(
                        prepared @ super::PreparedReload {
                            payload: super::ReloadPayload::Staged { candidate, .. },
                            ..
                        },
                    ) => prepared
                        .plan
                        .next_by_old
                        .get(&index)
                        .and_then(|&next| candidate.bundle.nodes.get(next))
                        .map(|next| (candidate.bundle.instances[next.instance].owner, next.record))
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
                let retires_positional_drags = update.is_none()
                    || structure
                        .is_some_and(|prepared| prepared.plan.mode == ReconcileMode::Reload);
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
                    store.bundle_route_generations(mount.host.tree, node.node),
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
                    && store.bundle_route_generations(mount.host.tree, node) != previous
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
    pub(crate) fn stage_children_mounted(&mut self, node: NodeId, mounted: bool) -> bool {
        let Some(index) = self.live_node_index(node) else {
            return false;
        };
        let identity = self.bundle.nodes[index].reload_identity(&self.bundle);
        if mounted {
            self.bundle.dormant_children.remove(&identity)
        } else {
            self.bundle.dormant_children.insert(identity)
        }
    }
}

impl MountedBundle {
    fn node_reload_evidence(
        &self,
        node: &super::super::Retained,
        tree: &UiTree,
        root_instance: Option<crate::InstanceId>,
        ordinals: &mut rustc_hash::FxHashMap<NodeId, usize>,
    ) -> crate::patch::ReloadEvidence {
        let instance = &self.bundle.instances[node.instance];
        let handle = self.bundle.rom.owners[&instance.owner]
            .records
            .get(node.record as usize)
            .and_then(|record| self.bundle.program.string(record.handle));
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

impl MountedBundle {
    #[inline(never)]
    pub(super) fn plan_reload(
        &self,
        candidate: &mut Self,
        staging: &UiTree,
        tree: &UiTree,
        store: &DataStore,
        BundleReconcile {
            mode,
            reset,
            window_only,
            scopes: selected_scopes,
            force: _,
            inherited_themes: _,
            dormant_children: _,
            defer_children: _,
            retained_output: _,
            allows_deferred_display_staging: _,
            controller_outputs: _,
            input_seats: _,
            admission: _,
            restricted_interaction: _,
            edit_pins: _,
            prior_tree: _,
        }: BundleReconcile<'_>,
    ) -> Result<Box<ReloadPlan>, BundleError> {
        let replacement = mode.replaces_image();
        let mut reset_sessions = BTreeSet::new();
        let mut unregistering_layers = BTreeSet::new();
        let mut rebind_parts = BTreeSet::new();
        let affected = || {
            selected_scopes
                .into_iter()
                .flat_map(|scopes| scopes.indices)
                .flat_map(|&i| self.scope_members(i).nodes)
                .chain(
                    selected_scopes
                        .is_none()
                        .then_some(0..self.bundle.nodes.len())
                        .into_iter()
                        .flatten(),
                )
                .filter(|&i| self.bundle.nodes.get(i).is_some())
        };
        let indices = candidate.bundle.prior_indices.take().ok_or(rom::INVALID)?;
        let prior_state = PriorState::borrow(self, &indices);
        let same_schemas = theme_schemas(self) == theme_schemas(candidate);
        let all_fresh = indices.has_no_nodes() && self.scratch.row_exits.is_empty();
        let mut next_by_old = FxHashMap::default();
        let mut previous = vec![None; candidate.bundle.nodes.len()];
        let mut retained = FxHashSet::default();
        let mut retiring_scopes = BTreeSet::new();
        let mut reopening = BTreeMap::new();
        let mut reopened_roots = BTreeSet::new();
        let mut retired_exit_nodes = Vec::new();
        let mut reversing_exits = SmallVec::new();
        let mut entering_exits = SmallVec::new();
        let mut scopes = 0;
        let mut closing_layers = SmallVec::new();
        if all_fresh {
            for node in candidate.bundle.nodes.iter() {
                staging.kind(node.node).ok_or(rom::INVALID)?;
                if node.theme_scope.is_some() {
                    scopes += 1;
                }
            }
        } else {
            prior_state.index_display(Some(candidate));
            let mut new_indices = FxHashMap::default();
            let context = selected_scopes.map_or(0, |scopes| scopes.frames.len());
            for (index, node) in candidate.bundle.nodes.indexed() {
                // Context frames are outside the scoped survivor map. Exit
                // snapshots also outlive their owning frames and use frozen keys.
                if !replacement
                    && self.scratch.row_exits.is_empty()
                    && node.keyed_row
                    && node.is_display_site()
                    && node.instance >= context
                    && {
                        #[cfg(test)]
                        PRIOR_NODE_PROBES.with(|count| count.set(count.get() + 1));
                        !indices.instances.contains_key(
                            &candidate.bundle.instances[node.instance].identity.reload,
                        )
                    }
                {
                    continue;
                }
                #[cfg(test)]
                NEW_NODE_INDEXES.with(|count| count.set(count.get() + 1));
                insert_unique(
                    &mut new_indices,
                    node.identity_key(&candidate.bundle, mode),
                    index,
                );
            }
            // Resolve each candidate once. Ambiguous sites on either side have no match.
            for (key, &next) in &new_indices {
                if let Some(next) = next {
                    previous[next] = indices.node_index(*key);
                }
            }
            let mut key_changed = Vec::with_capacity(candidate.bundle.nodes.len());
            for exit in &self.scratch.row_exits {
                let running = exit.is_running(tree, store, (self.host.tree, self.bundle.root));
                let returns = new_indices
                    .get(&exit.identity.key(mode))
                    .is_some_and(Option::is_some);
                // A parked branch has already surrendered its visual lease. Preserve
                // its identity through an intervening image swap until the next
                // structural update can either reclaim or reverse it.
                let parked = !reset && same_schemas && tree.exit_awaiting_reap(exit.root);
                if !reset && ((!replacement && running) || parked) && returns {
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
                        if let Some(&Some(index)) = new_indices.get(&node.identity.key(mode)) {
                            reopening.insert(index, node);
                            retained.insert(node.node);
                            if node.owned_scope.is_some() {
                                retiring_scopes.insert(node.node);
                            }
                        } else {
                            retired_exit_nodes.push(node.node);
                        }
                    }
                } else if reset || !running && !(replacement && parked) || replacement && returns {
                    retired_exit_nodes.push(exit.root);
                }
            }
            for (next, node) in candidate.bundle.nodes.indexed() {
                let kind = staging.kind(node.node).ok_or(rom::INVALID)?;
                let parent_key_changed = node.parent.is_some_and(|parent| key_changed[parent]);
                let identity_match = previous[next];
                let self_key_changed = identity_match.is_some_and(|index| {
                    let old_key = tree.key(self.bundle.nodes[index].node);
                    (mode != ReconcileMode::Streaming || old_key.is_some())
                        && old_key != staging.key(node.node)
                });
                let node_key_changed = parent_key_changed || self_key_changed;
                let prior = identity_match.filter(|&index| {
                    let old = &self.bundle.nodes[index];
                    !node_key_changed
                        && old.tag == node.tag
                        && old.defaults.semantics == node.defaults.semantics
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
                previous[next] = prior;
            }
            // Validate against a complete identity graph, including forward and cyclic edges.
            self.validate_survivors(candidate, &mut previous);
            for (next, node) in candidate.bundle.nodes.indexed() {
                let prior = previous[next];
                let retained_scope =
                    prior.filter(|&index| self.bundle.nodes[index].theme_scope.is_some());
                let keep_scope =
                    retained_scope.is_some() && node.theme_scope.is_some() && same_schemas;
                if let Some(index) = prior {
                    reopening.remove(&next);
                    let old = &self.bundle.nodes[index];
                    retained.insert(old.node);
                    if node.part_name.is_some()
                        && self.part_owner_index(old.parent).map(Some)
                            != candidate
                                .part_owner_index(node.parent)
                                .map(|owner| previous[owner])
                    {
                        rebind_parts.insert(old.node);
                    }
                    let writebacks_changed = !prior_state
                        .ownership()
                        .same_writebacks(candidate, old, node);
                    let editor_config_changed = (old.defaults.editor.is_some()
                        || node.defaults.editor.is_some())
                        && tree.text_edit(old.node).is_some_and(|edit| {
                            let next = staging
                                .text_edit(node.node)
                                .and_then(fret_core::text::TextEditState::config);
                            !match (edit.config(), next) {
                                (None, None) => true,
                                (Some(old), Some(next)) => old.preserves_session(next),
                                _ => false,
                            }
                        });
                    if old.wire != node.wire || writebacks_changed || editor_config_changed {
                        reset_sessions.insert(old.node);
                    }
                    if resets_portal(old, node, reset || reset_sessions.contains(&old.node))
                        && !self.foreign_portal_opening(old.node, tree)
                    {
                        unregistering_layers.insert(old.node);
                    }
                    if retained_scope.is_some() && !keep_scope {
                        retiring_scopes.insert(self.bundle.nodes[index].node);
                    }
                    if (tree.is_exit_snapshot_root(old.node) || tree.exit_awaiting_reap(old.node))
                        && !self.foreign_portal_opening(old.node, tree)
                        && (tree.exit_awaiting_reap(old.node)
                            || old.exiting && node.visible
                            || staging.layer_surface(node.node).is_some())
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
                            let old = &self.bundle.nodes[index];
                            (old.node, old.theme_scope)
                        })
                        .or_else(|| {
                            reopening
                                .get(&next)
                                .map(|exit| (exit.node, exit.owned_scope))
                        });
                    if live.is_some_and(|(root, previous)| {
                        !tree.can_replace_theme_anchor(root, previous)
                    }) {
                        return Err(super::super::mount_error(
                            "E310",
                            "theme anchor cannot be replaced",
                        ));
                    }
                    scopes += 1;
                }
                if let Some(old) = prior {
                    next_by_old.insert(old, next);
                }
            }

            // An authored close can freeze a retained portal in this commit,
            // before any of its removed descendants are eligible for retirement.
            for &index in &candidate.bundle.lifecycle.structure.portal_sites {
                if matches!(
                    candidate
                        .bundle
                        .lifecycle
                        .tables
                        .portal_bindings
                        .get(&candidate.bundle.nodes[index].node),
                    Some(super::super::portal_binding::PortalBinding::Closed)
                ) && let Some(prior) = previous[index]
                {
                    let root = self.bundle.nodes[prior].node;
                    if tree.layer_open_generation(root).is_some()
                        && tree.can_retain_exit(root)
                        && !self.foreign_portal_opening(root, tree)
                    {
                        closing_layers.push(root);
                    }
                }
            }
            self.collect_layer_closes(tree, store, &mut closing_layers, |owner, property| {
                next_by_old.get(&owner).is_some_and(|&index| {
                    candidate.presence_property(index) == Some(property)
                        && candidate
                            .candidate_property(
                                Some(&prior_state),
                                store,
                                candidate.bundle.nodes[index].node,
                                property,
                            )
                            .and_then(UiValue::as_bool)
                            == Some(false)
                })
            });
        }

        let retiring_host_attachments = prior_state.ownership().host_attachments(
            tree,
            affected().filter(|&index| !retained.contains(&self.bundle.nodes[index].node)),
        );

        let mut retiring = FxHashSet::default();
        let mut retiring_roots = Vec::new();
        let mut exit_removals = Vec::new();
        let mut pending = Vec::new();
        let mut closing = Vec::new();
        let mut frozen = FxHashSet::default();
        let choreography_targets: FxHashSet<_> = self.choreography_targets().collect();
        let mut all_retiring_subtrees = all_fresh
            && selected_scopes.is_some()
            && !tree.has_registered_exits()
            && choreography_targets.is_empty()
            && self.bundle.lifecycle.structure.portal_sites.is_empty();
        if all_retiring_subtrees {
            'check: for &scope_index in selected_scopes.into_iter().flat_map(|s| s.indices) {
                let scope_parent = self.bundle.scopes[scope_index].parent;
                for index in self.scope_members(scope_index).nodes {
                    let Some(node) = self.bundle.nodes.get(index) else {
                        continue;
                    };
                    if tree.kind(node.node).is_none() {
                        continue;
                    }
                    let expected_parent = node
                        .parent
                        .map_or(self.bundle.root, |parent| self.bundle.nodes[parent].node);
                    if tree.parent(node.node) != Some(expected_parent) {
                        all_retiring_subtrees = false;
                        retiring_roots.clear();
                        break 'check;
                    }
                    if node.parent == scope_parent {
                        retiring_roots.push(node.node);
                    }
                }
            }
        }
        let removed_openings = if all_retiring_subtrees {
            if (retiring_roots.is_empty() && unregistering_layers.is_empty())
                || tree.layers().paint_order().next().is_none()
            {
                SmallVec::new()
            } else {
                let roots: FxHashSet<_> = retiring_roots.iter().copied().collect();
                tree.layers_removed_with(|node| {
                    unregistering_layers.contains(&node)
                        || std::iter::successors(Some(node), |&n| tree.parent(n))
                            .any(|n| roots.contains(&n))
                })
            }
        } else {
            // The live index already covers the full image. A scoped plan may only
            // transfer ownership of nodes in its selected expansions.
            let selected = selected_scopes.map(|_| affected().collect::<FxHashSet<_>>());
            let prior_node = |id| {
                let index = self.node_index(id)?;
                if selected.as_ref().is_some_and(|set| !set.contains(&index)) {
                    return None;
                }
                self.bundle.nodes.get(index)
            };
            for id in affected()
                .map(|index| self.bundle.nodes[index].node)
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
                    && let Some(old) = prior_node(id)
                    && (old.keyed_row || old.structural_branch)
                    && old.visible
                    && tree.bounds(id).is_some()
                {
                    // Reuse the retirement walk for the exit probe. Only a real exit
                    // needs owned snapshots. A host child can register an exit even
                    // when the authored root has no motion, so consult the live tree.
                    pending.push(id);
                    let mut cursor = 0;
                    let mut rescued = false;
                    let mut held = false;
                    let mut participants = Vec::new();
                    while let Some(&node) = pending.get(cursor) {
                        cursor += 1;
                        if !rescued {
                            held |= !choreography_targets.is_empty()
                                && choreography_targets.contains(&node);
                            if tree.can_retain_exit(node)
                                && tree.is_painted(node)
                                && !tree.is_exiting_snapshot(node)
                            {
                                participants.push(node);
                            }
                        }
                        for &child in tree.children(node) {
                            if retained.contains(&child) {
                                rescued = true;
                            } else {
                                pending.push(child);
                            }
                        }
                    }
                    if !rescued && (held || !participants.is_empty()) {
                        let nodes = pending
                            .iter()
                            .filter_map(|&node| prior_node(node))
                            .map(|node| ExitingNode {
                                identity: node.identity(&self.bundle),
                                node: node.node,
                                owned_scope: node.theme_scope,
                                projection: ProjectionOwnership::capture(node),
                            })
                            .collect();
                        frozen.extend(pending.drain(..));
                        closing.push(RowExit {
                            root: id,
                            identity: old.identity(&self.bundle),
                            nodes,
                            participants,
                            motion: BTreeMap::new(),
                        });
                    } else {
                        retiring_roots.push(id);
                        retiring.extend(pending.drain(..));
                    }
                    continue;
                }
                retiring_roots.push(id);
                pending.push(id);
                while let Some(id) = pending.pop() {
                    if !retained.contains(&id) && retiring.insert(id) {
                        pending.extend_from_slice(tree.children(id));
                    }
                }
            }
            if retiring.is_empty() && unregistering_layers.is_empty() {
                SmallVec::new()
            } else {
                tree.layers_removed_with(|node| {
                    retiring.contains(&node) || unregistering_layers.contains(&node)
                })
            }
        };
        Ok(Box::new(ReloadPlan {
            scoped: None,
            scope_parents: selected_scopes
                .into_iter()
                .flat_map(|selection| selection.indices)
                .map(|&index| {
                    self.bundle.scopes[index]
                        .parent
                        .map_or(self.bundle.root, |parent| self.bundle.nodes[parent].node)
                })
                .collect(),
            window_nodes: (window_only && !candidate.virtual_rows_touch_ports())
                .then(|| self.changed_window_nodes(candidate, &previous)),
            previous,
            next_by_old,
            indices,
            retiring_roots,
            retiring_scopes,
            scope_additions: scopes,
            retiring_nodes: retiring,
            all_retiring_subtrees,
            retiring_host_attachments,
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
            mode,
            reset,
            reset_sessions,
            rebind_parts,
            shortcuts: Vec::new(),
            choreography: Default::default(),
        }))
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn part_owner_index(
        &self,
        parent: Option<usize>,
    ) -> Option<usize> {
        std::iter::successors(parent, |&index| self.bundle.nodes[index].parent).find(|&index| {
            crate::schema::registered_tag(&self.bundle.tags, &self.bundle.nodes[index].tag)
                .is_some_and(crate::patch::TagSpec::is_part_boundary)
        })
    }
}

impl PriorOwnershipSnapshot<'_> {
    fn same_writebacks(
        &self,
        next: &MountedBundle,
        old: &super::super::Retained,
        new: &super::super::Retained,
    ) -> bool {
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

    pub(in crate::runtime::mount) fn same_write_target(
        &self,
        old: WriteTarget,
        next: &MountedBundle,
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
        let mount = self.mount();
        let left = mount.bundle.instances.get(old_instance);
        let right = next.bundle.instances.get(new_instance);
        let same_instance = left
            .zip(right)
            .filter(|(left, right)| left.identity.key(self.mode) == right.identity.key(self.mode));
        match old {
            WriteTarget::State { .. } => {
                let old_local = left.filter(|left| {
                    mount
                        .bundle
                        .rom
                        .survivor_keys
                        .contains_key(&(left.owner, old_slot))
                });
                let new_local = right.filter(|right| {
                    next.bundle
                        .rom
                        .survivor_keys
                        .contains_key(&(right.owner, new_slot))
                });
                match (old_local, new_local) {
                    (None, None) => {
                        mount.bundle.rom.global_owners.contains_key(&old_slot)
                            && next
                                .bundle
                                .rom
                                .global_owners
                                .get(&new_slot)
                                .is_some_and(|&owner| {
                                    mount.bundle.global_slot(next, owner, new_slot)
                                        == Some(old_slot)
                                })
                    }
                    (Some(_), Some(_)) => same_instance.is_some_and(|(left, right)| {
                        compatible_slot(
                            &mount.bundle,
                            &next.bundle.program,
                            &next.bundle.rom,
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
                compatible_backing(
                    &mount.bundle,
                    left.owner,
                    &next.bundle,
                    right.owner,
                    new_slot,
                ) == Some(old_slot)
            }),
            WriteTarget::Extern(_) => false,
        }
    }
}

pub(super) fn compatible_backing(
    old: &super::super::MountedImage,
    old_owner: u16,
    new: &super::super::MountedImage,
    new_owner: u16,
    new_slot: u16,
) -> Option<u16> {
    let (_, name, default, mode) =
        super::super::build::parameters(&new.program, new.rom.owners.get(&new_owner)?)
            .ok()?
            .into_iter()
            .find(|&(slot, ..)| slot == new_slot)?;
    let (slot, _, previous, old_mode) =
        super::super::build::parameters(&old.program, old.rom.owners.get(&old_owner)?)
            .ok()?
            .into_iter()
            .find(|&(_, old_name, ..)| old_name == name)?;
    if mode == 0 || mode != old_mode {
        return None;
    }
    // A required entry inout has no default DAG to supply its type. Compare
    // the declared port layouts, which also distinguish nominal records.
    if previous.is_none() || default.is_none() {
        let hash = fret_loader::blake3_64(name.as_bytes());
        let layout = |mount: &super::super::MountedImage, owner| {
            if mount.instances.first()?.owner != owner {
                return None;
            }
            mount
                .bus
                .ports
                .iter()
                .find(|port| {
                    port.port_kind() == fret_loader::EntryPortKind::CompParam
                        && port.port_name_hash() == hash
                        && port.flags() & fret_loader::ENTRY_PORT_FLAG_INOUT != 0
                })
                .map(|port| port.type_layout_hash())
        };
        return (layout(old, old_owner)? == layout(new, new_owner)?).then_some(slot);
    }
    let backing_ty = |mount: &super::super::MountedImage, owner, slot: u16, dag| {
        let owner = mount.rom.owners.get(&owner)?;
        let (_, record) = super::super::build::parameter_records(owner)
            .find(|(_, r)| owner.payload(r).first() == Some(&u32::from(slot)))?;
        match owner.payload(record) {
            &[_, ty] => u16::try_from(ty).ok(),
            _ => Some(mount.program.dag(dag)?.result_ty),
        }
    };
    let old_ty = backing_ty(old, old_owner, slot, previous?.dag)?;
    let new_ty = backing_ty(new, new_owner, new_slot, default?.dag)?;
    same_type(&old.program, old_ty, &new.program, new_ty).then_some(slot)
}

pub(in crate::runtime::mount) fn theme_schemas(mount: &MountedBundle) -> [u64; 4] {
    let mut mask = [0; 4];
    for theme in mount.bundle.pools.themes.values() {
        let schema = usize::from(theme.schema);
        mask[schema / 64] |= 1 << (schema % 64);
    }
    mask
}

pub(super) fn compatible_slot(
    prior: &super::super::MountedImage,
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
    old.key == new.key && same_type(&prior.program, old.slot_type, next, new.slot_type)
}
