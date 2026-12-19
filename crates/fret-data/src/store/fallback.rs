//! Host publications are immutable while any pane borrows their snapshot.
use super::*;

// Only the publisher owns this graph. A reader cannot itself become a parent.
/// A cloneable host publisher for shared public inputs. Panes hold read-only subscriptions.
/// Raw [`PathId`]s are store-local and may alias unrelated keys in another pane.
/// Always address cross-pane keys by name (`&str`) and resolve in the receiving store.
#[derive(Clone, Default)]
pub struct SharedReadStore(Arc<Mutex<FxHashMap<SmolStr, Source>>>);

impl fmt::Debug for SharedReadStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedReadStore").finish_non_exhaustive()
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;
#[derive(Default)]
struct PendingInputs {
    names: FxHashSet<SmolStr>,
    wake: Option<Wake>,
    notified: bool,
    // A write between drains can take ownership before the next shared publication.
    overrides: FxHashMap<SmolStr, LocalInput>,
}

struct LocalInput {
    path: PathId,
    writes: bundle_changes::Subscription,
    shadowed: bool,
}

impl PendingInputs {
    fn shadowed(&self, name: &str) -> bool {
        self.overrides
            .get(name)
            .is_some_and(|local| local.shadowed || local.writes.any_pending(|_| true))
    }

    fn watch(
        &mut self,
        changes: &mut bundle_changes::BundleChanges,
        name: SmolStr,
        path: PathId,
        shadowed: bool,
    ) {
        if let Entry::Vacant(entry) = self.overrides.entry(name)
            && let Some(writes) = changes.subscribe(vec![path])
        {
            entry.insert(LocalInput {
                path,
                writes,
                shadowed,
            });
        }
    }

    fn refresh(&mut self, name: &str, shadowed: bool) {
        if let Some(local) = self.overrides.get_mut(name) {
            local.writes.drain(|_| {});
            local.shadowed = shadowed;
        }
    }
}
type Inbox = Mutex<PendingInputs>;

#[derive(Default)]
struct Source {
    current: Option<Arc<UiValue>>,
    spare: Option<Arc<UiValue>>,
    readers: FxHashMap<StoreId, Weak<Inbox>>,
}

impl SharedReadStore {
    /// Creates a publisher of public, named host values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes a new snapshot. Readers settle the last publication at their next flush.
    pub fn set(&self, name: &str, value: UiValue) -> bool {
        if !value_is_finite(&value) || !valid_host_value(&value) {
            return false;
        }
        self.publish(name, Some(value))
    }

    /// Withdraws a publication, leaving local overrides intact.
    pub fn remove(&self, name: &str) -> bool {
        self.publish(name, None)
    }

    fn publish(&self, name: &str, value: Option<UiValue>) -> bool {
        let mut sources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = sources
            .get_key_value(name)
            .map_or_else(|| SmolStr::new(name), |(name, _)| name.clone());
        let source = match sources.entry(key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) if value.is_some() => entry.insert(Source::default()),
            Entry::Vacant(_) => return false,
        };
        match (source.current.as_deref(), &value) {
            (None, None) => return false,
            (Some(old), Some(new)) if values_equal(old, new) => return false,
            _ => {}
        }
        // Inboxes retain names only. A burst can overwrite the unobserved snapshot.
        if let (Some(slot), Some(value)) = (
            source.current.as_mut().and_then(Arc::get_mut),
            value.as_ref(),
        ) {
            *slot = value.clone();
        } else {
            let next = value.map(|value| {
                if let Some(mut spare) = source.spare.take()
                    && let Some(slot) = Arc::get_mut(&mut spare)
                {
                    *slot = value;
                    return spare;
                }
                Arc::new(value)
            });
            source.spare = mem::replace(&mut source.current, next);
        }
        let mut wakes = SmallVec::<[Wake; 8]>::new();
        for reader in source.readers.values().filter_map(Weak::upgrade) {
            let mut pending = reader.lock().unwrap_or_else(PoisonError::into_inner);
            // Keep the name even when suppressed. Only the receiving store can
            // settle a racing unset or a rolled-back publication authoritatively.
            pending.names.insert(key.clone());
            if !pending.notified
                && !pending.shadowed(name)
                && let Some(wake) = &pending.wake
            {
                wakes.push(wake.clone());
                pending.notified = true;
            }
        }
        if source.current.is_none() && source.readers.is_empty() {
            sources.remove(name);
        }
        drop(sources);
        for wake in wakes {
            wake();
        }
        true
    }
}

pub(super) struct Fallback {
    publisher: SharedReadStore,
    reader: StoreId,
    inbox: Arc<Inbox>,
    subscriptions: FxHashSet<SmolStr>,
    staged: Vec<(PathId, Option<Arc<UiValue>>)>,
}

impl SharedReadStore {
    fn unsubscribe(&self, reader: StoreId, name: &str) {
        let mut sources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(source) = sources.get_mut(name) {
            source.readers.remove(&reader);
            if source.readers.is_empty() && source.current.is_none() {
                sources.remove(name);
            }
        }
    }
}

impl Drop for Fallback {
    fn drop(&mut self) {
        for name in &self.subscriptions {
            self.publisher.unsubscribe(self.reader, name);
        }
    }
}

impl DataStore {
    /// Creates a pane with read-only access to the publisher's values.
    /// Raw [`PathId`]s belong to this store alone. Pass names (`&str`) across panes and intern locally.
    pub fn with_fallback(publisher: &SharedReadStore) -> Self {
        let mut store = Self::new();
        store.set_fallback(Some(publisher));
        store
    }

    /// Attaches, replaces or detaches the fallback, retaining local overrides.
    pub fn set_fallback(&mut self, publisher: Option<&SharedReadStore>) {
        self.fallback = publisher.map(|publisher| {
            Box::new(Fallback {
                publisher: publisher.clone(),
                reader: self.id,
                inbox: Arc::default(),
                subscriptions: FxHashSet::default(),
                staged: Vec::new(),
            })
        });
        let paths: Vec<_> = self
            .state
            .interner
            .entries()
            .filter_map(|(index, path, _)| (self.state.paths[index].origin == Host).then_some(path))
            .collect();
        for path in paths {
            self.subscribe_fallback(path);
        }
    }

    /// Installs a host wake callback for this subscription. Only the first publication
    /// before a drain wakes the reader. Replacing the fallback drops its callback.
    pub fn set_fallback_waker(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        if let Some(fallback) = &self.fallback {
            let wake: Wake = Arc::new(wake);
            let mut pending = fallback
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for name in &fallback.subscriptions {
                if let Some(path) = self.find_path(name) {
                    let local = self.has_local_value(path);
                    pending.watch(&mut self.bundle_changes, name.clone(), path, local);
                    if local {
                        pending.names.remove(name);
                    }
                }
            }
            pending.wake = Some(wake.clone());
            pending.notified = !pending.names.is_empty();
            if pending.notified {
                drop(pending);
                wake();
            }
        }
    }

    fn fallback_source(&self, path: PathId) -> bool {
        self.slot(path).is_some_and(|slot| {
            slot.origin == Host
                && slot.secret.is_none()
                && slot.computed.is_none()
                && !slot.bundle_readback
        }) && self.state.projection_parent(path).is_none()
            && !self.value_lenses.contains_key(&path)
    }

    pub(super) fn subscribe_fallback(&mut self, path: PathId) {
        if !self.fallback_source(path) {
            self.unsubscribe_fallback(path);
            return;
        }
        let Some(name) = self.state.interner.resolve(path) else {
            return;
        };
        let local = self.has_local_value(path);
        let value = self.fallback.as_mut().and_then(|fallback| {
            let mut sources = fallback
                .publisher
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let key = SmolStr::new(name);
            let source = sources.entry(key.clone()).or_default();
            if fallback.subscriptions.insert(key.clone()) {
                let mut pending = fallback
                    .inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if pending.wake.is_some() {
                    pending.watch(&mut self.bundle_changes, key, path, local);
                }
                source
                    .readers
                    .insert(fallback.reader, Arc::downgrade(&fallback.inbox));
            }
            source.current.clone()
        });
        self.apply_fallback(path, value, false);
    }

    /// Removes a host override. Explicit null is a value and shadows the fallback too.
    pub fn unset(&mut self, path: PathId) -> bool {
        if !self.fallback_source(path) {
            return false;
        }
        let Some(name) = self.resolve_path(path) else {
            return false;
        };
        let value = self.fallback.as_ref().and_then(|fallback| {
            fallback
                .publisher
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(name)?
                .current
                .clone()
        });
        self.apply_fallback(path, value, true)
    }

    /// Whether an unshadowed host input is waiting for the next publication.
    pub fn has_pending_fallback(&self) -> bool {
        self.fallback.as_ref().is_some_and(|fallback| {
            let pending = fallback
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            pending.names.iter().any(|name| {
                let Some(path) = self.find_path(name) else {
                    return false;
                };
                self.fallback_source(path) && !self.has_local_value(path)
            })
        })
    }

    pub(super) fn mark_fallback_shadowed(&mut self, path: PathId) {
        if self.fallback.is_none() {
            return;
        }
        if let Some(journal) = &mut self.journal {
            if !journal.fallback_claims.contains(&path) {
                journal.fallback_claims.push(path);
            }
        } else {
            self.sync_fallback_shadowed(path);
        }
    }

    pub(super) fn sync_fallback_shadowed(&self, path: PathId) {
        let Some(fallback) = &self.fallback else {
            return;
        };
        let Some(name) = self.resolve_path(path) else {
            return;
        };
        let shadowed = self.has_local_value(path);
        let mut pending = fallback
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(local) = pending.overrides.get_mut(name) {
            local.shadowed = shadowed;
        }
    }

    pub(super) fn has_local_value(&self, path: PathId) -> bool {
        self.state.interner.index(path).is_some_and(|index| {
            self.state.paths[index].initialized && self.state.values.shared(index).is_none()
        })
    }

    pub(super) fn unsubscribe_fallback(&mut self, path: PathId) {
        let Some(fallback) = &mut self.fallback else {
            return;
        };
        let Some(name) = self.state.interner.resolve(path) else {
            return;
        };
        if !fallback.subscriptions.remove(name) {
            return;
        }
        fallback.publisher.unsubscribe(fallback.reader, name);
        let mut pending = fallback
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.names.remove(name);
        pending.overrides.remove(name);
        if pending.names.is_empty() {
            pending.notified = false;
        }
    }

    /// Refreshes borrowed values before synchronous reads. Flush and publication do this automatically.
    pub fn sync_fallback(&mut self) -> usize {
        if self.batch.is_some() || self.journal.is_some() {
            return 0;
        }
        let Some(fallback) = &mut self.fallback else {
            return 0;
        };
        // Resolve names in the receiving interner even after a rejected mount reused a slot.
        let mut staged = mem::take(&mut fallback.staged);
        {
            // Match publish's lock order so an update cannot race the drain.
            let sources = fallback
                .publisher
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut pending = fallback
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Equal writes (including explicit null) claim a slot without a revision.
            for local in pending.overrides.values_mut() {
                if let Some(index) = self.state.interner.index(local.path) {
                    local.shadowed = self.state.paths[index].initialized
                        && self.state.values.shared(index).is_none();
                }
            }
            pending.notified = false;
            staged.extend(pending.names.drain().filter_map(|name| {
                Some((
                    self.state.interner.id(&name)?,
                    sources.get(&name)?.current.clone(),
                ))
            }));
        }
        staged.sort_unstable_by_key(|(path, _)| *path);
        let mut changed = 0;
        for (path, value) in staged.drain(..) {
            if self.fallback_source(path) && self.apply_fallback(path, value, false) {
                changed += 1;
            }
        }
        if let Some(fallback) = &mut self.fallback {
            fallback.staged = staged;
        }
        changed
    }

    fn apply_fallback(&mut self, path: PathId, value: Option<Arc<UiValue>>, unset: bool) -> bool {
        let Some(index) = self.state.interner.index(path) else {
            return false;
        };
        let inherited = self.state.values.shared(index).is_some();
        let local = self.has_local_value(path);
        if local && !unset {
            return false;
        }
        // An incompatible publication is missing for the lifetime of the constraint.
        let value = value.filter(|v| self.accepts_value(path, v));
        if !local && !inherited && value.is_none() {
            return false;
        }
        let changed = !self
            .state
            .value_equals_at(index, value.as_deref().unwrap_or(&Null));
        self.touch(path);
        let slot = &mut self.state.paths[index];
        slot.initialized = value.is_some();
        let old = match value {
            Some(value) => self.state.values.inherit(index, value),
            None => self.state.values.replace(index, Null),
        };
        if changed {
            slot.revision = slot.revision.wrapping_add(1);
            let kind = if unset {
                PublicWriteKind::Store
            } else {
                PublicWriteKind::SharedFallback
            };
            self.value_changed_with_kind(path, Some(&old), None, kind);
        }
        if let Some(fallback) = &self.fallback
            && let Some(name) = self.resolve_path(path)
        {
            fallback
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .refresh(name, false);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::NodeStyle;

    #[test]
    fn panes_resolve_names_and_only_settle_effective_changes() {
        let publisher = SharedReadStore::new();
        assert!(publisher.set("label", Str("first".into())));
        let mut a = DataStore::with_fallback(&publisher);
        let mut b = DataStore::new();
        let unrelated = b.path("other");
        let left = a.path("label");
        let right = b.path("label");
        assert_eq!(left, unrelated);
        assert_ne!(left, right);
        b.set_fallback(Some(&publisher));
        assert!(std::ptr::eq(a.get(left).unwrap(), b.get(right).unwrap()));
        let mut tree = UiTree::new();
        let [one, two, three] =
            [(); 3].map(|_| tree.spawn(NodeKind::Text("".into()), NodeStyle::default()));
        a.replace_bindings(&tree, one, [("value".into(), left, None)]);
        b.replace_bindings(&tree, two, [("value".into(), right, None)]);
        b.replace_bindings(&tree, three, [("value".into(), unrelated, None)]);
        assert_eq!(a.flush(&mut tree).bindings_evaluated, 1);
        assert_eq!(b.flush(&mut tree).bindings_evaluated, 2);
        assert!(publisher.set("label", Str("second".into())));
        assert_eq!(a.flush(&mut tree).bindings_evaluated, 1);
        assert_eq!(b.flush(&mut tree).bindings_evaluated, 1);
        assert_eq!(tree.text_content(two).unwrap().as_str(), "second");
        assert!(!a.set(left, Str("second".into())));
        assert!(publisher.set("label", Str("third".into())));
        assert_eq!(a.flush(&mut tree), FlushStats::default());
        assert_eq!(b.flush(&mut tree).bindings_evaluated, 1);
        assert_eq!(tree.text_content(one).unwrap().as_str(), "second");
        assert!(a.set(left, Null));
        assert!(publisher.set("label", Str("fourth".into())));
        b.flush(&mut tree);
        assert_eq!(a.sync_fallback(), 0);
        assert_eq!(a.get(left), Some(&Null));
        assert!(a.unset(left));
        assert_eq!(a.flush(&mut tree).bindings_evaluated, 1);
        assert!(std::ptr::eq(a.get(left).unwrap(), b.get(right).unwrap()));
        assert_eq!(tree.text_content(one).unwrap().as_str(), "fourth");
        b.set_fallback(None);
        assert_eq!(b.get(right), Some(&Null));
        assert!(publisher.remove("label"));
        assert_eq!(a.sync_fallback(), 1);
        assert_eq!(a.get(left), Some(&Null));
        drop(a);
        assert!(publisher.0.lock().unwrap().is_empty());
    }

    #[test]
    fn mixed_publications_wake_once_and_unset_rejoins_the_publisher() {
        use std::sync::atomic::AtomicUsize;
        let publisher = SharedReadStore::new();
        assert!(publisher.set("a", I64(1)));
        let mut store = DataStore::with_fallback(&publisher);
        let a = store.path("a");
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        store.set_fallback_waker(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let b = store.path("b");
        assert!(store.set(a, Null));
        assert!(publisher.set("a", I64(2)));
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(publisher.set("b", I64(3)));
        assert!(publisher.set("b", I64(4)));
        assert!(publisher.remove("a"));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(store.sync_fallback(), 1);
        assert_eq!(store.get(b), Some(&I64(4)));
        assert!(!store.set(b, I64(4)));
        assert_eq!(store.sync_fallback(), 0);
        assert!(publisher.set("b", I64(5)));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(store.unset(b));
        assert_eq!(store.get(b), Some(&I64(5)));
        assert!(publisher.set("b", I64(6)));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        assert_eq!(store.sync_fallback(), 1);
    }

    #[test]
    fn scalar_fanout_reuses_snapshots_and_dirty_storage() {
        let publisher = SharedReadStore::new();
        let mut panes = [(); 2].map(|_| {
            let mut store = DataStore::with_fallback(&publisher);
            let key = store.key::<i64>("selection");
            (store, key)
        });
        let mut update = |i: i64| {
            for n in 0..16 {
                assert!(publisher.set("selection", I64(16 * i + n)));
            }
            for (store, key) in &mut panes {
                assert_eq!(store.sync_fallback(), 1);
                assert_eq!(store.get_typed(*key), Some(16 * i + 15));
            }
        };
        for i in 0..4 {
            update(i);
        }
        let allocations = allocation_counter::measure(|| {
            for i in 4..100 {
                update(i);
            }
        });
        assert_eq!(allocations.count_total, 0);
    }

    #[test]
    fn privacy_resumes_inheritance_but_preserves_overrides() {
        let publisher = SharedReadStore::new();
        let mut store = DataStore::with_fallback(&publisher);
        let key = store.path("key");
        assert!(publisher.set("key", I64(1)));
        assert_eq!(store.sync_fallback(), 1);
        for local in [false, true] {
            if local {
                assert!(store.set(key, I64(7)));
            }
            assert!(store.set_privacy(key, PathPrivacy::Secret));
            assert!(publisher.set("key", I64(2)));
            assert!(publisher.0.lock().unwrap()["key"].readers.is_empty());
            assert!(store.set_privacy(key, PathPrivacy::Public));
            assert_eq!(store.get(key), Some(&I64(if local { 7 } else { 2 })));
            assert!(publisher.set("key", I64(3)));
            assert_eq!(store.sync_fallback(), usize::from(!local));
            assert_eq!(store.get(key), Some(&I64(if local { 7 } else { 3 })));
        }
    }

    #[test]
    fn wide_publications_and_row_projections_reuse_work_storage() {
        let publisher = SharedReadStore::new();
        let mut store = DataStore::with_fallback(&publisher);
        let list = store.path("rows");
        let values = [1, 2].map(|v| {
            let mut fields = BTreeMap::from([("id".into(), I64(1))]);
            for i in 0..256 {
                fields.insert(format!("field{i}").into(), I64(v));
            }
            let mut rows = vec![Null; 256];
            rows.push(UiValue::from(fields));
            UiValue::from(rows)
        });
        assert!(publisher.set("rows", values[0].clone()));
        assert_eq!(store.sync_fallback(), 1);
        let paths: Vec<_> = (0..32)
            .map(|i| {
                store
                    .project_row(list, "id", &ValueKey::I64(1), 256, &format!("field{i}"))
                    .unwrap()
            })
            .collect();
        let mut update = || {
            for i in [1, 0] {
                assert!(publisher.set("rows", values[i].clone()));
                assert_eq!(store.sync_fallback(), 1);
                for &path in &paths {
                    assert_eq!(store.get(path), Some(&I64(i as i64 + 1)));
                }
            }
        };
        update();
        update();
        assert_eq!(
            allocation_counter::measure(|| {
                for _ in 0..10 {
                    update();
                }
            })
            .count_total,
            0
        );
    }
}
