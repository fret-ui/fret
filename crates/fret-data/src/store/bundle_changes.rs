use std::sync::{
    Arc, Mutex, PoisonError, Weak,
    atomic::{AtomicBool, Ordering},
};

use rustc_hash::FxHashMap;
use slotmap::{SlotMap, new_key_type};
use smallvec::SmallVec;

use crate::{DataStore, PathId};

new_key_type! { struct SubscriptionId; }

struct Reader {
    id: SubscriptionId,
    index: usize,
}

struct Pending {
    marked: Vec<bool>,
    queue: Vec<usize>,
    // Readers consume under `&DataStore` via `ready`; exclusive `&mut DataStore`
    // writes serialize via Rust borrowing and reuse `queue` with zero atomics.
    ready: AtomicBool,
    active: Vec<AtomicBool>,
}

impl Pending {
    fn mark(&mut self, index: usize) {
        if !*self.ready.get_mut() {
            *self.ready.get_mut() = true;
            for old in self.queue.drain(..) {
                self.marked[old] = false;
            }
        }
        if !std::mem::replace(&mut self.marked[index], true) {
            self.queue.push(index);
        }
    }
}

#[derive(Default)]
struct DroppedSubscriptions {
    pending: AtomicBool,
    queue: Mutex<Vec<(SubscriptionId, Vec<PathId>)>>,
}

#[derive(Default)]
pub(crate) struct BundleChanges {
    pending: SlotMap<SubscriptionId, Pending>,
    readers: FxHashMap<PathId, SmallVec<[Reader; 1]>>,
    dropped: Arc<DroppedSubscriptions>,
}

pub(crate) struct Subscription {
    id: SubscriptionId,
    dropped: Weak<DroppedSubscriptions>,
    paths: Vec<PathId>,
    appended: FxHashMap<PathId, usize>,
}

impl BundleChanges {
    #[cfg(all(test, feature = "source"))]
    pub(crate) fn has_readers(&self, path: PathId) -> bool {
        self.readers.get(&path).into_iter().flatten().any(|r| {
            self.pending[r.id]
                .active
                .get(r.index)
                .is_none_or(|a| a.load(Ordering::Relaxed))
        })
    }

    pub(crate) fn reap(&mut self) {
        if !self.dropped.pending.load(Ordering::Acquire) {
            return;
        }
        let mut queue = self
            .dropped
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.dropped.pending.store(false, Ordering::Relaxed);
        for (id, paths) in queue.drain(..) {
            self.pending.remove(id);
            for path in paths {
                Self::unregister(&mut self.readers, id, path);
            }
        }
    }

    fn unregister(
        readers: &mut FxHashMap<PathId, SmallVec<[Reader; 1]>>,
        id: SubscriptionId,
        path: PathId,
    ) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = readers.entry(path) {
            entry.get_mut().retain(|r| r.id != id);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub(crate) fn subscribe(&mut self, paths: Vec<PathId>) -> Option<Subscription> {
        self.register(paths, Vec::new())
    }

    pub(crate) fn subscribe_filtered(
        &mut self,
        paths: Vec<PathId>,
        active: impl Fn(PathId) -> bool,
    ) -> Option<Subscription> {
        let flags = paths
            .iter()
            .map(|&path| AtomicBool::new(active(path)))
            .collect();
        self.register(paths, flags)
    }

    fn register(&mut self, paths: Vec<PathId>, active: Vec<AtomicBool>) -> Option<Subscription> {
        self.reap();
        if paths.is_empty() {
            return None;
        }
        let id = self.pending.insert(Pending {
            marked: vec![false; paths.len()],
            queue: Vec::with_capacity(paths.len()),
            ready: AtomicBool::new(false),
            active,
        });
        for (index, &path) in paths.iter().enumerate() {
            self.readers
                .entry(path)
                .or_default()
                .push(Reader { id, index });
        }
        Some(Subscription {
            id,
            dropped: Arc::downgrade(&self.dropped),
            paths,
            appended: Default::default(),
        })
    }

    pub(super) fn changed(&mut self, path: PathId) {
        for reader in self.readers.get(&path).into_iter().flatten() {
            let pending = &mut self.pending[reader.id];
            if pending
                .active
                .get(reader.index)
                .is_none_or(|a| a.load(Ordering::Relaxed))
            {
                pending.mark(reader.index);
            }
        }
    }
}

impl Subscription {
    fn belongs_to(&self, store: &DataStore) -> bool {
        self.dropped.as_ptr() == Arc::as_ptr(&store.bundle_changes.dropped)
    }

    fn pending<'a>(&self, store: &'a DataStore) -> Option<&'a Pending> {
        if !self.belongs_to(store) {
            return None;
        }
        store.bundle_changes.pending.get(self.id)
    }

    pub(crate) fn set_active(&self, store: &DataStore, path: PathId, active: bool) {
        if let Some(pending) = self.pending(store)
            && let Some(index) = self.index(path)
            && let Some(flag) = pending.active.get(index)
        {
            flag.store(active, Ordering::Relaxed);
        }
    }

    pub(crate) fn drain_paths(&self, store: &DataStore, mut consume: impl FnMut(PathId)) {
        self.drain(store, |index| consume(self.paths[index]));
    }

    pub(crate) fn reads(&self, path: PathId) -> bool {
        self.index(path).is_some()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub(crate) fn index(&self, path: PathId) -> Option<usize> {
        self.paths[..self.paths.len() - self.appended.len()]
            .binary_search(&path)
            .ok()
            .or_else(|| self.appended.get(&path).copied())
    }

    /// Add a newly reachable row input without renumbering pending deliveries.
    pub(crate) fn ensure_path(&mut self, store: &mut DataStore, path: PathId) -> Option<usize> {
        if !self.belongs_to(store) {
            return None;
        }
        let changes = &mut store.bundle_changes;
        let pending = changes.pending.get_mut(self.id)?;
        if let Some(i) = self.index(path) {
            return Some(i);
        }
        let index = self.paths.len();
        self.paths.push(path);
        self.appended.insert(path, index);
        if !pending.active.is_empty() {
            pending.active.push(AtomicBool::new(true));
        }
        pending.marked.push(false);
        pending
            .queue
            .reserve(self.paths.len() - pending.queue.len());
        changes
            .readers
            .entry(path)
            .or_default()
            .push(Reader { id: self.id, index });
        Some(index)
    }

    /// Remove one reader. The caller swap-removes its parallel edge list at
    /// the returned index. Other subscriptions keep their own ordinals.
    pub(crate) fn remove_path(&mut self, store: &mut DataStore, path: PathId) -> Option<usize> {
        if !self.belongs_to(store) {
            return None;
        }
        let index = self.index(path)?;
        let changes = &mut store.bundle_changes;
        let pending = changes.pending.get_mut(self.id)?;
        let last = self.paths.len() - 1;
        // A consumed queue still owns its marks until the next write.
        if pending.marked[index] || pending.marked[last] {
            pending.queue.retain_mut(|slot| {
                if *slot == index {
                    return false;
                }
                if *slot == last {
                    *slot = index;
                }
                true
            });
            if pending.queue.is_empty() {
                *pending.ready.get_mut() = false;
            }
        }
        pending.marked.swap_remove(index);
        if !pending.active.is_empty() {
            pending.active.swap_remove(index);
        }
        BundleChanges::unregister(&mut changes.readers, self.id, path);
        let sorted = self.paths.len() - self.appended.len();
        self.paths.swap_remove(index);
        self.appended.remove(&path);
        if let Some(&moved) = self.paths.get(index) {
            for reader in changes.readers.get_mut(&moved).into_iter().flatten() {
                if reader.id == self.id {
                    reader.index = index;
                }
            }
            // Keep the untouched prefix binary-searchable. Each cold slot
            // enters the dynamic index at most once over the mount lifetime.
            for i in index..sorted.min(self.paths.len()) {
                self.appended.insert(self.paths[i], i);
            }
            self.appended.insert(moved, index);
        }
        Some(index)
    }

    pub(crate) fn inherit_pending(&self, store: &mut DataStore, previous: &Self) {
        if !self.belongs_to(store) || !previous.belongs_to(store) {
            return;
        }
        let Some([next, old]) = store
            .bundle_changes
            .pending
            .get_disjoint_mut([self.id, previous.id])
        else {
            return;
        };
        if !*old.ready.get_mut() {
            return;
        }
        for &index in &old.queue {
            if let Some(index) = self.index(previous.paths[index]) {
                next.mark(index);
            }
        }
    }

    pub(crate) fn any_pending(
        &self,
        store: &DataStore,
        mut predicate: impl FnMut(PathId) -> bool,
    ) -> bool {
        self.pending(store).is_some_and(|pending| {
            pending.ready.load(Ordering::Relaxed)
                && pending
                    .queue
                    .iter()
                    .any(|&index| predicate(self.paths[index]))
        })
    }

    pub(crate) fn clear<'a>(&self, store: &'a DataStore) -> Option<&'a [usize]> {
        let pending = self.pending(store)?;
        pending
            .ready
            .swap(false, Ordering::Relaxed)
            .then_some(&pending.queue)
    }

    pub(crate) fn drain(&self, store: &DataStore, mut consume: impl FnMut(usize)) {
        if let Some(queue) = self.clear(store) {
            for &index in queue {
                consume(index);
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(dropped) = self.dropped.upgrade() {
            let mut queue = dropped.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.push((self.id, std::mem::take(&mut self.paths)));
            dropped.pending.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_stores_cannot_consume_or_modify_subscriptions_even_with_colliding_slots() {
        let mut owner = DataStore::new();
        let a = owner.path("a");
        let mut sub = owner
            .bundle_changes
            .subscribe_filtered(vec![a], |_| true)
            .unwrap();
        let next = owner.bundle_changes.subscribe(vec![a]).unwrap();
        assert!(owner.set(a, 1.into()));
        assert!(next.clear(&owner).is_some());
        let mut foreign = DataStore::new();
        let [x, y, z] = ["x", "y", "z"].map(|name| foreign.path(name));
        for collide in [false, true] {
            let other = collide.then(|| {
                foreign
                    .bundle_changes
                    .subscribe_filtered(vec![x, y], |_| true)
                    .unwrap()
            });
            if let Some(other) = &other {
                assert_eq!(sub.id, other.id);
                assert!(foreign.set(y, 1.into()));
                next.inherit_pending(&mut owner, other);
                assert!(!next.any_pending(&owner, |_| true));
            }
            assert!(!sub.any_pending(&foreign, |_| true));
            sub.drain_paths(&foreign, |_| panic!("foreign delivery"));
            assert!(sub.clear(&foreign).is_none());
            sub.set_active(&foreign, a, false);
            assert_eq!(sub.ensure_path(&mut foreign, z), None);
            assert!(!sub.reads(z));
            assert!(sub.any_pending(&owner, |p| p == a));
            if let Some(other) = other {
                assert!(other.any_pending(&foreign, |p| p == y));
                assert!(foreign.set(x, 2.into()));
                assert!(other.any_pending(&foreign, |p| p == x));
            }
        }
    }

    #[test]
    fn unregister_remaps_pending_and_consumed_slots_without_affecting_other_mounts() {
        let mut store = DataStore::new();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| store.path(name));
        let mut sub = store
            .bundle_changes
            .subscribe_filtered(vec![a, b, c], |_| true)
            .unwrap();
        let other = store.bundle_changes.subscribe(vec![a]).unwrap();
        assert_eq!(sub.ensure_path(&mut store, d), Some(3));
        for path in [a, b, d] {
            assert!(store.set(path, 1.into()));
        }
        assert_eq!(sub.remove_path(&mut store, a), Some(0));
        assert!(!sub.reads(a));
        assert!(other.any_pending(&store, |p| p == a));
        let mut seen = Vec::new();
        sub.drain_paths(&store, |p| seen.push(p));
        assert_eq!(seen, [b, d]);
        assert_eq!(sub.remove_path(&mut store, b), Some(1));
        assert_eq!(sub.ensure_path(&mut store, a), Some(2));
        assert!(store.set(d, 2.into()));
        assert_eq!(sub.clear(&store), Some(&[0][..]));
        assert_eq!(sub.index(c), Some(1));
        assert!(!store.bundle_changes.readers.contains_key(&b));
        let pending = &store.bundle_changes.pending[sub.id];
        assert_eq!((pending.marked.len(), pending.active.len()), (3, 3));
    }

    #[test]
    fn clearing_consumed_changes_is_idempotent_until_next_write() {
        let mut store = DataStore::new();
        let [a, b] = ["a", "b"].map(|name| store.path(name));
        let sub = store.bundle_changes.subscribe(vec![a, b]).unwrap();
        assert!(store.set(a, 1.into()));
        assert_eq!(sub.clear(&store), Some(&[0][..]));
        assert_eq!(sub.clear(&store), None);
        assert!(!sub.any_pending(&store, |_| true));
        assert!(store.set(b, 2.into()));
        let mut received = Vec::new();
        sub.drain_paths(&store, |p| received.push(p));
        assert_eq!(received, [b]);
    }

    #[test]
    fn subscriptions_acknowledge_independently_and_reuse_slots_without_stale_delivery() {
        let mut store = DataStore::new();
        let [a, b] = ["a", "b"].map(|name| store.path(name));
        let mut left = store.bundle_changes.subscribe(vec![a]).unwrap();
        let right = store.bundle_changes.subscribe(vec![a]).unwrap();
        assert!(store.set(a, 1.into()));
        assert!(left.clear(&store).is_some());
        assert_eq!(left.ensure_path(&mut store, b), Some(1));
        assert!(store.set(b, 2.into()));
        assert!(store.set(b, 3.into()));
        let mut received = Vec::new();
        left.drain_paths(&store, |p| received.push(p));
        assert_eq!(received, [b]);
        assert!(right.any_pending(&store, |p| p == a));
        let old = right.id;
        std::thread::spawn(move || drop(right)).join().unwrap();
        let replacement = store.bundle_changes.subscribe(vec![a]).unwrap();
        assert_ne!(old, replacement.id);
        assert!(!store.bundle_changes.pending.contains_key(old));
        assert!(!replacement.any_pending(&store, |_| true));
        let measured = allocation_counter::measure(|| {
            for i in 2..64 {
                assert!(store.set(a, i.into()));
                for sub in [&left, &replacement] {
                    let mut count = 0;
                    sub.drain_paths(&store, |p| {
                        assert_eq!(p, a);
                        count += 1;
                    });
                    assert_eq!(count, 1);
                }
            }
        });
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
    }
}
