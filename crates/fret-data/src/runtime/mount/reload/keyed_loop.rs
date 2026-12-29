//! Same-image loop reconciliation. The prepared delta owns scratch until publication.
//! Retained frame parameters are the authoritative item and index samples.
use super::super::{
    build::MAX_MOUNT_NODES, dirty::Features, resources, scroll_queries, style, style::PropKey,
};
use super::*;
use fret_loader::schema::BuiltinProp;
use fret_loader::{OP_LOAD_PARAM, blake3_64};
use rustc_hash::FxHashMap;
use std::{ops::Range, sync::PoisonError};

type Key = (u64, u32);
#[derive(Clone, Default)]
struct Row {
    key: Key,
    frame: usize,
    nodes: SmallVec<[usize; 8]>,
    roots: SmallVec<[usize; 1]>,
}

#[derive(Clone)]
pub(in crate::runtime::mount) struct RetainedKeyedLoop {
    outer: usize,
    parent: NodeId,
    first: usize,
    dags: [u32; 2],
    slots: [Option<u16>; 2],
    max: u64,
    rows: Vec<Row>,
    vacant_nodes: Vec<usize>,
    vacant_frames: Vec<usize>,
    flat: bool,
    node_keys: bool,
}

impl RetainedKeyedLoop {
    pub(in crate::runtime::mount) fn new(
        outer: usize,
        parent: NodeId,
        first: usize,
        dags: [u32; 2],
        slots: [Option<u16>; 2],
        max: u64,
    ) -> Self {
        Self {
            outer,
            parent,
            first,
            dags,
            slots,
            max,
            rows: Vec::new(),
            vacant_nodes: Vec::new(),
            vacant_frames: Vec::new(),
            flat: true,
            node_keys: false,
        }
    }
    pub(in crate::runtime::mount) fn rebase(
        &mut self,
        frames: impl Fn(usize) -> usize,
        nodes: impl Fn(usize) -> usize,
    ) {
        self.outer = frames(self.outer);
        for row in &mut self.rows {
            row.frame = frames(row.frame);
            for i in row.nodes.iter_mut().chain(&mut row.roots) {
                *i = nodes(*i);
            }
        }
    }
    pub(super) fn reanchor(
        &mut self,
        parent: NodeId,
        children: &[NodeId],
        nodes: &super::super::Slots<super::super::Retained>,
        anchor: usize,
        owner: Option<usize>,
    ) {
        self.parent = parent;
        if let Some(&first) = self.rows.iter().flat_map(|r| &r.roots).next() {
            self.first = children
                .iter()
                .position(|&node| node == nodes[first].node)
                .unwrap_or(children.len());
        } else if self.rows.is_empty() {
            // A staged empty loop has no live row to locate. Anchor it to the
            // following authored sibling, including any preceding host children.
            self.first = Self::empty_loop_position(children, nodes, anchor, owner);
        }
    }

    fn empty_loop_position(
        children: &[NodeId],
        nodes: &super::super::Slots<super::super::Retained>,
        anchor: usize,
        owner: Option<usize>,
    ) -> usize {
        nodes
            .get(anchor)
            .filter(|node| node.parent == owner)
            .and_then(|next| children.iter().position(|&child| child == next.node))
            .unwrap_or(children.len())
    }
    pub(in crate::runtime::mount) fn begin_row(&mut self, hash: u64, duplicate: u32) {
        self.rows.push(Row {
            key: (hash, duplicate),
            ..Default::default()
        });
    }
    pub(in crate::runtime::mount) fn finish_row(
        &mut self,
        nodes: Range<usize>,
        frames: Range<usize>,
        mount: &MountedBundle,
        parent: Option<usize>,
    ) {
        let last = self.rows.len() - 1;
        let row = &mut self.rows[last];
        row.frame = frames.start;
        self.flat &= frames.len() == 1;
        for i in nodes {
            let node = &mount.nodes[i];
            if node.parent == parent {
                row.roots.push(i);
            }
            row.nodes.push(i);
            self.node_keys |= node.props.iter().any(|prop| {
                prop.binding.key == PropKey::Builtin(BuiltinProp::Key)
                    || mount.bundle.string(prop.binding.name) == Some("key")
            });
            let no_scroll = |dag| scroll_queries::fields(&mount.bundle, dag) == 0;
            self.flat &= !self.node_keys
                && !node.host_container
                && !scoped::needs_full_projection(node)
                && !node.captures_control_properties()
                && node.gates.iter().all(|gate| no_scroll(gate.dag))
                && node.props.iter().all(|prop| {
                    let binding = prop.binding;
                    !matches!(
                        mount.bundle.string(binding.name),
                        Some("@scroll_scope:" | "bg_image" | "icon")
                    ) && !matches!(
                        binding.key,
                        PropKey::Builtin(BuiltinProp::BgImage | BuiltinProp::Icon)
                    ) && (binding.key != PropKey::Builtin(BuiltinProp::Skin)
                        || !mount.skin_binds_media(binding.dag))
                        && no_scroll(binding.dag)
                        && prop.guards.iter().all(|guard| no_scroll(guard.dag))
                })
                && node.visual_sources.is_empty()
                && node.parts.is_empty()
                && node.writebacks.is_empty()
                && !Features::read(&node.props)
                    .has(Features::PORTAL | Features::FOCUS_REQUEST | Features::FOCUS_POLICY)
                && !resources::is_texture_primitive(&node.tag)
                && !matches!(node.tag.as_str(), "spacer" | "icon")
                && !mount.caller_styles.contains_key(&i);
        }
    }
}

#[derive(Default)]
pub(in crate::runtime::mount) struct KeyedLoopScratch {
    counts: FxHashMap<u64, u32>,
    lookup: FxHashMap<Key, usize>,
    keys: Vec<Key>,
    prior: Vec<Option<usize>>,
    leaving: Vec<usize>,
    entering: Vec<(usize, u32)>,
    rows: Vec<Row>,
    before: Vec<NodeId>,
    after: Vec<NodeId>,
    retiring: Vec<NodeId>,
    removed: Vec<usize>,
}

impl KeyedLoopScratch {
    fn match_rows(&mut self, rows: &[Row]) {
        self.prior.clear();
        self.prior.resize(self.keys.len(), None);
        self.leaving.clear();
        self.entering.clear();
        self.lookup.clear();
        let mut start = 0;
        let (mut old, mut new) = (rows.len(), self.keys.len());
        while start < old.min(new) && rows[start].key == self.keys[start] {
            self.prior[start] = Some(start);
            start += 1;
        }
        while start < old.min(new) && rows[old - 1].key == self.keys[new - 1] {
            old -= 1;
            new -= 1;
            self.prior[new] = Some(old);
        }
        for (i, row) in rows.iter().enumerate().take(old).skip(start) {
            self.lookup.insert(row.key, i);
        }
        for i in start..new {
            let key = self.keys[i];
            self.prior[i] = self.lookup.remove(&key);
            if self.prior[i].is_none() {
                self.entering.push((i, key.1));
            }
        }
        self.leaving.extend(self.lookup.values().copied());
        // Retire slots in page order, independent of the user's most recent sort.
        self.leaving.sort_unstable_by_key(|&i| rows[i].frame);
    }
}

pub(super) struct KeyedLoopPlan {
    scope: usize,
    generation: u64,
    items: Arc<[UiValue]>,
    scratch: Box<KeyedLoopScratch>,
    first: usize,
    context: Vec<usize>,
    additions: Option<(Box<MountedBundle>, scoped::Staging)>,
}
impl KeyedLoopPlan {
    pub(super) fn removes(&self, index: usize) -> bool {
        self.scratch.removed.binary_search(&index).is_ok()
    }
}

fn key_hash(key: &UiValue, ordinal: usize) -> u64 {
    match key {
        UiValue::Str(value) => blake3_64(value.as_bytes()),
        UiValue::I64(value) => blake3_64(&value.to_le_bytes()),
        UiValue::U64(value) => blake3_64(&value.to_le_bytes()),
        _ => ordinal as u64,
    }
}

impl MountedBundle {
    #[inline(never)]
    pub(super) fn prepare_keyed(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
        selection: ScopeSelection<'_>,
    ) -> Result<Option<Box<PreparedReload>>, BundleError> {
        let &[scope] = selection.indices else {
            return Ok(None);
        };
        let anchor = &self.scopes[scope];
        let Some(live) = anchor.keyed.as_deref() else {
            return Ok(None);
        };
        let parent = anchor.parent.map_or(self.root, |id| self.nodes[id].node);
        if live.parent != parent
            || anchor.enclosing().is_some()
            || !self.virtual_windows.is_empty()
            || self.sandbox.is_some()
            || !self.dormant_children.is_empty()
            || !self.choreography.is_empty()
            || !self.row_exits.is_empty()
            || !self.exit_removals.is_empty()
            || !self.rom.attachments.is_empty()
            || self.environment != options.environment
            || !self.port_schedule.is_empty()
            || !self.portal_sites.is_empty()
            || live.node_keys
            || self
                .invalidation
                .as_ref()
                .is_none_or(|dirty| dirty.has_pending_nested_structure(self, scope))
        {
            return Ok(None);
        }
        let [source, key] = live.dags;
        let [item_slot, index_slot] = live.slots;
        let Some(dag) = self.bundle.dag(key) else {
            return Ok(None);
        };
        // A computed list can depend on values awaiting the staged value pass.
        if [source, key].into_iter().any(|root| {
            self.rom.reads_keyed_table(&self.bundle, root)
                || self
                    .rom
                    .contains_opcode(&self.bundle, root, fret_loader::OP_LOAD_PSEUDO_STATE)
        }) || !self.bundle.dag(source).is_some_and(|dag| {
            dag.sources()
                .all(|s| s.opcode == fret_loader::OP_LOAD_EXTERN)
        }) || dag
            .sources()
            .any(|s| s.opcode != OP_LOAD_PARAM || !live.slots.contains(&Some(s.a)))
        {
            return Ok(None);
        }
        let input = style::Inputs::app(self, store, Some(live.outer), anchor.parent, Some(tree));
        let Some(items) = style::loop_items(&self.bundle, source, &input, tree) else {
            return Ok(None);
        };
        if items.len() as u64 > live.max {
            return Err(super::super::mount_error(
                "W603",
                "loop exceeds its @bounded maximum",
            ));
        }
        if items.len() > MAX_MOUNT_NODES {
            return Err(rom::QUOTA.into());
        }
        // Borrow reusable storage through every fallback. Only an accepted plan owns it.
        let mut buffer = self
            .keyed_scratch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let scratch = &mut *buffer;
        scratch.before.clear();
        scratch.after.clear();
        scratch.keys.clear();
        scratch.counts.clear();
        let direct = dag.ops.len() == 8
            && dag
                .sources()
                .any(|s| s.opcode == OP_LOAD_PARAM && Some(s.a) == item_slot);
        for (i, item) in items.iter().enumerate() {
            let hash = if direct {
                key_hash(item, i)
            } else {
                let mut params = SmallVec::<[_; 2]>::new();
                if let Some(slot) = item_slot {
                    params.push((slot, item.clone()));
                }
                if let Some(slot) = index_slot {
                    params.push((slot, UiValue::I64(i as i64)));
                }
                let input =
                    style::Inputs::app(self, store, Some(live.outer), anchor.parent, Some(tree))
                        .with_loop_params(&params);
                key_hash(
                    &style::owned_dag(&self.bundle, key, &input, tree).unwrap_or_default(),
                    i,
                )
            };
            let duplicate = scratch.counts.entry(hash).or_default();
            scratch.keys.push((hash, *duplicate));
            *duplicate += 1;
        }
        scratch.match_rows(&live.rows);
        let membership = !scratch.entering.is_empty() || !scratch.leaving.is_empty();
        // Adjacent dynamic ranges share a child insertion point and must be
        // admitted together until the sibling boundaries are unambiguous.
        if membership
            && self
                .scopes
                .iter()
                .enumerate()
                .any(|(i, s)| i != scope && s.parent == anchor.parent)
        {
            return Ok(None);
        }
        let nested = anchor.expansion.scopes.len() != 1;
        if membership
            && (!live.flat
                || nested
                || self.queries.has_subscribers()
                || !self.decorator_sites.is_empty()
                || self.nearest_theme_index(anchor.parent).is_some())
        {
            return Ok(None);
        }
        if nested || !live.flat {
            for (i, old) in scratch.prior.iter().enumerate() {
                let Some(old) = *old else { return Ok(None) };
                let frame = &self.instances[live.rows[old].frame];
                if index_slot.is_some() && i != old
                    || item_slot.is_some_and(|s| frame.parameters.get(&s) != Some(&items[i]))
                {
                    return Ok(None);
                }
            }
        }
        let children = tree.children(parent);
        // A host can insert children even when a presentation-only reload
        // keeps the existing structural anchors.
        let first = if live.rows.is_empty() {
            RetainedKeyedLoop::empty_loop_position(
                children,
                &self.nodes,
                anchor.expansion.nodes.end,
                anchor.parent,
            )
        } else {
            live.first
        };
        let mut end = first;
        for row in &live.rows {
            for &id in &row.roots {
                if children.get(end) != Some(&self.nodes[id].node) {
                    return Ok(None);
                }
                end += 1;
            }
        }
        if end > children.len() {
            return Ok(None);
        }
        scratch.before.extend_from_slice(children);
        scratch.removed.clear();
        scratch.removed.extend(
            scratch
                .leaving
                .iter()
                .flat_map(|&i| live.rows[i].nodes.iter().copied()),
        );
        scratch.removed.sort_unstable();
        let removed = &scratch.removed;
        // A host may also append a foreign subtree directly. Let normal
        // reconciliation discover and retire any nested mount registrations.
        if removed.iter().any(|&index| {
            tree.children(self.nodes[index].node)
                .iter()
                .any(|&child| self.node_index(child).is_none())
        }) {
            return Ok(None);
        }
        let additions = if scratch.entering.is_empty() {
            None
        } else {
            let Some(mut staging) = self.scoped_tree.as_ref().and_then(scoped::Staging::borrow)
            else {
                return Ok(None);
            };
            MountCommitPipeline::stage_for_root(tree, store, self.root, staging.tree_mut()?);
            let candidate = self.bundle.mount_candidate(
                &self.entry.name,
                staging.tree_mut()?,
                store,
                options,
                Some((
                    self,
                    BundleReconcile {
                        prior_tree: Some(tree),
                        scopes: Some(ScopeSelection {
                            entering: Some(&scratch.entering),
                            ..selection
                        }),
                        ..reconcile
                    },
                )),
            )?;
            staging.root = candidate.root;
            if candidate.scopes.len() != 1
                || !candidate.scopes[0]
                    .keyed
                    .as_ref()
                    .is_some_and(|k| k.flat && k.rows.len() == scratch.entering.len())
                || candidate.has_container_readers()
                || !candidate.decorator_sites.is_empty()
                || !candidate.portal_sites.is_empty()
                || !candidate.port_schedule.is_empty()
                || !candidate.event_sites.is_empty() && !self.has_event_handlers()
            {
                return Ok(None);
            }
            if self.nodes.live_len() - removed.len() + candidate.nodes.len() > MAX_MOUNT_NODES
                || self.instances.live_len() - scratch.leaving.len() + scratch.entering.len()
                    > MAX_MOUNT_NODES
            {
                return Err(rom::QUOTA.into());
            }
            // Compact through normal reconciliation if different loops have
            // traded enough capacity to exhaust the bounded ordinal space.
            if self.nodes.len() + candidate.nodes.len()
                > MAX_MOUNT_NODES + removed.len() + live.vacant_nodes.len()
                || self.instances.len() + scratch.entering.len()
                    > MAX_MOUNT_NODES + scratch.leaving.len() + live.vacant_frames.len()
            {
                return Ok(None);
            }
            Some((candidate, staging))
        };
        Ok(Some(Box::new(PreparedReload {
            payload: ReloadPayload::KeyedLoops(KeyedLoopPlan {
                scope,
                generation: self.structure_generation,
                items,
                scratch: Box::new(std::mem::take(scratch)),
                first,
                context: if additions.is_some() {
                    selection.frames.to_vec()
                } else {
                    Vec::new()
                },
                additions,
            }),
            plan: Default::default(),
            events: None,
            anchors: Default::default(),
        })))
    }
}

impl MountedBundle {
    fn patch_row(&mut self, frame: usize, slots: [Option<u16>; 2], item: &UiValue, ordinal: usize) {
        for (slot, value) in slots.into_iter().zip([item, &UiValue::I64(ordinal as i64)]) {
            let Some(slot) = slot else { continue };
            let sample = self.instances[frame].parameters.entry(slot).or_default();
            if sample != value {
                sample.clone_from(value);
                if let Some(dirty) = &mut self.invalidation {
                    dirty.parameter_changed(frame, slot);
                }
                self.refresh_event_value(Some(frame), OP_LOAD_PARAM, slot);
            }
        }
    }

    fn start_row_exit(&mut self, tree: &mut UiTree, root: usize) -> bool {
        use super::commit::{ExitingNode, ProjectionOwnership, RowExit};
        let id = self.nodes[root].node;
        if self.nodes[root].visible && tree.bounds(id).is_some() {
            let mut branch = SmallVec::<[_; 8]>::from_slice(&[id]);
            let mut cursor = 0;
            while let Some(&node) = branch.get(cursor) {
                branch.extend_from_slice(tree.children(node));
                cursor += 1;
            }
            let participants: Vec<_> = branch
                .iter()
                .copied()
                .filter(|&node| {
                    tree.is_painted(node)
                        && !tree.is_exiting_snapshot(node)
                        && tree.can_retain_exit(node)
                })
                .collect();
            if !participants.is_empty() {
                let mut exit = RowExit {
                    root: id,
                    identity: self.nodes[root].identity,
                    nodes: Vec::new(),
                    participants,
                    motion: Default::default(),
                };
                for node in branch {
                    if let Some(i) = self.node_index(node) {
                        let old = &mut self.nodes[i];
                        exit.nodes.push(ExitingNode {
                            identity: old.identity,
                            node,
                            owned_scope: old.theme_scope,
                            projection: ProjectionOwnership::capture(old),
                        });
                        if let Some(motion) = old.motion.take() {
                            exit.motion.insert(node, motion);
                        }
                    }
                }
                if exit.start(tree, false) {
                    self.row_exits.push(exit);
                    return true;
                }
            }
        }
        false
    }
}

struct RowInsertion {
    candidate: Box<MountedBundle>,
    staging: scoped::Staging,
    frames: Vec<usize>,
    nodes: Vec<usize>,
    rows: Vec<Row>,
    events: super::super::events::RowEvents,
    prefix: usize,
}

impl MountedBundle {
    // Predict the free lists in pop order, including slots this edit will vacate.
    // Link handlers against the still-dense candidate before retiring any live routes.
    fn prepare_row_insertion(
        &self,
        tree: &UiTree,
        live: &RetainedKeyedLoop,
        scratch: &KeyedLoopScratch,
        mut frames: Vec<usize>,
        (mut candidate, staging): (Box<Self>, scoped::Staging),
    ) -> Result<RowInsertion, BundleError> {
        let rows = candidate.scopes[0].keyed.take().ok_or(rom::INVALID)?.rows;
        let prefix = frames.len();
        if rows.len() != scratch.entering.len()
            || candidate.instances.len() != prefix + rows.len()
            || !candidate.event_sites.is_empty() && !self.has_event_handlers()
        {
            return Err(rom::INVALID.into());
        }
        let leaving = scratch.leaving.iter().rev().map(|&old| &live.rows[old]);
        frames.extend(
            self.instances.upcoming(
                leaving
                    .clone()
                    .map(|row| row.frame)
                    .chain(live.vacant_frames.iter().rev().copied()),
                rows.len(),
            ),
        );
        let nodes = self.nodes.upcoming(
            leaving
                .flat_map(|row| row.nodes.iter().copied())
                .chain(live.vacant_nodes.iter().rev().copied()),
            candidate.nodes.len(),
        );
        let edits: Vec<_> = candidate
            .nodes
            .iter()
            .map(|node| (None, node.parent))
            .collect();
        tree.check_mount_reparenting(live.parent, &edits, |_| false)
            .map_err(tree_error)?;
        let parent = self.node_index(live.parent);
        for (i, node) in candidate.nodes.indexed() {
            if staging.kind(node.node).is_none()
                || node
                    .parent
                    .map(|p| nodes[p])
                    .or(parent)
                    .is_some_and(|p| p >= nodes[i])
            {
                return Err(rom::INVALID.into());
            }
        }
        let events = candidate.prepare_row_events(&nodes, &frames)?;
        Ok(RowInsertion {
            candidate,
            staging,
            frames,
            nodes,
            rows,
            events,
            prefix,
        })
    }

    #[inline(never)]
    fn insert_rows(
        &mut self,
        insertion: RowInsertion,
        live: &mut RetainedKeyedLoop,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<Vec<Row>, BundleError> {
        let RowInsertion {
            mut candidate,
            staging,
            frames,
            nodes,
            mut rows,
            events,
            prefix,
        } = insertion;
        let parent = self.node_index(live.parent);
        self.extend_structural_theme_schemas(candidate.structural_theme_schemas);
        let mut ids = FxHashMap::default();
        for (index, mut node) in candidate.nodes.into_iter().enumerate() {
            let staged = node.node;
            scoped::set_node_indices(&mut node, |i| frames[i], |i| nodes[i]);
            node.parent = node.parent.or(parent);
            node.theme_parent = node.theme_parent.or(parent);
            let parent = node.parent.map_or(self.root, |i| self.nodes[i].node);
            node.node = node.defaults.admit_node(
                tree,
                None,
                &node.defaults.kind,
                Some(parent),
                staging.key(staged),
            )?;
            if staging.is_item_group(staged) {
                tree.set_item_group(node.node, true);
            }
            self.control_changes
                .structure
                .record_parent(node.node, None, Some(parent));
            self.record_control_node(node.node, nodes[index], false);
            ids.insert(staged, node.node);
            let slot = nodes[index];
            debug_assert!(node.parent.is_none_or(|p| p < slot));
            let slot = self.nodes.insert(&mut live.vacant_nodes, node);
            debug_assert_eq!(slot, nodes[index]);
        }
        super::remap_handles(
            candidate.instances.iter_mut(),
            &ids,
            super::MissingHandle::Remove,
        )?;
        for (index, mut instance) in candidate.instances.into_iter().enumerate().skip(prefix) {
            instance.rebase_indices(|i| frames[i], |i| Some(nodes[i]));
            instance.theme_parent = instance.theme_parent.or(parent);
            let slot = self.instances.insert(&mut live.vacant_frames, instance);
            debug_assert_eq!(slot, frames[index]);
        }
        for row in &mut rows {
            row.frame = frames[row.frame];
            for node in row.nodes.iter_mut().chain(&mut row.roots) {
                *node = nodes[*node];
            }
        }
        MountCommitPipeline::structure(self, tree, nodes.iter().copied());
        self.add_row_events(events, tree, store)?;
        let mut sites = std::mem::take(&mut self.presentation_sites);
        sites.add_nodes(self, nodes.iter().copied());
        self.presentation_sites = sites;
        let mut dirty = self.invalidation.take().ok_or(rom::INVALID)?;
        dirty.link_nodes(self, tree, store, &nodes);
        self.invalidation = Some(dirty);
        Ok(rows)
    }

    #[inline(never)]
    pub(super) fn commit_keyed(
        &mut self,
        plan: KeyedLoopPlan,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        let KeyedLoopPlan {
            scope,
            generation,
            items,
            mut scratch,
            first,
            context,
            additions,
        } = plan;
        let live = self
            .scopes
            .get(scope)
            .and_then(|anchor| anchor.keyed.as_deref())
            .ok_or(rom::INVALID)?;
        // The plan partitions the original contiguous range into retained and
        // leaving rows. A generation and sibling check preserves that permutation
        // proof across the gap between preparation and publication.
        self.check_owner(tree, store)?;
        if generation != self.structure_generation
            || !self.event_sites.is_empty() && !self.has_event_handlers()
            || self.invalidation.is_none()
            || tree.kind(live.parent).is_none()
            || tree.children(live.parent) != scratch.before
            || !self.row_exits.is_empty()
            || !self.exit_removals.is_empty()
            || self.scopes[scope].parent != self.node_index(live.parent)
        {
            return Err(rom::INVALID.into());
        }
        let insertion = additions
            .map(|additions| self.prepare_row_insertion(tree, live, &scratch, context, additions))
            .transpose()?;
        let end = first + live.rows.iter().map(|r| r.roots.len()).sum::<usize>();
        let mut live = self.scopes[scope].keyed.take().ok_or(rom::INVALID)?;
        // Restore the anchor before propagating any failure, including a
        // defensive error from the tree after admission.
        let result = (|| -> Result<(), BundleError> {
            live.first = first;
            MountCommitPipeline::begin(self, tree, store);
            if !scratch.leaving.is_empty() {
                let removed = &scratch.removed;
                let mut dirty = self.invalidation.take().ok_or(rom::INVALID)?;
                dirty.unlink_nodes(self, tree, removed);
                self.invalidation = Some(dirty);
                let mut sites = std::mem::take(&mut self.presentation_sites);
                sites.remove_nodes(self, removed);
                self.presentation_sites = sites;
                self.remove_row_events(removed, tree, store);
                self.control_changes
                    .structure
                    .reserve_parent_changes(removed.len());
                scratch.retiring.clear();
                scratch.retiring.reserve(scratch.leaving.len());
                for &old in &scratch.leaving {
                    let row = &live.rows[old];
                    for &index in &row.nodes {
                        let id = self.nodes[index].node;
                        self.control_changes
                            .structure
                            .record_parent(id, tree.parent(id), None);
                    }
                    // A descendant may own the exit even if the root has no motion.
                    let motion = row.nodes.iter().any(|&i| {
                        let node = &self.nodes[i];
                        node.features.has(Features::MOTION) || node.motion.is_some()
                    });
                    for &index in &row.roots {
                        if !motion || !self.start_row_exit(tree, index) {
                            scratch.retiring.push(self.nodes[index].node);
                        }
                    }
                }
                tree.remove_child_subtrees(live.parent, &scratch.retiring)
                    .map_err(tree_error)?;
                for &old in &scratch.leaving {
                    let row = &live.rows[old];
                    let ids: SmallVec<[_; 8]> =
                        row.nodes.iter().map(|&i| self.nodes[i].node).collect();
                    self.remove_node_tables(ids.iter().copied(), tree);
                    for &index in row.nodes.iter().rev() {
                        self.remove_scoped_control(self.nodes[index].node, false);
                        self.nodes.remove(&mut live.vacant_nodes, index);
                    }
                    self.instances.remove(&mut live.vacant_frames, row.frame);
                }
            }
            let mut added = insertion
                .map(|insert| self.insert_rows(insert, &mut live, tree, store))
                .transpose()?
                .unwrap_or_default()
                .into_iter();
            scratch
                .after
                .extend_from_slice(&scratch.before[..live.first]);
            for (ordinal, old) in scratch.prior.iter().enumerate() {
                let row = if let Some(old) = *old {
                    let row = std::mem::take(&mut live.rows[old]);
                    self.patch_row(row.frame, live.slots, &items[ordinal], ordinal);
                    row
                } else {
                    added.next().ok_or(rom::INVALID)?
                };
                scratch
                    .after
                    .extend(row.roots.iter().map(|&i| self.nodes[i].node));
                scratch.rows.push(row);
            }
            scratch.after.extend_from_slice(&scratch.before[end..]);
            scratch.after.extend(
                self.row_exits
                    .iter()
                    .filter(|e| tree.parent(e.root) == Some(live.parent))
                    .map(|e| e.root),
            );
            if scratch.before != scratch.after {
                tree.reorder_children(live.parent, &scratch.after)
                    .map_err(tree_error)?;
                self.record_loop_reorder(live.parent, &scratch.before, &scratch.after);
            }
            std::mem::swap(&mut live.rows, &mut scratch.rows);
            scratch.rows.clear();
            let key_read = self.scopes[scope].expansion.loops.start + 1;
            if key_read < self.scopes[scope].expansion.loops.end {
                self.loop_dags[key_read].instance =
                    live.rows.first().map_or(live.outer, |row| row.frame);
            }
            Ok(())
        })();
        self.scopes[scope].keyed = Some(live);
        result?;
        self.sparse_scopes |= !scratch.leaving.is_empty()
            || !scratch.entering.is_empty()
            || scratch
                .prior
                .iter()
                .enumerate()
                .any(|(i, old)| *old != Some(i));
        *self
            .keyed_scratch
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = *scratch;
        self.structure_generation = self.structure_generation.wrapping_add(1);
        let dirty = self.invalidation.as_ref().ok_or(rom::INVALID)?;
        dirty.accept_loop_changes(self, scope);
        self.flush_projection(tree, store)?;
        MountCommitPipeline::finish(self, tree, store);
        Ok(())
    }
}
