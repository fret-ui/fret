//! Host-owned keyed projections. The change log is shared by independent mount cursors.
use super::{DataStore, StoreError, next_id};
use crate::{PathId, UiValue, ValueKey, value::values_equal};
use rustc_hash::{FxBuildHasher, FxHashMap};
use std::{
    hash::{BuildHasher, Hash},
    num::NonZeroU64,
    sync::Arc,
};

/// Opaque, store-owned handle carried in a typed U64 lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyedTableId(NonZeroU64);
impl KeyedTableId {
    /// Returns the handle for a typed component parameter or context.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
    /// Decodes a nonzero wire handle. Store operations check ownership and liveness.
    pub fn from_raw(id: u64) -> Option<Self> {
        NonZeroU64::new(id).map(Self)
    }
}

#[derive(Default)]
pub(super) struct Tables {
    entries: FxHashMap<KeyedTableId, Table>,
    epoch: u64,
}

struct Table {
    // Separate string storage permits borrowed ROM and scratch string probes.
    numbers: FxHashMap<ValueKey, UiValue>,
    strings: FxHashMap<Arc<str>, UiValue>,
    revision: u64,
    full_invalidate_revision: u64,
    recent_buckets: [u64; 64],
}

impl Table {
    fn changed(&mut self, mask: u64) {
        self.revision = self.revision.wrapping_add(1);
        self.recent_buckets[self.revision as usize & 63] = mask;
    }
}

#[derive(Clone, Copy)]
pub(crate) enum KeyRef<'a> {
    Number(&'a ValueKey),
    Text(&'a str),
}
impl KeyRef<'_> {
    fn bucket(self) -> u64 {
        let hash = match self {
            Self::Text(key) => FxBuildHasher.hash_one(key),
            Self::Number(key) => FxBuildHasher.hash_one(key),
        };
        1 << (hash & 63)
    }
}
impl<'a> TryFrom<&'a ValueKey> for KeyRef<'a> {
    type Error = StoreError;
    fn try_from(key: &'a ValueKey) -> Result<Self, StoreError> {
        match key {
            ValueKey::Str(s) => Ok(Self::Text(s)),
            ValueKey::I64(_) | ValueKey::U64(_) => Ok(Self::Number(key)),
            _ => Err(StoreError::InvalidTableKey),
        }
    }
}
fn upsert<K: Eq + Hash>(entries: &mut FxHashMap<K, UiValue>, key: K, value: UiValue) -> bool {
    if let Some(previous) = entries.get_mut(&key) {
        if values_equal(previous, &value) {
            return false;
        }
        *previous = value;
    } else {
        entries.insert(key, value);
    }
    true
}
impl DataStore {
    /// Creates an empty host table.
    pub fn create_keyed_table(&mut self) -> KeyedTableId {
        self.create_keyed_table_with_capacity(0)
    }
    /// Creates an empty table with reserved entry storage.
    pub fn create_keyed_table_with_capacity(&mut self, cap: usize) -> KeyedTableId {
        let Some(id) = KeyedTableId::from_raw(next_id()) else {
            unreachable!("table handle space exhausted");
        };
        self.state.keyed.entries.insert(
            id,
            Table {
                numbers: FxHashMap::with_capacity_and_hasher(cap, FxBuildHasher),
                strings: FxHashMap::with_capacity_and_hasher(cap, FxBuildHasher),
                revision: 0,
                full_invalidate_revision: 0,
                recent_buckets: [0; 64],
            },
        );
        id
    }
    /// Binds an extern through the normal path equality and notification machinery.
    pub fn set_keyed_table(
        &mut self,
        path: PathId,
        table: KeyedTableId,
    ) -> Result<bool, StoreError> {
        if !self.state.keyed.entries.contains_key(&table) {
            return Err(StoreError::UnknownTable);
        }
        self.try_set(path, UiValue::U64(table.get()))
            .map_err(|_| StoreError::Extern(path))
    }
    /// Inserts or replaces a value. Equal writes preserve the revision.
    pub fn upsert_keyed_entry(
        &mut self,
        table: KeyedTableId,
        key: ValueKey,
        value: UiValue,
    ) -> Result<bool, StoreError> {
        let tables = &mut self.state.keyed;
        let t = tables
            .entries
            .get_mut(&table)
            .ok_or(StoreError::UnknownTable)?;
        let bucket = KeyRef::try_from(&key)?.bucket();
        let changed = match key {
            ValueKey::Str(key) => upsert(&mut t.strings, key, value),
            key => upsert(&mut t.numbers, key, value),
        };
        if changed {
            t.changed(bucket);
            tables.epoch = tables.epoch.wrapping_add(1);
        }
        Ok(changed)
    }
    /// Removes a key if present.
    pub fn remove_keyed_entry(
        &mut self,
        table: KeyedTableId,
        key: &ValueKey,
    ) -> Result<bool, StoreError> {
        let tables = &mut self.state.keyed;
        let t = tables
            .entries
            .get_mut(&table)
            .ok_or(StoreError::UnknownTable)?;
        let key = KeyRef::try_from(key)?;
        let changed = match key {
            KeyRef::Text(key) => t.strings.remove(key),
            KeyRef::Number(key) => t.numbers.remove(key),
        }
        .is_some();
        if changed {
            t.changed(key.bucket());
            tables.epoch = tables.epoch.wrapping_add(1);
        }
        Ok(changed)
    }
    /// Clears all values and invalidates every older cursor.
    pub fn clear_keyed_table(&mut self, table: KeyedTableId) -> Result<bool, StoreError> {
        let tables = &mut self.state.keyed;
        let t = tables
            .entries
            .get_mut(&table)
            .ok_or(StoreError::UnknownTable)?;
        if t.numbers.is_empty() && t.strings.is_empty() {
            return Ok(false);
        }
        t.numbers.clear();
        t.strings.clear();
        t.changed(u64::MAX);
        t.full_invalidate_revision = t.revision;
        tables.epoch = tables.epoch.wrapping_add(1);
        Ok(true)
    }
    /// Retires a handle. Subsequent projections of the retired table return null.
    pub fn drop_keyed_table(&mut self, table: KeyedTableId) -> bool {
        let tables = &mut self.state.keyed;
        if tables.entries.remove(&table).is_none() {
            return false;
        }
        tables.epoch = tables.epoch.wrapping_add(1);
        true
    }
    /// Global change counter for a constant-time idle check.
    pub fn keyed_table_epoch(&self) -> u64 {
        self.state.keyed.epoch
    }
    /// Current table cursor, absent for a retired or foreign handle.
    pub fn keyed_table_revision(&self, table: KeyedTableId) -> Option<u64> {
        self.state.keyed.entries.get(&table).map(|t| t.revision)
    }
    /// Union of changed buckets, or all bits when the history is insufficient.
    pub fn keyed_table_dirty_buckets_since(
        &self,
        table: KeyedTableId,
        synced_revision: u64,
    ) -> u64 {
        let Some(t) = self.state.keyed.entries.get(&table) else {
            return u64::MAX;
        };
        if t.revision == synced_revision {
            return 0;
        }
        if synced_revision < t.full_invalidate_revision
            || t.revision.saturating_sub(synced_revision) > 64
            || synced_revision > t.revision
        {
            return u64::MAX;
        }
        (synced_revision + 1..=t.revision)
            .fold(0, |mask, r| mask | t.recent_buckets[r as usize & 63])
    }
    pub(crate) fn keyed_entry(
        &self,
        id: KeyedTableId,
        key: KeyRef<'_>,
        watch: impl FnOnce(u64, u64),
    ) -> Option<&UiValue> {
        let table = self.state.keyed.entries.get(&id)?;
        watch(table.revision, key.bucket());
        match key {
            KeyRef::Number(k) => table.numbers.get(k),
            KeyRef::Text(s) => table.strings.get(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyed_table_binding_rejects_stale_and_foreign_handles() {
        let mut store = DataStore::new();
        let path = store.path("index");
        let table = store.create_keyed_table();
        let foreign = DataStore::new().create_keyed_table();
        assert!(store.set_keyed_table(path, table).unwrap());
        assert!(!store.set_keyed_table(path, table).unwrap());
        assert!(matches!(
            store.set_keyed_table(path, foreign),
            Err(StoreError::UnknownTable)
        ));
        assert_eq!(store.get(path), Some(&UiValue::U64(table.get())));
        assert!(store.drop_keyed_table(table));
        assert!(matches!(
            store.set_keyed_table(path, table),
            Err(StoreError::UnknownTable)
        ));
        assert!(KeyedTableId::from_raw(0).is_none());
    }

    #[test]
    fn keyed_table_tracks_independent_cursors_and_noops() {
        let mut store = DataStore::new();
        let table = store.create_keyed_table_with_capacity(1);
        let k = ValueKey::Str("volume".into());
        assert!(!store.clear_keyed_table(table).unwrap());
        assert!(!store.remove_keyed_entry(table, &k).unwrap());
        assert!(
            store
                .upsert_keyed_entry(table, k.clone(), UiValue::I64(0))
                .unwrap()
        );
        let epoch = store.keyed_table_epoch();
        let mask = store.keyed_table_dirty_buckets_since(table, 0);
        assert_eq!(mask.count_ones(), 1);
        assert!(
            !store
                .upsert_keyed_entry(table, k.clone(), UiValue::I64(0))
                .unwrap()
        );
        assert_eq!(epoch, store.keyed_table_epoch());
        assert_eq!(store.keyed_table_revision(table), Some(1));
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 1), 0);
        let info = allocation_counter::measure(|| {
            for n in 1..=64 {
                assert!(
                    store
                        .upsert_keyed_entry(table, k.clone(), UiValue::I64(n))
                        .unwrap()
                );
            }
        });
        assert_eq!(info.bytes_total, 0);
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 1), mask);
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 0), u64::MAX);
        assert!(store.clear_keyed_table(table).unwrap());
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 65), u64::MAX);
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 66), 0);
        assert!(store.drop_keyed_table(table));
        assert!(!store.drop_keyed_table(table));
        assert_eq!(store.keyed_table_dirty_buckets_since(table, 66), u64::MAX);
        assert!(matches!(
            store.remove_keyed_entry(table, &k),
            Err(StoreError::UnknownTable)
        ));
    }
}
