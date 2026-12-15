//! Transactional expansion of structural anchors in the current bundle image.

use std::{
    ops::{Deref, Range},
    sync::{Arc, Mutex, PoisonError},
};

use rustc_hash::{FxHashMap, FxHashSet};

use super::*;
use crate::runtime::mount::{
    Instance, LiveBinding, Retained,
    build::{Expansion, ScopeSelection},
    controls::StructureChanges,
    dirty::Features,
    events::{EventSurvivors, PreparedEvents, PreservedRoutes},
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
    root: NodeId,
}

impl Staging {
    pub(super) fn owned(tree: UiTree) -> Self {
        Self {
            tree: Arc::new(tree),
            scratch: None,
            root: NodeId::default(),
        }
    }

    fn borrow(scratch: &ScopeScratch) -> Option<Self> {
        let tree = scratch
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        Some(Self {
            tree,
            scratch: Some(Arc::clone(&scratch.0)),
            root: NodeId::default(),
        })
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
        if let Some(scratch) = &self.scratch {
            if let Some(tree) = Arc::get_mut(&mut self.tree) {
                let _ = tree.remove_subtree(self.root);
                tree.clear_dirty();
            }
            *scratch.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&self.tree));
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
            current.nodes.len(),
            next.nodes.len(),
            &[],
        );
        let frames = Ordinals::new(
            &edits,
            |e| &e.frames,
            current.instances.len(),
            next.instances.len(),
            selection.frames,
        );

        let new_identities =
            unique_indices(next.instances.iter().map(|instance| instance.identity));
        let mut prior_frames = vec![None; frame_count];
        for (old, &index) in frames.old.iter().enumerate() {
            if let Some(index) = index {
                prior_frames[index] = Some(old);
            }
        }
        for (index, frame) in next
            .instances
            .iter()
            .enumerate()
            .skip(selection.frames.len())
        {
            if new_identities.get(&frame.identity) == Some(&Some(index))
                && let Some(&Some(old)) = indices.instances.get(&frame.identity)
                && current.instances[old].owner == frame.owner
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
            .and_then(|edit| current.scopes[edit.scope].parent)
            .map_or(current.root, |parent| current.nodes[parent].node)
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

fn set_node_indices(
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

fn merge_ranges<T>(
    current: &mut Vec<T>,
    staged: Vec<T>,
    edits: &[Edit],
    delta: isize,
    range: impl Fn(&Expansion) -> &Range<usize>,
) {
    // Lexical context frames precede the inserted frames. Their handles were merged separately.
    let prefix = edits.first().map_or(0, |edit| range(&edit.next).start);
    let final_len = current.len().strict_add_signed(delta);
    let mut merged = Vec::with_capacity(final_len);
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
    debug_assert_eq!(staged.len(), 0);
    merged.extend(previous);
    debug_assert_eq!(merged.len(), final_len);
    *current = merged;
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn supports_scoped_structure(&self) -> bool {
        self.scopes.iter().any(|scope| scope.local)
    }

    fn scoped_linkage(&self) -> bool {
        self.sandbox.is_none()
            && self.port_schedule.is_empty()
            && self.virtual_windows.is_empty()
            && self.choreography.is_empty()
            && self.dormant_children.is_empty()
            && self.nodes.iter().all(|node| node.visual_sources.is_empty())
    }

    pub(super) fn prepare_scoped(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
        selection: ScopeSelection<'_>,
    ) -> Result<Option<PreparedReload>, BundleError> {
        let affected = |index| {
            selection
                .indices
                .iter()
                .any(|&scope| self.scopes[scope].expansion.nodes.contains(&index))
        };
        let affected_node = |node| self.node_index(node).is_some_and(affected);
        if self
            .queries
            .crosses_scope(affected, |host| self.node_index(host))
            || self
                .invalidation
                .as_ref()
                .is_some_and(|dirty| dirty.portal_dependencies().any(affected_node))
            || self.decorator_sites.iter().copied().any(affected)
            || self.decorators.iter().any(|attachment| {
                affected_node(attachment.primary) || affected_node(attachment.decorator)
            })
            || selection.indices.iter().any(|&scope| {
                let scope = &self.scopes[scope];
                self.nearest_theme_index(scope.parent).is_some()
                    || self.structure_reads_external_container(&scope.expansion)
                    || self.nodes[scope.expansion.nodes.clone()]
                        .iter()
                        .any(needs_full_projection)
            })
        {
            return Ok(None);
        }
        let Some(mut staging) = self
            .scoped_tree
            .as_ref()
            .filter(|_| self.scoped_linkage())
            .and_then(Staging::borrow)
        else {
            return Ok(None);
        };
        let staged = staging.tree_mut()?;
        MountCommitPipeline::stage_for_root(tree, store, self.root, staged);
        let mut candidate = self.bundle.mount_candidate(
            &self.entry.name,
            staged,
            store,
            options,
            Some((
                self,
                BundleReconcile {
                    prior_tree: Some(tree),
                    ..reconcile
                },
            )),
        )?;
        staging.root = candidate.root;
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
                .scopes
                .iter()
                .filter(|scope| scope.enclosing().is_none())
        };
        if scopes.len() != roots().count()
            || roots().any(|scope| candidate.structure_reads_external_container(&scope.expansion))
            || !candidate.scoped_linkage()
            || !candidate.portal_sites.is_empty()
            || !candidate.decorator_sites.is_empty()
            || candidate.nodes.iter().any(needs_full_projection)
        {
            return Ok(None);
        }
        let edits: Vec<_> = scopes
            .iter()
            .zip(roots())
            .map(|(&scope, next)| Edit {
                scope,
                old: self.scopes[scope].expansion.clone(),
                next: next.expansion.clone(),
            })
            .collect();
        let added = edits
            .iter()
            .map(|edit| edit.next.nodes.len())
            .sum::<usize>();
        let removed = edits.iter().map(|edit| edit.old.nodes.len()).sum::<usize>();
        let saved_frames = self.instances.len()
            - edits
                .iter()
                .map(|edit| edit.old.frames.len())
                .sum::<usize>();
        let staged_frames = candidate.instances.len() - selection.frames.len();
        let quota = super::super::build::MAX_MOUNT_NODES;
        if self.nodes.len() - removed + added > quota || saved_frames + staged_frames > quota {
            return Err(rom::QUOTA.into());
        }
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
        Ok(Some(PreparedReload {
            candidate,
            staging,
            plan,
            events: None,
            anchors: Default::default(),
        }))
    }

    pub(super) fn commit_scoped(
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
        if let Some(mut dirty) = self.invalidation.take() {
            dirty.collect(self, store, tree);
            dirty.collect_effects(self, tree);
            self.queries.collect_matches(tree, &mut dirty);
            self.invalidation = Some(dirty);
        }
        plan.reverse_exits(self, tree);
        MountCommitPipeline::begin(self, tree, store);
        let scoped = plan.scoped.take().ok_or(rom::INVALID)?;
        let edits = &scoped.edits;
        let nodes = &scoped.nodes;
        let frames = &scoped.frames;
        let branches = Ordinals::new(
            edits,
            |e| &e.branches,
            self.branches.len(),
            candidate.branches.len(),
            &[],
        );
        let loops = Ordinals::new(
            edits,
            |e| &e.loops,
            self.loop_dags.len(),
            candidate.loop_dags.len(),
            &[],
        );
        let scopes = Ordinals::new(
            edits,
            |e| &e.scopes,
            self.scopes.len(),
            candidate.scopes.len(),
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
        let affected = |index: usize| nodes.old[index].is_none();
        let previous_queries = self.queries.extract_scope(affected, |host| {
            self.control_changes.node_index(host).is_some_and(affected)
        });
        self.queries.rebase(old_node);
        for index in self
            .portal_sites
            .iter_mut()
            .chain(&mut self.decorator_sites)
        {
            *index = old_node(*index);
        }
        let mut structure = StructureChanges::default();
        let mut routes = PreservedRoutes::new();
        for site in &self.event_sites {
            let node = self.nodes[site.node].node;
            if let Some(fingerprints) = store.bundle_route_fingerprints(tree.id(), node) {
                routes.insert(node, fingerprints);
            }
        }
        self.clear_event_routes(tree, store);
        let previous_events = self.event_scope.take();
        let mut orders = FxHashMap::<NodeId, (Vec<NodeId>, Vec<NodeId>)>::default();
        let mut ids = FxHashMap::default();
        let mut reopened_motion = BTreeMap::new();
        self.row_exits.retain_mut(|exit| {
            if plan.reopened_roots.contains(&exit.root) {
                reopened_motion.append(&mut exit.motion);
                false
            } else {
                true
            }
        });
        for (index, node) in candidate.nodes.iter_mut().enumerate() {
            let staged_node = node.node;
            let previous = plan.previous[index].map(|prior| &mut self.nodes[prior]);
            let reopening = plan.reopening.get(&index);
            if let Some(previous) = previous {
                node.node = previous.node;
                ProjectionOwnership::capture(previous).restore(node);
                node.visible = previous.visible;
                node.exiting = previous.exiting && tree.is_exiting_snapshot(node.node);
                node.projected_text_hash = previous.projected_text_hash;
                node.host_slot_style = previous.host_slot_style.take();
                node.motion = previous.motion.take();
            } else if let Some(exit) = reopening {
                node.node = exit.node;
                exit.projection.restore(node);
                node.visible = true;
                node.motion = reopened_motion.remove(&node.node);
            } else {
                node.node = tree.spawn(node.defaults.kind.clone(), node.defaults.style.clone());
                ProjectionOwnership::default().restore(node);
                node.visible = false;
                node.projected_text_hash = None;
                node.host_slot_style = None;
                node.motion = None;
                if node.defaults.semantics.is_some() {
                    tree.node_mut(node.node)
                        .map_err(tree_error)?
                        .set_semantics(node.defaults.semantics.clone())
                        .map_err(tree_error)?;
                }
            }
            node.material = matches!(node.defaults.kind, super::super::NodeKind::Box)
                && matches!(
                    tree.kind(node.node),
                    Some(super::super::NodeKind::Custom { .. })
                );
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
        for (staged, anchor) in anchors.into_inner().unwrap_or_else(PoisonError::into_inner) {
            if let Some(&live) = ids.get(&staged) {
                let _ = anchor.set(live);
            }
        }
        candidate.queries.rebase(next_node);
        let query_hosts = candidate
            .queries
            .rebind(|node| ids[&node], &previous_queries, tree)?;
        self.queries.merge_scope(candidate.queries);
        let saved: FxHashSet<_> = ids.values().copied().collect();
        let removed: FxHashSet<_> = edits
            .iter()
            .flat_map(|edit| edit.old.nodes.clone())
            .map(|index| self.nodes[index].node)
            .filter(|node| !saved.contains(node))
            .collect();
        for (index, node) in candidate.nodes.iter().enumerate() {
            let parent = node.parent.map_or_else(
                || scoped.parent(self, index),
                |parent| candidate.nodes[parent].node,
            );
            let previous =
                plan.previous[index].and_then(|prior| tree.parent(self.nodes[prior].node));
            structure.record_parent(node.node, previous, Some(parent));
            orders.entry(parent).or_insert_with(|| {
                (
                    tree.children(parent)
                        .iter()
                        .copied()
                        .filter(|&child| self.node_index(child).is_some())
                        .collect(),
                    Vec::new(),
                )
            });
            if tree.parent(node.node) != Some(parent) {
                tree.append_child(parent, node.node).map_err(tree_error)?;
            }
        }
        let mut removed_host_attachments = FxHashSet::default();
        for &node in &removed {
            if MountCommitPipeline::has_host_children(self, tree, node) {
                removed_host_attachments.insert(node);
            }
            let parent = tree.parent(node);
            structure.record_parent(node, parent, None);
            if let Some(parent) = parent.filter(|parent| !removed.contains(parent)) {
                orders.entry(parent).or_insert_with(|| {
                    (
                        tree.children(parent)
                            .iter()
                            .copied()
                            .filter(|&child| self.node_index(child).is_some())
                            .collect(),
                        Vec::new(),
                    )
                });
            }
        }
        self.control_changes.structure.merge(structure);
        for &node in &removed {
            self.remove_scoped_control(node, removed_host_attachments.contains(&node));
            self.properties.remove(&node);
            self.preview_properties.remove(&node);
            self.pseudo_previews.remove(&node);
            self.control_properties.remove(&node);
            self.computed_styles.remove(&node);
            self.node_cursors.remove(&node);
            self.focus_observations.remove(&node);
            self.scroll_reveals.remove(&node);
            self.published_textures.remove(&node);
            self.transition_values.remove(&node);
            self.frozen_bindings.remove(&node);

            self.changed_parts.remove(&node);
            self.changed_properties.remove(&node);
        }
        self.inspected_node = self.inspected_node.filter(|id| !removed.contains(&id.node));
        for root in plan.retiring_roots {
            retire_subtree(tree, store, root);
        }
        self.exit_removals.extend(plan.exit_removals);
        let old_by_id: FxHashMap<_, _> = edits
            .iter()
            .flat_map(|edit| edit.old.nodes.clone())
            .map(|index| (self.nodes[index].node, index))
            .collect();
        for mut exit in plan.closing {
            for node in &exit.nodes {
                if let Some(&index) = old_by_id.get(&node.node)
                    && let Some(motion) = self.nodes[index].motion.take()
                {
                    exit.motion.insert(node.node, motion);
                }
            }
            let running = exit
                .participants
                .iter()
                .rev()
                .fold(false, |running, &node| {
                    tree.start_branch_exit(node) | running
                });
            if running {
                tree.set_pseudo_state(
                    exit.root,
                    fret_core::PseudoState::EXITING | fret_core::PseudoState::ENDING,
                    true,
                );
                self.row_exits.push(exit);
            } else {
                retire_subtree(tree, store, exit.root);
            }
        }

        for (index, node) in self.nodes.iter_mut().enumerate() {
            if nodes.old[index].is_some() {
                set_node_indices(node, old_frame, old_node);
            }
        }
        for edit in edits {
            let parent = self.scopes[edit.scope].parent.map(old_node);
            for index in edit.next.nodes.clone() {
                let node = &mut candidate.nodes[index];
                set_node_indices(node, next_frame, next_node);
                node.parent = node.parent.or(parent);
                node.theme_parent = node.theme_parent.or(parent);
            }
            for index in edit.next.branches.clone() {
                let branch = &mut candidate.branches[index];
                branch.instance = next_frame(branch.instance);
                branch.parent = branch.parent.map(next_node).or(parent);
                branch.theme_parent = branch.theme_parent.map(next_node).or(parent);
                branch.scope = branch.scope.map(next_scope);
            }
            for read in &mut candidate.loop_dags[edit.next.loops.clone()] {
                read.instance = next_frame(read.instance);
                read.theme_parent = read.theme_parent.map(next_node).or(parent);
                read.scope = read.scope.map(next_scope);
            }
            for instance in &mut candidate.instances[edit.next.frames.clone()] {
                instance.rebase_indices(next_frame, |index| Some(next_node(index)));
                instance.theme_parent = instance.theme_parent.or(parent);
            }
        }
        for (index, frame) in self.instances.iter_mut().enumerate() {
            if frames.old[index].is_some() {
                frame.rebase_indices(old_frame, |index| Some(old_node(index)));
                frame
                    .handles
                    .retain(|_, (_, node)| !removed.contains(node) && !saved.contains(node));
            }
        }
        for frame in &mut candidate.instances {
            frame.handles.retain(|_, (_, node)| {
                if let Some(&id) = ids.get(node) {
                    *node = id;
                    true
                } else {
                    false
                }
            });
        }
        for (&old, staged) in scoped.context_frames.iter().zip(&mut candidate.instances) {
            self.instances[old]
                .handles
                .extend(std::mem::take(&mut staged.handles));
        }
        for (index, branch) in self.branches.iter_mut().enumerate() {
            if branches.old[index].is_some() {
                branch.instance = old_frame(branch.instance);
                branch.parent = branch.parent.map(old_node);
                branch.theme_parent = branch.theme_parent.map(old_node);
                branch.scope = branch.scope.map(old_scope);
            }
        }
        for (index, read) in self.loop_dags.iter_mut().enumerate() {
            if loops.old[index].is_some() {
                read.instance = old_frame(read.instance);
                read.theme_parent = read.theme_parent.map(old_node);
                read.scope = read.scope.map(old_scope);
            }
        }
        self.event_sites.retain_mut(|site| {
            let Some(node) = nodes.old[site.node] else {
                return false;
            };
            site.node = node;
            site.frame = old_frame(site.frame);
            site.theme_parent = site.theme_parent.map(old_node);
            true
        });
        self.event_sites
            .extend(candidate.event_sites.into_iter().map(|mut site| {
                site.frame = next_frame(site.frame);
                site.theme_parent = site.theme_parent.map(next_node);
                site.node = next_node(site.node);
                site
            }));
        self.caller_styles = std::mem::take(&mut self.caller_styles)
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
        for (index, mut styles) in candidate.caller_styles {
            let parent = self.node_index(scoped.parent(self, index)).map(old_node);
            for caller in &mut styles {
                caller.instance = next_frame(caller.instance);
                caller.theme_parent = caller.theme_parent.map(next_node).or(parent);
            }
            self.caller_styles.insert(next_node(index), styles);
        }
        let mut offsets = Vec::with_capacity(edits.len() + 1);
        let mut offset = [0; 5];
        offsets.push(offset);
        for edit in edits {
            let parent = self.scopes[edit.scope].parent.map(old_node);
            let enclosing = self.scopes[edit.scope].enclosing().map(old_scope);
            let old = edit.old.ranges();
            let next = edit.next.ranges();
            let shift = std::array::from_fn(|axis| {
                offset[axis] + old[axis].start as isize - next[axis].start as isize
            });
            for scope in &mut candidate.scopes[edit.next.scopes.clone()] {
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
        for (index, scope) in self.scopes.iter_mut().enumerate() {
            if scopes.old[index].is_some() {
                scope.rebase(old_frame, old_node);
                scope.rebase_scope(old_scope);
                let start = offsets[edits.partition_point(|edit| edit.scope < index)];
                let end =
                    offsets[edits.partition_point(|edit| edit.scope < scope.expansion.scopes.end)];
                shift_expansion(&mut scope.expansion, start, end);
            }
        }
        merge_ranges(&mut self.nodes, candidate.nodes, edits, offset[0], |e| {
            &e.nodes
        });
        merge_ranges(
            &mut self.instances,
            candidate.instances,
            edits,
            offset[1],
            |e| &e.frames,
        );
        merge_ranges(
            &mut self.branches,
            candidate.branches,
            edits,
            offset[2],
            |e| &e.branches,
        );
        merge_ranges(
            &mut self.loop_dags,
            candidate.loop_dags,
            edits,
            offset[3],
            |e| &e.loops,
        );
        merge_ranges(&mut self.scopes, candidate.scopes, edits, offset[4], |e| {
            &e.scopes
        });
        self.reindex_nodes();
        MountCommitPipeline::structure(self, tree, nodes.next.iter().copied());
        self.focus_sites.clear();
        for (index, node) in self.nodes.iter().enumerate() {
            if let Some((_, ordered)) = orders.get_mut(
                &node
                    .parent
                    .map_or(self.root, |parent| self.nodes[parent].node),
            ) {
                ordered.push(node.node);
            }
            if node.features.has(Features::FOCUS_REQUEST) {
                self.focus_sites.push(index as u32);
            }
        }
        for (parent, (original, ordered)) in orders {
            self.control_changes.structure.record_order(
                parent,
                original.iter().copied(),
                ordered.iter().copied(),
            );
            let current = tree.children(parent);
            let mut order = Vec::with_capacity(current.len());
            let host_container = self
                .node_index(parent)
                .is_some_and(|index| self.nodes[index].host_container);
            if host_container {
                let mut authored = ordered.into_iter();
                for &child in current {
                    if self.node_index(child).is_some() {
                        order.extend(authored.next());
                    } else {
                        order.push(child);
                    }
                }
                order.extend(authored);
            } else {
                order.extend(ordered);
                order.extend(
                    current
                        .iter()
                        .copied()
                        .filter(|&child| self.node_index(child).is_none()),
                );
            }
            if current != order {
                tree.reorder_children(parent, &order).map_err(tree_error)?;
            }
        }
        self.structure_environment = candidate.structure_environment;
        self.structure_direction = candidate.structure_direction;
        self.structure_generation = self.structure_generation.wrapping_add(1);
        self.extend_structural_theme_schemas(candidate.structural_theme_schemas);
        self.link_structure()?;
        if events.is_some() {
            self.activate_events(
                tree,
                store,
                events,
                previous_events
                    .as_ref()
                    .map(|scope| EventSurvivors::same_image(scope, &scoped.prior_frames)),
                false,
                Some(&routes),
            );
        } else {
            for &index in &nodes.next {
                self.install_node_write_bindings(tree, index);
            }
        }
        if let Some(scope) = previous_events {
            scope.retire(tree, store);
        }
        let previous = self.invalidation.take();
        self.bind_invalidation(tree, store);
        let mut dirty = self.invalidation.take().ok_or(rom::INVALID)?;
        if let Some(previous) = previous {
            dirty.inherit_scope_work(previous, |i| nodes.old[i], |i| frames.old[i]);
        }
        for &index in &nodes.next {
            dirty.mark_node(index);
        }
        self.invalidation = Some(dirty);
        self.flush_projection(tree, store)?;
        self.queries.publish_rebound(tree, query_hosts)?;
        Ok(())
    }
}

fn needs_full_projection(node: &Retained) -> bool {
    node.host_container && node.host_slot.is_none()
        || node.theme_scope.is_some()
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
        merge_ranges(
            &mut old,
            (2 * count..4 * count).collect(),
            &edits,
            count as isize,
            |e| {
                visits.set(visits.get() + 1);
                &e.nodes
            },
        );
        assert_eq!(old.len(), 3 * count);
        assert!(visits.get() <= 3 * count);
        for (i, row) in old.as_chunks::<3>().0.iter().enumerate() {
            assert_eq!(*row, [2 * count + 2 * i, 2 * count + 2 * i + 1, 2 * i + 1]);
        }
    }
}
