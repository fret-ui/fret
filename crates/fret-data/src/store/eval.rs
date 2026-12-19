//! Expression evaluation, checked faults, and derived work.

use super::subscriptions::binding_can_run;
use super::*;

data_records! {
    [PartialEq] pub(crate) struct Computed {
        pub expr: Expr, pub max_string_bytes: usize, pub authored: bool,
        pub(super) buffered: Option<BufferedFormat>,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
/// Cumulative arithmetic and animation delay faults recorded by the store.
pub struct EvaluationFaultCounts {
    /// Number of operations with a zero divisor.
    pub zero_divisor: u64,
    /// Number of checked integer overflows.
    pub integer_overflow: u64,
    /// Number of non-finite arithmetic results.
    pub non_finite: u64,
    /// Number of clamp calls with inverted bounds.
    pub inverted_clamp: u64,
    /// Number of animation delays outside their admitted range.
    pub animation_delay_out_of_range: u64,
}

impl EvaluationFaultCounts {
    pub(super) fn record(&mut self, fault: crate::expr::EvalFault) {
        use crate::expr::EvalFault::*;
        let count = match fault {
            ZeroDivisor => &mut self.zero_divisor,
            IntegerOverflow => &mut self.integer_overflow,
            NonFinite => &mut self.non_finite,
            InvertedClamp => &mut self.inverted_clamp,
            InvalidExpression | MissingInput | IncompatibleType | OutOfBounds
            | ArithmeticDomain | ScratchExhausted | BudgetExceeded | Localization => return,
        };
        *count = count.saturating_add(1);
    }
}

#[derive(Default)]
pub(super) struct ParkedReaders {
    work: SmallVec<[PathId; 4]>,
    seen: FxHashSet<PathId>,
}

pub(super) type Topology = FxHashMap<PathId, DependentList>;
enum DerivedValue {
    Value(UiValue),
    Formatted,
}

impl Computed {
    accessors! {
        pub(crate) fn new(expr: Expr, limit: Option<usize>) -> Self = Self {
            buffered: BufferedFormat::compile(&expr),
            expr, max_string_bytes: limit.unwrap_or(usize::MAX),
            authored: false,
        };
    }
}

impl DataStore {
    /// Aggregate presentation faults without expression values or private source locations.
    pub fn evaluation_faults(&self) -> EvaluationFaultCounts {
        self.evaluation_faults
    }

    pub(crate) fn record_presentation_fault(&mut self, fault: crate::expr::EvalFault) {
        self.evaluation_faults.record(fault);
    }

    pub(crate) fn record_animation_delay_faults(&mut self, count: u64) {
        let faults = &mut self.evaluation_faults.animation_delay_out_of_range;
        *faults = faults.saturating_add(count);
    }

    accessors! {
        /// Validates the proposed graph before changing any values, edges, or queued work.
        /// The last replacement for a path wins. Changed expressions invalidate cached results
        /// along their dependent paths before evaluation resumes.
        pub fn replace_computed(&mut self, replacements: impl IntoIterator<Item = (PathId, Option<Expr>)>) -> Result<(), StoreError> = {
            self.reap_dropped_mounts();
            self.replace_computed_internal(replacements.into_iter().map(|(path, expr)| {
                (path, expr.map(|expr| Computed::new(expr, None)))
            }))
        };
    }
    accessors! {
        pub(crate) fn replace_computed_internal(&mut self, replacements: impl IntoIterator<Item = (PathId, Option<Computed>)>) -> Result<(), StoreError> = {
            let mut changes = FxHashMap::default();
            for (path, replacement) in replacements {
                let slot = self.slot(path).ok_or(StoreError::InvalidPath(path))?;
                if slot.computed.as_deref() == replacement.as_ref() {
                    changes.remove(&path);
                    continue;
                }
                let system = self.resolve_path(path).map_or(slot.origin == Token, is_system_token);
                if slot.origin == Asset || self.state.projections.contains_key(&path) || system {
                    return Err(StoreError::InvalidPath(path));
                }
                if slot.extern_refs.is_some() { return Err(StoreError::Extern(path)); }
                changes.insert(path, replacement);
            }
            if changes.is_empty() { return Ok(()); }

            for dep in changes.values().flatten().flat_map(|computed| computed.expr.dependencies()) {
                self.slot(dep).ok_or(StoreError::InvalidPath(dep))?;
            }

            let expressions: FxHashMap<_, _> = self.state.derived_work.paths().iter().chain(changes.keys())
                .filter_map(|&path| {
                    let expr = changes.get(&path).map_or(self.slot(path)?.computed.as_deref(), Option::as_ref)?;
                    Some((path, expr))
                }).collect();
            let mut dependents = FxHashMap::<_, DependentList>::default();
            let mut graph = FxHashMap::<_, SmallVec<[PathId; 2]>>::default();
            let mut ranks = FxHashMap::default();
            let mut ready = Vec::new();
            for (&path, computed) in &expressions {
                let mut remaining = 0_usize;
                for dep in computed.expr.dependencies() {
                    if self.slot(dep).is_none() { continue; }
                    dependents.entry(dep).or_default().insert(path);
                    let source = self.state.row_source_path(dep);
                    if expressions.contains_key(&source) {
                        graph.entry(source).or_default().push(path);
                        remaining += 1;
                    }
                }
                ranks.insert(path, (1_usize, remaining));
                if remaining == 0 { ready.push(path); }
            }
            let mut visited = 0;
            while let Some(path) = ready.pop() {
                visited += 1;
                let rank = ranks.get(&path).ok_or(StoreError::InvalidPath(path))?.0 + 1;
                for next in graph.get(&path).into_iter().flatten() {
                    let (target, remaining) = ranks.get_mut(next).ok_or(StoreError::InvalidPath(*next))?;
                    *target = (*target).max(rank);
                    *remaining -= 1;
                    if *remaining == 0 { ready.push(*next); }
                }
            }
            if visited != ranks.len() { return Err(StoreError::Cycle); }
            let changed_paths = changes.iter().filter_map(|(&path, replacement)| {
                let old = self.slot(path)?.computed.as_ref().map(|computed| &computed.expr);
                let new = replacement.as_ref().map(|computed| &computed.expr);
                (old != new).then_some(path)
            }).collect();
            let mut order: Vec<_> = ranks.into_iter().map(|(path, (rank, _))| (rank, path)).collect();
            order.sort_unstable();
            let paths: Vec<_> = order.into_iter().map(|(_, path)| path).collect();
            let work = RankedWork::new(paths, |index_in_rank, path| {
                self.touch(path);
                let Some(index) = self.state.interner.index(path) else { return false; };
                let slot = &mut self.state.paths[index];
                slot.rank_index = index_in_rank as u32;
                if let Some(computed) = changes.remove(&path).flatten() {
                    slot.computed = Some(Arc::new(computed));
                    slot.queued = true;
                }
                slot.queued
            });
            let old = (
                mem::replace(&mut self.state.topology, dependents),
                mem::replace(&mut self.state.derived_work, work),
            );
            if let Some(journal) = &mut self.journal { journal.topology.get_or_insert(old); }
            for path in changes.into_keys() {
                self.reset_source(path);
                let Some(index) = self.state.interner.index(path) else { continue };
                let slot = &mut self.state.paths[index];
                slot.computed = None;
                slot.queued = false;
                if self.fallback.is_some() { self.subscribe_fallback(path); }
                if let Some(attributions) = &mut self.attributions {
                    attributions.take_pending(path, self.privacy_generation, self.journal.as_mut().map(|journal| &mut journal.attributions));
                }
            }
            // The new graph cannot account for values cached under the old dependencies.
            self.clear_derived_cache(changed_paths);
            Ok(())
        };
    }
}

impl DataStore {
    accessors! {
        pub(crate) fn evaluate_derived(&mut self, tree: &mut UiTree) -> usize = {
            self.reap_dropped_mounts();
            if self.batch.is_none() {
                self.sync_fallback();
                self.release_delivered_projections(tree);
            }
            self.prune_surface_environments(tree);
            self.sync_mount_input(tree);
            self.sync_localizer();
            self.sync_tree_language(tree);
            self.settle_on(Some(tree))
        };
        /// Settles shared derived values and patches pending bindings for this tree.
        pub fn flush(&mut self, tree: &mut UiTree) -> FlushStats = {
            let derived = self.evaluate_derived(tree);
            let (mut stats, mut revealed) = self.flush_bindings(tree, derived, None);
            while revealed {
                let derived = self.evaluate_derived(tree);
                let (caught_up, next) = self.flush_bindings(tree, derived, None);
                stats.accumulate(caught_up);
                revealed = next;
            }
            self.flush_compiled_textures(tree, &mut stats);
            self.flush_compiled_icons(tree, &mut stats);
            stats
        };
    }
}

impl DataStore {
    pub(crate) fn settle_on(&mut self, tree: Option<&UiTree>) -> usize {
        let mut count = 0;
        let mut next = 0;
        while let Some((bit, path)) = self.state.derived_work.next(next) {
            next = bit + 1;
            if tree.is_some_and(|tree| self.only_parked_readers(tree, path)) {
                continue;
            }
            self.touch(path);
            self.state.derived_work.set(bit, false);
            let Some(index) = self.state.interner.index(path) else {
                continue;
            };
            self.state.paths[index].queued = false;
            let state = &self.state;
            let slot = &state.paths[index];
            let Some(computed) = slot.computed.as_ref() else {
                continue;
            };
            let (max_bytes, authored) = (computed.max_string_bytes, computed.authored);
            let value = if let Some(format) = &computed.buffered
                && slot.can_buffer_format()
            {
                format
                    .write(state.value_slots(), &mut self.formatted, max_bytes)
                    .map(|()| DerivedValue::Formatted)
            } else {
                let previous = state
                    .values
                    .text(index)
                    .and_then(|_| state.values.get(index));
                state
                    .eval(&computed.expr, &mut self.scratch, previous, max_bytes)
                    .map(DerivedValue::Value)
            };
            match value {
                Ok(DerivedValue::Value(ref value)) if !value_is_finite(value) => {}
                Ok(value) => {
                    let cause = self.take_computed_cause(path);
                    let slot = &mut self.state.paths[index];
                    let cleared = slot.fault.take().is_some() && slot.secret.is_none();
                    slot.initialized = true;
                    let changed = match value {
                        DerivedValue::Value(value) => self.write_from(path, value, cause),
                        DerivedValue::Formatted => self.write_formatted(path, index, cause),
                    };
                    if cleared && !changed {
                        self.value_changed_from(path, None, None, cause);
                    }
                }
                Err(EvalError::Arithmetic(fault)) if authored => {
                    self.set_path_fault(path, Some(fault));
                }
                // Reactive host updates keep the last successful result and retry on the next change.
                Err(_) => {}
            }
            count += 1;
        }
        count
    }

    fn write_formatted(
        &mut self,
        path: PathId,
        index: usize,
        cause: Option<WriteAttribution>,
    ) -> bool {
        if self.state.values.text(index) == Some(self.formatted.as_str()) {
            return false;
        }
        self.state.values.set_text(index, &self.formatted);
        let slot = &mut self.state.paths[index];
        slot.revision = slot.revision.wrapping_add(1);
        self.value_changed_from(path, None, None, cause);
        true
    }

    /// Sets the recoverable read state independently of the last successful value.
    pub(crate) fn set_path_fault(&mut self, path: PathId, fault: Option<EvalFault>) -> bool {
        let Some(index) = self.state.interner.index(path) else {
            return false;
        };
        let cause = self.take_computed_cause(path);
        if self.state.paths[index].fault == fault {
            return false;
        }
        self.touch(path);
        let slot = &mut self.state.paths[index];
        slot.fault = fault;
        if slot.secret.is_none() {
            self.value_changed_from(path, None, None, cause);
        }
        true
    }

    fn take_computed_cause(&mut self, path: PathId) -> Option<WriteAttribution> {
        self.attributions.as_mut()?.take_pending(
            path,
            self.privacy_generation,
            self.journal
                .as_mut()
                .map(|journal| &mut journal.attributions),
        )
    }

    // Only public changes propagate to projections and readers.
    pub(super) fn path_dependents(&self, path: PathId) -> impl Iterator<Item = PathId> + '_ {
        self.state
            .topology
            .get(&path)
            .into_iter()
            .flat_map(DependentList::iter)
            .chain(
                self.state
                    .channel_readers
                    .get(&path)
                    .into_iter()
                    .flat_map(|channels| channels.values().copied()),
            )
            .chain(
                self.nested_vector_readers
                    .get(&path)
                    .into_iter()
                    .flatten()
                    .copied(),
            )
            .chain(
                self.state
                    .rows
                    .get(&path)
                    .into_iter()
                    .flat_map(|lists| lists.values())
                    .flat_map(|rows| rows.values())
                    .flat_map(|row| row.paths.values().copied()),
            )
    }

    pub(super) fn clear_derived_cache(&mut self, mut pending: SmallVec<[PathId; 8]>) {
        let mut visited = FxHashSet::default();
        while let Some(path) = pending.pop() {
            if !visited.insert(path) {
                continue;
            }
            pending.extend(self.path_dependents(path));
            let Some(index) = self.state.interner.index(path) else {
                continue;
            };
            if self.state.paths[index].computed.is_none() || !self.write(path, Null) {
                continue;
            }
            let slot = &mut self.state.paths[index];
            if !slot.queued {
                slot.queued = true;
                self.state.derived_work.set(slot.rank_index as usize, true);
            }
        }
    }

    pub(super) fn value_changed(
        &mut self,
        path: PathId,
        old: Option<&UiValue>,
        row_index: Option<usize>,
    ) {
        self.value_changed_with_kind(path, old, row_index, PublicWriteKind::Store);
    }

    pub(super) fn value_changed_with_kind(
        &mut self,
        path: PathId,
        old: Option<&UiValue>,
        row_index: Option<usize>,
        kind: PublicWriteKind,
    ) {
        self.value_changed_from_with_kind(path, old, row_index, None, kind);
    }

    pub(super) fn value_changed_from(
        &mut self,
        path: PathId,
        old: Option<&UiValue>,
        row_index: Option<usize>,
        cause: Option<WriteAttribution>,
    ) {
        self.value_changed_from_with_kind(path, old, row_index, cause, PublicWriteKind::Store);
    }

    fn value_changed_from_with_kind(
        &mut self,
        path: PathId,
        old: Option<&UiValue>,
        row_index: Option<usize>,
        cause: Option<WriteAttribution>,
        kind: PublicWriteKind,
    ) {
        let cause = cause.or_else(|| {
            self.attributions.as_ref()?;
            let epoch = self.batch.as_ref().map(|batch| batch.id);
            Some(WriteAttribution::new(
                WriteSource::Runtime,
                path,
                epoch,
                None,
            ))
        });
        let mut pending = mem::take(&mut self.projection_work);
        self.enqueue_value_change(path, old, row_index, cause, kind, &mut pending);
        while let Some((path, value, parent)) = pending.pop() {
            if let Some(Some(old)) = self.replace_value(path, value) {
                self.enqueue_value_change(
                    path,
                    Some(&old),
                    None,
                    cause.map(|cause| cause.through(parent)),
                    PublicWriteKind::Store,
                    &mut pending,
                );
            }
        }
        self.projection_work = pending;
    }

    fn enqueue_value_change(
        &mut self,
        path: PathId,
        old: Option<&UiValue>,
        row_index: Option<usize>,
        cause: Option<WriteAttribution>,
        kind: PublicWriteKind,
        pending: &mut ProjectionUpdates,
    ) {
        self.value_revision = self.value_revision.wrapping_add(1);
        self.mark_bundle_change(path);
        self.record_public_write(path, kind);
        if self.journal.is_none() {
            self.notify(path, old, row_index.is_none());
        }
        let state = &mut self.state;
        let mut attributions = self.attributions.as_mut().zip(cause);
        if let Some((attributions, cause)) = &mut attributions
            && let Some(index) = state.interner.index(path)
        {
            cause.revision = state.paths[index].revision;
            attributions.record(
                path,
                (self.privacy_generation, *cause),
                self.journal
                    .as_mut()
                    .map(|journal| &mut journal.attributions),
            );
        }
        for next in state
            .topology
            .get(&path)
            .into_iter()
            .flat_map(DependentList::iter)
        {
            let Some(idx) = state.interner.index(next) else {
                continue;
            };
            if let Some((attributions, cause)) = &mut attributions {
                attributions.queue(
                    next,
                    (self.privacy_generation, cause.through(path)),
                    self.journal
                        .as_mut()
                        .map(|journal| &mut journal.attributions),
                );
            }
            if !state.paths[idx].queued {
                if let Some(journal) = &mut self.journal {
                    journal.save(state, next);
                }
                let slot = &mut state.paths[idx];
                slot.queued = true;
                state.derived_work.set(slot.rank_index as usize, true);
            }
        }
        self.state.projected_values(path, row_index, pending);
        if let Some(readers) = self.state.channel_readers.get(&path) {
            let value = value_at(self.state.value_slots(), path);
            pending.extend(
                readers
                    .iter()
                    .map(|(&(channel, _), &id)| (id, channel.project(value).unwrap_or(Null), path)),
            );
        }
        if let Some(readers) = self.nested_vector_readers.get(&path) {
            let value = value_at(self.state.value_slots(), path);
            pending.extend(readers.iter().map(|&id| {
                let value = self.value_lenses[&id]
                    .vector_input(value)
                    .and_then(|(vector, channel)| channel.project(vector))
                    .unwrap_or(Null);
                (id, value, path)
            }));
        }
    }
}

impl StoreState {
    pub(super) fn value_equals(&self, path: PathId, value: &UiValue) -> bool {
        match self.interner.index(path) {
            Some(index) => self.value_equals_at(index, value),
            None => *value == Null,
        }
    }

    pub(super) fn value_equals_at(&self, index: usize, value: &UiValue) -> bool {
        self.values.equals(index, value, |left, right| {
            self.paths[index].values_equal(left, right)
        })
    }

    pub(super) fn is_redacted(&self, path: PathId) -> bool {
        let Some(index) = self.interner.index(path) else {
            return true;
        };
        if self.paths[index].secret.is_some() {
            return true;
        }
        if self.paths[index].computed.is_none() && self.projection_parent(path).is_none() {
            return false;
        }
        let mut pending = SmallVec::<[PathId; 8]>::from_slice(&[path]);
        let mut small_visited = SmallVec::<[PathId; 16]>::new();
        let mut large_visited: Option<FxHashSet<PathId>> = None;
        while let Some(current) = pending.pop() {
            let Some(index) = self.interner.index(current) else {
                return true;
            };
            if self.paths[index].secret.is_some() {
                return true;
            }
            let mut deps = self.privacy_dependencies(current).peekable();
            if deps.peek().is_some() {
                let inserted = if let Some(visited) = &mut large_visited {
                    visited.insert(current)
                } else if small_visited.contains(&current) {
                    false
                } else if small_visited.len() < 16 {
                    small_visited.push(current);
                    true
                } else {
                    let mut set: FxHashSet<PathId> = small_visited.iter().copied().collect();
                    let inserted = set.insert(current);
                    large_visited = Some(set);
                    inserted
                };
                if inserted {
                    pending.extend(deps);
                }
            }
        }
        false
    }

    pub(super) fn privacy_dependencies(&self, path: PathId) -> impl Iterator<Item = PathId> + '_ {
        let slot = self.interner.index(path).map(|index| &self.paths[index]);
        slot.and_then(|slot| slot.computed.as_deref())
            .into_iter()
            .flat_map(|computed| computed.expr.dependencies())
            .chain(self.projection_parent(path))
    }

    accessors! {
        pub(super) fn value_slots(&self) -> ValueSlots<'_> = ValueSlots::interned(&self.interner, &self.values, &self.paths);
        fn eval(&self, expr: &Expr, scratch: &mut EvalScratch, previous: Option<&UiValue>, max_bytes: usize) -> Result<UiValue, EvalError> =
            match expr {
                Expr::Direct(path) => {
                    let value = self.value_slots().read_owned(*path)?;
                    if value.as_str().is_some_and(|text| text.len() > max_bytes) { return Err(EvalError::StringLimit); }
                    Ok(value)
                }
                _ => expr.evaluate_limited(self.value_slots(), self.localizer.as_deref(), scratch, previous, max_bytes),
            };
        pub(super) fn eval_binding(&self, expr: &BindingExpr, scratch: &mut EvalScratch, previous: Option<&UiValue>, max_bytes: usize) -> Result<UiValue, EvalError> = match expr {
            BindingExpr::Direct(path) => {
                let value = self.value_slots().read_owned(*path)?;
                if !value.strings_fit(max_bytes) { return Err(EvalError::StringLimit); }
                Ok(value)
            }
            BindingExpr::Expr(expr) => expr.evaluate_limited(self.value_slots(), self.localizer.as_deref(), scratch, previous, max_bytes),
        };
    }
}

impl DataStore {
    pub(super) fn has_pending_derived_work(&self, tree: &UiTree) -> bool {
        let mut next = 0;
        while let Some((bit, path)) = self.state.derived_work.next(next) {
            next = bit + 1;
            if !self.only_parked_readers_ro(tree, path) {
                return true;
            }
        }
        false
    }

    fn only_parked_readers_ro(&self, tree: &UiTree, path: PathId) -> bool {
        if self
            .slot(path)
            .and_then(|slot| slot.computed.as_ref())
            .is_none_or(|computed| !computed.authored)
        {
            return false;
        }
        let mut work = SmallVec::<[PathId; 8]>::from_slice(&[path]);
        let mut small_seen = SmallVec::<[PathId; 16]>::new();
        let mut large_seen: Option<FxHashSet<PathId>> = None;
        let mut parked = false;
        while let Some(path) = work.pop() {
            let inserted = if let Some(seen) = &mut large_seen {
                seen.insert(path)
            } else if small_seen.contains(&path) {
                false
            } else if small_seen.len() < 16 {
                small_seen.push(path);
                true
            } else {
                let mut set: FxHashSet<PathId> = small_seen.iter().copied().collect();
                let inserted = set.insert(path);
                large_seen = Some(set);
                inserted
            };
            if !inserted {
                continue;
            }
            if self.watches.contains_key(&path) || self.row_watches.contains_key(&path) {
                return false;
            }
            for (&tree_id, partition) in &self.trees {
                let Some(readers) = partition.subs.paths.get(&path) else {
                    continue;
                };
                if tree_id != tree.id() {
                    return false;
                }
                for &(id, _) in readers.iter() {
                    let binding = &partition.subs.bindings[id];
                    if tree.kind(binding.node).is_none() {
                        continue;
                    }
                    if binding_can_run(tree, binding, &self.mounts) {
                        return false;
                    }
                    parked = true;
                }
            }
            for reader in self
                .state
                .topology
                .get(&path)
                .into_iter()
                .flat_map(DependentList::iter)
            {
                if self
                    .state
                    .interner
                    .index(reader)
                    .and_then(|index| self.state.paths[index].computed.as_ref())
                    .is_some_and(|computed| !computed.authored)
                {
                    return false;
                }
                work.push(reader);
            }
        }
        parked
    }

    fn only_parked_readers(&mut self, tree: &UiTree, path: PathId) -> bool {
        if self
            .slot(path)
            .and_then(|slot| slot.computed.as_ref())
            .is_none_or(|computed| !computed.authored)
        {
            return false;
        }
        let ParkedReaders { work, seen } = &mut self.parked_readers;
        work.clear();
        work.push(path);
        seen.clear();
        let mut parked = false;
        while let Some(path) = work.pop() {
            if !seen.insert(path) {
                continue;
            }
            if self.watches.contains_key(&path) || self.row_watches.contains_key(&path) {
                return false;
            }
            for (&tree_id, partition) in &self.trees {
                let Some(readers) = partition.subs.paths.get(&path) else {
                    continue;
                };
                if tree_id != tree.id() {
                    return false;
                }
                for &(id, _) in readers.iter() {
                    let binding = &partition.subs.bindings[id];
                    if tree.kind(binding.node).is_none() {
                        continue;
                    }
                    if binding_can_run(tree, binding, &self.mounts) {
                        return false;
                    }
                    parked = true;
                }
            }
            for reader in self
                .state
                .topology
                .get(&path)
                .into_iter()
                .flat_map(DependentList::iter)
            {
                if self
                    .state
                    .interner
                    .index(reader)
                    .and_then(|index| self.state.paths[index].computed.as_ref())
                    .is_some_and(|computed| !computed.authored)
                {
                    return false;
                }
                work.push(reader);
            }
        }
        parked
    }
}
