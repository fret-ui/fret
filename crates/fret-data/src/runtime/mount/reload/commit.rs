//! Publish survivor reconciliation and retire detached branches.

use super::super::{BundleError, DataStore, MountedBundle, NodeId, UiTree, rom, tree_error};
use super::{MountCommitPipeline, PreparedReload, ReloadPlan, prior::PriorState};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub(in crate::runtime::mount) struct RowExit {
    pub(super) root: NodeId,
    pub(super) identity: u64,
    pub(super) nodes: Vec<ExitingNode>,
    pub(super) participants: Vec<NodeId>,
    pub(super) motion: BTreeMap<NodeId, Box<super::super::motion::Projection>>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::runtime::mount) struct ExitingNode {
    pub(super) identity: u64,
    pub(super) node: NodeId,
    pub(super) owned_scope: Option<fret_core::runtime::ThemeScopeId>,
    pub(super) projection: ProjectionOwnership,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ProjectionOwnership {
    authored_semantics_mask: u32,
    authored_pseudo_mask: fret_core::PseudoState,
    authored_display: Option<fret_core::layout::DisplayMode>,
    media_mask: u16,
    text_reveal_mask: u8,
    transform: bool,
    gradient: bool,
}

impl ProjectionOwnership {
    pub(super) fn capture(node: &super::super::Retained) -> Self {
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

    pub(super) fn restore(self, node: &mut super::super::Retained) {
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
        self.exiting =
            previous.as_ref().is_some_and(|old| old.exiting) && tree.is_exiting_snapshot(self.node);
        self.visible = previous.as_ref().is_some_and(|old| old.visible) || reopening.is_some();
        previous
            .as_deref()
            .map(ProjectionOwnership::capture)
            .or_else(|| reopening.map(|exit| exit.projection))
            .unwrap_or_default()
            .restore(self);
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
        ids.reserve(self.nodes.len());
        for (index, node) in self.nodes.iter_mut().enumerate() {
            let staged = node.node;
            let kind = if plan.scoped.is_some() {
                &node.defaults.kind
            } else {
                staging.kind(staged).ok_or(rom::INVALID)?
            };
            node.node = node.defaults.admit_node(
                tree,
                plan.retained(current, index),
                kind,
                None,
                staging.key(staged),
            )?;
            ids.insert(staged, node.node);
        }
        for (staged, anchor) in anchors
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            if let Some(&live) = ids.get(&staged) {
                let _ = anchor.set(live);
            }
        }
        for instance in &mut self.instances {
            instance.handles.retain(|_, (_, node)| {
                if let Some(&live) = ids.get(node) {
                    *node = live;
                    true
                } else {
                    false
                }
            });
        }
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
        let mut running = held;
        for &node in self.participants.iter().rev() {
            running |= tree.start_branch_exit(node);
        }
        if running {
            tree.set_pseudo_state(
                self.root,
                fret_core::PseudoState::EXITING | fret_core::PseudoState::ENDING,
                true,
            );
        }
        running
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
                .any(|&node| tree.animation_running(node))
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
}

impl MountedBundle {
    #[inline(never)]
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
        if plan.replacement {
            self.clear_ambiguous_loop_focus(&candidate, &plan, tree);
        }
        candidate.root = self.root;
        candidate.tree = self.tree;
        candidate.binding_mount = self.binding_mount;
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
        for &parent in self.tables.virtual_scrolls.keys() {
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
        candidate.closing_layers = std::mem::take(&mut plan.closing_layers);
        let reset_sessions = std::mem::take(&mut plan.reset_sessions);
        let window_nodes = plan.window_nodes.take();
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
            for (&node, config) in &self.tables.drag {
                config.renew_source(tree, node, owner.clone());
            }
        }

        let ids = candidate.bind_staged_nodes(self, &plan, &staging, tree, anchors)?;
        for (node, &prior) in candidate.nodes.iter().zip(&plan.previous) {
            if let Some(index) = prior {
                let old = &self.nodes[index];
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
                        std::sync::Arc::downgrade(&self.lifetime),
                    );
                }
                if !plan.reset
                    && !reset_sessions.contains(&old.node)
                    && old.input_role == node.input_role
                    && let Some(observation) = self.tables.focus_observations.remove(&old.node)
                {
                    candidate
                        .tables
                        .focus_observations
                        .insert(node.node, observation);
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
                        .tables
                        .portal_bindings
                        .remove(&old.node)
                        .is_some_and(|binding| binding.controlled_placement().is_some())
                {
                    self.changed_properties.insert(old.node);
                }
            }
        }
        if plan.replacement {
            candidate.rebind_virtual_geometry(|node| ids[&node]);
        }
        let managed: FxHashSet<_> = ids.values().copied().collect();
        let parent_of = |mount: &Self, node: &super::super::Retained| {
            node.parent
                .map_or(mount.root, |index| mount.nodes[index].node)
        };
        let mut order: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
        let mut structure = super::super::controls::StructureChanges::default();
        for (node, &prior) in candidate.nodes.iter().zip(&plan.previous) {
            let parent = parent_of(&candidate, node);
            let original = prior.map(|index| parent_of(self, &self.nodes[index]));
            structure.record_parent(node.node, original, Some(parent));
            if let Some(original) = original.filter(|&id| id != parent) {
                order.entry(original).or_default();
            }
            order.entry(parent).or_default().push(node.node);
        }
        for node in self
            .nodes
            .iter()
            .filter(|node| !managed.contains(&node.node))
        {
            let parent = parent_of(self, node);
            structure.record_parent(node.node, Some(parent), None);
            order.entry(parent).or_default();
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
                        super::super::ThemeContextId(node.theme_context),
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
            order_children(tree, parent, children, containers.contains(&parent), |id| {
                managed.contains(&id)
            })?;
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
            node.restore_projection(
                tree,
                prior.map(|index| &mut self.nodes[index]),
                plan.reopening.get(&index),
                plan.reset || reset_sessions.contains(&node.node),
                reopened_motion.remove(&node.node),
            );
        }
        candidate.tables.inherit_reload(
            &mut self.tables,
            tree,
            self.bundle.same_image(&candidate.bundle),
            window_nodes.is_some(),
            candidate.capture_properties,
        );
        candidate.property_scratch = std::mem::take(&mut self.property_scratch);
        let exiting_portals: FxHashSet<_> = candidate
            .row_exits
            .iter()
            .chain(&plan.closing)
            .flat_map(|exit| exit.nodes.iter().map(|node| node.node))
            .collect();
        candidate.changed_properties.clear();
        candidate.presence_changes.clear();
        let prune_portals = plan.replacement || !structure.is_empty();
        candidate.inherit_control_changes(
            self,
            &managed,
            structure,
            plan.retiring_host_attachments,
        );
        candidate.retain_node_tables(
            tree,
            |node| managed.contains(&node),
            |node| exiting_portals.contains(&node),
        );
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
            let mut map = super::super::events::PreservedRoutes::new();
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
        let mut previous = std::mem::replace(self, *candidate);
        if prune_portals {
            tree.retain_declarative_portals(self.root, |id| {
                self.node_index(id).is_some_and(|index| {
                    self.nodes[index]
                        .features
                        .has(super::super::dirty::Features::PORTAL)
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
            if exit.start(tree, held) {
                self.row_exits.push(exit);
            } else {
                self.remove_node_tables(exit.nodes.iter().map(|node| node.node), tree);
                retire_subtree(tree, store, exit.root);
            }
        }
        if window_nodes.is_none() {
            self.publish_nodes(tree, store)?;
            self.queries.record_projected_layout(tree);
        }
        self.activate_events(
            tree,
            store,
            events,
            super::super::events::EventSurvivors::reload(
                &previous,
                PriorState::borrow(&previous, &plan.indices),
            ),
            plan.reset,
            preserved_routes.as_ref(),
        );
        if let Some(nodes) = window_nodes {
            self.bind_invalidation(tree, store);
            if let Some(dirty) = &mut self.invalidation {
                for index in nodes {
                    dirty.mark_node(index);
                }
            }
            self.refresh_dirty(tree, store)?;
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
                    && std::iter::successors(Some(self.nodes[index].instance), |&index| {
                        let frame = &self.instances[index];
                        frame
                            .lexical_parent
                            .or(frame.caller.map(|(parent, _)| parent))
                    })
                    .filter_map(|frame| self.instances[frame].loop_inputs)
                    .any(|old| {
                        old.duplicate_group
                            || candidate.instances.iter().any(|frame| {
                                frame.loop_inputs.is_some_and(|new| {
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
