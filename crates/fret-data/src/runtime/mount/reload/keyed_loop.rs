//! Same-image loop reconciliation. The prepared delta owns scratch until publication.
//! Retained frame parameters are the authoritative item and index samples.
use super::super::{
    build::{SiteIdentity, site_identity},
    dirty::Features,
    resources, scroll_queries, style,
    style::PropKey,
};
use super::recycle::RecycleMode;
use super::*;
use fret_loader::schema::BuiltinProp;
use fret_loader::{OP_LOAD_PARAM, blake3_64};
use rustc_hash::FxHashMap;
use std::ops::Range;

type Key = (u64, u32);
#[derive(Clone, Default)]
struct Row {
    key: Key,
    frames: SmallVec<[usize; 2]>,
    nodes: SmallVec<[usize; 8]>,
    roots: SmallVec<[usize; 1]>,
}

#[derive(Clone)]
pub(in crate::runtime::mount) struct RetainedKeyedLoop {
    outer: usize,
    parent: NodeId,
    identity: SiteIdentity,
    first: usize,
    dags: [u32; 2],
    slots: [Option<u16>; 2],
    max: u64,
    rows: Vec<Row>,
    // A validated display preorder survives membership changes, including zero rows.
    shape: Option<Arc<display::Shape>>,
    deferred: Option<Box<display::DeferredRows>>,
    vacant_nodes: Vec<usize>,
    vacant_frames: Vec<usize>,
    flat: bool,
    node_keys: bool,
    rebuild_routes: bool,
}

impl RetainedKeyedLoop {
    pub(in crate::runtime::mount) fn new(
        outer: usize,
        parent: NodeId,
        identity: SiteIdentity,
        first: usize,
        dags: [u32; 2],
        slots: [Option<u16>; 2],
        max: u64,
    ) -> Self {
        Self {
            outer,
            parent,
            identity,
            first,
            dags,
            slots,
            max,
            rows: Vec::new(),
            shape: None,
            deferred: None,
            vacant_nodes: Vec::new(),
            vacant_frames: Vec::new(),
            flat: true,
            node_keys: false,
            rebuild_routes: false,
        }
    }
    pub(in crate::runtime::mount) fn rebase(
        &mut self,
        frames: impl Fn(usize) -> usize,
        nodes: impl Fn(usize) -> usize,
    ) {
        self.outer = frames(self.outer);
        // Scoped publication only rebases freshly built rows. Shape offsets
        // are relative to their row, including all lexical ancestor depths.
        for row in &mut self.rows {
            for frame in &mut row.frames {
                *frame = frames(*frame);
            }
            for i in row.nodes.iter_mut().chain(&mut row.roots) {
                *i = nodes(*i);
            }
        }
    }
    pub(super) fn release_slots(&mut self, free: &mut super::super::build::Members) {
        free.nodes.append(&mut self.vacant_nodes);
        free.frames.append(&mut self.vacant_frames);
    }
    pub(super) fn set_parent(&mut self, parent: NodeId) {
        if self.parent != parent {
            self.shape = None;
            self.parent = parent;
        }
    }
    pub(super) fn roots(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().flat_map(|row| row.roots.iter().copied())
    }

    pub(super) fn reanchor(
        &mut self,
        parent: NodeId,
        children: &[NodeId],
        nodes: &super::super::Slots<super::super::Retained>,
        anchor: usize,
        owner: Option<usize>,
    ) {
        self.set_parent(parent);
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
        // The row event patcher installs handlers but cannot allocate or
        // transfer private state paths. Those require scoped event admission.
        self.flat &= frames.clone().skip(1).all(|i| {
            let instance = &mount.bundle.instances[i];
            instance.values.is_empty() && instance.channels.is_empty()
        });
        row.frames.extend(frames);
        row.nodes.reserve_exact(nodes.len());
        for i in nodes {
            let node = &mount.bundle.nodes[i];
            if node.parent == parent {
                row.roots.push(i);
            }
            row.nodes.push(i);
            // Linked local display declarations have no node keys, scroll
            // reads or media. Instance-level attachment checks still apply.
            if node.initial.is_some()
                && node.plain_display()
                && !mount
                    .bundle
                    .lifecycle
                    .structure
                    .caller_styles
                    .contains_key(&i)
            {
                continue;
            }
            self.node_keys |= node.props().iter().any(|prop| {
                prop.binding.key == PropKey::Builtin(BuiltinProp::Key)
                    || mount.bundle.program.string(prop.binding.name) == Some("key")
            });
            let no_scroll = |dag| scroll_queries::fields(&mount.bundle.program, dag) == 0;
            self.flat &= !self.node_keys
                && !node.host_container
                && !scoped::needs_full_projection(node)
                && !node.captures_control_properties()
                && node.gates.iter().all(|gate| no_scroll(gate.dag))
                && node.props().iter().all(|prop| {
                    let binding = prop.binding;
                    !matches!(
                        mount.bundle.program.string(binding.name),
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
                && !node
                    .features
                    .has(Features::PORTAL | Features::FOCUS_REQUEST | Features::FOCUS_POLICY)
                && !resources::is_texture_primitive(&node.tag)
                && !matches!(node.tag.as_str(), "spacer" | "icon")
                && !mount
                    .bundle
                    .lifecycle
                    .structure
                    .caller_styles
                    .contains_key(&i);
        }
    }
}

#[derive(Default)]
pub(in crate::runtime::mount) struct KeyedLoopScratch {
    recycled: Vec<RowReuse>,
    identities: Vec<(usize, SiteIdentity)>,
    frame_identities: Vec<SiteIdentity>,
    row_keys: Vec<Option<u64>>,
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

impl super::super::ScratchBuffer for KeyedLoopScratch {
    fn clear_on_return(&mut self) {
        self.rows.clear();
        self.recycled.clear();
        self.identities.clear();
        self.frame_identities.clear();
        self.row_keys.clear();
    }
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
        self.leaving.sort_unstable_by_key(|&i| rows[i].frames[0]);
    }
}

pub(super) struct KeyedLoopPlan {
    scope: usize,
    generation: u64,
    image: crate::runtime::bundle::BundleImage,
    items: Arc<[UiValue]>,
    scratch: super::super::ScratchLease<KeyedLoopScratch>,
    first: usize,
    insertion: Option<Box<Insertion>>,
    shape: Option<Arc<display::Shape>>,
}
struct RowReuse {
    old: usize,
    ordinal: usize,
    frames: Range<usize>,
    nodes: Range<usize>,
}

fn row_identity(scope: SiteIdentity, (key, duplicate): Key) -> SiteIdentity {
    super::super::build::row_identity(scope, key, duplicate)
}

impl KeyedLoopPlan {
    #[cfg(all(test, feature = "source"))]
    pub(super) fn reuses_shape(&self, mount: &MountedBundle) -> bool {
        let live = mount.bundle.scopes[self.scope].keyed.as_ref().unwrap();
        self.shape
            .as_ref()
            .zip(live.shape.as_ref())
            .is_some_and(|(next, prior)| Arc::ptr_eq(next, prior))
    }

    #[cfg(all(test, feature = "source"))]
    pub(super) fn staged_nodes(&self) -> usize {
        self.insertion
            .as_ref()
            .map_or(0, |insert| match insert.as_ref() {
                Insertion::Staged(insert) => insert.image.nodes.len(),
                Insertion::Display(_) => 0,
            })
    }

    pub(super) fn recycled_nodes(&self) -> impl Iterator<Item = usize> + '_ {
        self.scratch
            .buffer
            .iter()
            .flat_map(|s| s.identities.iter().map(|&(i, _)| i))
    }

    pub(super) fn removes(&self, index: usize) -> bool {
        self.scratch
            .buffer
            .as_ref()
            .is_some_and(|scratch| scratch.removed.binary_search(&index).is_ok())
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
    fn sample_row_keys(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        live: &RetainedKeyedLoop,
        parent: Option<usize>,
        items: &[UiValue],
        scratch: &mut KeyedLoopScratch,
    ) -> bool {
        let key = live.dags[1];
        let Some(dag) = self.bundle.program.dag(key) else {
            return false;
        };
        let [item_slot, index_slot] = live.slots;
        scratch.keys.clear();
        scratch.counts.clear();
        let direct = dag.ops.len() == 8
            && dag
                .sources()
                .any(|s| s.opcode == OP_LOAD_PARAM && Some(s.a) == item_slot);
        let mut proven_keys = true;
        for (i, item) in items.iter().enumerate() {
            let mut row_key = None;
            let hash = if direct {
                if let UiValue::U64(value) = item {
                    row_key = Some(*value);
                }
                proven_keys &= matches!(item, UiValue::Str(_) | UiValue::I64(_) | UiValue::U64(_));
                key_hash(item, i)
            } else {
                let mut params = SmallVec::<[_; 2]>::new();
                if let Some(slot) = item_slot {
                    params.push((slot, item.clone()));
                }
                if let Some(slot) = index_slot {
                    params.push((slot, UiValue::I64(i as i64)));
                }
                let input = style::Inputs::app(self, store, Some(live.outer), parent, Some(tree))
                    .with_loop_params(&params);
                let value =
                    style::owned_dag(&self.bundle.program, key, &input, tree).unwrap_or_default();
                if let UiValue::U64(value) = value {
                    row_key = Some(value);
                }
                proven_keys &= matches!(value, UiValue::Str(_) | UiValue::I64(_) | UiValue::U64(_));
                key_hash(&value, i)
            };
            scratch.row_keys.push(row_key);
            let duplicate = scratch.counts.entry(hash).or_default();
            // Duplicate ordinals belong to the general reconciliation path.
            proven_keys &= *duplicate == 0;
            scratch.keys.push((hash, *duplicate));
            *duplicate += 1;
        }
        proven_keys
    }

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
        let anchor = &self.bundle.scopes[scope];
        let Some(live) = anchor.keyed.as_deref() else {
            return Ok(None);
        };
        let parent = anchor
            .parent
            .map_or(self.bundle.root, |id| self.bundle.nodes[id].node);
        // Scoped admission already proved all adapter revisions current. A
        // virtual row owns fixed frame and node ranges, including descendants.
        let overlaps_window = !self.bundle.virtual_windows.is_empty()
            && (std::iter::successors(anchor.parent, |&i| self.bundle.nodes[i].parent)
                .any(|i| self.bundle.virtual_row_roots.contains_key(&i))
                || self
                    .bundle
                    .virtual_windows
                    .values()
                    .flatten()
                    .any(|window| {
                        window.parent == anchor.parent
                            || window
                                .parent
                                .is_some_and(|i| self.scope_members(scope).nodes.contains(&i))
                    }));
        if live.parent != parent
            || overlaps_window
            || self.bundle.sandbox.is_some()
            || !self.bundle.dormant_children.is_empty()
            || !self.bundle.choreography.is_empty()
            || !self.scratch.row_exits.is_empty()
            || !self.scratch.exit_removals.is_empty()
            || self.host.environment != options.environment
            || live.node_keys
            || self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_none_or(|dirty| dirty.has_pending_nested_structure(self, scope))
        {
            return Ok(None);
        }
        let [source, key] = live.dags;
        let [item_slot, index_slot] = live.slots;
        let Some(dag) = self.bundle.program.dag(key) else {
            return Ok(None);
        };
        // A computed list can depend on values awaiting the staged value pass.
        if [source, key].into_iter().any(|root| {
            self.bundle
                .rom
                .reads_keyed_table(&self.bundle.program, root)
                || self.bundle.rom.contains_opcode(
                    &self.bundle.program,
                    root,
                    fret_loader::OP_LOAD_PSEUDO_STATE,
                )
        }) || !self.bundle.program.dag(source).is_some_and(|dag| {
            dag.sources()
                .all(|s| s.opcode == fret_loader::OP_LOAD_EXTERN)
        }) || dag
            .sources()
            .any(|s| s.opcode != OP_LOAD_PARAM || !live.slots.contains(&Some(s.a)))
        {
            return Ok(None);
        }
        let input = style::Inputs::app(self, store, Some(live.outer), anchor.parent, Some(tree));
        let Some(items) = style::loop_items(&self.bundle.program, source, input, tree, |count| {
            MountLimitResource::check_bounded(count, live.max)?;
            MountLimitResource::Frames.check(count, self.max_mount_nodes())
        })?
        else {
            return Ok(None);
        };
        let mut lease = self.scratch.keyed.checkout();
        let scratch = lease.buffer.as_deref_mut().ok_or(rom::INVALID)?;
        scratch.before.clear();
        scratch.after.clear();
        let proven_keys = self.sample_row_keys(tree, store, live, anchor.parent, &items, scratch);
        scratch.match_rows(&live.rows);
        let membership = !scratch.entering.is_empty() || !scratch.leaving.is_empty();
        let nested = !anchor.members.scopes.is_empty();
        let markers = &self.bundle.boundaries[&anchor.parent];
        let Some(pos) = markers.iter().position(|m| m.scope == scope) else {
            return Ok(None);
        };
        // A permutation that would move nested empty anchors between rows needs
        // the complete lexical expansion of this loop.
        if markers[pos + 1].scope != scope || membership && markers.len() > 2 {
            return Ok(None);
        }
        if membership
            && (!live.flat
                || nested
                || self.bundle.lifecycle.queries.has_subscribers()
                    && scratch.leaving.iter().any(|&old| {
                        live.rows[old].nodes.iter().any(|&node| {
                            self.bundle
                                .lifecycle
                                .queries
                                .hosts(node)
                                .iter()
                                .any(Option::is_some)
                        })
                    })
                || self.nearest_theme_index(anchor.parent).is_some())
        {
            return Ok(None);
        }
        if nested || !live.flat {
            for (i, old) in scratch.prior.iter().enumerate() {
                let Some(old) = *old else { return Ok(None) };
                let frame = &self.bundle.instances[live.rows[old].frames[0]];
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
            children
                .iter()
                .enumerate()
                .filter(|(_, id)| self.node_index(**id).is_some())
                .nth(markers[pos].offset)
                .map_or(children.len(), |(i, _)| i)
        } else {
            let Some(id) = live.roots().next() else {
                return Ok(None);
            };
            let id = self.bundle.nodes[id].node;
            if children.get(live.first) == Some(&id) {
                live.first
            } else if let Some(found) = children.iter().position(|&child| child == id) {
                found
            } else {
                return Ok(None);
            }
        };
        let mut end = first;
        for row in &live.rows {
            for &id in &row.roots {
                if children.get(end) != Some(&self.bundle.nodes[id].node) {
                    return Ok(None);
                }
                end += 1;
            }
        }
        if end > children.len() {
            return Ok(None);
        }
        let paired_shape = if !live.rebuild_routes
            && !scratch.entering.is_empty()
            && !scratch.leaving.is_empty()
            && self.host.mods.is_empty()
        {
            self.pair_rows(tree, scope, live, scratch)?
        } else {
            None
        };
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
            tree.children(self.bundle.nodes[index].node)
                .iter()
                .any(|&child| self.node_index(child).is_none())
        }) {
            return Ok(None);
        }
        let insertion = if scratch.entering.is_empty() {
            None
        } else if proven_keys
            && let Some(display) = self.prepare_display_rows(tree, scope, live, scratch)?
        {
            Some(Box::new(Insertion::Display(display)))
        } else {
            let Some(mut staging) = self
                .scratch
                .scoped_tree
                .as_ref()
                .map(scoped::Staging::borrow)
            else {
                return Ok(None);
            };
            MountCommitPipeline::stage_for_root(tree, store, self.bundle.root, staging.tree_mut()?);
            let super::super::ScopedCandidate::Ready(candidate) =
                self.bundle.program.mount_scoped_candidate(
                    &self.host.inputs.entry.name,
                    staging.tree_mut()?,
                    store,
                    options,
                    (
                        self,
                        BundleReconcile {
                            prior_tree: Some(tree),
                            scopes: Some(ScopeSelection {
                                entering: Some(&scratch.entering),
                                ..selection
                            }),
                            ..reconcile
                        },
                    ),
                )?
            else {
                return Ok(None);
            };
            staging.root = candidate.bundle.root;
            if candidate.bundle.scopes.len() != 1
                || !candidate.bundle.scopes[0]
                    .keyed
                    .as_ref()
                    .is_some_and(|k| k.flat && k.rows.len() == scratch.entering.len())
                || !candidate.isolated_candidate()
                || self.scope_changes_external_links(selection, &candidate)
                || candidate.has_container_readers()
                || !candidate.bundle.lifecycle.events.event_sites.is_empty()
                    && !self.has_event_handlers()
            {
                return Ok(None);
            }
            if !self.check_row_capacity(
                live,
                scratch,
                candidate.bundle.nodes.len(),
                candidate.bundle.instances.len() - selection.frames.len(),
            )? {
                return Ok(None);
            }
            Some(Box::new(Insertion::Staged(self.prepare_row_insertion(
                tree,
                live,
                scratch,
                selection.frames.to_vec(),
                (candidate, staging),
            )?)))
        };
        // Capture the last live row before retirement. Staged rows have not
        // proved that they share the cached display preorder.
        let shape = match insertion.as_deref() {
            Some(Insertion::Staged(_)) => None,
            Some(Insertion::Display(rows)) => Some(Arc::clone(&rows.template)),
            None if items.is_empty() && !live.rows.is_empty() => {
                self.retiring_display_shape(tree, scope, live)
            }
            None => paired_shape.or_else(|| live.shape.clone()),
        };
        Ok(Some(Box::new(PreparedReload {
            payload: ReloadPayload::KeyedLoops(KeyedLoopPlan {
                scope,
                generation: self.bundle.structure_generation,
                image: self.bundle.program.image_ref(),
                items,
                scratch: lease,
                first,
                insertion,
                shape,
            }),
            plan: Default::default(),
            events: None,
            anchors: Default::default(),
        })))
    }
}

impl MountedBundle {
    fn check_row_capacity(
        &self,
        live: &RetainedKeyedLoop,
        scratch: &KeyedLoopScratch,
        count: usize,
        entering_frames: usize,
    ) -> Result<bool, BundleError> {
        let leaving_frames: usize = scratch
            .leaving
            .iter()
            .map(|&i| live.rows[i].frames.len())
            .sum();
        let limit = self.max_mount_nodes();
        MountLimitResource::Nodes.check(
            (self.bundle.nodes.live_len() - scratch.removed.len()).saturating_add(count),
            limit,
        )?;
        MountLimitResource::Frames.check(
            self.bundle.instances.live_len() - leaving_frames + entering_frames,
            limit,
        )?;
        // Compact through normal reconciliation if different loops have
        // traded enough capacity to exhaust the bounded ordinal space.
        Ok(self.bundle.nodes.len() + count
            <= limit + scratch.removed.len() + live.vacant_nodes.len()
            && self.bundle.instances.len() + entering_frames
                <= limit + leaving_frames + live.vacant_frames.len())
    }

    fn keyed_template(&self, live: &RetainedKeyedLoop) -> Option<SiteIdentity> {
        let row = live.rows.first()?;
        let instance = &self.bundle.instances[*row.frames.first()?];
        (!instance.loop_inputs?.duplicate_group
            && row_identity(live.identity, row.key) == instance.identity)
            .then_some(live.identity)
    }

    fn can_recycle_keyed(&self, tree: &UiTree, row: &Row, parent: NodeId) -> bool {
        let frame = &self.bundle.instances[row.frames[0]];
        !row.roots.is_empty()
            && row
                .frames
                .iter()
                .skip(1)
                .all(|&i| self.display_component(i))
            && RecycleMode::KeyedSwap.accepts_frame(frame)
            && row.nodes.iter().all(|&index| {
                let node = &self.bundle.nodes[index];
                let id = node.node;
                row.frames.contains(&node.instance)
                    && RecycleMode::KeyedSwap.accepts_node(tree, node)
                    && tree.parent(id)
                        == Some(if row.roots.contains(&index) {
                            parent
                        } else {
                            node.parent
                                .map_or(self.bundle.root, |i| self.bundle.nodes[i].node)
                        })
                    && tree.children(id).iter().all(|&child| {
                        self.node_index(child)
                            .is_some_and(|i| row.frames.contains(&self.bundle.nodes[i].instance))
                    })
            })
    }

    fn pair_rows(
        &self,
        tree: &UiTree,
        scope: usize,
        live: &RetainedKeyedLoop,
        scratch: &mut KeyedLoopScratch,
    ) -> Result<Option<Arc<display::Shape>>, BundleError> {
        let Some(template) = self.keyed_template(live) else {
            return Ok(None);
        };
        let example = &live.rows[0];
        let shape = if example.frames.len() > 1 {
            let Some(shape) = self.display_template(tree, scope, example) else {
                return Ok(None);
            };
            Some(shape)
        } else {
            None
        };
        let mut remaining = 0;
        for i in 0..scratch.leaving.len() {
            let old = scratch.leaving[i];
            let row = &live.rows[old];
            let instance = &self.bundle.instances[row.frames[0]];
            if let Some(&(ordinal, _)) = scratch.entering.get(scratch.recycled.len())
                && row.frames.len() == example.frames.len()
                && self.can_recycle_keyed(tree, row, live.parent)
                && row_identity(template, row.key) == instance.identity
            {
                let root = row_identity(template, scratch.keys[ordinal]);
                let first = scratch.frame_identities.len();
                let start = scratch.identities.len();
                scratch.frame_identities.push(root);
                if let Some(shape) = &shape {
                    for call in &shape.calls {
                        let parent = scratch.frame_identities[first + call.caller];
                        let owner = &self.bundle.rom.owners
                            [&self.bundle.instances[row.frames[call.caller]].owner];
                        scratch.frame_identities.push(site_identity(
                            &self.bundle.program,
                            parent,
                            owner,
                            call.record,
                        )?);
                    }
                }
                for &index in &row.nodes {
                    let node = &self.bundle.nodes[index];
                    let Some(frame) = row.frames.iter().position(|&i| i == node.instance) else {
                        break;
                    };
                    let Some(&identity) = scratch.frame_identities.get(first + frame) else {
                        break;
                    };
                    let instance = &self.bundle.instances[node.instance];
                    let owner = &self.bundle.rom.owners[&instance.owner];
                    let site = node.record as usize;
                    if site_identity(&self.bundle.program, instance.identity, owner, site)?
                        != node.identity
                    {
                        break;
                    }
                    scratch.identities.push((
                        index,
                        site_identity(&self.bundle.program, identity, owner, site)?,
                    ));
                }
                if scratch.identities.len() == start + row.nodes.len() {
                    scratch.prior[ordinal] = Some(old);
                    scratch.recycled.push(RowReuse {
                        old,
                        ordinal,
                        frames: first..scratch.frame_identities.len(),
                        nodes: start..scratch.identities.len(),
                    });
                    continue;
                }
                scratch.frame_identities.truncate(first);
                scratch.identities.truncate(start);
            }
            scratch.leaving[remaining] = old;
            remaining += 1;
        }
        scratch.leaving.truncate(remaining);
        scratch.entering.drain(..scratch.recycled.len());
        Ok(shape)
    }

    fn patch_row(&mut self, frame: usize, slots: [Option<u16>; 2], item: &UiValue, ordinal: usize) {
        for (slot, value) in slots.into_iter().zip([item, &UiValue::I64(ordinal as i64)]) {
            let Some(slot) = slot else { continue };
            let sample = self.bundle.instances[frame]
                .parameters
                .entry(slot)
                .or_default();
            if sample != value {
                sample.clone_from(value);
                if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
                    dirty.parameter_changed(frame, slot);
                }
                self.queue_event_value((Some(frame), OP_LOAD_PARAM, slot));
            }
        }
    }

    fn start_row_exit(&mut self, tree: &mut UiTree, root: usize) -> bool {
        use super::commit::{ExitingNode, ProjectionOwnership, RowExit};
        let id = self.bundle.nodes[root].node;
        if self.bundle.nodes[root].visible && tree.bounds(id).is_some() {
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
                    identity: self.bundle.nodes[root].identity,
                    nodes: Vec::new(),
                    participants,
                    motion: Default::default(),
                };
                for node in branch {
                    if let Some(i) = self.node_index(node) {
                        let old = &mut self.bundle.nodes[i];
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
                    self.scratch.row_exits.push(exit);
                    return true;
                }
            }
        }
        false
    }
}

mod display;

enum Insertion {
    Staged(RowInsertion),
    Display(display::DisplayRows),
}

struct RowInsertion {
    image: Box<super::super::MountedImage>,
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
        let rows = candidate.bundle.scopes[0]
            .keyed
            .take()
            .ok_or(rom::INVALID)?
            .rows;
        let prefix = frames.len();
        let frame_count: usize = rows.iter().map(|row| row.frames.len()).sum();
        if rows.len() != scratch.entering.len()
            || candidate.bundle.instances.len() != prefix + frame_count
            || !candidate.bundle.lifecycle.events.event_sites.is_empty()
                && !self.has_event_handlers()
        {
            return Err(rom::INVALID.into());
        }
        let leaving = scratch.leaving.iter().rev().map(|&old| &live.rows[old]);
        frames.extend(
            self.bundle.instances.upcoming(
                leaving
                    .clone()
                    .flat_map(|row| row.frames.iter().copied())
                    .chain(live.vacant_frames.iter().rev().copied()),
                frame_count,
            ),
        );
        let nodes = self.bundle.nodes.upcoming(
            leaving
                .flat_map(|row| row.nodes.iter().copied())
                .chain(live.vacant_nodes.iter().rev().copied()),
            candidate.bundle.nodes.len(),
        );
        let edits: Vec<_> = candidate
            .bundle
            .nodes
            .iter()
            .map(|node| (None, node.parent))
            .collect();
        tree.check_mount_reparenting(live.parent, &edits, |_| false)
            .map_err(tree_error)?;
        let parent = self.node_index(live.parent);
        for (i, node) in candidate.bundle.nodes.indexed() {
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
        let events = candidate.prepare_row_events(prefix, &nodes, &frames)?;
        Ok(RowInsertion {
            image: candidate.bundle,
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
            mut image,
            staging,
            frames,
            nodes,
            mut rows,
            events,
            prefix,
        } = insertion;
        let parent = self.node_index(live.parent);
        self.extend_structural_theme_schemas(image.structural_theme_schemas);
        let mut ids = FxHashMap::default();
        for (index, mut node) in image.nodes.into_iter().enumerate() {
            let staged = node.node;
            scoped::set_node_indices(&mut node, |i| frames[i], |i| nodes[i]);
            node.parent = node.parent.or(parent);
            node.theme_parent = node.theme_parent.or(parent);
            let parent = node
                .parent
                .map_or(self.bundle.root, |i| self.bundle.nodes[i].node);
            let admitted = node.defaults.admit_node(
                tree,
                None,
                &node.defaults.kind,
                node.initial.as_deref(),
                Some(parent),
                staging.key(staged),
            )?;
            admitted.install(&mut node);
            if staging.is_item_group(staged) {
                tree.set_item_group(node.node, true);
            }
            ids.insert(staged, node.node);
            let slot = nodes[index];
            debug_assert!(node.parent.is_none_or(|p| p < slot));
            let slot = self.bundle.nodes.insert(&mut live.vacant_nodes, node);
            debug_assert_eq!(slot, nodes[index]);
        }
        super::remap_handles(
            image.instances.iter_mut(),
            &ids,
            super::MissingHandle::Remove,
        )?;
        for (index, mut instance) in image.instances.into_iter().enumerate().skip(prefix) {
            instance.rebase_indices(|i| frames[i], |i| Some(nodes[i]));
            instance.theme_parent = instance.theme_parent.or(parent);
            let slot = self
                .bundle
                .instances
                .insert(&mut live.vacant_frames, instance);
            debug_assert_eq!(slot, frames[index]);
        }
        for row in &mut rows {
            for frame in &mut row.frames {
                *frame = frames[*frame];
            }
            for node in row.nodes.iter_mut().chain(&mut row.roots) {
                *node = nodes[*node];
            }
        }
        self.attach_keyed_nodes(tree, store, &nodes, events)?;
        Ok(rows)
    }

    pub(super) fn commit_keyed(
        &mut self,
        plan: KeyedLoopPlan,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        self.apply_keyed_plan(plan, tree, store)
            .inspect_err(|_| self.scratch.event_values.clear())
    }

    #[inline(never)]
    fn apply_keyed_plan(
        &mut self,
        plan: KeyedLoopPlan,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        let KeyedLoopPlan {
            scope,
            generation,
            image,
            items,
            scratch: mut lease,
            first,
            insertion,
            shape,
        } = plan;
        let scratch = lease.buffer.as_deref_mut().ok_or(rom::INVALID)?;
        let live = self
            .bundle
            .scopes
            .get(scope)
            .and_then(|anchor| anchor.keyed.as_deref())
            .ok_or(rom::INVALID)?;
        // The plan partitions the original contiguous range into retained and
        // leaving rows. A generation and sibling check preserves that permutation
        // proof across the gap between preparation and publication.
        self.check_owner(tree, store)?;
        if !self.bundle.lifecycle.events.event_sites.is_empty() && !self.has_event_handlers() {
            // A lost event scope breaks the proof that the live handlers can
            // simply be renewed. Relink entering routes on the next retry.
            if generation == self.bundle.structure_generation
                && let Some(live) = self.bundle.scopes[scope].keyed.as_mut()
            {
                live.rebuild_routes = true;
            }
            return Err(rom::INVALID.into());
        }
        if generation != self.bundle.structure_generation
            || !image.matches(&self.bundle.program)
            || matches!(insertion.as_deref(), Some(Insertion::Display(rows)) if !rows.can_commit(self, scratch))
            || live.rebuild_routes && !scratch.recycled.is_empty()
            || self.bundle.lifecycle.invalidation.is_none()
            || tree.kind(live.parent).is_none()
            || tree.children(live.parent) != scratch.before
            || scratch
                .recycled
                .iter()
                .any(|pair| !self.can_recycle_keyed(tree, &live.rows[pair.old], live.parent))
            || !self.scratch.row_exits.is_empty()
            || !self.scratch.exit_removals.is_empty()
            || self.bundle.scopes[scope].parent != self.node_index(live.parent)
        {
            return Err(rom::INVALID.into());
        }
        let end = first + live.rows.iter().map(|r| r.roots.len()).sum::<usize>();
        if !scratch.leaving.is_empty()
            || !scratch.entering.is_empty()
            || !scratch.recycled.is_empty()
        {
            self.collect_pending_invalidation(tree, store);
        }
        let mut live = self.bundle.scopes[scope].keyed.take().ok_or(rom::INVALID)?;
        // Restore the anchor before propagating any failure, including a
        // defensive error from the tree after admission.
        let result = (|| -> Result<(), BundleError> {
            MountCommitPipeline::begin(self, tree, store);
            if !scratch.leaving.is_empty() {
                let removed = &scratch.removed;
                scratch.retiring.clear();
                scratch.retiring.reserve(scratch.leaving.len());
                for &old in &scratch.leaving {
                    let row = &live.rows[old];
                    // A descendant may own the exit even if the root has no motion.
                    let motion = row.nodes.iter().any(|&i| {
                        let node = &self.bundle.nodes[i];
                        node.features.has(Features::MOTION) || node.motion.is_some()
                    });
                    for &index in &row.roots {
                        if !motion || !self.start_row_exit(tree, index) {
                            scratch.retiring.push(self.bundle.nodes[index].node);
                        }
                    }
                }
                let frames = scratch
                    .leaving
                    .iter()
                    .flat_map(|&old| live.rows[old].frames.iter().copied());
                self.retire_keyed_nodes(tree, store, removed, frames)?;
                // A later removal in this batch can fast-forward an earlier row.
                // Retire its projection and motion before publishing child order.
                self.reap_row_exits(tree, store);
                tree.remove_child_subtrees(live.parent, &scratch.retiring)
                    .map_err(tree_error)?;
                for &old in &scratch.leaving {
                    let row = &live.rows[old];
                    for &index in row.nodes.iter().rev() {
                        self.bundle.nodes.remove(&mut live.vacant_nodes, index);
                    }
                    for &frame in row.frames.iter().rev() {
                        self.bundle.instances.remove(&mut live.vacant_frames, frame);
                    }
                }
            }
            let added = insertion
                .map(|insert| match *insert {
                    Insertion::Staged(insert) => self.insert_rows(insert, &mut live, tree, store),
                    Insertion::Display(insert) => {
                        self.insert_display_rows(insert, &mut live, tree, store, scratch, &items)
                    }
                })
                .transpose()?
                .unwrap_or_default();
            if !scratch.recycled.is_empty() {
                scratch.retiring.clear();
                scratch
                    .retiring
                    .extend(scratch.recycled.iter().flat_map(|pair| {
                        live.rows[pair.old]
                            .roots
                            .iter()
                            .map(|&index| self.bundle.nodes[index].node)
                    }));
                tree.reset_interactive_subtrees(scratch.retiring.iter().copied());
                tree.retire_reset_occupants(&scratch.retiring);
                for pair in &scratch.recycled {
                    let row = &mut live.rows[pair.old];
                    let mut table_reader = false;
                    for (&frame, &id) in row
                        .frames
                        .iter()
                        .zip(&scratch.frame_identities[pair.frames.clone()])
                    {
                        table_reader |= self.prepare_row_recycle(frame);
                        self.bundle.instances[frame].identity = id;
                    }
                    row.key = scratch.keys[pair.ordinal];
                    let instance = &mut self.bundle.instances[row.frames[0]];
                    if let Some(inputs) = &mut instance.loop_inputs {
                        inputs.row_key =
                            scratch.row_keys[pair.ordinal].map(|key| (live.dags[1], key));
                    }
                    for &(index, identity) in &scratch.identities[pair.nodes.clone()] {
                        self.bundle.nodes[index].identity = identity;
                        // Host-projected transient bits need not have an input route
                        // for reset_interactive_subtrees to retire.
                        let id = self.bundle.nodes[index].node;
                        let transient =
                            fret_core::PseudoState::HOVERED | fret_core::PseudoState::ACTIVE;
                        if tree.pseudo_state(id).intersects(transient) {
                            tree.set_pseudo_state(id, transient, false);
                        }
                        let plan = self.display_plan(index, tree);
                        if plan == style::DirectPlan::CASCADE {
                            self.bundle.nodes[index].projected_text_hash = None;
                        }
                        self.recycle_node(tree, store, index);
                        if (table_reader || plan != style::DirectPlan::STATIC)
                            && let Some(dirty) = &mut self.bundle.lifecycle.invalidation
                        {
                            dirty.mark_node(index);
                        }
                    }
                }
            }
            live.first = first;
            scratch
                .after
                .extend_from_slice(&scratch.before[..live.first]);
            if live.rows.is_empty() {
                // Every row entered in authored order. Keep the admission buffer.
                scratch.rows = added;
                for row in &scratch.rows {
                    scratch
                        .after
                        .extend(row.roots.iter().map(|&i| self.bundle.nodes[i].node));
                }
            } else {
                let mut added = added.into_iter();
                scratch.rows.reserve(scratch.prior.len());
                for (ordinal, old) in scratch.prior.iter().enumerate() {
                    let row = if let Some(old) = *old {
                        let row = std::mem::take(&mut live.rows[old]);
                        self.patch_row(row.frames[0], live.slots, &items[ordinal], ordinal);
                        row
                    } else {
                        added.next().ok_or(rom::INVALID)?
                    };
                    scratch
                        .after
                        .extend(row.roots.iter().map(|&i| self.bundle.nodes[i].node));
                    scratch.rows.push(row);
                }
            }
            self.publish_event_values();
            scratch.after.extend_from_slice(&scratch.before[end..]);
            scratch.after.extend(
                self.scratch
                    .row_exits
                    .iter()
                    .filter(|e| tree.parent(e.root) == Some(live.parent))
                    .map(|e| e.root),
            );
            if scratch.before != scratch.after {
                tree.reorder_children(live.parent, &scratch.after)
                    .map_err(tree_error)?;
                self.bundle
                    .lifecycle
                    .reorder(live.parent, &scratch.before, &scratch.after);
            }
            live.rebuild_routes = false;
            std::mem::swap(&mut live.rows, &mut scratch.rows);
            scratch.rows.clear();
            let anchor = &mut self.bundle.scopes[scope];
            if !scratch.leaving.is_empty() || !scratch.entering.is_empty() {
                let markers = self
                    .bundle
                    .boundaries
                    .get_mut(&anchor.parent)
                    .ok_or(rom::INVALID)?;
                let pos = markers
                    .iter()
                    .position(|m| m.scope == scope)
                    .ok_or(rom::INVALID)?;
                let added = live.roots().count();
                for boundary in &mut markers[pos + 1..] {
                    boundary.offset = boundary.offset - (end - first) + added;
                }
                anchor.members.nodes.clear();
                anchor.members.frames.clear();
                for row in &live.rows {
                    anchor.members.nodes.extend_from_slice(&row.nodes);
                    anchor.members.frames.extend_from_slice(&row.frames);
                }
            }
            if let Some(&key_read) = anchor.members.loops.get(1) {
                self.bundle.loop_dags[key_read].instance =
                    live.rows.first().map_or(live.outer, |row| row.frames[0]);
            }
            live.shape = shape;
            Ok(())
        })();
        let emptied = live.rows.is_empty() && !scratch.leaving.is_empty();
        self.bundle.scopes[scope].keyed = Some(live);
        result?;
        if emptied && self.bundle.structural_theme_schemas != [0; 4] {
            self.link_structure()?;
        }
        if !scratch.leaving.is_empty() || !scratch.entering.is_empty() {
            let mut enclosing = self.bundle.scopes[scope].enclosing();
            while let Some(index) = enclosing {
                let ancestor = &mut self.bundle.scopes[index];
                ancestor.keyed = None;
                enclosing = ancestor.enclosing();
            }
        }
        drop(lease);
        self.bundle.structure_generation = self.bundle.structure_generation.wrapping_add(1);
        let dirty = self
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .ok_or(rom::INVALID)?;
        dirty.accept_loop_changes(self, scope);
        self.flush_projection(tree, store)?;
        Ok(())
    }
}
