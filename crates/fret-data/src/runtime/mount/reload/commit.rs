//! Publish survivor reconciliation and retire detached branches.

use super::super::{
    BundleError, DataStore, MountedBundle, NodeId, UiTree, build::SiteIdentity, rom, tree_error,
};
use super::{
    MountCommitPipeline, PreparedReload, ReconcileMode, ReloadPlan,
    pipeline::{AdmittedImage, ControlUpdate, MountCommitEnvelope},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type DeferredOrders = FxHashMap<Option<usize>, DeferredOrder>;

#[derive(Default)]
pub(super) struct DeferredOrder {
    pub(super) scopes: FxHashSet<usize>,
    pub(super) added: usize,
    before: Vec<NodeId>,
    siblings: Vec<NodeId>,
}

#[derive(Debug)]
pub(in crate::runtime::mount) struct RowExit {
    pub(super) root: NodeId,
    pub(super) identity: SiteIdentity,
    pub(super) nodes: Vec<ExitingNode>,
    pub(super) participants: Vec<NodeId>,
    pub(super) motion: BTreeMap<NodeId, Box<super::super::motion::Projection>>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::runtime::mount) struct ExitingNode {
    pub(super) identity: SiteIdentity,
    pub(super) node: NodeId,
    pub(super) owned_scope: Option<fret_core::runtime::ThemeScopeId>,
    pub(super) projection: ProjectionOwnership,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ProjectionOwnership {
    published: u16,
    authored_semantics_mask: u32,
    authored_pseudo_mask: fret_core::PseudoState,
    authored_display: Option<fret_core::layout::DisplayMode>,
    media_mask: u16,
    text_reveal_mask: u16,
    transform: bool,
    gradient: bool,
}

impl ProjectionOwnership {
    pub(super) fn capture(node: &super::super::Retained) -> Self {
        Self {
            published: node.features.published(),
            authored_semantics_mask: node.authored_semantics_mask,
            authored_pseudo_mask: node.authored_pseudo_mask,
            authored_display: node.authored_display,
            media_mask: node.media_mask,
            text_reveal_mask: node.text_reveal_mask,
            transform: node.transform,
            gradient: node.gradient,
        }
    }

    fn restore(self, node: &mut super::super::Retained) {
        node.authored_semantics_mask = self.authored_semantics_mask;
        node.authored_pseudo_mask = self.authored_pseudo_mask;
        node.authored_display = self.authored_display;
        node.media_mask = self.media_mask;
        node.text_reveal_mask = self.text_reveal_mask;
        node.transform = self.transform;
        node.gradient = self.gradient;
    }
}

impl super::super::Retained {
    // Projection masks describe the live node, never the temporary staging tree.
    pub(in crate::runtime::mount) fn restore_projection(
        &mut self,
        tree: &UiTree,
        mut previous: Option<&mut Self>,
        reopening: Option<&ExitingNode>,
        reset: bool,
        reopened_motion: Option<Box<super::super::motion::Projection>>,
    ) {
        self.exiting = previous.as_ref().is_some_and(|old| old.exiting)
            && (tree.is_exiting_snapshot(self.node) || tree.exit_awaiting_reap(self.node));
        self.visible = previous.as_ref().is_some_and(|old| old.visible) || reopening.is_some();
        let ownership = previous
            .as_deref()
            .map(ProjectionOwnership::capture)
            .or_else(|| reopening.map(|exit| exit.projection));
        // Fresh admissions keep the live spawn's flags, including its one-shot seed.
        if let Some(old) = ownership {
            self.features.set_published(old.published);
        }
        ownership.unwrap_or_default().restore(self);
        // A reopened box can still own a material that no longer resolves.
        self.material = matches!(self.defaults.kind, super::super::NodeKind::Box)
            && matches!(
                tree.kind(self.node),
                Some(super::super::NodeKind::Custom { .. })
            );
        if reset {
            self.authored_display = None;
        }
        self.projected_text_hash = previous
            .as_ref()
            .filter(|_| !reset)
            .and_then(|old| old.projected_text_hash);
        self.host_slot_style = previous
            .as_mut()
            .filter(|_| !reset && self.host_slot.is_some())
            .and_then(|old| old.host_slot_style.take());
        self.motion = previous
            .and_then(|old| old.motion.take())
            .or(reopened_motion);
    }
}

impl MountedBundle {
    pub(super) fn bind_staged_nodes(
        &mut self,
        current: &Self,
        plan: &ReloadPlan,
        staging: &UiTree,
        tree: &mut UiTree,
        anchors: super::StagedAnchors,
    ) -> Result<FxHashMap<NodeId, NodeId>, BundleError> {
        let mut ids = FxHashMap::default();
        ids.reserve(self.bundle.nodes.len());
        let root_parent = |i| {
            plan.scoped
                .as_ref()
                .map_or(self.bundle.root, |s| s.parent(current, i))
        };
        let mut index = 0;
        while index < self.bundle.nodes.len() {
            let retained = plan.retained(current, index);
            if retained.is_none() {
                let nodes = &self.bundle.nodes;
                let outer = nodes[index].parent;
                let parent = outer.map_or_else(|| root_parent(index), |p| nodes[p].node);
                // Only fresh plain nodes, ordered under one already resolved parent.
                // Never absorb a survivor, a staged key or a resolved custom kind.
                let mut end = index;
                while end < nodes.len() {
                    let node = &nodes[end];
                    let inside = match node.parent {
                        Some(p) if (index..end).contains(&p) => true,
                        Some(p) => Some(p) == outer,
                        None => outer.is_none() && root_parent(end) == parent,
                    };
                    if !inside
                        || plan.retained(current, end).is_some()
                        || !node.plain_display()
                        || staging.key(node.node).is_some()
                        || plan.scoped.is_none()
                            && staging.kind(node.node) != Some(&node.defaults.kind)
                    {
                        break;
                    }
                    end += 1;
                }
                if end - index > 1 {
                    let mut batch = self.spawn_display_batch(
                        tree,
                        parent,
                        1,
                        (index..end).map(|i| {
                            let node = &nodes[i];
                            (
                                node.parent.and_then(|p| p.checked_sub(index)),
                                node.defaults.as_ref(),
                                node.initial.as_deref(),
                                staging.is_item_group(node.node),
                            )
                        }),
                    )?;
                    for i in index..end {
                        let node = &mut self.bundle.nodes[i];
                        let (id, mask) = batch.claim()?;
                        ids.insert(node.node, id);
                        node.node = id;
                        node.features.set_admitted(mask);
                        if let Some(anchor) = anchors
                            .get()
                            .and_then(|slots| slots.get(i).and_then(std::sync::OnceLock::get))
                        {
                            let _ = anchor.set(id);
                        }
                    }
                    batch.finish()?;
                    index = end;
                    continue;
                }
            }
            // Candidates are in parent-before-child order, and scoped root parents
            // already exist in `current`, so fresh nodes attach directly here just
            // like the batched display path.
            let parent = retained.is_none().then(|| {
                self.bundle.nodes[index].parent.map_or_else(
                    || root_parent(index),
                    |parent| self.bundle.nodes[parent].node,
                )
            });
            let node = &mut self.bundle.nodes[index];
            let staged = node.node;
            let kind = if plan.scoped.is_some() {
                &node.defaults.kind
            } else {
                staging.kind(staged).ok_or(rom::INVALID)?
            };
            let admitted = node.defaults.admit_node(
                tree,
                retained,
                kind,
                node.initial.as_deref(),
                parent,
                staging.key(staged),
            )?;
            admitted.install(node);
            tree.set_item_group(node.node, staging.is_item_group(staged));
            ids.insert(staged, node.node);
            if let Some(anchor) = anchors
                .get()
                .and_then(|slots| slots.get(index).and_then(std::sync::OnceLock::get))
            {
                let _ = anchor.set(node.node);
            }
            index += 1;
        }
        super::remap_handles(
            self.bundle.instances.iter_mut(),
            &ids,
            super::MissingHandle::Remove,
        )?;
        Ok(ids)
    }
}

pub(super) fn order_children(
    tree: &mut UiTree,
    parent: NodeId,
    children: Vec<NodeId>,
    host_container: bool,
    managed: impl Fn(NodeId) -> bool,
) -> Result<(), BundleError> {
    let current = tree.children(parent);
    if current == children {
        return Ok(());
    }
    let mut next = Vec::with_capacity(current.len());
    if host_container {
        let mut authored = children.into_iter();
        for &child in current {
            if managed(child) {
                next.extend(authored.next());
            } else {
                next.push(child);
            }
        }
        next.extend(authored);
    } else {
        next.extend(children);
        next.extend(current.iter().copied().filter(|&id| !managed(id)));
    }
    if current != next {
        tree.reorder_children(parent, &next).map_err(tree_error)?;
    }
    Ok(())
}

impl RowExit {
    pub(super) fn start(&self, tree: &mut UiTree, held: bool) -> bool {
        tree.begin_pop_layout_branch_exit(self.root, &self.participants, held)
    }

    pub(super) fn is_running(
        &self,
        tree: &UiTree,
        store: &DataStore,
        owner: (super::super::TreeId, NodeId),
    ) -> bool {
        tree.kind(self.root).is_some()
            && (self
                .participants
                .iter()
                .any(|&node| tree.animation_running(node) || tree.has_pending_exit_markers(node))
                || self.nodes.iter().any(|node| {
                    store
                        .bundle_choreography
                        .holds_exit(owner.0, owner.1, node.node)
                }))
    }
}

impl ReloadPlan {
    pub(super) fn reverse_exits(&mut self, current: &mut MountedBundle, tree: &mut UiTree) {
        for node in self.reversing_exits.drain(..) {
            current.cancel_portal_exit(tree, node);
        }
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn publish_reconciliation(
        &mut self,
        prepared: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        if let super::ReloadPayload::KeyedLoops(plan) = prepared.payload {
            return MountCommitPipeline::publish(
                self,
                tree,
                store,
                MountCommitEnvelope::KeyedLoops(plan),
            );
        }
        let orders = prepared
            .candidate()
            .map(|candidate| candidate.check_deferred_rows(&prepared.plan))
            .transpose()?
            .unwrap_or_default();
        let result = if prepared.plan.scoped.is_some() {
            if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
                dirty.scoped_handles_changed();
            }
            self.commit_scoped(prepared, tree, store, orders)
        } else {
            self.commit_reload(prepared, tree, store, orders)
        };
        // The previous graph stays live until pending deliveries are transferred.
        store.bundle_changes.reap();
        result
    }
}

impl MountedBundle {
    #[inline(never)]
    fn commit_reload(
        &mut self,
        prepared: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
        mut deferred: DeferredOrders,
    ) -> Result<(), BundleError> {
        let PreparedReload {
            payload:
                super::ReloadPayload::Staged {
                    mut candidate,
                    staging,
                },
            mut plan,
            events,
            anchors,
        } = prepared
        else {
            return Err(rom::INVALID.into());
        };
        let replacement = plan.mode.replaces_image();
        if replacement {
            self.clear_ambiguous_loop_focus(&candidate, &plan, tree);
        }
        candidate.bundle.root = self.bundle.root;
        candidate.host.tree = self.host.tree;
        for &node in &plan.unregistering_layers {
            tree.unregister_layer(node);
        }
        for node in plan.immediate_layer_closes.drain(..) {
            let _ = tree.retire_layer(node);
        }
        if candidate.bundle.sandbox.is_some() {
            tree.close_layers_for_mount_replacement(&plan.removed_openings);
        }
        candidate.install_sandbox_scope(tree)?;
        for &parent in self.bundle.lifecycle.tables.virtual_scrolls.keys() {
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
        candidate.scratch.closing_layers = std::mem::take(&mut plan.closing_layers);
        let reset_sessions = &plan.reset_sessions;
        if plan.reset {
            for node in self.bundle.nodes.iter() {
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
        for &id in reset_sessions {
            tree.reset_interactive_state(id);
            tree.retire_occupant(id).ok_or(rom::INVALID)?;
        }
        if plan.mode == ReconcileMode::Reload {
            self.retire_positional_drags(tree);
            let owner = std::sync::Arc::downgrade(&self.host.lifetime);
            for (&node, config) in &self.bundle.lifecycle.tables.drag {
                config.renew_source(tree, node, owner.clone());
            }
        }

        let ids = MountCommitPipeline::bind(self, &mut candidate, &plan, &staging, tree, anchors)?;
        let mut managed: FxHashSet<_> = ids.values().copied().collect();
        let parent_of = |mount: &Self, node: &super::super::Retained| {
            node.parent
                .map_or(mount.bundle.root, |index| mount.bundle.nodes[index].node)
        };
        // Sibling vectors follow authored order. Edits to distinct child lists
        // are independent, and ControlChanges sorts the final delta by node ID.
        let mut order: FxHashMap<NodeId, Vec<NodeId>> = FxHashMap::default();
        let mut structure = super::super::controls::StructureChanges::default();
        for (node, &prior) in candidate.bundle.nodes.iter().zip(&plan.previous) {
            let parent = parent_of(&candidate, node);
            let original = prior.map(|index| parent_of(self, &self.bundle.nodes[index]));
            structure.record_parent(node.node, original, Some(parent));
            if let Some(original) = original.filter(|&id| id != parent) {
                order.entry(original).or_default();
            }
            order.entry(parent).or_default().push(node.node);
        }
        let survivors = (plan.reopening.is_empty() && !plan.retiring_roots.is_empty()).then(|| {
            let mut flags = vec![false; self.bundle.nodes.len()];
            for &old_index in plan.previous.iter().flatten() {
                flags[old_index] = true;
            }
            flags
        });
        for (index, node) in self.bundle.nodes.indexed() {
            let survived = match &survivors {
                Some(flags) => flags[index],
                None => managed.contains(&node.node),
            };
            if !survived {
                let parent = parent_of(self, node);
                structure.record_parent(node.node, Some(parent), None);
                order.entry(parent).or_default();
            }
        }
        order.retain(|parent, _| *parent == self.bundle.root || managed.contains(parent));
        // Keep the original order until all tails for this parent are available.
        for (&index, batch) in &mut deferred {
            let parent = index.map_or(candidate.bundle.root, |i| candidate.bundle.nodes[i].node);
            batch.siblings = order.remove(&parent).ok_or(rom::INVALID)?;
            batch.before.extend(
                tree.children(parent)
                    .iter()
                    .copied()
                    .filter(|&child| self.node_index(child).is_some()),
            );
        }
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
        for node in candidate.bundle.nodes.iter() {
            let parent = parent_of(&candidate, node);
            if tree.parent(node.node) != Some(parent) {
                tree.append_child(parent, node.node).map_err(tree_error)?;
            }
        }
        // Reparenting rescues retained children of obsolete containers. Retire the
        // old scopes before using the slots reserved for their replacements.
        // Prove local ownership via removed-edge counting (matching scoped commit):
        // every removed-to-removed edge is counted once at each end, so any excess
        // child indicates a foreign attachment that requires the nested-mount walk.
        if !plan.retiring_roots.is_empty() {
            let owned = self.scratch.row_exits.is_empty()
                && plan.closing.is_empty()
                && plan.exit_removals.is_empty()
                && survivors.as_deref().is_some_and(|flags| {
                    let mut children = 0usize;
                    let mut internal = 0usize;
                    for (index, node) in self.bundle.nodes.indexed() {
                        if flags[index] {
                            continue;
                        }
                        children += tree.children(node.node).len();
                        if let Some(parent) = tree.parent(node.node) {
                            let parent_removed = if let Some(parent_index) = node.parent
                                && self.bundle.nodes[parent_index].node == parent
                            {
                                !flags[parent_index]
                            } else if parent == self.bundle.root {
                                false
                            } else {
                                self.node_index(parent).is_some_and(|p| !flags[p])
                            };
                            if parent_removed {
                                internal += 1;
                            }
                        }
                    }
                    children == internal
                        && plan
                            .retiring_roots
                            .iter()
                            .all(|&id| self.node_index(id).is_some_and(|i| !flags[i]))
                });
            retire_roots(tree, store, &plan.retiring_roots, owned);
        }
        self.scratch.exit_removals.append(&mut plan.exit_removals);
        let mut reopened_motion = BTreeMap::new();
        let mut exits = std::mem::take(&mut self.scratch.row_exits);
        exits.retain_mut(|exit| {
            if plan.reopened_roots.contains(&exit.root) {
                reopened_motion.append(&mut exit.motion);
            } else if tree.kind(exit.root).is_some() {
                return true;
            }
            self.retire_exit_nodes(tree, store, exit, &managed);
            false
        });
        self.scratch.row_exits = exits;
        for id in &plan.retiring_scopes {
            tree.unmount_theme_scope(*id);
        }
        // Use the staged lexical themes before reevaluating component arguments
        // against the live tree. Retain the installed scope for unchanged masks.
        for (node, &prior) in candidate.bundle.nodes.iter_mut().zip(&plan.previous) {
            if node.theme_scope.is_none() {
                continue;
            }
            if let Some(old) = prior
                .map(|index| &self.bundle.nodes[index])
                .filter(|old| plan.same_schemas && old.theme_scope.is_some())
            {
                node.theme_scope = old.theme_scope;
                node.theme_context = old.theme_context;
                let themes = std::mem::replace(&mut node.themes, old.themes.clone());
                if !tree.is_exiting_snapshot(node.node)
                    && !crate::store::in_closing_layer(
                        tree,
                        node.node,
                        &candidate.scratch.closing_layers,
                    )
                {
                    node.publish_theme_selection(
                        themes,
                        &candidate.bundle.pools,
                        self.bundle.pools.theme_coverage(&old.themes),
                        tree,
                    )?;
                }
            } else {
                node.theme_scope = Some(
                    tree.mount_theme_scope(
                        node.node,
                        super::super::ThemeContextId(node.theme_context),
                        candidate.bundle.pools.theme_coverage(&node.themes),
                    )
                    .ok_or(rom::QUOTA)?,
                );
            }
        }
        for scope in 0..candidate.bundle.scopes.len() {
            let anchor = &candidate.bundle.scopes[scope];
            if anchor.deferred_counts().0 == 0 {
                continue;
            }
            candidate.realize_display_rows(scope, tree, store, &mut structure)?;
        }
        for (index, mut batch) in deferred {
            let parent = index.map_or(candidate.bundle.root, |i| candidate.bundle.nodes[i].node);
            let mut siblings = std::mem::take(&mut batch.siblings);
            candidate.merge_display_order(index, &batch, &mut siblings)?;
            managed.extend(siblings.iter().copied());
            structure.record_order(parent, batch.before.into_iter(), siblings.iter().copied());
            order.insert(parent, siblings);
        }
        plan.previous.resize(candidate.bundle.nodes.len(), None);
        let containers: FxHashSet<_> = candidate
            .bundle
            .nodes
            .iter()
            .filter(|node| node.host_container)
            .map(|node| node.node)
            .collect();
        for (parent, children) in order {
            order_children(tree, parent, children, containers.contains(&parent), |id| {
                managed.contains(&id)
            })?;
        }
        for attachment in &mut candidate.bundle.lifecycle.structure.decorators {
            attachment.decorator = ids[&attachment.decorator];
            attachment.primary = ids[&attachment.primary];
        }
        for layer in &self.host.mods {
            if !candidate.host.mods.iter().any(|next| next.id == layer.id) {
                tree.rollback_mod_runtime(layer.id);
            }
        }
        for layer in &mut candidate.host.mods {
            layer.node_usage = self
                .host
                .mods
                .iter_mut()
                .find(|old| old.id == layer.id)
                .map_or_else(Default::default, |old| std::mem::take(&mut old.node_usage));
            layer
                .node_usage
                .retain(|&node, _| tree.kind(node).is_some());
            layer.usage = None;
        }
        // Staging validated the candidate but its playheads belong to a different tree.
        // Rebuild cached tracks with the newly bound action grants and token scopes.
        candidate.bundle.motion_generation = self
            .bundle
            .motion_generation
            .wrapping_add(u64::from(replacement));
        candidate.bundle.structure_generation = self.bundle.structure_generation.wrapping_add(1);
        MountCommitPipeline::restore_projections(
            self,
            &mut candidate,
            tree,
            &plan,
            reopened_motion,
        );
        candidate.bundle.lifecycle.tables.inherit_reload(
            &mut self.bundle.lifecycle.tables,
            tree,
            self.bundle.program.same_image(&candidate.bundle.program),
            plan.window_nodes.is_some(),
            candidate.host.inputs.capture_properties,
        );
        let exiting_portals: FxHashSet<_> = self
            .scratch
            .row_exits
            .iter()
            .chain(&plan.closing)
            .flat_map(|exit| exit.nodes.iter().map(|node| node.node))
            .collect();
        candidate
            .bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_properties
            .clear();
        candidate.scratch.presence_changes.clear();
        let prune_portals = replacement || !structure.is_empty();
        MountCommitPipeline::controls(
            &mut candidate,
            tree,
            store,
            structure,
            std::mem::take(&mut plan.retiring_host_attachments),
            ControlUpdate::Full {
                previous: self,
                managed: &managed,
                exiting_portals: &exiting_portals,
                plan: &plan,
            },
        );

        for (index, &prior) in plan.previous.iter().enumerate() {
            let Some(old_index) = prior else { continue };
            let next = &candidate.bundle.nodes[index];
            let old = &self.bundle.nodes[old_index];
            let next_parent_role = next
                .parent
                .and_then(|parent| candidate.bundle.nodes[parent].input_role.as_deref());
            let old_parent_role = old
                .parent
                .and_then(|parent| self.bundle.nodes[parent].input_role.as_deref());
            // A replacement can change subscriptions or action routes while its
            // evaluated properties stay equal.
            if replacement && next.host_container && next.host_slot.is_none()
                || next.input_role != old.input_role
                || next_parent_role != old_parent_role
            {
                candidate
                    .bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .changed_properties
                    .insert(next.node);
            }
        }
        let preserved_routes = if !plan.reset {
            let map = MountCommitPipeline::preserve_routes(
                tree,
                store,
                managed
                    .iter()
                    .copied()
                    .filter(|id| !reset_sessions.contains(id)),
            );
            (!map.is_empty()).then_some(map)
        } else {
            None
        };
        let query_hosts = MountCommitPipeline::rebind_queries(
            &mut candidate,
            tree,
            &ids,
            &self.bundle.lifecycle.queries,
            &mut self.host.lower_faults,
            None,
        )?;
        self.clear_event_routes(tree, store);
        for scope in candidate.bundle.scopes.iter_mut() {
            if let Some(keyed) = &mut scope.keyed {
                let parent = scope
                    .parent
                    .map_or(candidate.bundle.root, |i| candidate.bundle.nodes[i].node);
                // The authored offset is a hint. Keyed edits verify it against
                // the live children, which may also include host attachments.
                keyed.set_parent(parent);
            }
        }
        MountCommitPipeline::publish(
            self,
            tree,
            store,
            MountCommitEnvelope::Full {
                admitted: AdmittedImage::from_staging(&mut candidate),
                events,
                prune_portals,
                plan: &mut plan,
                reset_focus,
                query_hosts,
                routes: preserved_routes.as_ref(),
            },
        )
    }

    pub(super) fn transfer_survivors(
        &mut self,
        candidate: &mut Self,
        plan: &ReloadPlan,
        tree: &mut UiTree,
    ) {
        for (node, &prior) in candidate.bundle.nodes.iter().zip(&plan.previous) {
            if let Some(index) = prior {
                let old = &self.bundle.nodes[index];
                if old
                    .features
                    .has(super::super::dirty::Features::COMMAND_CONTEXT)
                    && !node
                        .features
                        .has(super::super::dirty::Features::COMMAND_CONTEXT)
                {
                    tree.set_owned_command_context_slots(
                        node.node,
                        [],
                        std::sync::Arc::downgrade(&self.host.lifetime),
                    );
                }
                if !plan.reset
                    && !plan.reset_sessions.contains(&old.node)
                    && old.input_role == node.input_role
                    && let Some(observation) = self
                        .bundle
                        .lifecycle
                        .tables
                        .focus_observations
                        .remove(&old.node)
                {
                    candidate
                        .bundle
                        .lifecycle
                        .tables
                        .focus_observations
                        .insert(node.node, observation);
                }
                if plan.rebind_parts.contains(&node.node)
                    || plan.mode.replaces_image()
                        && match (
                            crate::schema::registered_tag(&self.bundle.tags, &old.tag),
                            crate::schema::registered_tag(&candidate.bundle.tags, &node.tag),
                        ) {
                            (Some(old), Some(next)) => !old.is_compatible_with(next),
                            (None, None) => false,
                            _ => true,
                        }
                    || old.wire != node.wire
                    || old.part_name != node.part_name
                    || old.self_part != node.self_part
                    || old.parts != node.parts
                {
                    candidate
                        .bundle
                        .lifecycle
                        .control_changes
                        .pending()
                        .changed_parts
                        .insert(node.node);
                }
                if resets_portal(
                    old,
                    node,
                    plan.reset || plan.reset_sessions.contains(&old.node),
                ) && self
                    .bundle
                    .lifecycle
                    .tables
                    .portal_bindings
                    .remove(&old.node)
                    .is_some_and(|binding| binding.controlled_placement().is_some())
                {
                    self.bundle
                        .lifecycle
                        .control_changes
                        .pending()
                        .changed_properties
                        .insert(old.node);
                }
            }
        }
    }

    pub(super) fn retire_exit_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        exit: &RowExit,
        reopened: &FxHashSet<NodeId>,
    ) {
        self.retire_nodes(
            tree,
            store,
            exit.nodes
                .iter()
                .filter(|node| !reopened.contains(&node.node))
                .map(|node| (node.node, super::super::RetireMode::FinishExit)),
            &BTreeSet::new(),
        );
    }

    pub(super) fn finish_exit(&mut self, tree: &mut UiTree, store: &mut DataStore, exit: &RowExit) {
        self.retire_exit_nodes(tree, store, exit, &FxHashSet::default());
        retire_subtree(tree, store, exit.root);
    }

    pub(super) fn start_closing_rows(
        &mut self,
        previous: &mut super::super::MountedImage,
        mut closing: Vec<RowExit>,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        // Existing exits already own their motion. Only new snapshots need a transfer.
        if closing.is_empty() {
            return;
        }
        let closing_nodes: FxHashMap<_, _> = closing
            .iter()
            .enumerate()
            .flat_map(|(index, exit)| exit.nodes.iter().map(move |node| (node.node, index)))
            .collect();
        for node in previous.nodes.iter_mut() {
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
            if exit.start(tree, held) {
                self.scratch.row_exits.push(exit);
            } else {
                self.finish_exit(tree, store, &exit);
            }
        }
    }

    pub(super) fn recover_sessions(
        &mut self,
        tree: &mut UiTree,
        plan: &mut ReloadPlan,
        reset_focus: Vec<(fret_core::SeatId, NodeId)>,
    ) {
        let reset_sessions = std::mem::take(&mut plan.reset_sessions);
        for (seat, id) in reset_focus {
            tree.recover_reset_focus(seat, id, |target| {
                reset_sessions.contains(&target)
                    || plan.mode.replaces_image()
                        && self.node_index(target).is_some_and(|index| {
                            let node = &self.bundle.nodes[index];
                            node.positional && !node.keyed_row
                        })
            });
        }
        if plan.reset {
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .reset_sessions
                .extend(self.bundle.nodes.iter().map(|node| node.node));
        } else {
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .reset_sessions
                .extend(reset_sessions);
        }
    }

    fn clear_ambiguous_loop_focus(&self, candidate: &Self, plan: &ReloadPlan, tree: &mut UiTree) {
        let focused: smallvec::SmallVec<[_; 1]> = tree
            .focused_seats()
            .filter(|&(_, node)| {
                let Some(index) = std::iter::successors(Some(node), |&id| tree.parent(id))
                    .find_map(|id| self.node_index(id))
                else {
                    return false;
                };
                !plan.next_by_old.contains_key(&index)
                    && std::iter::successors(Some(self.bundle.nodes[index].instance), |&index| {
                        let frame = &self.bundle.instances[index];
                        frame
                            .lexical_parent
                            .or(frame.caller.map(|(parent, _)| parent))
                    })
                    .filter_map(|frame| self.bundle.instances[frame].loop_inputs.as_ref())
                    .any(|old| {
                        old.duplicate_group
                            || candidate.bundle.instances.iter().any(|frame| {
                                frame.loop_inputs.as_ref().is_some_and(|new| {
                                    new.duplicate_group && new.group == old.group
                                })
                            })
                    })
            })
            .collect();
        for (seat, node) in focused {
            // Ordinary removal recovers focus among the newly attached siblings.
            let _ = tree.cancel_text_editing(node);
            tree.clear_focus_for_seat(seat);
        }
    }
}

impl MountedBundle {
    pub(crate) fn retire_positional_drags(&self, tree: &mut UiTree) {
        for node in self.bundle.nodes.iter() {
            if node.positional
                && !node.keyed_row
                && tree.drag_source_active(node.node)
                && let Some(occupant) = tree.occupant_id(node.node)
            {
                tree.cancel_gestures_for_occupant(occupant);
            }
        }
    }
}

pub(super) fn resets_portal(
    old: &super::super::Retained,
    next: &super::super::Retained,
    resets_session: bool,
) -> bool {
    let portal = super::super::dirty::Features::PORTAL;
    old.features.has(portal) && (resets_session || !next.features.has(portal))
}

pub(super) fn retire_subtree(tree: &mut UiTree, store: &mut DataStore, root: NodeId) {
    retire_roots(tree, store, &[root], false);
}

// Only consume the plan's immediate removals, never its frozen or closing rows.
// Preserve order between parents. A scoped ownership proof excludes foreign
// mounts, otherwise collect their tokens while the descendants are still live.
pub(super) fn retire_roots(
    tree: &mut UiTree,
    store: &mut DataStore,
    mut roots: &[NodeId],
    owned: bool,
) {
    let mut pending = smallvec::SmallVec::<[_; 16]>::new();
    let mut mounts = smallvec::SmallVec::<[_; 2]>::new();
    while let Some(&first) = roots.first() {
        let parent = tree.parent(first);
        let count = if parent.is_some() && !tree.has_registered_exits() {
            1 + roots[1..]
                .iter()
                .take_while(|&&id| tree.parent(id) == parent)
                .count()
        } else {
            1
        };
        let (siblings, rest) = roots.split_at(count);
        roots = rest;
        if !owned {
            for &root in siblings {
                pending.push(root);
                while let Some(node) = pending.pop() {
                    if let Some(token) = store.mount_at_root(tree.id(), node) {
                        mounts.push((node, token));
                    }
                    pending.extend_from_slice(tree.children(node));
                }
            }
        }
        if !parent.is_some_and(|p| count > 1 && tree.remove_child_subtrees(p, siblings).is_ok()) {
            for &id in siblings {
                let _ = tree.remove_subtree(id);
            }
        }
        for (root, token) in mounts.drain(..) {
            store.retire_removed_mount(tree, root, token);
        }
    }
}
