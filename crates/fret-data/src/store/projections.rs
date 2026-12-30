//! Keyed rows, value lenses, and projected paths.

use super::*;

pub(super) type ProjectionUpdates = SmallVec<[(PathId, UiValue, PathId); 4]>;
pub(super) type RowLists = FxHashMap<SmolStr, FxHashMap<ValueKey, RowFields>>;
pub(super) type RowKeyFields = SmallVec<[SmolStr; 1]>;
pub(crate) type RowWatches = FxHashMap<PathId, RowKeyFields>;

#[derive(Default)]
pub(super) struct RowFields {
    index: Option<usize>,
    pub(super) paths: FxHashMap<(MountToken, SmolStr), PathId>,
}

pub(super) enum Projection {
    Row(KeyedField),
    Fields(FieldPath),
}

impl Projection {
    fn parent(&self) -> PathId {
        match self {
            Self::Row(row) => row.list,
            Self::Fields(path) => path.base,
        }
    }
}

// Keep common field paths inline without paying for both payloads.
const _: () = assert!(size_of::<Projection>() <= size_of::<FieldPath>() + 16);

pub(super) struct KeyedField {
    pub(super) list: PathId,
    pub(super) key_field: SmolStr,
    pub(super) key: ValueKey,
    pub(super) field: SmolStr,
    pub(super) owner: MountToken,
}
impl KeyedField {
    pub(super) fn writes_key(&self) -> bool {
        self.field.is_empty()
            || field_covers(&self.field, &self.key_field)
            || field_covers(&self.key_field, &self.field)
    }
}

fn field_covers(parent: &str, field: &str) -> bool {
    field == parent
        || field
            .strip_prefix(parent)
            .is_some_and(|tail| tail.starts_with('.'))
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ValueField {
    pub(crate) ordinal: usize,
    pub(crate) name: Option<SmolStr>,
}

impl ValueField {
    pub(super) fn get<'a>(&self, value: &'a UiValue) -> Option<&'a UiValue> {
        match value {
            UiValue::List(values) => values.get(self.ordinal),
            UiValue::Object(values) => values.get(self.name.as_deref()?),
            _ => None,
        }
    }

    pub(crate) fn replace(
        fields: &[Self],
        mut value: UiValue,
        replacement: UiValue,
    ) -> Option<UiValue> {
        let mut destination = &mut value;
        for (index, field) in fields.iter().enumerate() {
            destination = match destination {
                UiValue::List(values) => Arc::make_mut(values).get_mut(field.ordinal)?,
                UiValue::Object(values) => Arc::make_mut(values).get_mut(field.name.as_deref()?)?,
                vector if index + 1 == fields.len() && vector.as_vector().is_some() => {
                    *vector =
                        VectorChannel::from_index(field.ordinal)?.merge(vector, &replacement)?;
                    return Some(value);
                }
                _ => return None,
            };
        }
        *destination = replacement;
        Some(value)
    }
}

pub(super) struct FieldPath {
    pub(super) owner: Option<MountToken>,
    pub(super) base: PathId,
    pub(super) fields: SmallVec<[ValueField; 2]>,
}

impl FieldPath {
    pub(super) fn vector_input<'a>(
        &self,
        base: &'a UiValue,
    ) -> Option<(&'a UiValue, VectorChannel)> {
        let (last, prefix) = self.fields.split_last()?;
        let component = VectorChannel::from_index(last.ordinal)?;
        let value = prefix
            .iter()
            .try_fold(base, |value, field| field.get(value))?;
        value.as_vector()?.get(component.index())?;
        Some((value, component))
    }
}

impl DataStore {
    /// Projects a field of a uniquely keyed list row into an interned path. `index` describes
    /// the row's current position. An empty `field` reads the whole row. A projection's write
    /// policy follows its source. Whole rows and fields overlapping the key are read-only.
    pub fn project_row(
        &mut self,
        list: PathId,
        key_field: &str,
        key: &ValueKey,
        index: usize,
        field: &str,
    ) -> Option<PathId> {
        self.reap_dropped_mounts();
        let origin = self.origin(list)?;
        let row = value_at(self.state.value_slots(), list)
            .as_list()?
            .get(index)?;
        if row_key(row, key_field).as_ref() != Some(key) {
            return None;
        }
        let value = row_field(row, field).cloned().unwrap_or(Null);
        let owner = self
            .journal
            .as_ref()
            .map_or(MountToken::default(), |j| j.mount);
        let fields = self
            .state
            .rows
            .entry(list)
            .or_default()
            .entry(key_field.into())
            .or_default()
            .entry(key.clone())
            .or_insert_with(|| RowFields {
                index: Some(index),
                ..RowFields::default()
            });
        let field = SmolStr::new(field);
        let path = if let Some(&path) = fields.paths.get(&(owner, field.clone())) {
            path
        } else {
            let (path, slot) = self.state.interner.insert_anonymous();
            fields.paths.insert((owner, field.clone()), path);
            self.state.projections.insert(
                path,
                Projection::Row(KeyedField {
                    list,
                    key_field: key_field.into(),
                    key: key.clone(),
                    field,
                    owner,
                }),
            );
            self.init_path_slot(
                path,
                slot,
                PathState {
                    origin,
                    initialized: true,
                    ..PathState::default()
                },
                value,
            );
            path
        };
        if let Some(journal) = &mut self.journal {
            journal.projected.insert(path);
        }
        Some(path)
    }

    /// Describes a projected write for hosts that own the underlying list.
    pub fn row_projection(&self, path: PathId) -> Option<(PathId, &str, &ValueKey, &str)> {
        let projection = self.state.row(path)?;
        Some((
            projection.list,
            &projection.key_field,
            &projection.key,
            &projection.field,
        ))
    }

    pub(crate) fn projection_parent(&self, path: PathId) -> Option<PathId> {
        self.state.projection_parent(path)
    }

    /// Returns the named backing path, including for a synthetic row projection.
    pub fn row_source_path(&self, path: PathId) -> PathId {
        self.state.row_source_path(path)
    }

    /// Looks up one live list-backed record projection, including chained
    /// projections. A vector component is carried separately from record indices.
    pub fn resolve_write_lens(&self, path: PathId) -> Option<(PathId, crate::StackPath)> {
        self.state.fields(path)?;
        self.is_writable(path).then(|| self.field_address(path))?
    }

    /// Resolves a cancellation even when its row or source has retired. This
    /// address is for ending the original transaction only, never a new edit.
    pub fn resolve_cancel_lens(
        &self,
        tree: &UiTree,
        path: PathId,
    ) -> Option<(PathId, crate::StackPath)> {
        let lens = self.state.fields(path)?;
        if lens.owner.is_none() && !self.retiring_projections.get(&tree.id())?.contains(&path) {
            return None;
        }
        self.field_address(path)
    }

    fn field_address(&self, path: PathId) -> Option<(PathId, crate::StackPath)> {
        let lens = self.state.fields(path)?;
        let mut chain = [None; crate::MAX_INLINE_PATH_STEPS];
        let mut base = path;
        let mut depth = 0;
        while let Some(parent) = self.state.fields(base) {
            *chain.get_mut(depth)? = Some(parent);
            depth += 1;
            base = parent.base;
        }
        let component = self
            .public_value(lens.base)
            .and_then(|base| lens.vector_input(base));
        let mut steps = crate::StackPath::default();
        for (i, parent) in chain[..depth].iter().enumerate().rev() {
            let fields = &parent.as_ref()?.fields;
            let len = fields.len() - usize::from(i == 0 && component.is_some());
            for field in &fields[..len] {
                steps = steps.descend(crate::PathStep::Index(field.ordinal)).ok()?;
            }
        }
        if let Some((_, channel)) = component {
            steps = steps.select_channel(channel);
        }
        Some((base, steps))
    }

    /// Resolves a projected row field into its backing list, row index, and field name.
    pub fn row_field_binding(&self, path: PathId) -> Option<(PathId, usize, &str)> {
        let lens = self.state.fields(path)?;
        let [row, field] = lens.fields.as_slice() else {
            return None;
        };
        row.name
            .is_none()
            .then_some((lens.base, row.ordinal, field.name.as_deref()?))
    }

    pub(crate) fn register_mount_row_writer(&mut self, mount: MountToken, source: PathId) -> bool {
        self.slot(source).is_some()
            && self
                .mounts
                .get_mut(&mount)
                .is_some_and(|mount| mount.transactional_row_sources.insert(source))
    }

    pub(crate) fn registered_row_writer(&self, projection: PathId, source: PathId) -> bool {
        self.state
            .row(projection)
            .and_then(|row| self.mounts.get(&row.owner))
            .is_some_and(|mount| mount.transactional_row_sources.contains(&source))
    }

    pub(crate) fn projected_host_source(&self, path: PathId) -> Option<PathId> {
        let base = self.vector_projection(path).map_or(path, |(base, _)| base);
        if self.row_projection(base).is_some() {
            let host = self.row_source_path(base);
            return (self.origin(path) == Some(Host) || self.registered_row_writer(base, host))
                .then_some(host);
        }
        let (host, _, _) = self.row_field_binding(path)?;
        let lens = self.state.fields(path)?;
        let owner = self.mounts.get(&lens.owner?)?;
        let parent = owner
            .bundle_parent
            .and_then(|parent| self.mounts.get(&parent));
        (self.origin(host) == Some(Host)
            || parent
                .unwrap_or(owner)
                .transactional_row_sources
                .contains(&host))
        .then_some(host)
    }

    /// Returns the base value path and component backing a controller's scalar path.
    pub fn vector_projection(&self, path: PathId) -> Option<(PathId, VectorChannel)> {
        let lens = self.state.fields(path)?;
        let [field] = lens.fields.as_slice() else {
            return None;
        };
        let channel = VectorChannel::from_index(field.ordinal)?;
        self.public_value(lens.base)?
            .as_vector()?
            .get(channel.index())?;
        Some((lens.base, channel))
    }

    /// Keeps only projections still needed to deliver edits queued by unmounting.
    pub(crate) fn preserve_unmount_edits(&mut self, tree: &UiTree, token: MountToken) {
        let pending = self.queued_projections(tree);
        let Some(mount) = self.mounts.get_mut(&token) else {
            return;
        };
        let held: SmallVec<[_; 4]> = pending
            .into_iter()
            .filter(|path| mount.projected.remove(path) | mount.next_projections.remove(path))
            .collect();
        for path in held {
            self.hold_projection(tree.id(), path);
        }
    }

    pub(super) fn queued_projections(&self, tree: &UiTree) -> FxHashSet<PathId> {
        let open = self
            .published_begins
            .iter()
            .filter(|(key, _)| key.0 == tree.id())
            .flat_map(|(_, begins)| begins.iter().map(|begin| &begin.action));
        let deferred = self
            .deferred_frame_actions
            .get(&tree.id())
            .into_iter()
            .flat_map(|staged| staged.actions.iter().map(|item| &item.action));
        let mut pending =
            self.action_projections(tree.pending_actions().iter().chain(open).chain(deferred));
        let writer_paths = tree
            .queued_authored_input()
            .1
            .iter()
            .filter_map(|stamp| stamp.edit.as_ref()?.writer)
            .chain(
                self.published_begins
                    .iter()
                    .filter(|(key, _)| key.0 == tree.id())
                    .flat_map(|(_, begins)| begins.iter().filter_map(|begin| begin.writer)),
            );
        for writer in writer_paths {
            match writer {
                WriterAuthority::HostPath(path)
                | WriterAuthority::ProjectedHostPath { local: path, .. }
                | WriterAuthority::MountedLocalPath(path) => {
                    self.collect_projection_paths(path, &mut pending)
                }
                _ => {}
            }
        }
        if let Some(batch) = &self.batch {
            pending.extend(&batch.action_projections);
        }
        pending
    }

    fn action_projections<'a>(
        &self,
        actions: impl IntoIterator<Item = &'a UiAction>,
    ) -> FxHashSet<PathId> {
        let mut pending = FxHashSet::default();
        for action in actions {
            if let UiAction::SetPath { path, .. } = action {
                self.collect_projection_paths(*path, &mut pending);
            }
        }
        pending
    }

    fn collect_projection_paths(&self, mut path: PathId, pending: &mut FxHashSet<PathId>) {
        while let Some(projection) = self.state.projections.get(&path) {
            let parent = projection.parent();
            if !pending.insert(path) {
                break;
            }
            if matches!(projection, Projection::Fields(_))
                && !self.state.projections.contains_key(&parent)
                && self.origin(parent) == Some(Local)
            {
                pending.insert(parent);
            }
            path = parent;
        }
    }

    pub(crate) fn hold_staged_action_projections<'a>(
        &mut self,
        tree: &'a UiTree,
        actions: impl Iterator<Item = &'a UiAction>,
    ) {
        let pending = self.action_projections(actions.chain(tree.pending_actions()));
        if let Some(batch) = &mut self.batch {
            batch.action_projections.extend(pending);
        }
    }

    pub(super) fn hold_projection(&mut self, tree: TreeId, path: PathId) {
        self.state.detach_projection_owner(path);
        self.retiring_projections
            .entry(tree)
            .or_default()
            .insert(path);
    }

    pub(crate) fn release_delivered_projections(&mut self, tree: &UiTree) {
        let Some(retiring) = self.retiring_projections.remove(&tree.id()) else {
            return;
        };
        let pending = self.queued_projections(tree);
        for path in retiring {
            if pending.contains(&path) {
                self.retiring_projections
                    .entry(tree.id())
                    .or_default()
                    .insert(path);
            } else {
                self.retire_projection(path);
            }
        }
    }

    pub(super) fn retire_projection(&mut self, path: PathId) {
        self.retire_local_path(path);
        self.reset_source(path);
        self.remove_path_slot(path);
    }

    pub(super) fn remove_path_slot(&mut self, path: PathId) {
        self.settled_text_writes.remove(&path);
        self.unsubscribe_fallback(path);
        self.mark_bundle_change(path);
        self.state.forget_projection(path);
        self.state.topology.remove(&path);
        let Some(index) = self.state.interner.remove(path, true) else {
            return;
        };
        self.state.paths[index] = PathState::default();
        self.state.values.replace(index, Null);
        if let Some(attributions) = &mut self.attributions {
            attributions.remove(path);
        }
    }

    pub(super) fn row_key_fields(&self, list: PathId) -> impl Iterator<Item = &SmolStr> {
        let projected = self
            .state
            .rows
            .get(&list)
            .into_iter()
            .flat_map(|rows| rows.keys());
        let watched = self
            .row_watches
            .get(&list)
            .into_iter()
            .flat_map(|owners| owners.values().flatten());
        projected.chain(watched)
    }

    pub(super) fn set_row_field(
        &mut self,
        mut path: PathId,
        value: UiValue,
        source: Option<(WriteSource, Option<TransactionId>)>,
    ) -> Option<bool> {
        if !self.is_writable(path) || !value_is_finite(&value) || !valid_host_value(&value) {
            return None;
        }
        // Resolve every keyed index before borrowing the backing list mutably.
        // Projection slots are snapshots and must not be edited independently.
        let mut edits = SmallVec::<[(usize, SmolStr); 2]>::new();
        while let Some(projection) = self.state.row(path) {
            edits.push((self.state.row_index(projection)?, projection.field.clone()));
            path = projection.list;
        }
        let &(index, _) = edits.last()?;
        let slot = self.state.interner.index(path)?;
        let root = self.state.values.get(slot)?;
        let row = root.as_list()?.get(index)?;
        let mut parent = root;
        for (index, field) in edits[1..].iter().rev() {
            parent = row_field(parent.as_list()?.get(*index)?, field)?;
        }
        let (leaf, field) = &edits[0];
        let leaf_row = parent.as_list()?.get(*leaf)?;
        let (parent, key) = match field.rsplit_once('.') {
            Some((prefix, key)) => (
                prefix.split('.').try_fold(leaf_row, |value, part| {
                    let UiValue::Object(fields) = value else {
                        return None;
                    };
                    fields.get(part)
                })?,
                key,
            ),
            None => (leaf_row, field.as_str()),
        };
        let UiValue::Object(fields) = parent else {
            return None;
        };
        if fields.get(key).is_some_and(|old| values_equal(old, &value)) {
            return Some(false);
        }
        let keys: SmallVec<[_; 2]> = self
            .row_key_fields(path)
            .map(|key| row_key(row, key))
            .collect();
        let mut inherited = self.state.values.shared(slot).map(|v| v.as_ref().clone());
        self.touch(path);
        let root = match &mut inherited {
            Some(root) => root,
            None => self.state.values.dynamic_mut(slot)?,
        };
        let (object, key) = row_edit_target(root, &edits)?;
        let previous = match object.get_mut(key) {
            Some(field) => Some(std::mem::replace(field, value)),
            None => object.insert(key.into(), value),
        };
        if !valid_host_value(root)
            || self.state.paths[slot]
                .extern_refs
                .as_ref()
                .is_some_and(|(contract, _)| !contract.accepts_value(root))
        {
            // The path to the parent is unchanged even if this inserted a new field.
            let (object, key) = row_edit_target(root, &edits)?;
            if let Some(old) = previous {
                *object.get_mut(key)? = old;
            } else {
                object.remove(key);
            }
            return None;
        }
        if let Some(candidate) = inherited {
            self.state.values.replace(slot, candidate);
        }
        let row = self.state.values.get(slot)?.as_list()?.get(index)?;
        let stable = self
            .row_key_fields(path)
            .zip(keys)
            .all(|(key, old)| row_key(row, key) == old);
        self.state.paths[slot].initialized = true;
        self.state.paths[slot].revision = self.state.paths[slot].revision.wrapping_add(1);
        let cause = self.source_write_attribution(path, source);
        self.value_changed_from(path, None, stable.then_some(index), cause);
        Some(true)
    }

    pub(crate) fn allocate_value_lens(
        &mut self,
        token: MountToken,
        base: PathId,
        fields: SmallVec<[ValueField; 2]>,
    ) -> Option<PathId> {
        let origin = self.origin(base)?;
        let _ = self.mounts.get(&token)?;
        let lens = FieldPath {
            owner: Some(token),
            base,
            fields,
        };
        let value = self
            .public_value(base)
            .and_then(|value| lens.vector_input(value))
            .and_then(|(value, channel)| channel.project(value))
            .unwrap_or(Null);
        let (path, index) = self.state.interner.insert_anonymous();
        self.init_path_slot(
            path,
            index,
            PathState {
                origin,
                ..Default::default()
            },
            value,
        );
        self.state
            .projection_children
            .entry(base)
            .or_default()
            .push(path);
        self.state
            .projections
            .insert(path, Projection::Fields(lens));
        self.mounts.get_mut(&token)?.owned_paths.insert(path);
        Some(path)
    }
}

impl StoreState {
    pub(super) fn row_source_path(&self, mut path: PathId) -> PathId {
        while let Some(parent) = self.projection_parent(path) {
            path = parent;
        }
        path
    }

    pub(super) fn projection_parent(&self, path: PathId) -> Option<PathId> {
        self.projections.get(&path).map(Projection::parent)
    }

    pub(super) fn row(&self, path: PathId) -> Option<&KeyedField> {
        match self.projections.get(&path)? {
            Projection::Row(row) => Some(row),
            Projection::Fields(_) => None,
        }
    }

    pub(super) fn fields(&self, path: PathId) -> Option<&FieldPath> {
        match self.projections.get(&path)? {
            Projection::Fields(fields) => Some(fields),
            Projection::Row(_) => None,
        }
    }

    // Keep old paths readable until delivery while allowing a new owner to bind the same row.
    pub(super) fn detach_projection_owner(&mut self, path: PathId) {
        match self.projections.get_mut(&path) {
            None => {}
            Some(Projection::Fields(fields)) => fields.owner = None,
            Some(Projection::Row(projection)) => {
                let detached = MountToken(next_id());
                let Some(fields) = self
                    .rows
                    .get_mut(&projection.list)
                    .and_then(|lists| lists.get_mut(&projection.key_field))
                    .and_then(|keys| keys.get_mut(&projection.key))
                else {
                    return;
                };
                fields
                    .paths
                    .remove(&(projection.owner, projection.field.clone()));
                fields
                    .paths
                    .insert((detached, projection.field.clone()), path);
                projection.owner = detached;
            }
        }
    }

    pub(super) fn staged_projection(
        &self,
        mut path: PathId,
        values: &FxHashMap<PathId, UiValue>,
    ) -> Option<UiValue> {
        let mut projections = SmallVec::<[PathId; 8]>::new();
        loop {
            if let Some(value) = values.get(&path) {
                let mut current = value;
                let mut paths = projections.into_iter().rev();
                while let Some(path) = paths.next() {
                    let projected = match &self.projections[&path] {
                        Projection::Fields(lens) => {
                            if let Some((vector, channel)) = lens.vector_input(current) {
                                // A scalar channel has no further field or row projections.
                                return Some(if paths.len() == 0 {
                                    channel.project(vector).unwrap_or(Null)
                                } else {
                                    Null
                                });
                            }
                            lens.fields
                                .iter()
                                .try_fold(current, |value, field| field.get(value))
                        }
                        Projection::Row(row) => current.as_list().and_then(|rows| {
                            let index = unique_row_index(rows, &row.key_field, &row.key)?;
                            row_field(&rows[index], &row.field)
                        }),
                    };
                    let Some(next) = projected else {
                        return Some(Null);
                    };
                    current = next;
                }
                return Some(current.clone());
            }
            projections.push(path);
            path = self.projection_parent(path)?;
        }
    }

    pub(super) fn row_index(&self, projection: &KeyedField) -> Option<usize> {
        let index = self
            .rows
            .get(&projection.list)?
            .get(&projection.key_field)?
            .get(&projection.key)?
            .index
            .filter(|&index| index != usize::MAX)?;
        let row = value_at(self.value_slots(), projection.list)
            .as_list()?
            .get(index)?;
        (row_key(row, &projection.key_field).as_ref() == Some(&projection.key)).then_some(index)
    }

    pub(super) fn forget_projection(&mut self, path: PathId) {
        let projection = match self.projections.remove(&path) {
            None => return,
            Some(Projection::Fields(lens)) => {
                if let Entry::Occupied(mut entry) = self.projection_children.entry(lens.base) {
                    entry.get_mut().retain(|id| *id != path);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
                return;
            }
            Some(Projection::Row(row)) => row,
        };
        let Some(lists) = self.rows.get_mut(&projection.list) else {
            return;
        };
        let Some(keys) = lists.get_mut(&projection.key_field) else {
            return;
        };
        let Some(row) = keys.get_mut(&projection.key) else {
            return;
        };
        row.paths.remove(&(projection.owner, projection.field));
        if row.paths.is_empty() {
            keys.remove(&projection.key);
        }
        if keys.is_empty() {
            lists.remove(&projection.key_field);
        }
        if lists.is_empty() {
            self.rows.remove(&projection.list);
        }
    }

    pub(super) fn projected_values(
        &mut self,
        list: PathId,
        index: Option<usize>,
        updates: &mut ProjectionUpdates,
    ) {
        let Some(lists) = self.rows.get_mut(&list) else {
            return;
        };
        let Some(slot) = self.interner.index(list) else {
            return;
        };
        let rows = self
            .values
            .get(slot)
            .and_then(UiValue::as_list)
            .unwrap_or_default();
        for (key_field, keys) in lists {
            if let Some(index) = index {
                let Some(row) = rows.get(index) else {
                    return;
                };
                if let Some(fields) = row_key(row, key_field).and_then(|key| keys.get(&key))
                    && fields.index == Some(index)
                {
                    collect_row_fields(fields, Some(row), list, updates);
                }
            } else {
                refresh_row_indices(rows, key_field, keys);
                for fields in keys.values() {
                    collect_row_fields(
                        fields,
                        fields.index.and_then(|idx| rows.get(idx)),
                        list,
                        updates,
                    );
                }
            }
        }
    }
}

fn row_edit_target<'a, 'b>(
    mut root: &'a mut UiValue,
    edits: &'b [(usize, SmolStr)],
) -> Option<(
    &'a mut std::collections::BTreeMap<SmolStr, UiValue>,
    &'b str,
)> {
    for (depth, (index, field)) in edits.iter().enumerate().rev() {
        let UiValue::List(rows) = root else {
            return None;
        };
        root = Arc::make_mut(rows).get_mut(*index)?;
        let mut parts = field.split('.').peekable();
        while let Some(key) = parts.next() {
            let UiValue::Object(fields) = root else {
                return None;
            };
            let fields = Arc::make_mut(fields);
            if depth == 0 && parts.peek().is_none() {
                return Some((fields, key));
            }
            root = fields.get_mut(key)?;
        }
    }
    None
}

pub(super) fn edit_row_field(
    row: &UiValue,
    field: &str,
    value: UiValue,
) -> Result<Option<UiValue>, InspectionWriteError> {
    if row_field(row, field).is_some_and(|old| values_equal(old, &value)) {
        return Ok(None);
    }
    let mut edited = row.clone();
    replace_row_field(&mut edited, field, value)
        .then_some(Some(edited))
        .ok_or(InspectionWriteError::InvalidProjection)
}

pub(super) fn refresh_row_indices(
    rows: &[UiValue],
    key_field: &str,
    keys: &mut FxHashMap<ValueKey, RowFields>,
) {
    for fields in keys.values_mut() {
        fields.index = None;
    }
    for (index, row) in rows.iter().enumerate() {
        if let Some(fields) = row_key(row, key_field).and_then(|key| keys.get_mut(&key)) {
            fields.index = Some(if fields.index.is_none() {
                index
            } else {
                usize::MAX
            });
        }
    }
}

fn collect_row_fields(
    fields: &RowFields,
    row: Option<&UiValue>,
    list: PathId,
    updates: &mut ProjectionUpdates,
) {
    updates.extend(fields.paths.iter().map(|((_, field), &path)| {
        let value = row
            .and_then(|row| row_field(row, field))
            .cloned()
            .unwrap_or(Null);
        (path, value, list)
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(store: &mut DataStore, tree: &UiTree) -> MountToken {
        let token = MountToken(next_id());
        store
            .register_mount(tree.id(), token, &MountId("owner".into()))
            .unwrap();
        token
    }

    fn field(ordinal: usize, name: &str) -> ValueField {
        ValueField {
            ordinal,
            name: Some(name.into()),
        }
    }

    fn object(x: f32) -> UiValue {
        UiValue::from(BTreeMap::from([("pos".into(), UiValue::Vec2([x, 7.]))]))
    }

    #[test]
    fn chained_row_vector_preserves_the_scalar_action_until_cancel_delivery() {
        use fret_core::{CommitPolicy, ValueEdit, WriteBinding};
        let mut store = DataStore::new();
        let mut tree = UiTree::new();
        let token = mount(&mut store, &tree);
        let source = tree.spawn(NodeKind::Box, Default::default());
        let root = store.path("items");
        let row = UiValue::from(BTreeMap::from([
            ("id".into(), I64(1)),
            ("pos".into(), UiValue::Vec2([2., 3.])),
        ]));
        assert!(store.set(root, UiValue::from(vec![row])));
        let position = store
            .project_row(root, "id", &ValueKey::I64(1), 0, "pos")
            .unwrap();
        let x = store
            .allocate_value_lens(token, position, smallvec::smallvec![field(0, "x")])
            .unwrap();
        tree.set_write_bindings(
            source,
            &[(
                "value".into(),
                WriteBinding {
                    path: x,
                    commit: CommitPolicy::Change,
                },
            )],
        );
        assert!(tree.edit_bound_value(
            source,
            "value",
            ValueEdit {
                mode: EditMode::RelativeDelta(1.),
                phase: EditPhase::Begin,
                trigger: CommitPolicy::Change,
                source_kind: Default::default()
            }
        ));
        let frame = store.publish_frame(&mut tree, []).unwrap();
        let [event] = frame.actions.as_slice() else {
            panic!("missing begin")
        };
        assert_eq!(
            event.writer,
            Some(WriterAuthority::ProjectedHostPath {
                local: x,
                host: root
            })
        );
        assert!(
            matches!(event.resolve_write(&tree, &store), Some(UiAction::SetPath {path, mode: EditMode::RelativeDelta(1.),channel:Some(VectorChannel::X),..}) if path==x)
        );
        store.hold_projection(tree.id(), x);
        assert!(store.set(root, UiValue::from(Vec::<UiValue>::new())));
        assert!(tree.remove_subtree(source));
        let frame = store.publish_frame(&mut tree, []).unwrap();
        let [event] = frame.actions.as_slice() else {
            panic!("missing cancel")
        };
        assert!(
            matches!(event.resolve_write(&tree, &store), Some(UiAction::SetPath {path, phase:EditPhase::Cancel,..}) if path==x)
        );
        assert!(store.resolve_write_lens(x).is_none());
        assert!(store.resolve_cancel_lens(&tree, x).is_some());
    }

    #[test]
    fn invalid_row_prefix_does_not_enter_the_publication_journal() {
        let mut store = DataStore::new();
        let mut tree = UiTree::new();
        let list = store.path("rows");
        let row = UiValue::from(BTreeMap::from([
            ("id".into(), I64(1)),
            ("scalar".into(), I64(2)),
        ]));
        assert!(store.set(list, UiValue::from(vec![row])));
        for field in ["scalar.child", "absent.child"] {
            let path = store
                .project_row(list, "id", &ValueKey::I64(1), 0, field)
                .unwrap();
            store
                .try_publish_projection(&mut tree, [], |store| {
                    assert!(store.try_set(path, I64(3)).is_err());
                    assert!(!store.journal.as_ref().unwrap().touched.contains_key(&list));
                })
                .unwrap();
        }
    }

    #[test]
    fn inspected_channels_validate_the_scalar_before_rebuilding_the_vector() {
        let mut store = DataStore::new();
        let tree = UiTree::new();
        let token = mount(&mut store, &tree);
        let pos = store.path("pos");
        let obj = store.path("obj");
        assert!(store.set(pos, UiValue::Vec2([1., 7.])));
        assert!(store.set(obj, object(1.)));
        let x = store
            .allocate_value_lens(token, pos, smallvec::smallvec![field(0, "x")])
            .unwrap();
        let nested = store
            .allocate_value_lens(
                token,
                obj,
                smallvec::smallvec![field(4, "pos"), field(0, "x")],
            )
            .unwrap();
        for path in [x, nested] {
            for (edit, expected) in [
                (UiValue::F64(2.5), 2.5),
                (I64(3), 3.),
                (UiValue::U64(4), 4.),
            ] {
                assert!(store.edit_inspected_path(path, edit).unwrap());
                assert_eq!(store.get(path), Some(&UiValue::F64(expected)));
            }
            assert_eq!(
                store.edit_inspected_path(path, UiValue::F64(f64::NAN)),
                Err(InspectionWriteError::NonFinite)
            );
            assert!(matches!(
                store.edit_inspected_path(path, Bool(true)),
                Err(InspectionWriteError::TypeMismatch { .. })
            ));
        }
        assert_eq!(store.get(pos), Some(&UiValue::Vec2([4., 7.])));
        assert_eq!(store.get(obj), Some(&object(4.)));
    }

    #[test]
    fn vector_channels_follow_borrowed_fields_and_keyed_rows_in_both_directions() {
        for keyed in [false, true] {
            let mut store = DataStore::new();
            let tree = UiTree::new();
            let token = mount(&mut store, &tree);
            let root = store.path("root");
            let value = |x| {
                if keyed {
                    UiValue::from(vec![UiValue::from(BTreeMap::from([
                        ("id".into(), I64(1)),
                        ("data".into(), object(x)),
                    ]))])
                } else {
                    object(x)
                }
            };
            assert!(store.set(root, value(1.)));
            let base = if keyed {
                store
                    .project_row(root, "id", &ValueKey::I64(1), 0, "data")
                    .unwrap()
            } else {
                root
            };
            let inner = store
                .allocate_value_lens(token, base, smallvec::smallvec![field(4, "pos")])
                .unwrap();
            let leaf = store
                .allocate_value_lens(token, inner, smallvec::smallvec![field(0, "x")])
                .unwrap();
            let reader = store.bundle_changes.subscribe(vec![leaf]).unwrap();
            assert!(store.set(leaf, UiValue::F64(99.)));
            assert_eq!(store.get(root), Some(&value(99.)));
            assert_eq!(store.get(leaf), Some(&UiValue::F64(99.)));
            assert!(reader.any_pending(&store, |path| path == leaf));
            reader.drain(&store, |_| {});
            assert!(store.set(root, value(42.)));
            assert_eq!(store.get(leaf), Some(&UiValue::F64(42.)));
            assert!(reader.any_pending(&store, |path| path == leaf));
            assert!(store.edit_inspected_path(leaf, I64(6)).unwrap());
            assert_eq!(store.get(root), Some(&value(6.)));
        }
    }

    #[test]
    fn privacy_reaches_non_channel_fields_and_nested_row_lenses() {
        let mut store = DataStore::new();
        let mut tree = UiTree::new();
        let token = mount(&mut store, &tree);
        let binding_owner = MountToken::default();
        store
            .register_mount(tree.id(), binding_owner, &MountId("reader".into()))
            .unwrap();
        let node = tree.spawn(NodeKind::Box, Default::default());
        let user = store.path("user");
        let list = store.path("list");
        let data = UiValue::from(BTreeMap::from([("name".into(), I64(1))]));
        assert!(store.set(user, data.clone()));
        assert!(store.set(
            list,
            UiValue::from(vec![UiValue::from(BTreeMap::from([
                ("id".into(), I64(1)),
                ("data".into(), data)
            ]))])
        ));
        let row = store
            .project_row(list, "id", &ValueKey::I64(1), 0, "")
            .unwrap();
        let inner = store
            .allocate_value_lens(token, row, smallvec::smallvec![field(5, "data")])
            .unwrap();
        for (root, base) in [(user, user), (list, inner)] {
            let leaf = store
                .allocate_value_lens(token, base, smallvec::smallvec![field(4, "name")])
                .unwrap();
            let reader = store.bundle_changes.subscribe(vec![leaf]).unwrap();
            store.replace_bindings(&tree, node, [("value".into(), leaf, None)]);
            for privacy in [PathPrivacy::Secret, PathPrivacy::Public] {
                store
                    .mount_changes_mut(binding_owner)
                    .unwrap()
                    .privacy_dirty = false;
                assert!(store.set_privacy(root, privacy));
                assert_eq!(
                    store.mount_changes(binding_owner).unwrap().privacy_dirty,
                    privacy == PathPrivacy::Secret
                );
                assert_eq!(store.privacy(leaf), Some(privacy));
                assert_eq!(
                    store.is_diagnostic_redacted(leaf),
                    privacy == PathPrivacy::Secret
                );
                assert!(reader.any_pending(&store, |path| path == leaf));
                reader.drain(&store, |_| {});
            }
        }
    }

    #[test]
    fn staged_fields_follow_keyed_rows_and_detach_without_losing_queued_addresses() {
        let mut store = DataStore::new();
        let tree = UiTree::new();
        let token = MountToken(next_id());
        store
            .register_mount(tree.id(), token, &MountId("owner".into()))
            .unwrap();
        let list = store.path("items");
        let row = |id: i64, value: i64| {
            UiValue::Object(Arc::new(BTreeMap::from([
                ("id".into(), id.into()),
                (
                    "data".into(),
                    UiValue::from(vec![UiValue::from(vec![UiValue::I64(value)])]),
                ),
            ])))
        };
        assert!(store.set(list, UiValue::from(vec![row(1, 10), row(2, 20)])));
        let keyed = store
            .project_row(list, "id", &ValueKey::I64(1), 0, "data")
            .unwrap();
        let first = || {
            smallvec::smallvec![ValueField {
                ordinal: 0,
                name: None
            }]
        };
        let inner = store.allocate_value_lens(token, keyed, first()).unwrap();
        let leaf = store.allocate_value_lens(token, inner, first()).unwrap();
        assert_eq!(store.row_source_path(leaf), list);
        let mut staged = StagedWrites::default();
        store
            .stage_value(
                &mut staged,
                list,
                UiValue::from(vec![row(2, 20), row(1, 11)]),
                None,
            )
            .unwrap();
        assert_eq!(store.staged_value(&staged, leaf), Some(11.into()));
        store
            .stage_value(&mut staged, leaf, 12.into(), None)
            .unwrap();
        assert_eq!(store.get(leaf), Some(&10.into()));
        assert!(store.publish_staged_writes(staged));
        assert_eq!(store.get(leaf), Some(&12.into()));
        assert_eq!(store.revision(leaf), store.revision(keyed));
        let mut pending = FxHashSet::default();
        store.collect_projection_paths(leaf, &mut pending);
        assert_eq!(pending, [leaf, inner, keyed].into_iter().collect());
        store.hold_projection(tree.id(), leaf);
        assert_eq!(store.get(leaf), Some(&12.into()));
        assert!(!store.set(leaf, 13.into()));
        assert!(matches!(
            store.stage_value(&mut StagedWrites::default(), leaf, 13.into(), None),
            Err(InspectionWriteError::ReadOnly)
        ));
        store.release_delivered_projections(&tree);
        assert!(store.get(leaf).is_none());
        assert!(!store.state.projection_children.contains_key(&inner));
    }
}
