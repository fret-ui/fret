//! Binding subscriptions, layout feedback, and structural readers.

use super::*;
use fret_core::TextValueOrigin;

struct TextOrigins<'a> {
    writes: &'a FxHashMap<PathId, (u64, TransactionId)>,
    batch: Option<&'a PublicationBatch>,
}

impl TextOrigins<'_> {
    fn origin(
        &self,
        state: &StoreState,
        tree: &UiTree,
        node: NodeId,
        path: PathId,
    ) -> Option<TextValueOrigin> {
        let revision = DataStore::text_binding_revision(state, path, None)?;
        let mut origin = TextValueOrigin::new(path, revision);
        if let Some(generation) = tree.text_value_binding_generation(node) {
            origin = origin.with_binding_generation(generation);
        }
        // A different revision invalidates provenance even for ingress and nested
        // writes. Comparing at consumption also handles a rolled-back publication.
        if let Some(&(rev, tx)) = self
            .batch
            .and_then(|b| b.text_writes.get(&path))
            .or_else(|| self.writes.get(&path))
            && rev == revision
        {
            origin = origin.with_settled_tx(tx);
        }
        Some(origin)
    }

    fn apply(
        &self,
        state: &StoreState,
        tree: &mut UiTree,
        binding: &Binding,
        value: &UiValue,
    ) -> bool {
        let id = binding.node;
        if binding.prop == "value" && matches!(tree.kind(id), Some(NodeKind::Text(_))) {
            let origin = if let Some(path) = binding.expr.direct_path() {
                let Some(origin) = self.origin(state, tree, id, path) else {
                    return false;
                };
                origin
            } else {
                TextValueOrigin::expression(binding.expression_id, binding.expression_revision)
            };
            return tree.apply_bound_text_value(id, value, origin);
        }
        tree.node_mut(id)
            .is_ok_and(|mut node| node.apply_property(&binding.prop, value))
    }
}

impl DataStore {
    // String lenses share the containing record's clock. A row leaf has its own
    // revision even when its host writer reports the enclosing list's revision.
    pub(super) fn text_binding_revision(
        state: &StoreState,
        path: PathId,
        writer_revision: Option<u64>,
    ) -> Option<u64> {
        let mut base = path;
        while let Some(fields) = state.fields(base) {
            base = fields.base;
        }
        if state.row(base).is_none() && writer_revision.is_some() {
            return writer_revision;
        }
        Some(state.paths.get(state.interner.index(base)?)?.revision)
    }

    /// Returns the revisioned text-read origin for a mounted native editor node.
    pub fn mounted_text_origin(&self, tree: &UiTree, node: NodeId) -> Option<TextValueOrigin> {
        let path = tree.text_value_binding(node)?.path();
        TextOrigins {
            writes: &self.settled_text_writes,
            batch: self.batch.as_ref(),
        }
        .origin(&self.state, tree, node, path)
    }
}

new_key_type! { pub(super) struct BindingId; }
type BindingInput<E = BindingExpr> = (SmolStr, E, Option<UiValue>);
pub(super) type BindingTrees = FxHashMap<PathId, SmallVec<[TreeId; 1]>>;
type Readers = SmallVec<[(BindingId, usize); 2]>;

data_records! {
    /// Work performed during one call to [`DataStore::flush`].
    #[non_exhaustive]
    [Default, Clone, Copy, PartialEq, Eq] pub struct FlushStats {
        /// Number of computed paths evaluated during the flush.
        pub derived_evaluated: usize,
        /// Number of dirty bindings evaluated during the flush.
        pub bindings_evaluated: usize,
        /// Number of evaluated bindings that patched their target.
        pub bindings_patched: usize,
    }
    [Default] pub(super) struct NodeSubscriptions {
        pub(super) bindings: SmallVec<[BindingId; 2]>, pub(super) owner: MountToken, pub(super) max_string_bytes: Option<usize>,
    }
    [] pub(super) struct Binding {
        pub(super) node: NodeId, pub(super) prop: SmolStr, pub(super) expr: BindingExpr,
        // Reverse indices in the same order as the expression's static dependencies.
        readers: SmallVec<[usize; 2]>,
        expression_id: u64, expression_revision: u64, previous: Option<UiValue>, privacy_generation: u64, pending: Option<Pending>, pub(super) owner: MountToken,
    }
    [] pub(super) struct TreeSubscriptions {
        pub(super) nodes: SparseSecondaryMap<NodeId, NodeSubscriptions>, pub(super) subs: Subscriptions, pub(super) removed: RemovalCursor,
    }
    [Default] pub(super) struct Subscriptions {
        pub(super) paths: FxHashMap<PathId, Readers>, pub(super) bindings: SlotMap<BindingId, Binding>, pub(super) work: FxHashMap<MountToken, Vec<BindingId>>,
    }

}

/// A read binding's interned source or shared compiled expression.
#[derive(Debug, Clone, PartialEq)]
pub enum BindingExpr {
    /// Reads a single path without running expression bytecode.
    Direct(PathId),
    /// Evaluates shared expression bytecode.
    Expr(Arc<Expr>),
}

impl From<PathId> for BindingExpr {
    fn from(path: PathId) -> Self {
        Self::Direct(path)
    }
}

impl From<Expr> for BindingExpr {
    fn from(expr: Expr) -> Self {
        match expr {
            Expr::Direct(path) => Self::Direct(path),
            expr => Self::Expr(Arc::new(expr)),
        }
    }
}

impl From<Arc<Expr>> for BindingExpr {
    fn from(expr: Arc<Expr>) -> Self {
        match expr.as_ref() {
            Expr::Direct(path) => Self::Direct(*path),
            _ => Self::Expr(expr),
        }
    }
}

impl BindingExpr {
    accessors! {
        /// Returns the path when the binding consists of a single whole-path read.
        pub fn direct_path(&self) -> Option<PathId> = match self {
            Self::Direct(path) => Some(*path), Self::Expr(expr) => expr.direct_path(),
        };
        /// Iterates over the paths read by the binding.
        pub fn dependencies(&self) -> impl Iterator<Item = PathId> + '_ = {
            let (direct, compiled) = match self {
                Self::Direct(path) => (Some(*path), None),
                Self::Expr(expr) => (None, Some(expr.dependencies())),
            };
            direct.into_iter().chain(compiled.into_iter().flatten())
        };
    }
}

impl FlushStats {
    pub(crate) fn accumulate(&mut self, follow: Self) {
        self.derived_evaluated += follow.derived_evaluated;
        self.bindings_evaluated += follow.bindings_evaluated;
        self.bindings_patched += follow.bindings_patched;
    }
}

impl TreeSubscriptions {
    accessors! {
        fn new(tree: &UiTree) -> Self = Self { nodes: SparseSecondaryMap::new(), subs: Subscriptions::default(), removed: tree.removal_cursor() };
        pub(super) fn unsubscribe(&mut self, index: &mut BindingTrees, tree: TreeId, node: NodeId) -> () = {
            if let Some(links) = self.nodes.remove(node) { self.subs.remove_node_bindings(index, tree, links); }
        };
        pub(super) fn prune(&mut self, index: &mut BindingTrees, tree: &UiTree) -> () = {
            match tree.drain_removals(&mut self.removed) {
                Ok(removed) => for node in removed {
                    if let Some(links) = self.nodes.remove(node) { self.subs.remove_node_bindings(index, tree.id(), links); }
                },
                Err(_) => self.nodes.retain(|node, links| {
                    let live = tree.kind(node).is_some();
                    if !live { self.subs.remove_node_bindings(index, tree.id(), mem::take(links)); }
                    live
                }),
            }
        };
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pending {
    Dirty,
    Seeded,
}

impl Binding {
    fn enqueue(&mut self, id: BindingId, work: &mut FxHashMap<MountToken, Vec<BindingId>>) {
        if self.pending.replace(Pending::Dirty).is_none() {
            work.entry(self.owner).or_default().push(id);
        }
    }
}

impl Subscriptions {
    fn changed(&mut self, path: PathId) {
        for &(id, _) in self.paths.get(&path).into_iter().flatten() {
            self.bindings[id].enqueue(id, &mut self.work);
        }
    }

    accessors! {
        fn seed(&mut self, id: BindingId, seed: Option<UiValue>, privacy_generation: u64) -> () = {
            let binding = &mut self.bindings[id];
            if let Some(value) = seed {
                if let Some(pending) = &mut binding.pending { *pending = Pending::Seeded; }
                binding.previous = Some(value);
                binding.privacy_generation = privacy_generation;
            } else if binding.previous.is_none() { binding.enqueue(id, &mut self.work); }
        };
        fn insert(&mut self, index: (&mut BindingTrees, TreeId), node: NodeId, owner: MountToken, (prop, expr, seed): BindingInput, values: ValueSlots<'_>, privacy_generation: u64) -> Option<BindingId> = {
            expr.dependencies().all(|path| values.contains(path)).then_some(())?;
            let id = self.bindings.insert(Binding {
                node,
                prop,
                expr,
                expression_id: 0, expression_revision: 0, readers: SmallVec::new(),
                previous: None,
                privacy_generation,
                pending: None,
                owner,
            });
            let binding = &mut self.bindings[id];
            binding.expression_id = slotmap::Key::data(&id).as_ffi();
            binding.readers = binding
                .expr.dependencies()
                .enumerate()
                .map(|(back, path)| {
                    let bucket = self.paths.entry(path).or_insert_with(|| {
                        index.0.entry(path).or_default().push(index.1);
                        Readers::new()
                    });
                    bucket.push((id, back));
                    bucket.len() - 1
                })
                .collect();
            self.seed(id, seed, privacy_generation);
            Some(id)
        };
    }
    fn remove_node_bindings(
        &mut self,
        trees: &mut BindingTrees,
        tree: TreeId,
        links: NodeSubscriptions,
    ) {
        for id in links.bindings {
            self.remove_binding(trees, tree, id);
        }
    }
    fn remove_binding(&mut self, trees: &mut BindingTrees, tree: TreeId, id: BindingId) {
        let Some(binding) = self.bindings.remove(id) else {
            return;
        };
        for (path, &index) in binding.expr.dependencies().zip(&binding.readers) {
            let Some(readers) = self.paths.get_mut(&path) else {
                continue;
            };
            readers.swap_remove(index);
            if let Some(&(moved, back)) = readers.get(index) {
                self.bindings[moved].readers[back] = index;
            }
            if readers.is_empty() {
                self.paths.remove(&path);
                unlink_tree(trees, path, tree);
            }
        }
    }
}

fn unlink_tree(trees: &mut BindingTrees, path: PathId, tree: TreeId) {
    if let Entry::Occupied(mut entry) = trees.entry(path) {
        entry.get_mut().retain(|id| *id != tree);
        if entry.get().is_empty() {
            entry.remove();
        }
    }
}

impl DataStore {
    pub(super) fn remove_tree_bindings(&mut self, tree: TreeId) {
        if let Some(partition) = self.trees.remove(&tree) {
            for &path in partition.subs.paths.keys() {
                unlink_tree(&mut self.binding_trees, path, tree);
            }
        }
    }

    pub(super) fn has_pending_bindings(&self, tree: &UiTree) -> bool {
        let Some(partition) = self.trees.get(&tree.id()) else {
            return false;
        };
        let closing = self.closing_layers();
        partition.subs.work.values().flatten().any(|&id| {
            partition.subs.bindings.get(id).is_some_and(|binding| {
                matches!(binding.pending, Some(Pending::Dirty))
                    && tree.kind(binding.node).is_some()
                    && !in_closing_layer(tree, binding.node, closing)
                    && binding_can_run(tree, binding, &self.mounts)
            })
        })
    }

    pub(super) fn prune_focus_requests(&mut self) {
        self.focus_requests
            .retain(|_, requests| requests.tree.is_live());
    }

    pub(crate) fn queue_focus_request(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        request: crate::patch::FocusRequest,
    ) {
        self.prune_focus_requests();
        self.focus_requests
            .entry(tree.id())
            .or_insert_with(|| FocusRequests {
                tree: tree.removal_cursor(),
                nodes: Default::default(),
            })
            .nodes
            .insert(node, request);
    }

    pub(crate) fn cancel_focus_request(&mut self, tree: TreeId, node: NodeId) {
        if let Entry::Occupied(mut entry) = self.focus_requests.entry(tree) {
            entry.get_mut().nodes.remove(&node);
            if entry.get().nodes.is_empty() {
                entry.remove();
            }
        }
    }

    pub(crate) fn settle_focus_requests(
        &mut self,
        tree: &mut UiTree,
        surface: Option<NodeId>,
    ) -> bool {
        let mut ready = SmallVec::<[_; 4]>::new();
        if let Entry::Occupied(mut entry) = self.focus_requests.entry(tree.id()) {
            entry.get_mut().nodes.retain(|_, request| {
                if !request.is_live(tree) {
                    return false;
                }
                if surface.is_none_or(|surface| surface == request.surface.node())
                    && tree.has_settled_surface_layout(request.surface.node())
                {
                    ready.push(*request);
                    false
                } else {
                    true
                }
            });
            if entry.get().nodes.is_empty() {
                entry.remove();
            }
        }
        crate::patch::settle_focus(tree, ready)
    }

    accessors! {
        /// Removes all reverse edges for the node in time proportional to its subscriptions.
        pub fn unsubscribe_node(&mut self, tree: TreeId, node: NodeId) -> () = {
            if let Some(bindings) = self.trees.get_mut(&tree) {
                bindings.unsubscribe(&mut self.binding_trees, tree, node);
                if bindings.nodes.is_empty() { self.trees.remove(&tree); }
            }
        };
        pub(crate) fn watch(&mut self, token: MountToken, next: FxHashSet<PathId>) -> () = {
            let Some(mount) = self.mounts.get_mut(&token) else { return; };
            replace_watches(&mut self.watches, token, &mut mount.watched, next);
        };
        pub(crate) fn patch_watch(&mut self, token: MountToken, path: PathId, add: bool) -> () = {
            let Some(mount) = self.mounts.get_mut(&token) else { return; };
            if add {
                if mount.watched.insert(path) { self.watches.entry(path).or_default().insert(token); }
            } else if mount.watched.remove(&path) && let Some(readers) = self.watches.get_mut(&path) {
                readers.remove(&token);
                if readers.is_empty() { self.watches.remove(&path); }
            }
        };
        pub(crate) fn watch_rows(&mut self, token: MountToken, next: RowWatches) -> () = {
            let Some(mount) = self.mounts.get_mut(&token) else { return; };
            for &path in mount.watched_rows.keys().filter(|path| !next.contains_key(path)) {
                if let Some(owners) = self.row_watches.get_mut(&path) {
                    owners.remove(&token);
                    if owners.is_empty() {
                        self.row_watches.remove(&path);
                    }
                }
            }
            for (&path, fields) in &next {
                if mount.watched_rows.get(&path) != Some(fields) {
                    self.row_watches.entry(path).or_default().insert(token, fields.clone());
                }
            }
            mount.watched_rows = next;
        };
        pub(super) fn notify(&mut self, path: PathId, old: Option<&UiValue>, rows_changed: bool) -> () = {
            if let Some(batch) = self.batch.as_mut().filter(|batch| batch.defers_notifications()) {
                batch.notifications.entry(path)
                    .and_modify(|(_, changed)| *changed |= rows_changed)
                    .or_insert_with(|| (old.cloned().unwrap_or(Null), rows_changed));
                return;
            }
            if self.settled_text_writes.get(&path).is_some_and(|(rev, _)| self.revision(path) != Some(*rev)) {
                self.settled_text_writes.remove(&path);
            }
            let mut expired = SmallVec::<[TreeId; 2]>::new();
            for &id in self.binding_trees.get(&path).into_iter().flatten() {
                if let Some(tree) = self.trees.get_mut(&id).filter(|tree| tree.removed.is_live()) { tree.subs.changed(path); }
                else { expired.push(id); }
            }
            for id in expired {
                self.remove_tree_bindings(id);
                self.focus_requests.remove(&id);
            }
        };
        /// Replaces the node's bindings. A pre-applied value supersedes queued work for that property.
        pub fn replace_bindings<E: Into<BindingExpr>>(&mut self, tree: &UiTree, node: NodeId, bindings: impl IntoIterator<Item = BindingInput<E>>) -> () = {
            self.reap_dropped_mounts();
            self.replace_node_bindings(tree, node, bindings);
        };
        pub(crate) fn flush_bindings(&mut self, tree: &mut UiTree, derived_evaluated: usize, owner: Option<MountToken>) -> (FlushStats, bool) = {
            let mut stats = FlushStats { derived_evaluated, ..FlushStats::default() };
            let text_origins = TextOrigins { writes: &self.settled_text_writes, batch: self.batch.as_ref() };
            let closing = self.batch.as_ref().map_or(&[][..], |batch| &batch.closing_layers);
            let Some(bindings) = self.trees.get_mut(&tree.id()) else { return (stats, false) };
            bindings.prune(&mut self.binding_trees, tree);
            if bindings.nodes.is_empty() {
                self.trees.remove(&tree.id());
                return (stats, false);
            }
            let TreeSubscriptions { nodes, subs, .. } = bindings;
            {
                let finished: SmallVec<[_; 8]> = tree.drain_finished_text_edits(|id| owner.is_none_or(|m| nodes.get(*id).is_some_and(|links| links.owner == m))).collect();
                for &id in finished
                .into_iter()
                .filter_map(|node| nodes.get(node))
                .flat_map(|links| &links.bindings)
                {
                    let binding = &mut subs.bindings[id];
                    match (binding.prop.as_str(), binding.pending, &binding.previous) {
                        ("value", None | Some(Pending::Seeded), Some(value)) if !in_closing_layer(tree, binding.node, closing) && binding_can_run(tree, binding, &self.mounts) => {
                            // A cached seed predates a pending host write, including blur/enter.
                            if tree.pending_text_edits(binding.node).len() != 0 { continue; }
                            let patched = text_origins.apply(&self.state, tree, binding, value);
                            stats.bindings_patched += usize::from(patched);
                        }
                        ("value", ..) => binding.enqueue(id, &mut subs.work),
                        _ => {}
                    }
                }
            }
            let mut promoted = SmallVec::<[_; 2]>::new();
            let mut revealed = false;
            let mut apply = |work: &mut Vec<BindingId>| {
                work.retain(|&id| {
                    let Some(binding) = subs.bindings.get_mut(id) else { return false };
                    if matches!(binding.pending, None | Some(Pending::Seeded)) {
                        binding.pending = None;
                        return false;
                    }
                    if in_closing_layer(tree, binding.node, closing)
                        || !binding_can_run(tree, binding, &self.mounts)
                    {
                        return true;
                    }
                    binding.pending = None;
                    stats.bindings_evaluated += 1;
                    let links = nodes.get(binding.node);
                    let max_bytes = links.and_then(|node| node.max_string_bytes).unwrap_or(usize::MAX);
                    let previous = (binding.privacy_generation == self.privacy_generation)
                        .then_some(binding.previous.as_ref()).flatten();
                    let value = match self.state.eval_binding(&binding.expr, &mut self.scratch, previous, max_bytes) {
                        Ok(value) => value,
                        Err(EvalError::Arithmetic(fault)) => {
                            if binding.expr.dependencies().all(|path| !self.state.is_redacted(path)) {
                                self.evaluation_faults.record(fault);
                            }
                            return false;
                        }
                        Err(_) => return false,
                    };
                    if binding.prop == "value" && binding.expr.direct_path().is_none() && previous.is_none_or(|old| !values_equal(old,&value)) {
                        binding.expression_revision += 1;
                    }
                    binding.privacy_generation = self.privacy_generation;
                    let introduces_material = binding.prop == "material"
                        && !matches!(tree.kind(binding.node), Some(NodeKind::Custom { .. }));
                    let was_hidden = matches!(binding.prop.as_str(), "display" | "aria-hidden")
                        && !tree.eligibility(binding.node).is_painted();
                    let patched = crate::asset::patch_texture_resource_binding(tree, binding.node, &binding.prop, &value)
                        .unwrap_or_else(|| text_origins.apply(&self.state, tree, binding, &value));
                    stats.bindings_patched += usize::from(patched);
                    // A reader earlier in the work queue may have parked before its branch opened.
                    revealed |= was_hidden && patched && tree.eligibility(binding.node).is_painted();
                    if patched && introduces_material { promoted.push(binding.node); }
                    if binding.previous.as_ref().is_none_or(|previous| !values_equal(previous, &value)) {
                        binding.previous = Some(value);
                    }
                    false
                });
            };
            if let Some(owner) = owner {
                subs.work.get_mut(&owner).into_iter().for_each(apply);
            } else { subs.work.values_mut().for_each(&mut apply); }
            // A vertex count may have settled before its node acquired a custom material.
            for node in promoted {
                let count = nodes.get(node).into_iter().flat_map(|links| &links.bindings)
                    .map(|&id| &subs.bindings[id]).find(|binding| binding.prop == "vertex-count")
                    .and_then(|binding| binding.previous.as_ref());
                if let Some(count) = count {
                    stats.bindings_patched += usize::from(tree.node_mut(node).is_ok_and(|mut node| node.apply_property("vertex-count", count)));
                }
            }
            (stats, revealed)
        };
    }
}

impl DataStore {
    pub(crate) fn check_affected_mounts<'tree>(
        &self,
        tree: impl Fn(TreeId) -> Option<&'tree UiTree>,
        includes: impl Fn(MountToken) -> bool,
    ) -> Checked<()> {
        let missing = |owner: MountToken| {
            !includes(owner)
                && self.mounts.get(&owner).is_some_and(|mount| {
                    tree(mount.tree).is_none_or(|tree| tree.kind(mount.root).is_some())
                })
        };
        let affected = self.staged_paths_since(0).find_map(|path| {
            self.watches
                .get(&path)
                .into_iter()
                .flatten()
                .chain(
                    self.row_watches
                        .get(&path)
                        .into_iter()
                        .flat_map(|owners| owners.keys()),
                )
                .copied()
                .find(|&owner| missing(owner))
        });
        if let Some(owner) = affected {
            let namespace = &self.mounts[&owner].namespace;
            return Err(crate::blueprint::invalid(
                SourceSpan::default(),
                format!(
                    "affected mount `{}` must participate in publication",
                    namespace.0
                ),
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn mount_reads_for_admission(
        &self,
        tree: TreeId,
        owner: MountToken,
        path: PathId,
    ) -> bool {
        self.mount_watches_path(owner, path)
            || self
                .trees
                .get(&tree)
                .and_then(|tree| {
                    tree.subs
                        .paths
                        .get(&path)
                        .map(|readers| (&tree.subs, readers))
                })
                .is_some_and(|(subs, readers)| {
                    readers
                        .iter()
                        .any(|&(id, _)| subs.bindings[id].owner == owner)
                })
    }

    fn mount_watches_path(&self, owner: MountToken, path: PathId) -> bool {
        self.watches
            .get(&path)
            .is_some_and(|owners| owners.contains(&owner))
            || self
                .row_watches
                .get(&path)
                .is_some_and(|owners| owners.contains_key(&owner))
    }

    fn replace_node_bindings<E: Into<BindingExpr>>(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        bindings: impl IntoIterator<Item = BindingInput<E>>,
    ) {
        if tree.kind(node).is_none() {
            return;
        }
        let mut incoming = SmallVec::<[_; 2]>::from_iter(bindings.into_iter().enumerate());
        if incoming.is_empty()
            && self
                .trees
                .get(&tree.id())
                .and_then(|tree| tree.nodes.get(node))
                .is_none_or(|node| node.max_string_bytes.is_none() && node.bindings.is_empty())
        {
            self.unsubscribe_node(tree.id(), node);
            return;
        }
        incoming.sort_unstable_by(|(left_order, (left, ..)), (right_order, (right, ..))| {
            left.cmp(right).then_with(|| right_order.cmp(left_order))
        });
        incoming.dedup_by(|(_, (left, ..)), (_, (right, ..))| left == right);
        let values = self.state.value_slots();
        let subscriptions = self
            .trees
            .entry(tree.id())
            .or_insert_with(|| TreeSubscriptions::new(tree));
        subscriptions.prune(&mut self.binding_trees, tree);
        let TreeSubscriptions { nodes, subs, .. } = subscriptions;
        let Some(entry) = nodes.entry(node) else {
            return;
        };
        let links = entry.or_default();
        links.bindings.sort_unstable_by(|&left, &right| {
            subs.bindings[left].prop.cmp(&subs.bindings[right].prop)
        });
        let mut replaced = SmallVec::<[_; 2]>::new();
        replaced.extend(links.bindings.drain(..));
        let mut previous = replaced.into_iter().peekable();
        for (_, (property, expr, seed)) in incoming {
            let expr = expr.into();
            while let Some(id) = previous.next_if(|&id| subs.bindings[id].prop < property) {
                subs.remove_binding(&mut self.binding_trees, tree.id(), id);
            }
            let old = previous.next_if(|&id| subs.bindings[id].prop == property);
            let retained = old.filter(|&id| {
                let binding = &subs.bindings[id];
                binding.owner == links.owner && binding.expr == expr
            });
            let id = if let Some(id) = retained {
                subs.seed(id, seed, self.privacy_generation);
                Some(id)
            } else {
                if let Some(id) = old {
                    subs.remove_binding(&mut self.binding_trees, tree.id(), id);
                }
                // A new editor source must publish its identity even when the seed
                // matches the previous source byte for byte.
                let seed = if property == "value" && tree.text_edit(node).is_some() {
                    None
                } else {
                    seed
                };
                subs.insert(
                    (&mut self.binding_trees, tree.id()),
                    node,
                    links.owner,
                    (property, expr, seed),
                    values,
                    self.privacy_generation,
                )
            };
            if let Some(id) = id {
                links.bindings.push(id);
            }
        }
        for id in previous {
            subs.remove_binding(&mut self.binding_trees, tree.id(), id);
        }
        if links.bindings.is_empty() && links.max_string_bytes.is_none() {
            self.unsubscribe_node(tree.id(), node);
        }
    }
}

pub(crate) fn in_closing_layer(tree: &UiTree, node: NodeId, closing: &[NodeId]) -> bool {
    !closing.is_empty()
        && successors(Some(node), |&node| tree.parent(node)).any(|node| closing.contains(&node))
}

pub(super) fn binding_can_run(
    tree: &UiTree,
    binding: &Binding,
    mounts: &FxHashMap<MountToken, MountRuntime>,
) -> bool {
    let prop = binding.prop.as_str();
    let changes = mounts.get(&binding.owner).map(|mount| &mount.changes);
    // These bindings can change the visibility or controller eligibility of their node.
    let reveals_self = matches!(
        prop,
        "display"
            | "aria-hidden"
            | "layer"
            | "part"
            | "disabled"
            | "read-only"
            | "checked"
            | "selected"
            | "aria-invalid"
            | "aria-expanded"
    );
    let mut current = Some(binding.node);
    while let Some(node) = current {
        let at_target = node == binding.node;
        let surface = tree.layer_surface(node);
        if changes.is_some_and(|changes| changes.suspends_bindings(node))
            || !(crate::schema::is_identity_property(prop)
                || tree.eligibility(node).is_painted()
                || at_target && reveals_self
                || changes.is_some_and(|changes| changes.keeps_bindings(node)))
            || binding_exiting(tree, node)
        {
            return false;
        }
        let parent = tree.parent(node);
        current = if let Some(surface) = surface {
            if successors(parent, |&id| tree.parent(id))
                .take_while(|&id| id != surface)
                .any(|id| {
                    binding_exiting(tree, id)
                        || changes.is_some_and(|changes| changes.suspends_bindings(id))
                })
            {
                return false;
            }
            Some(surface)
        } else {
            parent
        };
    }
    true
}

fn binding_exiting(tree: &UiTree, node: NodeId) -> bool {
    tree.pseudo_state(node).contains(PseudoState::EXITING)
}

fn replace_watches(
    watches: &mut FxHashMap<PathId, FxHashSet<MountToken>>,
    token: MountToken,
    previous: &mut FxHashSet<PathId>,
    next: FxHashSet<PathId>,
) {
    for path in previous.difference(&next) {
        if let Some(readers) = watches.get_mut(path) {
            readers.remove(&token);
            if readers.is_empty() {
                watches.remove(path);
            }
        }
    }
    for &path in next.difference(previous) {
        watches.entry(path).or_default().insert(token);
    }
    *previous = next;
}

pub(super) struct FocusRequests {
    tree: RemovalCursor,
    nodes: FxHashMap<NodeId, crate::patch::FocusRequest>,
}

#[test]
fn pending_focus_is_reaped_even_without_tree_bindings() {
    let mut store = DataStore::new();
    let queue = |store: &mut DataStore| {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, Default::default());
        let request = crate::patch::FocusRequest::capture(&tree, node, SeatId::PRIMARY).unwrap();
        store.queue_focus_request(&tree, node, request);
        tree
    };
    let first = queue(&mut store);
    assert!(store.focus_requests.contains_key(&first.id()));
    drop(first);
    let live = queue(&mut store);
    assert_eq!(store.focus_requests.len(), 1);
    store.reap_dropped_mounts();
    assert!(store.focus_requests.contains_key(&live.id()));
    drop(live);
    store.reap_dropped_mounts();
    assert!(store.focus_requests.is_empty());
}
