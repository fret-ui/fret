use std::hash::Hash;

use fret_core::ItemEligibility;
use rustc_hash::FxHashMap;

/// Logical focus retained across changes to a virtual collection's presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualFocusAnchor<K> {
    key: K,
    previous_index: usize,
}

impl<K> VirtualFocusAnchor<K> {
    /// Records the focused key and its index before the presentation changed.
    pub fn new(key: K, previous_index: usize) -> Self {
        Self {
            key,
            previous_index,
        }
    }

    /// Stable key of the previously focused item.
    pub fn key(&self) -> &K {
        &self.key
    }

    /// Presentation index of the previously focused item.
    pub fn previous_index(&self) -> usize {
        self.previous_index
    }

    /// Finds the key if it remains eligible, then scans forward from its former index and backward.
    pub fn resolve_index(
        &self,
        len: usize,
        index_of: impl FnOnce(&K) -> Option<usize>,
        mut eligible: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        index_of(&self.key)
            .filter(|&index| index < len && eligible(index))
            .or_else(|| {
                let start = self.previous_index.min(len);
                (start..len)
                    .chain((0..start).rev())
                    .find(|&index| eligible(index))
            })
    }

    /// Finds the first successor or last predecessor among eligible indices.
    pub fn nearest_index(&self, candidates: impl IntoIterator<Item = usize>) -> Option<usize> {
        candidates.into_iter().min_by_key(|&index| {
            (
                index < self.previous_index,
                index.abs_diff(self.previous_index),
            )
        })
    }
}

/// Sparse eligibility observations for logical items whose retained nodes can be recycled.
/// Consult the live node first and use the cache when the item has no resident node.
#[derive(Debug)]
pub struct CachedEligibility<K> {
    entries: FxHashMap<K, (u64, ItemEligibility, bool)>,
}

impl<K> Default for CachedEligibility<K> {
    fn default() -> Self {
        Self {
            entries: FxHashMap::default(),
        }
    }
}

impl<K: Eq + Hash> CachedEligibility<K> {
    /// Gets the last observed eligibility and read-only state for the current item generation.
    pub fn get(&self, key: &K, generation: u64) -> Option<(ItemEligibility, bool)> {
        let &(observed, eligibility, read_only) = self.entries.get(key)?;
        (observed == generation).then_some((eligibility, read_only))
    }

    /// Records row-local restrictions. A fully eligible, writable item needs no entry.
    pub fn record(
        &mut self,
        key: &K,
        generation: u64,
        eligibility: ItemEligibility,
        read_only: bool,
    ) where
        K: Clone,
    {
        if eligibility == ItemEligibility::all() && !read_only {
            self.entries.remove(key);
        } else {
            self.entries
                .insert(key.clone(), (generation, eligibility, read_only));
        }
    }

    /// Evicts the cached observation for one key, returning whether an entry existed.
    pub fn remove(&mut self, key: &K) -> bool {
        self.entries.remove(key).is_some()
    }

    /// Evicts observations for removed items and superseded generations.
    pub fn retain_current(&mut self, mut generation_of: impl FnMut(&K) -> Option<u64>) {
        self.entries
            .retain(|key, (generation, _, _)| generation_of(key) == Some(*generation));
    }

    /// Drops all observations after the collection or its eligibility rules change.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_recovers_a_live_key_before_looking_for_neighbors() {
        let anchor = VirtualFocusAnchor::new("moved", 3);
        assert_eq!(anchor.resolve_index(8, |_| Some(0), |_| true), Some(0));
        assert_eq!(
            anchor.resolve_index(8, |_| Some(0), |index| index == 2 || index == 5),
            Some(5)
        );
        assert_eq!(
            anchor.resolve_index(3, |_| None, |index| index < 2),
            Some(1)
        );
        assert_eq!(anchor.resolve_index(0, |_| None, |_| true), None);
        assert_eq!(anchor.nearest_index([6, 2, 4, 1]), Some(4));
        assert_eq!(anchor.nearest_index([0, 2, 1]), Some(2));
    }

    #[test]
    fn cached_eligibility_is_sparse_and_scoped_to_the_logical_generation() {
        let mut cache = CachedEligibility::default();
        let disabled = ItemEligibility::EXISTS | ItemEligibility::VISIBLE;
        cache.record(&"row", 1, disabled, true);
        assert_eq!(cache.get(&"row", 1), Some((disabled, true)));
        assert_eq!(cache.get(&"row", 2), None);
        cache.record(&"other", 1, disabled, false);
        cache.retain_current(|key| (*key == "row").then_some(2));
        assert_eq!(cache.get(&"row", 1), None);
        assert_eq!(cache.get(&"other", 1), None);
        cache.record(&"row", 2, ItemEligibility::all(), true);
        assert_eq!(cache.get(&"row", 2), Some((ItemEligibility::all(), true)));
        assert!(cache.remove(&"row"));
        assert!(!cache.remove(&"row"));
        assert_eq!(cache.get(&"row", 2), None);
        cache.record(&"row", 2, ItemEligibility::all(), true);
        cache.record(&"row", 2, ItemEligibility::all(), false);
        assert_eq!(cache.get(&"row", 2), None);
    }
}
