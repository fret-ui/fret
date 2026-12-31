//! Transactional expansion of structural anchors in the current bundle image.

use std::{
    ops::{Deref, Range},
    sync::{Arc, Mutex, PoisonError},
};

use rustc_hash::{FxHashMap, FxHashSet};

use super::commit::{order_children, retire_subtree};
use super::*;
use crate::runtime::mount::{
    AttachMode, Instance, LiveBinding, Retained,
    build::{Expansion, ScopeSelection},
    controls::StructureChanges,
    events::PreparedEvents,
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

impl Drop for Staging {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(scratch) = &self.scratch
            && self.root != NodeId::default()
            && let Some(tree) = Arc::get_mut(&mut self.tree)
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
    old: Expansion,
    next: Expansion,
}

pub(super) struct ScopedPlan {
    edits: Vec<Edit>,
    context_frames: Vec<usize>,
    nodes: Ordinals,
    frames: Ordinals,
    prior_frames: Vec<Option<usize>>,
}

impl ScopedPlan {
    pub(super) fn leaves_node_untouched(&self, index: usize) -> bool {
        self.nodes.old.get(index).is_some_and(Option::is_some)
    }

    fn new(
        current: &MountedBundle,
        next: &MountedBundle,
        edits: Vec<Edit>,
        selection: ScopeSelection<'_>,
        frame_count: usize,
        indices: &PriorIndices,
    ) -> Self {
        let nodes = Ordinals::new(
            &edits,
            |e| &e.nodes,
            current.bundle.nodes.len(),
            next.bundle.nodes.len(),
            &[],
        );
        let frames = Ordinals::new(
            &edits,
            |e| &e.frames,
            current.bundle.instances.len(),
            next.bundle.instances.len(),
            selection.frames,
        );

        let new_identities = unique_indices(
            next.bundle
                .instances
                .iter()
                .map(|instance| instance.identity.reload),
        );
        let mut prior_frames = vec![None; frame_count];
        for (old, &index) in frames.old.iter().enumerate() {
            if let Some(index) = index {
                prior_frames[index] = Some(old);
            }
        }
        for (index, frame) in next.bundle.instances.indexed().skip(selection.frames.len()) {
            if new_identities.get(&frame.identity.reload) == Some(&Some(index))
                && let Some(&Some(old)) = indices.instances.get(&frame.identity.reload)
                && current.bundle.instances[old].owner == frame.owner
            {
                prior_frames[frames.next[index]] = Some(old);
            }
        }
        Self {
            edits,
            context_frames: selection.frames.to_vec(),
            nodes,
            frames,
            prior_frames,
        }
    }

    pub(super) fn prepare_events(
        &self,
        current: &MountedBundle,
        candidate: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
    ) -> Result<Option<PreparedEvents>, BundleError> {
        current.prepare_scoped_events(
            candidate,
            (tree, store),
            (|i| self.nodes.old[i], |i| self.nodes.next[i]),
            (|i| self.frames.old[i], |i| self.frames.next[i]),
        )
    }

    pub(super) fn parent(&self, current: &MountedBundle, index: usize) -> NodeId {
        self.edits
            .get(
                self.edits
                    .partition_point(|edit| edit.next.nodes.end <= index),
            )
            .and_then(|edit| current.bundle.scopes[edit.scope].parent)
            .map_or(current.bundle.root, |parent| {
                current.bundle.nodes[parent].node
            })
    }
}

// Translate the preorder ordinals of existing and staged records into the
// ordinals after replacing the selected ranges. Empty ranges still have an anchor.
struct Ordinals {
    old: Vec<Option<usize>>,
    next: Vec<usize>,
}

impl Ordinals {
    fn new(
        edits: &[Edit],
        range: impl Fn(&Expansion) -> &Range<usize>,
        old_count: usize,
        next_count: usize,
        prefix: &[usize],
    ) -> Self {
        let mut old = vec![None; old_count];
        let mut next = vec![0; next_count];
        let mut previous = 0;
        let mut result = 0;
        for edit in edits {
            let removed = range(&edit.old);
            let inserted = range(&edit.next);
            for slot in &mut old[previous..removed.start] {
                *slot = Some(result);
                result += 1;
            }
            for slot in &mut next[inserted.clone()] {
                *slot = result;
                result += 1;
            }
            previous = removed.end;
        }
        for slot in &mut old[previous..] {
            *slot = Some(result);
            result += 1;
        }
        for (slot, &index) in next.iter_mut().zip(prefix) {
            *slot = old[index].unwrap_or(index);
        }
        Self { old, next }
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
    }
    for source in &mut node.visual_sources {
        source.instance = frames(source.instance);
    }
    for (_, channel) in &mut node.writebacks {
        set_write_target(&mut channel.target, &frames);
    }
}

fn merge_ranges<T, C: Default + IntoIterator<Item = T> + Extend<T>>(
    current: &mut C,
    staged: C,
    edits: &[Edit],
    range: impl Fn(&Expansion) -> &Range<usize>,
) {
    // Lexical context frames precede the inserted frames. Their handles were merged separately.
    let prefix = edits.first().map_or(0, |edit| range(&edit.next).start);
    let mut merged = C::default();
    let mut previous = std::mem::take(current).into_iter();
    let mut staged = staged.into_iter().skip(prefix);
    let mut start = 0;
    for edit in edits {
        let old = range(&edit.old);
        merged.extend(previous.by_ref().take(old.start - start));
        previous.by_ref().take(old.len()).for_each(drop);
        merged.extend(staged.by_ref().take(range(&edit.next).len()));
        start = old.end;
    }
    debug_assert!(staged.next().is_none());
    merged.extend(previous);
    *current = merged;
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
        let touches = |index, axis: fn(&Expansion) -> &Range<usize>| {
            let range = |i: usize| axis(&self.bundle.scopes[i].expansion);
            let pos = selection
                .indices
                .partition_point(|&i| range(i).end <= index);
            selection
                .indices
                .get(pos)
                .is_some_and(|&i| range(i).contains(&index))
        };
        let affected = |i| touches(i, |e| &e.nodes);
        let affected_node = |id| self.node_index(id).is_some_and(affected);
        let lifecycle = &self.bundle.lifecycle;
        let sites = &lifecycle.structure;
        self.bundle
            .port_schedule
            .intersects(affected, |i| touches(i, |e| &e.frames))
            || lifecycle.invalidation.as_ref().is_some_and(|dirty| {
                dirty.linked_nodes().any(affected) || dirty.portal_dependencies().any(affected_node)
            })
            || lifecycle
                .attachments
                .sites
                .keys()
                .chain(lifecycle.attachments.visual.keys())
                .copied()
                .any(affected)
            || sites
                .portal_sites
                .iter()
                .chain(&sites.decorator_sites)
                .copied()
                .any(affected)
            || sites
                .focus_policy_sites
                .iter()
                .any(|&i| affected(i as usize))
            || sites
                .decorators
                .iter()
                .any(|link| affected_node(link.primary) || affected_node(link.decorator))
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
        if let Some(plan) = self.prepare_keyed(tree, store, options, reconcile, selection)? {
            return Ok(Some(plan));
        }
        // Preorder ranges are meaningful only on a dense build.
        if self.bundle.sparse_scopes {
            return Ok(None);
        }
        // A splice inside a permuted row would discard the enclosing loop's
        // root map. Keep its visual order by reconciling the enclosing image.
        if self.has_authored_reorder()
            && selection.indices.iter().any(|&i| {
                std::iter::successors(self.bundle.scopes[i].enclosing(), |&s| {
                    self.bundle.scopes[s].enclosing()
                })
                .any(|s| {
                    self.bundle.scopes[s]
                        .keyed
                        .as_ref()
                        .is_some_and(|k| !k.roots().is_sorted())
                })
            })
        {
            return Ok(None);
        }
        let affected = |index| {
            selection
                .indices
                .iter()
                .any(|&scope| self.bundle.scopes[scope].expansion.nodes.contains(&index))
        };
        if self
            .bundle
            .lifecycle
            .queries
            .crosses_scope(affected, |host| self.node_index(host))
            || selection.indices.iter().any(|&scope| {
                let scope = &self.bundle.scopes[scope];
                self.nearest_theme_index(scope.parent).is_some()
                    || self.structure_reads_external_container(&scope.expansion)
                    || self
                        .bundle
                        .nodes
                        .range(scope.expansion.nodes.clone())
                        .any(needs_full_projection)
            })
        {
            return Ok(None);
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
        if !candidate.isolated_candidate() {
            return Ok(None);
        }
        if candidate.has_container_readers() {
            match candidate.install_queries(staging.tree_mut()?, store) {
                // Resolve a reader of an external lexical host with its full ancestry.
                Err(BundleError::Mount { code: "E306", .. }) => return Ok(None),
                result => result?,
            }
        }
        let scopes = selection.indices;
        let roots = || {
            candidate
                .bundle
                .scopes
                .iter()
                .filter(|scope| scope.enclosing().is_none())
        };
        if scopes.len() != roots().count()
            || roots().any(|scope| candidate.structure_reads_external_container(&scope.expansion))
        {
            return Ok(None);
        }
        let edits: Vec<_> = scopes
            .iter()
            .zip(roots())
            .map(|(&scope, next)| Edit {
                scope,
                old: self.bundle.scopes[scope].expansion.clone(),
                next: next.expansion.clone(),
            })
            .collect();
        let added = edits
            .iter()
            .map(|edit| edit.next.nodes.len())
            .sum::<usize>();
        let removed = edits.iter().map(|edit| edit.old.nodes.len()).sum::<usize>();
        let saved_frames = self.bundle.instances.len()
            - edits
                .iter()
                .map(|edit| edit.old.frames.len())
                .sum::<usize>();
        let staged_frames = candidate.bundle.instances.len() - selection.frames.len();
        let limit = self.max_mount_nodes();
        MountLimitResource::Nodes.check(self.bundle.nodes.len() - removed + added, limit)?;
        MountLimitResource::Frames.check(saved_frames + staged_frames, limit)?;
        let mut plan = self.plan_reload(&mut candidate, &staging, tree, store, reconcile)?;
        if !plan.reset_sessions.is_empty() || !plan.rebind_parts.is_empty() {
            return Ok(None);
        }
        plan.scoped = Some(ScopedPlan::new(
            self,
            &candidate,
            edits,
            selection,
            saved_frames + staged_frames,
            &plan.indices,
        ));
        Ok(Some(Box::new(PreparedReload {
            payload: ReloadPayload::Staged { candidate, staging },
            plan,
            events: None,
            anchors: Default::default(),
        })))
    }

    // Pure permutations retain dense storage. Translate the controller's
    // sibling ranks through storage order on either side of a dense splice.
    // Neither translation is an observable reorder.
    fn sync_keyed_ranks(&mut self, restore: bool) {
        let lifecycle = &mut self.bundle.lifecycle;
        let pending = std::mem::take(&mut lifecycle.control_changes.pending().structure);
        for scope in &self.bundle.scopes {
            let Some(keyed) = &scope.keyed else { continue };
            if keyed.roots().is_sorted() {
                continue;
            }
            let parent = scope
                .parent
                .map_or(self.bundle.root, |i| self.bundle.nodes[i].node);
            let id = |i: usize| self.bundle.nodes[i].node;
            let visual: Vec<_> = keyed.roots().map(id).collect();
            let mut indices: Vec<_> = keyed.roots().collect();
            indices.sort_unstable();
            let dense: Vec<_> = indices.into_iter().map(id).collect();
            if restore {
                lifecycle.reorder(parent, &dense, &visual);
            } else {
                lifecycle.reorder(parent, &visual, &dense);
            }
        }
        lifecycle.control_changes.pending().structure = pending;
    }

    #[inline(never)]
    pub(super) fn commit_scoped(
        &mut self,
        prepared: PreparedReload,
        tree: &mut UiTree,
        store: &mut DataStore,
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
        self.collect_pending_invalidation(tree, store);
        plan.reverse_exits(self, tree);
        MountCommitPipeline::begin(self, tree, store);
        let scoped = plan.scoped.as_ref().ok_or(rom::INVALID)?;
        let edits = &scoped.edits;
        let nodes = &scoped.nodes;
        let frames = &scoped.frames;
        let branches = Ordinals::new(
            edits,
            |e| &e.branches,
            self.bundle.branches.len(),
            candidate.bundle.branches.len(),
            &[],
        );
        let loops = Ordinals::new(
            edits,
            |e| &e.loops,
            self.bundle.loop_dags.len(),
            candidate.bundle.loop_dags.len(),
            &[],
        );
        let scopes = Ordinals::new(
            edits,
            |e| &e.scopes,
            self.bundle.scopes.len(),
            candidate.bundle.scopes.len(),
            &[],
        );
        let (old_node, next_node) = (
            |index: usize| nodes.old[index].unwrap_or(index),
            |index| nodes.next[index],
        );
        let (old_frame, next_frame) = (
            |index: usize| frames.old[index].unwrap_or(index),
            |index| frames.next[index],
        );
        let old_scope = |index: usize| scopes.old[index].unwrap_or(index);
        let next_scope = |index: usize| scopes.next[index];
        let previous_queries = self.bundle.lifecycle.rebase_scope(&nodes.old);
        let mut structure = StructureChanges::default();
        let routes = MountCommitPipeline::preserve_routes(
            tree,
            store,
            self.bundle
                .lifecycle
                .events
                .event_sites
                .iter()
                .map(|site| self.bundle.nodes[site.node].node),
        );
        self.clear_event_routes(tree, store);
        let previous_events = self.bundle.lifecycle.events.event_scope.take();
        let mut orders = FxHashMap::<NodeId, (Vec<NodeId>, Vec<NodeId>)>::default();
        let ids = MountCommitPipeline::bind(self, &mut candidate, &plan, &staging, tree, anchors)?;
        let saved: FxHashSet<_> = ids.values().copied().collect();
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
        let query_hosts = MountCommitPipeline::rebind_queries(
            &mut candidate,
            tree,
            &ids,
            &previous_queries,
            &mut self.host.lower_faults,
            Some(&nodes.next),
        )?;
        self.bundle
            .lifecycle
            .queries
            .merge_scope(candidate.bundle.lifecycle.queries);
        let removed: FxHashSet<_> = edits
            .iter()
            .flat_map(|edit| edit.old.nodes.clone())
            .map(|index| self.bundle.nodes[index].node)
            .filter(|node| !saved.contains(node))
            .collect();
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
        for &node in &removed {
            let parent = tree.parent(node);
            structure.record_parent(node, parent, None);
            if let Some(parent) = parent.filter(|parent| !removed.contains(parent)) {
                record_order(tree, parent);
            }
        }
        let reordered = self.has_authored_reorder();
        if reordered {
            self.sync_keyed_ranks(false);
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
        for root in plan.retiring_roots {
            retire_subtree(tree, store, root);
        }
        self.scratch.exit_removals.extend(plan.exit_removals);
        let old_by_id: FxHashMap<_, _> = edits
            .iter()
            .flat_map(|edit| edit.old.nodes.clone())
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

        // Wire ownership and state-scope watches are private to the attachment
        // linker. Replay just their surviving ancestor paths in preorder.
        let mut relink = BTreeSet::new();
        let attachments = std::mem::take(&mut self.bundle.lifecycle.attachments);
        for (index, site) in attachments.sites {
            let index = old_node(index);
            self.bundle.lifecycle.attachments.sites.insert(index, site);
            relink.insert(index);
        }
        for (index, name) in attachments.visual {
            self.bundle
                .lifecycle
                .attachments
                .visual
                .insert(old_node(index), name);
        }
        let has_attachments = !self.bundle.rom.attachments.is_empty();
        for (index, node) in self.bundle.nodes.iter_mut().enumerate() {
            if nodes.old[index].is_some() {
                if has_attachments && node.wire.is_present() {
                    relink.insert(old_node(index));
                }
                let lifecycle = &mut self.bundle.lifecycle;
                if !lifecycle
                    .tables
                    .rebase_property_reads(node.node, &frames.old)
                    && let Some(dirty) = &mut lifecycle.invalidation
                {
                    dirty.mark_node(index);
                }
                set_node_indices(node, old_frame, old_node);
            }
        }
        for edit in edits {
            let parent = self.bundle.scopes[edit.scope].parent.map(old_node);
            for index in edit.next.nodes.clone() {
                let node = &mut candidate.bundle.nodes[index];
                set_node_indices(node, next_frame, next_node);
                node.parent = node.parent.or(parent);
                node.theme_parent = node.theme_parent.or(parent);
            }
            for index in edit.next.branches.clone() {
                let branch = &mut candidate.bundle.branches[index];
                branch.instance = next_frame(branch.instance);
                branch.parent = branch.parent.map(next_node).or(parent);
                branch.theme_parent = branch.theme_parent.map(next_node).or(parent);
                branch.scope = branch.scope.map(next_scope);
            }
            for read in &mut candidate.bundle.loop_dags[edit.next.loops.clone()] {
                read.instance = next_frame(read.instance);
                read.theme_parent = read.theme_parent.map(next_node).or(parent);
                read.scope = read.scope.map(next_scope);
            }
            for id in edit.next.frames.clone() {
                let instance = &mut candidate.bundle.instances[id];
                instance.rebase_indices(next_frame, |index| Some(next_node(index)));
                instance.theme_parent = instance.theme_parent.or(parent);
            }
        }
        for (index, frame) in self.bundle.instances.iter_mut().enumerate() {
            if frames.old[index].is_some() {
                frame.rebase_indices(old_frame, |index| Some(old_node(index)));
                frame
                    .handles
                    .retain(|_, (_, node)| !removed.contains(node) && !saved.contains(node));
            }
        }
        for (&old, staged) in scoped
            .context_frames
            .iter()
            .zip(candidate.bundle.instances.iter_mut())
        {
            self.bundle.instances[old]
                .handles
                .extend(std::mem::take(&mut staged.handles));
        }
        for (index, branch) in self.bundle.branches.iter_mut().enumerate() {
            if branches.old[index].is_some() {
                branch.instance = old_frame(branch.instance);
                branch.parent = branch.parent.map(old_node);
                branch.theme_parent = branch.theme_parent.map(old_node);
                branch.scope = branch.scope.map(old_scope);
            }
        }
        for (index, read) in self.bundle.loop_dags.iter_mut().enumerate() {
            if loops.old[index].is_some() {
                read.instance = old_frame(read.instance);
                read.theme_parent = read.theme_parent.map(old_node);
                read.scope = read.scope.map(old_scope);
            }
        }
        self.bundle.lifecycle.events.merge_scope(
            candidate.bundle.lifecycle.events,
            &nodes.old,
            &nodes.next,
            &frames.old,
            &frames.next,
        );
        self.bundle.lifecycle.structure.caller_styles =
            std::mem::take(&mut self.bundle.lifecycle.structure.caller_styles)
                .into_iter()
                .filter_map(|(index, mut styles)| {
                    let index = nodes.old[index]?;
                    for caller in &mut styles {
                        caller.instance = old_frame(caller.instance);
                        caller.theme_parent = caller.theme_parent.map(old_node);
                    }
                    Some((index, styles))
                })
                .collect();
        for (index, mut styles) in candidate.bundle.lifecycle.structure.caller_styles {
            let parent = self.node_index(scoped.parent(self, index)).map(old_node);
            for caller in &mut styles {
                caller.instance = next_frame(caller.instance);
                caller.theme_parent = caller.theme_parent.map(next_node).or(parent);
            }
            self.bundle
                .lifecycle
                .structure
                .caller_styles
                .insert(next_node(index), styles);
        }
        let mut offsets = Vec::with_capacity(edits.len() + 1);
        let mut offset = [0; 5];
        offsets.push(offset);
        for edit in edits {
            let parent = self.bundle.scopes[edit.scope].parent.map(old_node);
            let enclosing = self.bundle.scopes[edit.scope].enclosing().map(old_scope);
            let old = edit.old.ranges();
            let next = edit.next.ranges();
            let shift = std::array::from_fn(|axis| {
                offset[axis] + old[axis].start as isize - next[axis].start as isize
            });
            for scope in &mut candidate.bundle.scopes[edit.next.scopes.clone()] {
                scope.rebase(next_frame, next_node);
                scope.rebase_scope(next_scope);
                scope.attach(parent, enclosing);
                shift_expansion(&mut scope.expansion, shift, shift);
            }
            for axis in 0..offset.len() {
                offset[axis] += next[axis].len() as isize - old[axis].len() as isize;
            }
            offsets.push(offset);
        }
        for (index, scope) in self.bundle.scopes.iter_mut().enumerate() {
            if scopes.old[index].is_some() {
                // A rewritten nested branch may have changed this row's roots.
                let start = edits.partition_point(|edit| edit.scope < index);
                let end = edits.partition_point(|edit| edit.scope < scope.expansion.scopes.end);
                if start != end {
                    scope.keyed = None;
                }
                scope.rebase(old_frame, old_node);
                scope.rebase_scope(old_scope);
                shift_expansion(&mut scope.expansion, offsets[start], offsets[end]);
            }
        }
        merge_ranges(&mut self.bundle.nodes, candidate.bundle.nodes, edits, |e| {
            &e.nodes
        });
        merge_ranges(
            &mut self.bundle.instances,
            candidate.bundle.instances,
            edits,
            |e| &e.frames,
        );
        merge_ranges(
            &mut self.bundle.branches,
            candidate.bundle.branches,
            edits,
            |e| &e.branches,
        );
        merge_ranges(
            &mut self.bundle.loop_dags,
            candidate.bundle.loop_dags,
            edits,
            |e| &e.loops,
        );
        merge_ranges(
            &mut self.bundle.scopes,
            candidate.bundle.scopes,
            edits,
            |e| &e.scopes,
        );
        self.bundle.secret_targets = self
            .bundle
            .nodes
            .iter()
            .filter(|node| node.secret)
            .flat_map(|node| node.writebacks.iter().map(|(_, channel)| channel.target))
            .collect();
        self.bundle.cold_secrets.clear();
        for (target, secret) in candidate.bundle.cold_secrets {
            let rebased = match target {
                super::super::WriteTarget::State {
                    instance: usize::MAX,
                    slot,
                } => super::super::WriteTarget::State {
                    instance: usize::MAX,
                    slot,
                },
                super::super::WriteTarget::State { instance, slot } => {
                    super::super::WriteTarget::State {
                        instance: next_frame(instance),
                        slot,
                    }
                }
                super::super::WriteTarget::Backing { instance, slot } => {
                    super::super::WriteTarget::Backing {
                        instance: next_frame(instance),
                        slot,
                    }
                }
                super::super::WriteTarget::Extern(path) => super::super::WriteTarget::Extern(path),
            };
            self.bundle.cold_secrets.insert(rebased, secret);
        }
        // reindex_nodes also rebuilds both focus lists. Portal and decorator
        // indices were translated by NodeLifecycle::rebase_scope above.
        self.reindex_nodes();
        if reordered {
            self.sync_keyed_ranks(true);
        }
        if !relink.is_empty() {
            let mut paths = BTreeSet::new();
            for index in relink {
                for ancestor in std::iter::successors(Some(index), |&i| self.bundle.nodes[i].parent)
                {
                    if !paths.insert(ancestor) {
                        break;
                    }
                }
            }
            let mut cursor = Default::default();
            for index in paths {
                self.bind_attachment(index, &mut cursor)?;
            }
        }
        self.relink_ports(old_node, old_frame)?;
        for (&index, mode) in nodes.next.iter().zip(modes) {
            self.attach_node(tree, store, index, mode);
        }
        for node in self.bundle.nodes.iter() {
            if let Some((_, ordered)) = orders.get_mut(
                &node
                    .parent
                    .map_or(self.bundle.root, |parent| self.bundle.nodes[parent].node),
            ) {
                ordered.push(node.node);
            }
        }
        for (parent, (original, mut ordered)) in orders {
            if reordered {
                ordered.sort_by_cached_key(|&id| {
                    self.node_index(id).map(|i| self.authored_order_key(i))
                });
            }
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .structure
                .record_order(parent, original.iter().copied(), ordered.iter().copied());
            let host_container = self
                .node_index(parent)
                .is_some_and(|index| self.bundle.nodes[index].host_container);
            order_children(tree, parent, ordered, host_container, |id| {
                self.node_index(id).is_some()
            })?;
        }
        for scope in &mut self.bundle.scopes {
            if let Some(keyed) = &mut scope.keyed {
                let parent = scope
                    .parent
                    .map_or(self.bundle.root, |i| self.bundle.nodes[i].node);
                keyed.reanchor(
                    parent,
                    tree.children(parent),
                    &self.bundle.nodes,
                    scope.expansion.nodes.start,
                    scope.parent,
                );
            }
        }
        self.bundle.structure_environment = candidate.bundle.structure_environment;
        self.bundle.structure_direction = candidate.bundle.structure_direction;
        MountCommitPipeline::publish(
            self,
            tree,
            store,
            pipeline::MountCommitEnvelope::Scoped {
                events,
                previous: previous_events,
                prior_frames: &scoped.prior_frames,
                old_nodes: &nodes.old,
                old_frames: &frames.old,
                nodes: &nodes.next,
                parents: &plan.scope_parents,
                query_hosts,
                routes: &routes,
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
            .props
            .iter()
            .any(|prop| matches!(prop.binding.key, PropKey::FocusScope | PropKey::PortalHost))
}

fn shift_expansion(expansion: &mut Expansion, start: [isize; 5], end: [isize; 5]) {
    for (axis, range) in expansion.ranges_mut().into_iter().enumerate() {
        range.start = range.start.wrapping_add_signed(start[axis]);
        range.end = range.end.wrapping_add_signed(end[axis]);
    }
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

#[test]
fn wide_siblings_merge_each_interval_in_sequence() {
    for count in [128, 256, 512] {
        let edits: Vec<_> = (0..count)
            .map(|i| Edit {
                scope: i,
                old: Expansion {
                    nodes: 2 * i..2 * i + 1,
                    ..Default::default()
                },
                next: Expansion {
                    nodes: 2 * i..2 * i + 2,
                    ..Default::default()
                },
            })
            .collect();
        let mut old: Vec<_> = (0..2 * count).collect();
        let visits = std::cell::Cell::new(0);
        merge_ranges(&mut old, (2 * count..4 * count).collect(), &edits, |e| {
            visits.set(visits.get() + 1);
            &e.nodes
        });
        assert_eq!(old.len(), 3 * count);
        assert!(visits.get() <= 3 * count);
        for (i, row) in old.as_chunks::<3>().0.iter().enumerate() {
            assert_eq!(*row, [2 * count + 2 * i, 2 * count + 2 * i + 1, 2 * i + 1]);
        }
    }
}
