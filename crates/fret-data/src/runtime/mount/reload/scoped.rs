//! Transactional expansion of structural anchors in the current bundle image.

use std::{
    ops::Deref,
    sync::{Arc, Mutex, PoisonError},
};

use rustc_hash::{FxHashMap, FxHashSet};

use super::commit::{order_children, retire_roots};
use super::*;
use crate::runtime::mount::{
    AttachMode, Instance, LiveBinding, Retained,
    build::{Boundary, Members, ScopeSelection},
    controls::StructureChanges,
    style::PropKey,
};

type Scratch = Arc<Mutex<Option<Arc<UiTree>>>>;

#[derive(Clone)]
pub(in crate::runtime::mount) struct ScopeScratch(Scratch);

impl Default for ScopeScratch {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(Arc::new(UiTree::new())))))
    }
}

pub(super) struct Staging {
    tree: Arc<UiTree>,
    scratch: Option<Scratch>,
    pub(super) root: NodeId,
}

impl Staging {
    #[inline(never)]
    pub(super) fn new(tree: &UiTree, store: &DataStore, anchor: NodeId) -> Self {
        let mut staged = UiTree::new();
        MountCommitPipeline::stage_for_root(tree, store, anchor, &mut staged);
        Self {
            tree: Arc::new(staged),
            scratch: None,
            root: NodeId::default(),
        }
    }

    pub(super) fn borrow(scratch: &ScopeScratch) -> Self {
        let tree = scratch
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let tree = tree.unwrap_or_else(|| Arc::new(UiTree::new()));
        Self {
            tree,
            scratch: Some(Arc::clone(&scratch.0)),
            root: NodeId::default(),
        }
    }

    pub(super) fn tree_mut(&mut self) -> Result<&mut UiTree, BundleError> {
        Arc::get_mut(&mut self.tree).ok_or_else(|| rom::INVALID.into())
    }
}

impl Deref for Staging {
    type Target = UiTree;

    fn deref(&self) -> &UiTree {
        &self.tree
    }
}

// A removed subtree leaves the Core arenas at their high-water mark. Keep
// ordinary shell builds warm without pinning a whole fallback page per mount.
const MAX_POOLED_NODES: usize = 4096;

impl Drop for Staging {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(scratch) = &self.scratch
            && self.root != NodeId::default()
            && let Some(tree) = Arc::get_mut(&mut self.tree)
            && tree.len() <= MAX_POOLED_NODES
            && tree.remove_subtree(self.root)
        {
            tree.clear_dirty();
            let mut available = scratch.lock().unwrap_or_else(PoisonError::into_inner);
            if available.is_none() {
                *available = Some(Arc::clone(&self.tree));
            }
        }
    }
}

struct Edit {
    scope: usize,
    parent: Option<usize>,
    enclosing: Option<usize>,
    next: Members,
}

pub(super) struct ScopedPlan {
    edits: Vec<Edit>,
    old: Members,
    next: Members,
    context: usize,
    affected: OnceLock<FxHashSet<usize>>,
    parents: Vec<Option<usize>>,
    prior_frames: FxHashMap<usize, Option<usize>>,
    routes: Option<crate::runtime::mount::events::RowEvents>,
}

// Reuse only the suffix we will consume. Sorting those slots keeps parents
// ahead of consumers without renumbering live records.
fn reserve(
    high: usize,
    free: &[usize],
    removed: &[usize],
    count: usize,
    floor: usize,
) -> Vec<usize> {
    let mut slots: Vec<_> = removed
        .iter()
        .rev()
        .chain(free.iter().rev())
        .copied()
        .take(count)
        .take_while(|&i| i >= floor)
        .collect();
    slots.sort_unstable();
    slots.extend(high..high + count - slots.len());
    slots
}

fn replace<T>(
    live: &mut crate::runtime::mount::Slots<T>,
    free: &mut Vec<usize>,
    old: &[usize],
    next: &[usize],
    staged: impl Iterator<Item = T>,
) -> usize {
    let high = live.len();
    for &i in old {
        live.remove(free, i);
    }
    let reused = next.iter().filter(|&&i| i < high).count();
    free.truncate(free.len() - reused);
    for (&i, value) in next.iter().zip(staged) {
        live.put(i, value);
    }
    old.len().saturating_sub(reused)
}

impl ScopedPlan {
    pub(super) fn leaves_node_untouched(&self, index: usize) -> bool {
        !self
            .affected
            .get_or_init(|| self.old.nodes.iter().copied().collect())
            .contains(&index)
    }

    fn new(
        current: &MountedBundle,
        candidate: &MountedBundle,
        mut edits: Vec<Edit>,
        selection: ScopeSelection<'_>,
        indices: &PriorIndices,
    ) -> Option<Self> {
        let live = &current.bundle;
        let staged = &candidate.bundle;
        let mut old = Members::default();
        let (node_count, frame_count) = candidate.expanded_counts();
        let mut parents = vec![None; staged.nodes.len()];
        let mut node = staged.nodes.len();
        let mut frame = staged.instances.len();
        let mut nested = Vec::new();
        let mut scopes = vec![0; staged.scopes.len()];
        for edit in &mut edits {
            let members = current.scope_members(edit.scope);
            old.nodes.extend(members.nodes);
            old.frames.extend(members.frames);
            old.branches.extend(members.branches);
            old.loops.extend(members.loops);
            old.scopes.extend_from_slice(&members.scopes[1..]);
            for &i in &edit.next.nodes {
                parents[i] = edit.parent;
            }
            // The commit appends each tail in this same scope traversal order.
            for &scope in &edit.next.scopes {
                let (nodes, frames) = staged.scopes[scope].deferred_counts();
                edit.next.nodes.extend(node..node + nodes);
                edit.next.frames.extend(frame..frame + frames);
                node += nodes;
                frame += frames;
            }
            // Keep the anchor itself in place in its enclosing membership list.
            scopes[edit.next.scopes[0]] = edit.scope;
            nested.extend_from_slice(&edit.next.scopes[1..]);
        }
        nested.sort_unstable();
        let slots = reserve(
            live.scopes.len(),
            &live.free.scopes,
            &old.scopes,
            nested.len(),
            0,
        );
        for (index, slot) in nested.into_iter().zip(slots) {
            scopes[index] = slot;
        }
        let context = selection.frames.len();
        let nodes = reserve(
            live.nodes.len(),
            &live.free.nodes,
            &old.nodes,
            node_count,
            parents.iter().flatten().max().map_or(0, |i| i + 1),
        );
        let mut frames = selection.frames.to_vec();
        frames.extend(reserve(
            live.instances.len(),
            &live.free.frames,
            &old.frames,
            frame_count - context,
            selection.frames.iter().max().map_or(0, |i| i + 1),
        ));
        let limit = current.max_mount_nodes();
        if nodes.last().is_some_and(|&i| i >= limit) || frames.last().is_some_and(|&i| i >= limit) {
            return None;
        }
        let next = Members {
            nodes,
            frames,
            scopes,
            branches: reserve(
                live.branches.len(),
                &live.free.branches,
                &old.branches,
                staged.branches.len(),
                0,
            ),
            loops: reserve(
                live.loop_dags.len(),
                &live.free.loops,
                &old.loops,
                staged.loop_dags.len(),
                0,
            ),
        };
        let mut prior_frames = FxHashMap::default();
        let private = |frame: &Instance| !frame.values.is_empty() || !frame.channels.is_empty();
        if staged.instances.iter().skip(context).any(private) {
            if indices.has_no_instances() {
                for (i, frame) in staged.instances.indexed().skip(context) {
                    if private(frame) {
                        prior_frames.insert(next.frames[i], None);
                    }
                }
            } else {
                let identities = unique_indices(staged.instances.iter().map(|f| f.identity.reload));
                for (i, frame) in staged.instances.indexed().skip(context) {
                    if !private(frame) {
                        continue;
                    }
                    let prior = indices
                        .instances
                        .get(&frame.identity.reload)
                        .copied()
                        .flatten()
                        .filter(|&old| {
                            identities.get(&frame.identity.reload) == Some(&Some(i))
                                && live.instances[old].owner == frame.owner
                        });
                    prior_frames.insert(next.frames[i], prior);
                }
            }
        }
        Some(Self {
            edits,
            old,
            next,
            context,
            affected: OnceLock::new(),
            parents,
            prior_frames,
            routes: None,
        })
    }

    pub(super) fn prepare_events(
        &mut self,
        candidate: &mut MountedBundle,
    ) -> Result<(), BundleError> {
        if self.routes.is_some() {
            return Ok(());
        }
        self.routes = Some(candidate.prepare_row_events(
            self.context,
            &self.next.nodes[..candidate.bundle.nodes.len()],
            &self.next.frames[..candidate.bundle.instances.len()],
        )?);
        Ok(())
    }

    pub(super) fn parent(&self, current: &MountedBundle, index: usize) -> NodeId {
        self.parents[index].map_or(current.bundle.root, |i| current.bundle.nodes[i].node)
    }
}

impl Instance {
    pub(in crate::runtime::mount) fn rebase_indices(
        &mut self,
        frames: impl Fn(usize) -> usize,
        nodes: impl Fn(usize) -> Option<usize>,
    ) {
        self.state_scope = frames(self.state_scope);
        self.lexical_parent = self.lexical_parent.map(&frames);
        self.caller = self.caller.map(|(frame, record)| (frames(frame), record));
        self.theme_parent = self.theme_parent.and_then(&nodes);
        if let Some(input) = &mut self.loop_inputs {
            input.frame = frames(input.frame);
            input.parent = frames(input.parent);
        }
        for binding in &mut self.live_bindings {
            match binding {
                LiveBinding::Value { theme_parent, .. } => {
                    *theme_parent = theme_parent.and_then(&nodes)
                }
                LiveBinding::Context {
                    source,
                    theme_parent,
                    ..
                } => {
                    *source = frames(*source);
                    *theme_parent = theme_parent.and_then(&nodes);
                }
            }
        }
        for actual in &mut self.actuals {
            actual.source = frames(actual.source);
            actual.theme_parent = actual.theme_parent.and_then(&nodes);
        }
        for channel in self.channels.values_mut() {
            set_write_target(&mut channel.target, &frames);
        }
    }
}

fn set_write_target(target: &mut WriteTarget, frames: impl Fn(usize) -> usize) {
    match target {
        WriteTarget::State { instance, .. } | WriteTarget::Backing { instance, .. }
            if *instance != usize::MAX =>
        {
            *instance = frames(*instance)
        }
        _ => {}
    }
}

pub(super) fn set_node_indices(
    node: &mut Retained,
    frames: impl Fn(usize) -> usize,
    nodes: impl Fn(usize) -> usize,
) {
    node.instance = frames(node.instance);
    node.parent = node.parent.map(&nodes);
    node.theme_parent = node.theme_parent.map(&nodes);
    for guard in node
        .gates
        .iter_mut()
        .chain(node.props.iter_mut().flat_map(|prop| &mut prop.guards))
    {
        guard.instance = frames(guard.instance);
    }
    for prop in &mut node.props {
        prop.instance = frames(prop.instance);
        if let super::super::style::Capture::SkinPart { host, .. } = &mut prop.capture {
            *host = nodes(*host);
        }
    }
    for source in &mut node.visual_sources {
        source.instance = frames(source.instance);
    }
    for (_, channel) in &mut node.writebacks {
        set_write_target(&mut channel.target, &frames);
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn supports_scoped_structure(&self) -> bool {
        self.bundle.scopes.iter().any(|scope| scope.local)
    }

    fn scoped_linkage(&self) -> bool {
        self.bundle.sandbox.is_none()
            && self.bundle.virtual_windows.is_empty()
            && self.bundle.choreography.is_empty()
            && self.bundle.dormant_children.is_empty()
    }

    // ROM declarations are shared even by candidates that instantiate none of them.
    pub(super) fn isolated_candidate(&self) -> bool {
        let lifecycle = &self.bundle.lifecycle;
        self.scoped_linkage()
            && self.bundle.port_schedule.is_empty()
            && lifecycle.structure.portal_sites.is_empty()
            && lifecycle.structure.decorator_sites.is_empty()
            && lifecycle.attachments.sites.is_empty()
            && lifecycle.attachments.visual.is_empty()
            && self.bundle.nodes.iter().all(isolated_node)
    }

    pub(super) fn links_touch_scope(&self, selection: ScopeSelection<'_>) -> bool {
        let lifecycle = &self.bundle.lifecycle;
        let Some(dirty) = &lifecycle.invalidation else {
            return true;
        };
        let attachments = &lifecycle.attachments;
        if !dirty.has_external_links()
            && attachments.sites.is_empty()
            && attachments.visual.is_empty()
        {
            return false;
        }
        selection.indices.iter().any(|&i| {
            let members = self.scope_members(i);
            dirty.links_touch(self, &members)
                || members.nodes.iter().any(|i| {
                    attachments.sites.contains_key(i) || attachments.visual.contains_key(i)
                })
        })
    }

    #[inline(never)]
    pub(super) fn prepare_scoped(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
        selection: ScopeSelection<'_>,
    ) -> Result<Option<Box<PreparedReload>>, BundleError> {
        if self
            .bundle
            .port_schedule
            .outputs_changed(self, store, tree, options.environment)
        {
            return Ok(None);
        }
        // Staging starts at the scope boundary. It cannot publish a part from
        // an outside skin host in the same state scope, even when the old branch
        // had no endpoints.
        for &index in selection.indices {
            let scope = &self.bundle.scopes[index];
            let instance = &self.bundle.instances[scope.instance()];
            let owner = &self.bundle.rom.owners[&instance.owner];
            if !scope.may_publish_part(owner) {
                continue;
            }
            let state_scope = instance.state_scope;
            let mut parent = scope.parent;
            while let Some(host) = parent {
                let node = &self.bundle.nodes[host];
                if self.bundle.instances[node.instance].state_scope != state_scope {
                    break;
                }
                if node.props().iter().any(|p| {
                    p.binding.key == PropKey::Builtin(fret_loader::schema::BuiltinProp::Skin)
                        && !matches!(p.capture, super::super::style::Capture::SkinPart { .. })
                        && self.skin_has_any_part(p.binding.dag)
                }) {
                    return Ok(None);
                }
                parent = node.parent;
            }
        }
        if let Some(plan) = self.prepare_keyed(tree, store, options, reconcile, selection)? {
            return Ok(Some(plan));
        }
        let mut affected = FxHashSet::default();
        let mut removed_nodes = 0;
        let check_queries = self.bundle.program.reads_containers()
            || self.bundle.lifecycle.queries.has_subscribers();
        for &index in selection.indices {
            let scope = &self.bundle.scopes[index];
            let members = self.scope_members(index);
            if self.nearest_theme_index(scope.parent).is_some()
                || self.structure_reads_external_container(&members)
                || members
                    .nodes
                    .iter()
                    .any(|&i| needs_full_projection(&self.bundle.nodes[i]))
            {
                return Ok(None);
            }
            if check_queries {
                affected.extend(members.nodes);
            } else {
                removed_nodes += members.nodes.len();
            }
        }
        if check_queries {
            if self.bundle.lifecycle.queries.crosses_scope(&affected, self) {
                return Ok(None);
            }
            removed_nodes = affected.len();
        }
        let Some(mut staging) = self
            .scratch
            .scoped_tree
            .as_ref()
            .filter(|_| self.scoped_linkage())
            .map(Staging::borrow)
        else {
            return Ok(None);
        };
        let staged = staging.tree_mut()?;
        MountCommitPipeline::stage_for_root(tree, store, self.bundle.root, staged);
        let super::super::ScopedCandidate::Ready(mut candidate) =
            self.bundle.program.mount_scoped_candidate(
                &self.host.inputs.entry.name,
                staged,
                store,
                options,
                (
                    self,
                    BundleReconcile {
                        prior_tree: Some(tree),
                        ..reconcile
                    },
                ),
            )?
        else {
            return Ok(None);
        };
        staging.root = candidate.bundle.root;
        // Tightening the privacy of an ancestor's path affects all its readers.
        // Only paths owned by the replacement can be rebound locally.
        if candidate
            .bundle
            .secret_targets
            .keys()
            .any(|target| match *target {
                WriteTarget::Extern(_) => false,
                WriteTarget::State { instance, .. } | WriteTarget::Backing { instance, .. } => {
                    instance == usize::MAX || instance < selection.frames.len()
                }
            })
            || !candidate.isolated_candidate()
        {
            return Ok(None);
        }
        // Event-only reads tolerate a missing host during query installation.
        // Resolve them with the full ancestry, including external containers.
        if candidate.has_container_events() {
            return Ok(None);
        }
        if candidate.has_container_projection_readers() {
            match candidate.install_queries(staging.tree_mut()?, store) {
                // Resolve a reader of an external lexical host with its full ancestry.
                Err(BundleError::Mount { code: "E306", .. }) => return Ok(None),
                result => result?,
            }
        }
        let roots: Vec<_> = candidate
            .bundle
            .scopes
            .indexed()
            .filter(|(_, s)| s.enclosing().is_none())
            .map(|(i, _)| i)
            .collect();
        if roots.len() != selection.indices.len() {
            return Ok(None);
        }
        let mut edits = Vec::new();
        let mut removed_frames = 0;
        for (&scope, root) in selection.indices.iter().zip(roots) {
            let next = candidate.scope_members(root);
            if candidate.structure_reads_external_container(&next) {
                return Ok(None);
            }
            let anchor = &self.bundle.scopes[scope];
            removed_frames += self.scope_members(scope).frames.len();
            edits.push(Edit {
                scope,
                parent: anchor.parent,
                enclosing: anchor.enclosing(),
                next,
            });
        }
        let limit = self.max_mount_nodes();
        let (nodes, frames) = candidate.expanded_counts();
        MountLimitResource::Nodes
            .check(self.bundle.nodes.live_len() - removed_nodes + nodes, limit)?;
        MountLimitResource::Frames.check(
            self.bundle.instances.live_len() - removed_frames + frames - selection.frames.len(),
            limit,
        )?;
        let mut plan = self.plan_reload(&mut candidate, &staging, tree, store, reconcile)?;
        if !plan.reset_sessions.is_empty() || !plan.rebind_parts.is_empty() {
            return Ok(None);
        }
        let Some(scoped) = ScopedPlan::new(self, &candidate, edits, selection, &plan.indices)
        else {
            return Ok(None);
        };
        plan.scoped = Some(scoped);
        Ok(Some(Box::new(PreparedReload {
            payload: ReloadPayload::Staged { candidate, staging },
            plan,
            events: None,
            anchors: Default::default(),
        })))
    }

    #[inline(never)]
    pub(super) fn commit_scoped(
        &mut self,
        prepared: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
        deferred: super::commit::DeferredOrders,
    ) -> Result<(), BundleError> {
        let PreparedReload {
            payload:
                super::ReloadPayload::Staged {
                    mut candidate,
                    staging,
                },
            mut plan,
            events: _,
            anchors,
        } = prepared
        else {
            return Err(rom::INVALID.into());
        };
        self.collect_pending_invalidation(tree, store);
        plan.reverse_exits(self, tree);
        MountCommitPipeline::begin(self, tree, store);
        let row_events = plan.scoped.as_mut().and_then(|s| s.routes.take());
        let scoped = plan.scoped.as_ref().ok_or(rom::INVALID)?;
        let old = &scoped.old;
        let next = &scoped.next;
        let next_node = |i: usize| next.nodes[i];
        let next_frame = |i: usize| next.frames[i];
        let next_scope = |i: usize| next.scopes[i];
        let routes = MountCommitPipeline::preserve_routes(
            tree,
            store,
            old.nodes
                .iter()
                .filter(|&&i| self.bundle.lifecycle.events.has_site(i))
                .map(|&i| self.bundle.nodes[i].node),
        );
        let detached = self.detach_scoped_nodes(tree, store, old, routes)?;
        let unused = self.release_scoped_lenses(&old.nodes);
        let mut orders = FxHashMap::<NodeId, (Vec<NodeId>, Vec<NodeId>)>::default();
        let ids = MountCommitPipeline::bind(self, &mut candidate, &plan, &staging, tree, anchors)?;
        let no_survivors = plan.next_by_old.is_empty() && plan.reopened_roots.is_empty();
        let saved: FxHashSet<_> = if no_survivors {
            FxHashSet::default()
        } else {
            ids.values().copied().collect()
        };
        let mut reopened_motion = BTreeMap::new();
        let mut exits = std::mem::take(&mut self.scratch.row_exits);
        exits.retain_mut(|exit| {
            if plan.reopened_roots.contains(&exit.root) {
                reopened_motion.append(&mut exit.motion);
                self.retire_exit_nodes(tree, store, exit, &saved);
                false
            } else {
                true
            }
        });
        self.scratch.row_exits = exits;
        MountCommitPipeline::restore_projections(
            self,
            &mut candidate,
            tree,
            &plan,
            reopened_motion,
        );
        let mut structure = StructureChanges::default();
        let query_hosts = MountCommitPipeline::rebind_queries(
            &mut candidate,
            tree,
            &ids,
            &detached.previous_queries,
            &mut self.host.lower_faults,
            Some(&next.nodes),
        )?;
        self.bundle
            .lifecycle
            .queries
            .merge_scope(std::mem::take(&mut candidate.bundle.lifecycle.queries));
        let mut removed = FxHashSet::with_capacity_and_hasher(old.nodes.len(), Default::default());
        for &index in &old.nodes {
            let node = self.bundle.nodes[index].node;
            if no_survivors || !saved.contains(&node) {
                removed.insert(node);
            }
        }
        structure.reserve_parent_changes(candidate.bundle.nodes.len() + removed.len());
        let mut record_order = |tree: &UiTree, parent| {
            orders.entry(parent).or_insert_with(|| {
                let previous = tree
                    .children(parent)
                    .iter()
                    .copied()
                    .filter(|&child| self.node_index(child).is_some())
                    .collect();
                (previous, Vec::new())
            });
        };
        let mut roots = Vec::new();
        for edit in &scoped.edits {
            record_order(
                tree,
                edit.parent
                    .map_or(self.bundle.root, |i| self.bundle.nodes[i].node),
            );
        }
        let mut modes = SmallVec::<[AttachMode; 32]>::new();
        for (index, node) in candidate.bundle.nodes.indexed() {
            let parent = node.parent.map_or_else(
                || scoped.parent(self, index),
                |parent| candidate.bundle.nodes[parent].node,
            );
            let previous =
                plan.previous[index].and_then(|prior| tree.parent(self.bundle.nodes[prior].node));
            modes.push(AttachMode::reconcile(
                previous,
                parent,
                plan.reopening.contains_key(&index),
            ));
            structure.record_parent(node.node, previous, Some(parent));
            record_order(tree, parent);
            if tree.parent(node.node) != Some(parent) {
                tree.append_child(parent, node.node).map_err(tree_error)?;
            }
        }
        // Count actual child edges after survivors have been reparented.
        // Every removed-to-removed edge is counted once at each end. Any
        // excess child can own a foreign mount, requiring the full walk.
        let mut children = 0;
        let mut internal = 0;
        for &node in &removed {
            children += tree.children(node).len();
            let parent = tree.parent(node);

            structure.record_parent(node, parent, None);
            if let Some(parent) = parent {
                if removed.contains(&parent) {
                    internal += 1;
                } else {
                    record_order(tree, parent);
                }
            }
        }
        for node in candidate.bundle.nodes.iter() {
            if let Some(i) = node.parent {
                orders
                    .get_mut(&candidate.bundle.nodes[i].node)
                    .ok_or(rom::INVALID)?
                    .1
                    .push(node.node);
            } else {
                roots.push(node.node);
            }
        }
        MountCommitPipeline::controls(
            self,
            tree,
            store,
            structure,
            plan.retiring_host_attachments,
            pipeline::ControlUpdate::Scoped {
                removed: &removed,
                closing: &plan.closing,
            },
        );
        let owned = children == internal
            && plan.closing.is_empty()
            && plan.exit_removals.is_empty()
            && plan.retiring_roots.iter().all(|id| removed.contains(id));
        retire_roots(tree, store, &plan.retiring_roots, owned);
        self.scratch.exit_removals.extend(plan.exit_removals);
        if !plan.closing.is_empty() {
            let old_by_id: FxHashMap<_, _> = old
                .nodes
                .iter()
                .copied()
                .map(|index| (self.bundle.nodes[index].node, index))
                .collect();
            for mut exit in plan.closing {
                for node in &exit.nodes {
                    if let Some(&index) = old_by_id.get(&node.node)
                        && let Some(motion) = self.bundle.nodes[index].motion.take()
                    {
                        exit.motion.insert(node.node, motion);
                    }
                }
                if exit.start(tree, false) {
                    self.scratch.row_exits.push(exit);
                } else {
                    self.finish_exit(tree, store, &exit);
                }
            }
        }
        if !deferred.is_empty() {
            let pending = self.bundle.lifecycle.control_changes.pending();
            for &scope in scoped.edits.iter().flat_map(|edit| &edit.next.scopes) {
                let anchor = &candidate.bundle.scopes[scope];
                let (count, _) = anchor.deferred_counts();
                if count == 0 {
                    continue;
                }
                candidate.realize_display_rows(scope, tree, store, &mut pending.structure)?;
                modes.extend(std::iter::repeat_n(AttachMode::Fresh, count));
            }
        }

        for (index, batch) in deferred {
            let siblings = if let Some(parent) = index {
                &mut orders
                    .get_mut(&candidate.bundle.nodes[parent].node)
                    .ok_or(rom::INVALID)?
                    .1
            } else {
                &mut roots
            };
            candidate.merge_display_order(index, &batch, siblings)?;
        }

        let staged_schemas = candidate.bundle.structural_theme_schemas;
        let live = &mut self.bundle;
        let staged = &mut candidate.bundle;
        let structure = &mut live.lifecycle.structure;
        for &index in &old.nodes {
            let node = &live.nodes[index];
            live.boundaries.remove(&Some(index));
            structure.caller_styles.remove(&index);
            if node
                .features
                .has(super::super::dirty::Features::FOCUS_REQUEST)
            {
                structure.focus_sites.remove(index as u32);
            }
            if node.secret {
                for (_, write) in &node.writebacks {
                    if let Some(count) = live.secret_targets.get_mut(&write.target) {
                        *count -= 1;
                        if *count == 0 {
                            live.secret_targets.remove(&write.target);
                        }
                    }
                }
            }
        }
        let mut handles_changed = false;
        for (&index, frame) in next
            .frames
            .iter()
            .zip(staged.instances.iter_mut())
            .take(scoped.context)
        {
            let handles = &mut live.instances[index].handles;
            let before = handles.len();
            // A live handle into the old scope either retired or survived in
            // the candidate. Newly spawned IDs cannot occur in live handles.
            handles.retain(|_, (_, id)| !removed.contains(id) && !saved.contains(id));
            handles_changed |= handles.len() != before || !frame.handles.is_empty();
            handles.extend(std::mem::take(&mut frame.handles));
        }
        for edit in &scoped.edits {
            let parent = edit.parent;
            for &i in &edit.next.nodes {
                let node = &mut staged.nodes[i];
                set_node_indices(node, next_frame, next_node);
                node.parent = node.parent.or(parent);
                node.theme_parent = node.theme_parent.or(parent);
            }
            for &i in &edit.next.frames {
                let frame = &mut staged.instances[i];
                frame.rebase_indices(next_frame, |n| Some(next_node(n)));
                frame.theme_parent = frame.theme_parent.or(parent);
            }
            for &i in &edit.next.branches {
                let branch = &mut staged.branches[i];
                branch.instance = next_frame(branch.instance);
                branch.parent = branch.parent.map(next_node).or(parent);
                branch.theme_parent = branch.theme_parent.map(next_node).or(parent);
                branch.scope = branch.scope.map(next_scope);
            }
            for &i in &edit.next.loops {
                let read = &mut staged.loop_dags[i];
                read.instance = next_frame(read.instance);
                read.theme_parent = read.theme_parent.map(next_node).or(parent);
                read.scope = read.scope.map(next_scope);
            }
            for &i in &edit.next.scopes {
                let scope = &mut staged.scopes[i];
                scope.rebase(next_frame, next_node);
                scope.rebase_scope(next_scope);
                scope.attach(parent, edit.enclosing);
                let m = &mut scope.members;
                for i in &mut m.nodes {
                    *i = next_node(*i);
                }
                for i in &mut m.frames {
                    *i = next_frame(*i);
                }
                for i in &mut m.branches {
                    *i = next.branches[*i];
                }
                for i in &mut m.loops {
                    *i = next.loops[*i];
                }
                for i in &mut m.scopes {
                    *i = next_scope(*i);
                }
            }
            let mut enclosing = edit.enclosing;
            while let Some(i) = enclosing {
                let ancestor = &mut live.scopes[i];
                ancestor.keyed = None;
                enclosing = ancestor.enclosing();
            }
        }
        for (index, mut styles) in std::mem::take(&mut staged.lifecycle.structure.caller_styles) {
            for caller in &mut styles {
                caller.instance = next_frame(caller.instance);
                if let Some(owner) = &mut caller.watch_owner {
                    owner.node = next_node(owner.node);
                }
                caller.theme_parent = caller.theme_parent.map(next_node).or(scoped.parents[index]);
            }
            structure.caller_styles.insert(next_node(index), styles);
        }
        for &i in &staged.lifecycle.structure.focus_sites {
            structure.focus_sites.push(next_node(i as usize) as u32);
        }
        for (mut target, count) in std::mem::take(&mut staged.secret_targets) {
            set_write_target(&mut target, next_frame);
            *live.secret_targets.entry(target).or_default() += count;
        }
        for (mut target, secret) in std::mem::take(&mut staged.cold_secrets) {
            set_write_target(&mut target, next_frame);
            live.cold_secrets.insert(target, secret);
        }
        let free = &mut live.free;
        let released_nodes = replace(
            &mut live.nodes,
            &mut free.nodes,
            &old.nodes,
            &next.nodes,
            std::mem::take(&mut staged.nodes).into_iter(),
        );
        let released_frames = replace(
            &mut live.instances,
            &mut free.frames,
            &old.frames,
            &next.frames[scoped.context..],
            std::mem::take(&mut staged.instances)
                .into_iter()
                .skip(scoped.context),
        );
        replace(
            &mut live.branches,
            &mut free.branches,
            &old.branches,
            &next.branches,
            std::mem::take(&mut staged.branches).into_iter(),
        );
        replace(
            &mut live.loop_dags,
            &mut free.loops,
            &old.loops,
            &next.loops,
            std::mem::take(&mut staged.loop_dags).into_iter(),
        );
        let shared_nodes = free.nodes.len();
        let shared_frames = free.frames.len();
        for &index in old
            .scopes
            .iter()
            .chain(scoped.edits.iter().map(|e| &e.scope))
        {
            if let Some(keyed) = &mut live.scopes[index].keyed {
                keyed.release_slots(free);
            }
        }
        // A filtered loop may have no live rows left. Count its private slots
        // only when the owning scope actually returns them to the shared pool.
        if released_nodes + (free.nodes.len() - shared_nodes) >= MAX_POOLED_NODES {
            live.nodes.release_empty_pages(&free.nodes);
        }
        if released_frames + (free.frames.len() - shared_frames) >= MAX_POOLED_NODES {
            live.instances.release_empty_pages(&free.frames);
        }
        let high = live.scopes.len();
        for &i in &old.scopes {
            live.scopes.remove(&mut free.scopes, i);
        }
        let mut used = 0;
        for (&i, scope) in next.scopes.iter().zip(std::mem::take(&mut staged.scopes)) {
            if let Some(root) = live.scopes.get_mut(i) {
                *root = scope;
            } else {
                used += usize::from(i < high);
                live.scopes.put(i, scope);
            }
        }
        free.scopes.truncate(free.scopes.len() - used);
        for (parent, mut markers) in std::mem::take(&mut staged.boundaries) {
            for mark in &mut markers {
                mark.scope = next_scope(mark.scope);
            }
            if let Some(i) = parent {
                live.boundaries.insert(Some(next_node(i)), markers);
            } else {
                let mut replacements = FxHashMap::default();
                let mut start = 0;
                for (i, mark) in markers.iter().enumerate() {
                    if !mark.open && mark.scope == markers[start].scope {
                        replacements.insert(mark.scope, &markers[start..=i]);
                        start = i + 1;
                    }
                }
                for parent in scoped
                    .edits
                    .iter()
                    .map(|e| e.parent)
                    .collect::<FxHashSet<_>>()
                {
                    let id = parent.map_or(live.root, |i| live.nodes[i].node);
                    let Some((before, after)) = orders.get_mut(&id) else {
                        continue;
                    };
                    let boundaries = live.boundaries.get_mut(&parent).ok_or(rom::INVALID)?;
                    *after = splice_children(before, &roots, boundaries, |i| {
                        replacements.get(&i).copied()
                    })
                    .ok_or(rom::INVALID)?;
                }
            }
        }
        for (&i, mode) in next.nodes.iter().zip(modes) {
            self.attach_node(tree, store, i, mode);
        }
        for (parent, (before, after)) in orders {
            let index = self.node_index(parent);
            let host = index.is_some_and(|i| self.bundle.nodes[i].host_container);
            self.bundle
                .lifecycle
                .control_changes
                .record_scope_order(parent, &before, &after);
            order_children(tree, parent, after, host, |id| {
                self.node_index(id).is_some()
            })?;
        }
        for &i in &next.scopes {
            let scope = &mut self.bundle.scopes[i];
            if let Some(keyed) = &mut scope.keyed {
                keyed.set_parent(
                    scope
                        .parent
                        .map_or(self.bundle.root, |p| self.bundle.nodes[p].node),
                );
            }
        }
        self.extend_structural_theme_schemas(staged_schemas);
        self.patch_scoped_paths(
            tree,
            store,
            &old.frames,
            &scoped.prior_frames,
            &next.nodes,
            unused,
        );
        self.attach_scoped_nodes(
            tree,
            store,
            super::super::lifecycle::ScopedAttach {
                detached,
                next,
                context_frames: scoped.context,
                row_events,
                handles_changed,
            },
        )?;

        self.bundle.structure_environment = candidate.bundle.structure_environment;
        self.bundle.structure_direction = candidate.bundle.structure_direction;
        MountCommitPipeline::publish(
            self,
            tree,
            store,
            pipeline::MountCommitEnvelope::Scoped {
                parents: &plan.scope_parents,
                query_hosts,
            },
        )
    }
}

pub(in crate::runtime::mount) fn isolated_node(node: &Retained) -> bool {
    !node.wire.is_present() && node.visual_sources.is_empty() && !needs_full_projection(node)
}

pub(super) fn needs_full_projection(node: &Retained) -> bool {
    node.host_container && node.host_slot.is_none()
        || node.has_lexical_style()
        || node
            .props()
            .iter()
            .any(|prop| matches!(prop.binding.key, PropKey::FocusScope | PropKey::PortalHost))
}

#[test]
fn large_fallback_does_not_pin_a_staging_arena() {
    let pool = ScopeScratch::default();
    let mut staging = Staging::borrow(&pool);
    let tree = staging.tree_mut().unwrap();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    for _ in 0..MAX_POOLED_NODES {
        tree.spawn_child(root, fret_core::NodeKind::Box, Default::default())
            .unwrap();
    }
    staging.root = root;
    let id = staging.id();
    drop(staging);
    assert_ne!(Staging::borrow(&pool).id(), id);
}

#[test]
fn interrupted_staging_never_reuses_a_partial_tree() {
    let pool = ScopeScratch::default();
    let original = {
        let mut staging = Staging::borrow(&pool);
        staging.root = staging
            .tree_mut()
            .unwrap()
            .spawn(fret_core::NodeKind::Box, Default::default());
        staging.id()
    };
    let interrupted = std::panic::catch_unwind(|| {
        let mut staging = Staging::borrow(&pool);
        assert_eq!(staging.id(), original);
        staging.root = staging
            .tree_mut()
            .unwrap()
            .spawn(fret_core::NodeKind::Box, Default::default());
        staging
            .tree_mut()
            .unwrap()
            .spawn(fret_core::NodeKind::Box, Default::default());
        panic!("interrupted candidate expansion");
    });
    assert!(interrupted.is_err());
    assert!(pool.0.lock().unwrap().is_none());
    let incomplete = Staging::borrow(&pool);
    assert_ne!(incomplete.id(), original);
    drop(incomplete);
    assert!(pool.0.lock().unwrap().is_none());
    let mut recovered = Staging::borrow(&pool);
    recovered.root = recovered
        .tree_mut()
        .unwrap()
        .spawn(fret_core::NodeKind::Box, Default::default());
    let id = recovered.id();
    drop(recovered);
    assert_eq!(Staging::borrow(&pool).id(), id);
}

// Walk each affected parent's child sequence and its lexical markers once.
fn splice_children<'a, T: Copy>(
    before: &[T],
    roots: &[T],
    markers: &mut Vec<Boundary>,
    replacement: impl Fn(usize) -> Option<&'a [Boundary]>,
) -> Option<Vec<T>> {
    let mut children = Vec::with_capacity(before.len());
    let mut next = Vec::with_capacity(markers.len());
    let mut cursor = 0;
    let mut previous = markers.iter();
    while let Some(&mark) = previous.next() {
        children.extend_from_slice(&before[cursor..mark.offset]);
        cursor = mark.offset;
        if mark.open
            && let Some(insert) = replacement(mark.scope)
        {
            let start = insert[0].offset;
            let end = insert[insert.len() - 1].offset;
            next.extend(insert.iter().map(|&m| Boundary {
                offset: children.len() + (m.offset - start),
                ..m
            }));
            children.extend_from_slice(&roots[start..end]);
            cursor = previous.find(|m| m.scope == mark.scope)?.offset;
        } else {
            next.push(Boundary {
                offset: children.len(),
                ..mark
            });
        }
    }
    children.extend_from_slice(&before[cursor..]);
    *markers = next;
    Some(children)
}

#[test]
fn wide_siblings_merge_each_interval_in_sequence() {
    for count in [128, 256, 512] {
        let pair = |i, width| {
            [
                Boundary {
                    scope: i,
                    offset: 2 * i,
                    open: true,
                },
                Boundary {
                    scope: i,
                    offset: 2 * i + width,
                    open: false,
                },
            ]
        };
        let mut markers: Vec<_> = (0..count).flat_map(|i| pair(i, 1)).collect();
        let edits: Vec<_> = (0..count).map(|i| pair(i, 2)).collect();
        let visits = std::cell::Cell::new(0);
        let old = splice_children(
            &(0..2 * count).collect::<Vec<_>>(),
            &(2 * count..4 * count).collect::<Vec<_>>(),
            &mut markers,
            |i| {
                visits.set(visits.get() + 1);
                Some(&edits[i])
            },
        )
        .unwrap();
        assert_eq!(old.len(), 3 * count);
        assert!(visits.get() <= 3 * count);
        for (i, row) in old.as_chunks::<3>().0.iter().enumerate() {
            assert_eq!(*row, [2 * count + 2 * i, 2 * count + 2 * i + 1, 2 * i + 1]);
        }
    }
}
