//! Host publications are immutable while any pane borrows their snapshot.
use super::*;

// Only the publisher owns this graph. A reader cannot itself become a parent.
/// A cloneable host publisher for shared public inputs. Panes hold read-only subscriptions.
#[derive(Clone, Default)]
pub struct SharedReadStore(Arc<Mutex<FxHashMap<SmolStr, Source>>>);

impl fmt::Debug for SharedReadStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedReadStore").finish_non_exhaustive()
    }
}

type Inbox = Mutex<FxHashMap<SmolStr, Option<Arc<UiValue>>>>;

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
        // Alternate two buffers in steady state. A lagging reader pins its own version.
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
        for reader in source.readers.values().filter_map(Weak::upgrade) {
            reader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone(), source.current.clone());
        }
        if source.current.is_none() && source.readers.is_empty() {
            sources.remove(name);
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
            return;
        }
        let Some(name) = self.state.interner.resolve(path) else {
            return;
        };
        let value = self.fallback.as_mut().and_then(|fallback| {
            let mut sources = fallback
                .publisher
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let key = SmolStr::new(name);
            let source = sources.entry(key.clone()).or_default();
            if fallback.subscriptions.insert(key) {
                source
                    .readers
                    .insert(fallback.reader, Arc::downgrade(&fallback.inbox));
            }
            source.current.clone()
        });
        self.apply_fallback(path, value.filter(|v| self.accepts_value(path, v)), false);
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
            pending.keys().any(|name| {
                let Some(path) = self.find_path(name) else {
                    return false;
                };
                self.fallback_source(path) && !self.has_local_value(path)
            })
        })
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
        fallback
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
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
        staged.extend(
            fallback
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drain()
                .filter_map(|(name, value)| Some((self.state.interner.id(&name)?, value))),
        );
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
        if local && !unset || value.as_ref().is_some_and(|v| !self.accepts_value(path, v)) {
            return false;
        }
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
            self.value_changed(path, Some(&old), None);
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
    fn scalar_fanout_reuses_snapshots_and_dirty_storage() {
        let publisher = SharedReadStore::new();
        let mut panes = [(); 2].map(|_| {
            let mut store = DataStore::with_fallback(&publisher);
            let key = store.key::<i64>("selection");
            (store, key)
        });
        let mut update = |i| {
            assert!(publisher.set("selection", I64(i)));
            for (store, key) in &mut panes {
                assert_eq!(store.sync_fallback(), 1);
                assert_eq!(store.get_typed(*key), Some(i));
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
}
