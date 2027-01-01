use rustc_hash::FxHashMap;

use super::{CachedTextLayout, LayoutKey};

struct Resident<T> {
    value: T,
    bytes: usize,
    older: Option<LayoutKey>,
    newer: Option<LayoutKey>,
}

impl<T> Resident<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            bytes: 0,
            older: None,
            newer: None,
        }
    }
}

pub(super) struct Entries<T> {
    items: FxHashMap<LayoutKey, Resident<T>>,
    // Dense, unordered list of disposable layouts, independent of paint recency.
    probes: Vec<LayoutKey>,
    oldest: Option<LayoutKey>,
    newest: Option<LayoutKey>,
    budget: usize,
    bytes: usize,
    // The measurement partition can borrow display capacity while it owns
    // paragraph projections. Its sparse table must also fit the joint limit.
    base_budget: usize,
    resident_limit: usize,
    buckets: usize,
    projections: usize,
    transient: Option<T>,
}

// A shared payload is charged at its first admission and released with the
// last resident. Handles are private to the LRU, including during eviction.
pub(super) trait SharedPayload {
    fn has_projection(&self) -> bool {
        false
    }

    fn shared_payload(&self) -> (usize, bool) {
        (0, false)
    }

    fn set_probe_index(&mut self, _index: Option<usize>) -> Option<usize> {
        None
    }

    fn discard_probe(&mut self) -> usize {
        0
    }
}

impl SharedPayload for CachedTextLayout {
    fn set_probe_index(&mut self, index: Option<usize>) -> Option<usize> {
        std::mem::replace(&mut self.probe_index, index)
    }

    fn discard_probe(&mut self) -> usize {
        self.probe_index = None;
        self.probe = None;
        self.layout_bytes
    }
}

impl<T: SharedPayload> Entries<T> {
    pub(super) fn new(budget: usize) -> Self {
        Self {
            items: FxHashMap::default(),
            probes: Vec::new(),
            oldest: None,
            newest: None,
            budget,
            bytes: 0,
            base_budget: budget,
            resident_limit: usize::MAX,
            buckets: 0,
            projections: 0,
            transient: None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn budget(&self) -> usize {
        self.budget
    }

    pub(super) fn used_bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn with_resident_limit(mut self, limit: usize) -> Self {
        self.resident_limit = limit;
        self
    }

    // hashbrown stores a power-of-two table, one control byte per bucket,
    // and a trailing control group. Live slots are already in charged().
    // Deletions can reduce reported capacity without freeing any buckets.
    fn table_overhead(buckets: usize, live: usize) -> usize {
        if buckets == 0 {
            return 0;
        }
        (buckets - live) * size_of::<(LayoutKey, Resident<T>)>() + buckets + 16
    }

    pub(super) fn resident_bytes(&self) -> usize {
        self.bytes + Self::table_overhead(self.buckets, self.len())
    }

    pub(super) fn projection_added(&mut self) {
        self.projections += 1;
    }

    // A paragraph page may borrow one more measurement partition from
    // display. The table's spare buckets still have to fit the joint cap.
    pub(super) fn paragraph_budget(&self) -> usize {
        self.base_budget.saturating_mul(2)
    }

    pub(super) fn settle_loan(&mut self) {
        if self.projections == 0 && self.budget > self.base_budget {
            self.set_budget(self.base_budget);
        }
    }

    pub(super) fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.make_room(0);
    }

    pub(super) fn clear(&mut self) {
        self.items = FxHashMap::default();
        self.probes = Vec::new();
        self.oldest = None;
        self.newest = None;
        self.bytes = 0;
        self.buckets = 0;
        self.projections = 0;
        self.settle_loan();
        self.transient = None;
    }

    // Rehash only after a large drop and leave room for the next page to grow.
    fn compact_items(&mut self) {
        if self.items.capacity() >= 1024 && self.items.len() < self.items.capacity() / 4 {
            self.items.shrink_to(self.items.len() * 2);
            self.buckets = if self.items.is_empty() {
                0
            } else {
                self.items.capacity().next_power_of_two()
            };
        }
    }

    pub(super) fn reclaim_sparse_storage(&mut self, bulk: bool) {
        if self.items.is_empty() {
            self.items = FxHashMap::default();
            self.buckets = 0;
        } else if bulk {
            self.compact_items();
        }
        if self.probes.is_empty() {
            self.probes = Vec::new();
        } else if bulk
            && self.probes.capacity() >= 1024
            && self.probes.len() < self.probes.capacity() / 4
        {
            self.probes.shrink_to(self.probes.len() * 2);
        }
    }

    pub(super) fn get(&self, key: LayoutKey) -> Option<&T> {
        self.items.get(&key).map(|resident| &resident.value)
    }

    pub(super) fn get_mut(&mut self, key: LayoutKey) -> Option<&mut T> {
        self.items.get_mut(&key).map(|resident| &mut resident.value)
    }

    pub(super) fn newest(&self) -> Option<&T> {
        self.get(self.newest?)
    }

    pub(super) fn just_finished(&self, key: LayoutKey) -> Option<&T> {
        self.transient.as_ref().or_else(|| self.get(key))
    }

    pub(super) fn begin(&mut self, key: LayoutKey) -> &mut T
    where
        T: Default,
    {
        self.transient = None;
        &mut self
            .items
            .entry(key)
            .or_insert_with(|| Resident::new(T::default()))
            .value
    }

    fn charged(payload_bytes: usize) -> usize {
        payload_bytes.saturating_add(size_of::<(LayoutKey, Resident<T>)>())
    }

    pub(super) fn insert(&mut self, key: LayoutKey, value: T, payload_bytes: usize) -> bool {
        let bytes = Self::charged(payload_bytes);
        let (shared, unique) = value.shared_payload();
        if bytes.saturating_add(shared) > self.budget {
            self.remove(key);
            return false;
        }
        if let Some(resident) = self.items.get_mut(&key) {
            debug_assert_eq!(shared, 0, "shared replacements remove the old handle first");
            resident.value = value;
            self.resize_entry(key, bytes);
        } else {
            if unique {
                self.bytes += shared;
            }
            self.admit(key, Resident::new(value), bytes);
        }
        true
    }

    fn admit(&mut self, key: LayoutKey, mut resident: Resident<T>, bytes: usize) {
        self.make_room(bytes);
        if self.resident_limit != usize::MAX {
            // Check the next allocation before insert. At the growth edge,
            // evict until an existing bucket is reusable if doubling would
            // exceed the partition. Never infer spare capacity from len.
            loop {
                let buckets = if self.len() == self.items.capacity() {
                    (self.buckets * 2).max(4)
                } else {
                    self.buckets
                };
                let extra = Self::table_overhead(buckets, self.len() + 1);
                if self.bytes + bytes + extra <= self.resident_limit {
                    break;
                }
                let Some(oldest) = self.oldest else {
                    self.reclaim_sparse_storage(true);
                    break;
                };
                self.remove(oldest);
                self.compact_items();
            }
        }
        resident.bytes = bytes;
        self.items.insert(key, resident);
        self.buckets = self.buckets.max(self.items.capacity().next_power_of_two());
        self.link_newest(key);
        self.bytes += bytes;
    }

    fn make_room(&mut self, bytes: usize) {
        while self.bytes > self.budget - bytes
            && let Some(key) = self.probes.pop()
        {
            if let Some(entry) = self.items.get_mut(&key) {
                let released = entry.value.discard_probe();
                entry.bytes -= released;
                self.bytes -= released;
            }
        }
        let before = self.items.len();
        while self.bytes > self.budget - bytes
            && let Some(oldest) = self.oldest
        {
            self.remove(oldest);
        }
        // A page of small entries can drain over many successive admissions.
        if self.items.len() < before {
            self.compact_items();
        }
    }

    fn remove_probe_index(&mut self, index: usize) {
        self.probes.swap_remove(index);
        if let Some(key) = self.probes.get(index)
            && let Some(moved) = self.items.get_mut(key)
        {
            moved.value.set_probe_index(Some(index));
        }
    }

    pub(super) fn touch(&mut self, key: LayoutKey) {
        if self.newest != Some(key)
            && let Some(resident) = self.items.get(&key)
            && resident.bytes != 0
        {
            let (older, newer) = (resident.older, resident.newer);
            self.unlink(older, newer);
            self.link_newest(key);
        }
    }

    pub(super) fn resize_payload(&mut self, key: LayoutKey, payload: usize) -> Option<&mut T> {
        let bytes = Self::charged(payload);
        // Unlinking this entry cannot release its own handle, even if every
        // other resident sharing the payload is evicted to make room.
        let (shared, _) = self.get(key)?.shared_payload();
        if bytes.saturating_add(shared) > self.budget {
            return None;
        }
        self.resize_entry(key, bytes);
        self.get_mut(key)
    }

    fn resize_entry(&mut self, key: LayoutKey, bytes: usize) {
        let resident = &self.items[&key];
        let (old_bytes, older, newer) = (resident.bytes, resident.older, resident.newer);
        if bytes == old_bytes && self.newest == Some(key) && self.bytes <= self.budget {
            return;
        }
        if old_bytes != 0 {
            self.unlink(older, newer);
            self.bytes -= old_bytes;
        }
        self.make_room(bytes);
        if self.resident_limit != usize::MAX {
            while self.resident_bytes() + bytes > self.resident_limit
                && let Some(oldest) = self.oldest
            {
                self.remove(oldest);
                self.compact_items();
            }
        }
        if let Some(resident) = self.items.get_mut(&key) {
            resident.bytes = bytes;
        }
        self.link_newest(key);
        self.bytes += bytes;
    }

    fn link_newest(&mut self, key: LayoutKey) {
        let Some(resident) = self.items.get_mut(&key) else {
            return;
        };
        resident.older = self.newest;
        resident.newer = None;
        if let Some(previous) = self.newest.and_then(|key| self.items.get_mut(&key)) {
            previous.newer = Some(key);
        } else {
            self.oldest = Some(key);
        }
        self.newest = Some(key);
    }

    pub(super) fn discard_transient(&mut self) {
        self.transient = None;
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(LayoutKey) -> bool) {
        self.retain_entries(|key, _| keep(key));
    }

    pub(super) fn retain_entries(&mut self, mut keep: impl FnMut(LayoutKey, &T) -> bool) {
        let mut next = self.oldest;
        while let Some(key) = next {
            next = self.items[&key].newer;
            if !keep(key, &self.items[&key].value) {
                self.remove(key);
            }
        }
    }

    pub(super) fn remove(&mut self, key: LayoutKey) -> Option<T> {
        let mut resident = self.items.remove(&key)?;
        if let Some(index) = resident.value.set_probe_index(None) {
            self.remove_probe_index(index);
        }
        if resident.bytes != 0 {
            self.projections -= usize::from(resident.value.has_projection());
            self.unlink(resident.older, resident.newer);
            self.bytes -= resident.bytes;
            let (shared, unique) = resident.value.shared_payload();
            if unique {
                self.bytes -= shared;
            }
        }
        Some(resident.value)
    }

    fn unlink(&mut self, older: Option<LayoutKey>, newer: Option<LayoutKey>) {
        if let Some(previous) = older.and_then(|key| self.items.get_mut(&key)) {
            previous.newer = newer;
        } else {
            self.oldest = newer;
        }
        if let Some(next) = newer.and_then(|key| self.items.get_mut(&key)) {
            next.older = older;
        } else {
            self.newest = older;
        }
    }
}

impl Entries<CachedTextLayout> {
    pub(super) fn finish(&mut self, key: LayoutKey) -> &CachedTextLayout {
        self.finish_at_budget(key, self.budget)
    }

    pub(super) fn finish_probe(&mut self, key: LayoutKey, budget: usize) {
        self.finish_at_budget(key, budget);
        self.discard_transient();
    }

    fn finish_at_budget(&mut self, key: LayoutKey, budget: usize) -> &CachedTextLayout {
        self.budget = budget;
        // A measurement or a paint swap can leave a spare. Settle this entry
        // before making room so it cannot evict a primary or be charged twice.
        let entry = &self.items[&key];
        let mut bytes = Self::charged(entry.value.estimated_bytes());
        if (entry.value.probe.is_some() || entry.value.probe_index.is_some())
            && let Some(entry) = self.items.get_mut(&key)
        {
            if bytes > budget.saturating_sub(self.bytes - entry.bytes) {
                entry.value.probe = None;
                bytes = Self::charged(entry.value.estimated_bytes());
            }
            if entry.value.probe.is_some() {
                entry.value.probe_index.get_or_insert_with(|| {
                    self.probes.push(key);
                    self.probes.len() - 1
                });
            } else if let Some(index) = entry.value.probe_index.take() {
                self.remove_probe_index(index);
            }
        }
        if bytes > self.budget {
            let layout = self.remove(key).unwrap_or_default();
            self.make_room(0);
            return self.transient.insert(layout);
        }
        self.resize_entry(key, bytes);
        &self.items[&key].value
    }

    /// Touch a resident entry whose shape and glyph data were reused without mutation.
    pub(super) fn finish_reused(&mut self, key: LayoutKey) -> &CachedTextLayout {
        let entry = &self.items[&key];
        if entry.bytes == 0 || entry.value.probe_index.is_some() != entry.value.probe.is_some() {
            return self.finish(key);
        }
        self.touch(key);
        &self.items[&key].value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle, UiTree, text::TextLayoutCache};

    #[test]
    fn single_removals_keep_storage_until_a_bulk_prune_or_unmount() {
        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        cache.bind_tree(&tree, 1.);
        let page = tree.spawn(NodeKind::Box, NodeStyle::default());
        let add = |tree: &mut UiTree, entries: &mut Entries<CachedTextLayout>| {
            let node = tree
                .spawn_child(page, NodeKind::Text("x".into()), NodeStyle::default())
                .unwrap();
            let key = (tree.id(), node);
            let entry = entries.begin(key);
            entry.probe = Some(super::super::ProbeLayout {
                layout: Default::default(),
                width: None,
                cap_trim: None,
                same_lines: None,
            });
            entries.finish(key);
            node
        };
        let nodes = (0..1500)
            .map(|_| add(&mut tree, &mut cache.entries))
            .collect::<Vec<_>>();
        let capacities = |entries: &Entries<CachedTextLayout>| {
            (entries.items.capacity(), entries.probes.capacity())
        };
        let initial = capacities(&cache.entries);
        for &node in &nodes[..1200] {
            assert!(tree.remove_subtree(node));
            let prune = allocation_counter::measure(|| cache.bind_tree(&tree, 1.));
            assert_eq!(prune.count_total, 0, "{prune:?}");
        }
        cache.bind_tree(&tree, 1.);
        assert!(cache.entries.items.capacity() >= 1024);
        assert_eq!(cache.entries.probes.capacity(), initial.1);
        for &node in &nodes[1200..1400] {
            assert!(tree.remove_subtree(node));
        }
        cache.bind_tree(&tree, 1.);
        let compact = capacities(&cache.entries);
        assert!(compact.0 < initial.0 && compact.1 < initial.1);
        assert!(compact.0 >= 200 && compact.1 >= 200);
        for _ in 0..100 {
            add(&mut tree, &mut cache.entries);
        }
        assert_eq!(capacities(&cache.entries), compact);
        assert!(tree.remove_subtree(page));
        cache.bind_tree(&tree, 1.);
        assert_eq!(capacities(&cache.entries), (0, 0));
    }
}
