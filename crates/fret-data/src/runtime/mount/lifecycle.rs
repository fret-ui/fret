//! Ownership and publication of retained node sidecars.

use super::*;

mod display_batch;

#[derive(Default)]
pub(super) struct NodeLifecycle {
    pub(super) tables: tables::MountNodeTables,
    pub(super) control_changes: controls::ControlChanges,
    pub(super) attachments: attachments::Mounted,
    pub(super) presentation_sites: presentation_reload::Sites,
    pub(super) queries: queries::Queries,
    pub(super) scroll_queries: scroll_queries::ScrollQueries,
    pub(super) invalidation: Option<dirty::Invalidation>,
    pub(super) events: EventSites,
    pub(super) resources: ResourceInputs,
    pub(super) structure: StructuralSites,
}

#[derive(Default)]
pub(super) struct EventSites {
    pub(super) registered: Vec<bool>,
    pub(super) event_sites: Vec<events::Site>,
    pub(super) event_positions: FxHashMap<usize, SmallVec<[usize; 1]>>,
    pub(super) event_scope: Option<events::Scope>,
}

impl EventSites {
    pub(super) fn index_from(&mut self, first: usize) {
        for index in first..self.event_sites.len() {
            let node = self.event_sites[index].node;
            if self.registered.len() <= node {
                self.registered.resize(node + 1, false);
            }
            self.registered[node] = true;
            self.event_positions.entry(node).or_default().push(index);
        }
    }

    pub(super) fn has_site(&self, index: usize) -> bool {
        self.registered.get(index).copied().unwrap_or(false)
    }
}

#[derive(Default)]
pub(super) struct ResourceInputs {
    pub(super) texture_inputs: Option<Arc<resources::TextureInputs>>,
    pub(super) icon_inputs: Option<resources::IconInputs>,
}

#[derive(Default)]
pub(super) struct StructuralSites {
    // Conservative across retirements. Attaching a new occupant or publishing
    // a motion projection can only invalidate the no-motion proof.
    pub(super) may_have_motion: bool,
    // Conservative across retirements. True once any node in this mount
    // declares an authored hud_scale binding.
    pub(super) may_have_hud_scale: bool,
    pub(super) focus_sites: dirty::EdgeSet<u32>,
    pub(super) focus_policy_sites: Vec<u32>,
    pub(super) portal_sites: Vec<usize>,
    pub(super) decorator_sites: Vec<usize>,
    pub(super) decorators: Vec<crate::patch::DecoratorAttachment>,
    pub(super) caller_styles: FxHashMap<usize, Vec<build::CallerStyle>>,
}

#[derive(Clone, Copy)]
pub(super) enum AttachMode {
    // Build::finish already indexed this exact occupant for cold projection.
    Indexed,
    Fresh,
    Survivor,
    Reparented,
    Recycled,
    Reopened,
}

impl AttachMode {
    pub(super) fn reconcile(prior: Option<NodeId>, parent: NodeId, reopening: bool) -> Self {
        match prior {
            Some(old) if old != parent => Self::Reparented,
            Some(_) => Self::Survivor,
            None if reopening => Self::Reopened,
            None => Self::Fresh,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum RetireMode {
    Remove,
    Recycle,
    BeginExit,
    FinishExit,
}

// These queues are drained directly by the patch layer. Borrow them separately
// so a transition never needs a second mutable borrow of the mount.
struct LifecycleContext<'a> {
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    owner: &'a Arc<()>,
    binding_mount: Option<MountToken>,
    capture_properties: bool,
}

impl NodeLifecycle {
    fn attach_node(
        &mut self,
        ctx: &mut LifecycleContext<'_>,
        index: usize,
        node: &Retained,
        lexical: NodeId,
        mode: AttachMode,
    ) {
        // Scope indices are linked together once the final frame and node
        // ordinals are known. Recycling keeps those ordinals and reader edges.
        let Self {
            tables,
            control_changes,
            events,
            resources,
            scroll_queries,
            attachments: _,
            presentation_sites: _,
            queries: _,
            invalidation: _,
            structure: _,
        } = self;
        self.structure.may_have_motion |=
            node.features.has(dirty::Features::MOTION) || node.motion.is_some();
        self.structure.may_have_hud_scale |= node.has_hud_scale();
        let id = node.node;
        match mode {
            AttachMode::Recycled => {
                let pure_display = node.plain_display()
                    && node.input_role.is_none()
                    && ctx.tree.text_edit(id).is_none()
                    && ctx.tree.focus_mode(id) == fret_core::FocusMode::None
                    && !node.props().iter().any(|p| {
                        p.binding.key
                            == crate::runtime::mount::style::PropKey::Builtin(
                                fret_loader::schema::BuiltinProp::TabIndex,
                            )
                    })
                    && !tables
                        .control_properties
                        .get(&id)
                        .is_some_and(|props| props.iter().any(|p| p.active));
                if ctx.capture_properties && !pure_display {
                    control_changes.pending().reset_sessions.insert(id);
                }
                if let Some(scope) = &events.event_scope {
                    scope.renew(ctx.tree, ctx.store, ctx.binding_mount, node);
                }
                if let Some(occupant) = ctx.tree.occupant_id(id) {
                    if let Some(textures) = &resources.texture_inputs {
                        textures.renew(id, occupant);
                    }
                    if let Some(icons) = &resources.icon_inputs {
                        icons.renew(id, occupant);
                    }
                }
                scroll_queries.recycle(index);
                return;
            }
            AttachMode::Reparented => {
                tables.scroll_reveals.remove(&id);
            }
            AttachMode::Reopened => {
                tables.frozen_bindings.remove(&id);
            }
            AttachMode::Indexed | AttachMode::Fresh | AttachMode::Survivor => {}
        }
        if tables
            .pseudo_previews
            .get(&id)
            .is_some_and(|(stamp, _)| !stamp.is_live_in(ctx.tree))
        {
            tables.pseudo_previews.remove(&id);
        }
        if tables
            .inspected_node
            .is_some_and(|stamp| stamp.node() == id && !stamp.is_live_in(ctx.tree))
        {
            tables.inspected_node = None;
        }
        if !matches!(mode, AttachMode::Indexed) {
            control_changes.attach(node, index);
        }
        if let Some(token) = ctx.binding_mount {
            ctx.store.track_mount_node(token, id, node.host_container);
        }
        if !node.captures_control_properties() {
            tables.control_properties.remove(&id);
        }
        let parent = (ctx.tree.parent(id) != Some(lexical)).then_some(lexical);
        ctx.tree.set_node_theme_parent(id, parent);
    }

    fn retire_nodes(
        &mut self,
        ctx: &mut LifecycleContext<'_>,
        nodes: impl IntoIterator<Item = (NodeId, RetireMode)>,
        host_children: &BTreeSet<NodeId>,
    ) {
        // Frame-indexed data is either unlinked in a keyed batch or replaced
        // as a scope. Never delete a new occupant's edges by a stale ordinal.
        let Self {
            tables,
            control_changes,
            attachments: _,
            events: _,
            presentation_sites: _,
            queries: _,
            scroll_queries: _,
            resources,
            invalidation: _,
            structure: _,
        } = self;
        let iter = nodes.into_iter();
        let (lower, _) = iter.size_hint();
        control_changes.prepare_pending();
        let mut reserved_removals = false;
        let has_host_children = !host_children.is_empty();
        for (id, mode) in iter {
            ctx.store.cancel_focus_request(ctx.tree.id(), id);
            match mode {
                RetireMode::Recycle => {
                    tables.recycle(id);
                    continue;
                }
                RetireMode::BeginExit | RetireMode::Remove => {
                    if !reserved_removals {
                        control_changes.reserve_removals(lower);
                        reserved_removals = true;
                    }
                    if let Some(token) = ctx.binding_mount {
                        ctx.store.untrack_mount_node(token, id);
                        if let Some(changes) = ctx.store.mount_changes_mut(token) {
                            changes.forget_node(id);
                        }
                    }
                    control_changes
                        .retire_node(id, has_host_children && host_children.contains(&id));
                }
                RetireMode::FinishExit => {} // Already absent from the live controller index.
            }
            if !matches!(mode, RetireMode::BeginExit)
                && let Some(textures) = &resources.texture_inputs
            {
                textures.remove_node(ctx.store, id);
            }
            // A reversed exit must recognize its own presentation opening.
            if tables.remove_node(
                id,
                ctx.tree,
                ctx.owner,
                matches!(mode, RetireMode::BeginExit),
            ) {
                control_changes.record_known_portal(id);
            }
            control_changes.clear_pending_node_flags(id);
        }
    }

    fn clear(&mut self) {
        let Self {
            tables,
            control_changes,
            attachments,
            events,
            presentation_sites,
            queries,
            scroll_queries,
            resources,
            invalidation,
            structure,
        } = self;
        control_changes.clear_index();
        *tables = Default::default();
        *attachments = Default::default();
        *events = Default::default();
        *presentation_sites = Default::default();
        *queries = Default::default();
        *scroll_queries = Default::default();
        *resources = Default::default();
        *invalidation = None;
        *structure = Default::default();
    }

    pub(super) fn reorder(&mut self, parent: NodeId, before: &[NodeId], after: &[NodeId]) {
        // A sibling permutation changes only authored ranks. All slot-indexed
        // readers, controller membership and occupant bindings survive in place.
        let Self {
            control_changes,
            tables: _,
            attachments: _,
            events: _,
            presentation_sites: _,
            queries: _,
            scroll_queries: _,
            resources: _,
            invalidation: _,
            structure: _,
        } = self;
        control_changes.record_loop_reorder(parent, before, after);
    }
}

impl MountedBundle {
    fn lifecycle_parts<'a>(
        &'a mut self,
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
    ) -> (
        &'a mut NodeLifecycle,
        LifecycleContext<'a>,
        &'a Slots<Retained>,
    ) {
        (
            &mut self.bundle.lifecycle,
            LifecycleContext {
                tree,
                store,
                owner: &self.host.lifetime,
                binding_mount: self.host.binding_mount,
                capture_properties: self.host.inputs.capture_properties,
            },
            &self.bundle.nodes,
        )
    }

    pub(super) fn attach_node(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        index: usize,
        mode: AttachMode,
    ) {
        let node = &self.bundle.nodes[index];
        #[cfg(feature = "source")]
        if !matches!(mode, AttachMode::Recycled) {
            self.bind_source(
                tree,
                node.node,
                self.bundle.instances[node.instance].owner,
                node.record,
            );
        }
        let lexical = node
            .theme_parent
            .map_or(self.bundle.root, |i| self.bundle.nodes[i].node);
        let (lifecycle, mut ctx, nodes) = self.lifecycle_parts(tree, store);
        lifecycle.attach_node(&mut ctx, index, &nodes[index], lexical, mode);
    }

    pub(super) fn retire_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        nodes: impl IntoIterator<Item = (NodeId, RetireMode)>,
        host_children: &BTreeSet<NodeId>,
    ) {
        let (lifecycle, mut ctx, _) = self.lifecycle_parts(tree, store);
        lifecycle.retire_nodes(&mut ctx, nodes, host_children);
    }

    pub(super) fn suspend_row_nodes(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.preserve_event_edit_paths(tree, store);
        self.clear_event_routes(tree, store);
        let (lifecycle, mut ctx, nodes) = self.lifecycle_parts(tree, store);
        for &i in &lifecycle.structure.portal_sites {
            let _ = ctx.tree.close_layer(nodes[i].node);
        }
        lifecycle.tables.portal_bindings.clear();
        for node in nodes.iter() {
            ctx.tree.set_write_bindings(node.node, &[]);
        }
        lifecycle.retire_nodes(
            &mut ctx,
            nodes.iter().map(|n| (n.node, RetireMode::Recycle)),
            &BTreeSet::new(),
        );
    }

    pub(super) fn clear_staging(&mut self) {
        self.bundle.lifecycle.clear();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_properties
            .clear();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_parts
            .clear();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .reset_sessions
            .clear();
    }

    pub(super) fn retire_mount_nodes(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.deactivate_events(tree, store);
        let (lifecycle, mut ctx, nodes) = self.lifecycle_parts(tree, store);
        lifecycle.retire_nodes(
            &mut ctx,
            nodes.iter().map(|node| (node.node, RetireMode::Remove)),
            &BTreeSet::new(),
        );
        lifecycle.clear();
        store.bundle_changes.reap();
    }

    pub(super) fn attach_keyed_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        nodes: &[usize],
        events: events::RowEvents,
    ) -> Result<(), BundleError> {
        let mut dirty = self
            .bundle
            .lifecycle
            .invalidation
            .take()
            .ok_or(rom::INVALID)?;
        // Both failure points precede publication of node tracking and deltas.
        dirty.link_frames(self, tree, store, events.frames.iter().copied());
        if let Err(error) = self.add_scoped_events(events, tree, store, None) {
            self.bundle.lifecycle.invalidation = Some(dirty);
            return Err(error);
        }
        self.bundle
            .lifecycle
            .control_changes
            .reserve_insertions(nodes.len());
        for &index in nodes {
            let id = self.bundle.nodes[index].node;
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .structure
                .record_parent(id, None, tree.parent(id));
            self.attach_node(tree, store, index, AttachMode::Fresh);
        }
        let mut sites = std::mem::take(&mut self.bundle.lifecycle.presentation_sites);
        sites.add_nodes(self, nodes.iter().copied());
        self.bundle.lifecycle.presentation_sites = sites;
        dirty.link_nodes(self, tree, store, nodes);
        self.bundle.lifecycle.invalidation = Some(dirty);
        Ok(())
    }

    pub(super) fn retire_keyed_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        removed: &[usize],
        frames: impl Iterator<Item = usize> + Clone,
    ) -> Result<(), BundleError> {
        let mut dirty = self
            .bundle
            .lifecycle
            .invalidation
            .take()
            .ok_or(rom::INVALID)?;
        let mut sites = std::mem::take(&mut self.bundle.lifecycle.presentation_sites);
        dirty.unlink_nodes(self, tree, store, removed, &mut sites);
        dirty.unlink_frames(self, tree, store, frames);
        self.bundle.lifecycle.invalidation = Some(dirty);
        self.bundle.lifecycle.presentation_sites = sites;
        self.remove_row_events(removed, tree, store);
        let (lifecycle, mut ctx, nodes) = self.lifecycle_parts(tree, store);
        if removed.is_empty() {
            return Ok(());
        }
        let mut any_exiting = false;
        {
            let structure = &mut lifecycle.control_changes.pending().structure;
            structure.reserve_parent_changes(removed.len());
            for &i in removed {
                let id = nodes[i].node;
                structure.record_parent(id, ctx.tree.parent(id), None);
                any_exiting |= ctx.tree.is_exiting_snapshot(id);
            }
        }
        let empty = BTreeSet::new();
        if !any_exiting {
            lifecycle.retire_nodes(
                &mut ctx,
                removed.iter().map(|&i| (nodes[i].node, RetireMode::Remove)),
                &empty,
            );
        } else {
            let mut retiring = SmallVec::<[(NodeId, RetireMode); 16]>::with_capacity(removed.len());
            for &i in removed {
                let id = nodes[i].node;
                let mode = if ctx.tree.is_exiting_snapshot(id) {
                    RetireMode::BeginExit
                } else {
                    RetireMode::Remove
                };
                retiring.push((id, mode));
            }
            lifecycle.retire_nodes(&mut ctx, retiring, &empty);
        }
        Ok(())
    }
}

pub(super) struct DetachedScope {
    dirty: dirty::Invalidation,
    sites: presentation_reload::Sites,
    pub(super) previous_queries: queries::Queries,
    routes: events::PreservedRoutes,
}

pub(super) struct ScopedAttach<'a> {
    pub(super) detached: DetachedScope,
    pub(super) next: &'a build::Members,
    pub(super) context_frames: usize,
    pub(super) row_events: Option<events::RowEvents>,
    pub(super) handles_changed: bool,
}

impl MountedBundle {
    pub(super) fn detach_scoped_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        old: &build::Members,
        routes: events::PreservedRoutes,
    ) -> Result<DetachedScope, BundleError> {
        let mut dirty = self
            .bundle
            .lifecycle
            .invalidation
            .take()
            .ok_or(rom::INVALID)?;
        if self.bundle.program.reads_scroll_queries() {
            self.bundle
                .lifecycle
                .scroll_queries
                .unlink(&self.bundle.nodes, &old.nodes);
        }
        let mut sites = std::mem::take(&mut self.bundle.lifecycle.presentation_sites);
        dirty.unlink_nodes(self, tree, store, &old.nodes, &mut sites);
        dirty.patch_structure(self, tree, store, old, false);
        dirty.unlink_frames(self, tree, store, old.frames.iter().copied());
        let previous_queries = self
            .bundle
            .lifecycle
            .queries
            .extract_scope(&old.nodes, &self.bundle.nodes);
        if !self.bundle.lifecycle.tables.published_textures.is_empty()
            || !self.bundle.lifecycle.tables.published_icons.is_empty()
        {
            for &i in &old.nodes {
                let id = self.bundle.nodes[i].node;
                if self
                    .bundle
                    .lifecycle
                    .tables
                    .published_textures
                    .contains_key(&id)
                {
                    self.publish_texture_sample(i, tree, store, Default::default());
                }
                if self
                    .bundle
                    .lifecycle
                    .tables
                    .published_icons
                    .contains_key(&id)
                {
                    self.publish_icon_sample(i, tree, None);
                }
            }
            self.sync_dynamic_textures(tree, store);
        }
        self.remove_row_events(&old.nodes, tree, store);
        Ok(DetachedScope {
            dirty,
            sites,
            previous_queries,
            routes,
        })
    }

    pub(super) fn attach_scoped_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        attach: ScopedAttach<'_>,
    ) -> Result<(), BundleError> {
        let ScopedAttach {
            detached:
                DetachedScope {
                    mut dirty,
                    mut sites,
                    previous_queries: _,
                    routes,
                },
            next,
            context_frames,
            row_events,
            handles_changed,
        } = attach;
        sites.add_nodes(self, next.nodes.iter().copied());
        self.bundle.lifecycle.presentation_sites = sites;
        if let Some(events) = row_events
            && let Err(error) = self.add_scoped_events(events, tree, store, Some(&routes))
        {
            self.bundle.lifecycle.invalidation = Some(dirty);
            return Err(error);
        }
        for &i in &next.nodes {
            self.install_node_write_bindings(tree, i);
        }
        dirty.link_frames(
            self,
            tree,
            store,
            next.frames[context_frames..].iter().copied(),
        );
        dirty.patch_structure(self, tree, store, next, true);
        if self.bundle.program.reads_scroll_queries() {
            let mut queries = std::mem::take(&mut self.bundle.lifecycle.scroll_queries);
            queries.attach(self, tree, &next.nodes);
            self.bundle.lifecycle.scroll_queries = queries;
        }
        if self.bundle.lifecycle.resources.icon_inputs.is_none()
            && next
                .nodes
                .iter()
                .any(|&i| self.bundle.nodes[i].tag == "icon")
        {
            self.bundle.lifecycle.resources.icon_inputs =
                Some(resources::IconInputs::new(self, tree, store));
        }
        if self.bundle.lifecycle.resources.texture_inputs.is_none()
            && next
                .nodes
                .iter()
                .any(|&i| resources::is_texture_primitive(&self.bundle.nodes[i].tag))
        {
            let textures = resources::TextureInputs::new(self, tree, store);
            if let (Some(inputs), Some(owner)) = (&textures, self.binding_owner()) {
                inputs.set_binding_owner(owner);
            }
            self.bundle.lifecycle.resources.texture_inputs = textures;
        }
        self.sync_dynamic_textures(tree, store);
        dirty.link_nodes(self, tree, store, &next.nodes);
        if handles_changed {
            dirty.scoped_handles_changed();
        }
        self.bundle.lifecycle.invalidation = Some(dirty);
        Ok(())
    }

    pub(super) fn bind_invalidation(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        let has_icons = self.sync_visual_links(tree);
        self.bundle.lifecycle.resources.icon_inputs =
            has_icons.then(|| resources::IconInputs::new(self, tree, store));
        let textures = resources::TextureInputs::new(self, tree, store);
        if let (Some(next), Some(previous)) =
            (&textures, &self.bundle.lifecycle.resources.texture_inputs)
        {
            next.inherit_pending(store, previous);
        }
        self.bundle.lifecycle.resources.texture_inputs = textures;
        self.bind_structure_reads(store);
        let invalidation = dirty::Invalidation::build(self, tree, store);
        invalidation.extend_structural_paths(&mut self.bundle.structural_paths);
        self.watch_structure_reads(store);
        invalidation.watch_state_attrs(tree);
        self.bundle.lifecycle.scroll_queries = scroll_queries::ScrollQueries::link(self, tree);
        self.bundle.lifecycle.invalidation = Some(invalidation);
        self.bundle.lifecycle.presentation_sites = presentation_reload::Sites::build(self);
    }

    /// A recycled slot keeps its frame and target ordinals, but the previous
    /// occupant's key set must not participate in the next dirty collection.
    /// Returns whether this frame owns table watches requiring re-seeding.
    pub(super) fn prepare_row_recycle(&mut self, frame: usize) -> bool {
        self.bundle
            .lifecycle
            .invalidation
            .as_mut()
            .is_some_and(|dirty| dirty.recycle_keyed_row(frame, true))
    }

    pub(super) fn park_virtual_frame(&mut self, frame: usize) {
        self.bundle.parked_frames.insert(frame);
        if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
            dirty.recycle_keyed_row(frame, false);
        }
        let instance = &mut self.bundle.instances[frame];
        instance.parameters.clear();
        // Keep declared value slots discoverable by the invalidation linker.
        for value in instance.values.values_mut() {
            *value = UiValue::Null;
        }
        self.clear_row_event_values(frame);
    }

    /// Keep the registration for renewal, but remove dispatch and public keys
    /// while no logical occupant owns the retained node.
    pub(super) fn park_virtual_node(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        index: usize,
    ) -> Result<(), super::BundleError> {
        let node = self.bundle.nodes[index].node;
        self.record_control_node(node, index, false);
        self.publish_texture_sample(index, tree, store, Default::default());
        self.sync_dynamic_textures(tree, store);
        self.publish_icon_sample(index, tree, None);
        self.reset_parked_projection(index, tree)?;
        tree.set_authored_event_handlers(node, &[], Default::default());
        tree.node_mut(node)
            .map_err(super::tree_error)?
            .clear_key()
            .map_err(super::tree_error)?;
        store.cancel_focus_request(tree.id(), node);
        let lifecycle = &mut self.bundle.lifecycle;
        lifecycle.tables.publish_scroll_bounce(tree, node, None);
        if lifecycle
            .tables
            .remove_node(node, tree, &self.host.lifetime, false)
        {
            lifecycle.control_changes.record_known_portal(node);
        }
        let pending = lifecycle.control_changes.pending();
        pending.changed_properties.remove(&node);
        pending.changed_parts.remove(&node);
        pending.reset_sessions.remove(&node);
        Ok(())
    }

    pub(super) fn recycle_node(&mut self, tree: &mut UiTree, store: &mut DataStore, index: usize) {
        self.retire_nodes(
            tree,
            store,
            [(self.bundle.nodes[index].node, RetireMode::Recycle)],
            &BTreeSet::new(),
        );
        self.attach_node(tree, store, index, AttachMode::Recycled);
    }
}
