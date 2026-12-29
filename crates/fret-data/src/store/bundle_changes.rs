use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::PathId;

type Inbox = Mutex<Pending>;
type Registry = Mutex<FxHashMap<PathId, SmallVec<[Reader; 1]>>>;

struct Reader {
    inbox: Weak<Inbox>,
    index: usize,
}

struct Pending {
    marked: Vec<bool>,
    queue: Vec<usize>,
}

impl Pending {
    fn mark(&mut self, index: usize) {
        if !std::mem::replace(&mut self.marked[index], true) {
            self.queue.push(index);
        }
    }
}

#[derive(Default)]
pub(crate) struct BundleChanges(Option<Arc<Registry>>);

pub(crate) struct Subscription {
    source: Weak<Registry>,
    inbox: Arc<Inbox>,
    paths: Vec<PathId>,
    appended: FxHashMap<PathId, usize>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BundleChanges {
    #[cfg(all(test, feature = "source"))]
    pub(crate) fn has_readers(&self, path: PathId) -> bool {
        self.0
            .as_ref()
            .is_some_and(|readers| lock(readers).contains_key(&path))
    }

    pub(crate) fn subscribe(&mut self, paths: Vec<PathId>) -> Option<Subscription> {
        self.subscribe_filtered(paths, |_| true)
    }

    pub(crate) fn subscribe_filtered(
        &mut self,
        paths: Vec<PathId>,
        mut active: impl FnMut(PathId) -> bool,
    ) -> Option<Subscription> {
        if paths.is_empty() {
            return None;
        }
        let source = self.0.get_or_insert_with(Arc::default);
        let inbox = Arc::new(Mutex::new(Pending {
            marked: vec![false; paths.len()],
            queue: Vec::with_capacity(paths.len()),
        }));
        // Initialize the platform lock before the first write or flush.
        drop(lock(&inbox));
        let mut readers = lock(source);
        for (index, &path) in paths.iter().enumerate() {
            if active(path) {
                readers.entry(path).or_default().push(Reader {
                    inbox: Arc::downgrade(&inbox),
                    index,
                });
            }
        }
        Some(Subscription {
            source: Arc::downgrade(source),
            inbox,
            paths,
            appended: Default::default(),
        })
    }

    pub(super) fn changed(&self, path: PathId) {
        let Some(source) = &self.0 else { return };
        let readers = lock(source);
        for reader in readers.get(&path).into_iter().flatten() {
            if let Some(inbox) = reader.inbox.upgrade() {
                lock(&inbox).mark(reader.index);
            }
        }
    }
}

impl Subscription {
    pub(crate) fn set_active(&self, path: PathId, active: bool) {
        let Some(source) = self.source.upgrade() else {
            return;
        };
        let mut readers = lock(&source);
        if active {
            if let Some(index) = self.index(path) {
                readers.entry(path).or_default().push(Reader {
                    inbox: Arc::downgrade(&self.inbox),
                    index,
                });
            }
        } else {
            self.remove_reader(&mut readers, path);
        }
    }

    pub(crate) fn drain_paths(&self, mut consume: impl FnMut(PathId)) {
        self.drain(|index| consume(self.paths[index]));
    }

    fn remove_reader(&self, readers: &mut FxHashMap<PathId, SmallVec<[Reader; 1]>>, path: PathId) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = readers.entry(path) {
            entry
                .get_mut()
                .retain(|reader| reader.inbox.as_ptr() != Arc::as_ptr(&self.inbox));
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub(crate) fn reads(&self, path: PathId) -> bool {
        self.index(path).is_some()
    }

    pub(crate) fn index(&self, path: PathId) -> Option<usize> {
        self.paths[..self.paths.len() - self.appended.len()]
            .binary_search(&path)
            .ok()
            .or_else(|| self.appended.get(&path).copied())
    }

    /// Add a newly reachable row input without renumbering pending deliveries.
    pub(crate) fn ensure_path(&mut self, path: PathId) -> usize {
        if let Some(i) = self.index(path) {
            return i;
        }
        let index = self.paths.len();
        self.paths.push(path);
        self.appended.insert(path, index);
        if let Some(source) = self.source.upgrade() {
            let mut registry = lock(&source);
            let mut pending = lock(&self.inbox);
            pending.marked.push(false);
            if pending.queue.capacity() < self.paths.len() {
                let len = pending.queue.len();
                pending.queue.reserve(self.paths.len() - len);
            }
            registry.entry(path).or_default().push(Reader {
                inbox: Arc::downgrade(&self.inbox),
                index,
            });
        }
        index
    }

    pub(crate) fn inherit_pending(&self, previous: &Self) {
        let mut pending = lock(&self.inbox);
        for &index in &lock(&previous.inbox).queue {
            if let Some(index) = self.index(previous.paths[index]) {
                pending.mark(index);
            }
        }
    }

    pub(crate) fn any_pending(&self, mut predicate: impl FnMut(PathId) -> bool) -> bool {
        lock(&self.inbox)
            .queue
            .iter()
            .any(|&index| predicate(self.paths[index]))
    }

    pub(crate) fn drain(&self, mut consume: impl FnMut(usize)) {
        let Pending { marked, queue } = &mut *lock(&self.inbox);
        for index in queue.drain(..) {
            marked[index] = false;
            consume(index);
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Some(source) = self.source.upgrade() else {
            return;
        };
        let mut readers = lock(&source);
        for &path in &self.paths {
            self.remove_reader(&mut readers, path);
        }
    }
}
