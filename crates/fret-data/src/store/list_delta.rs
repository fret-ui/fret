//! Incremental changes to lists with stable, unique row keys.

use super::*;
use std::hash::Hash;

/// One change to an ordered collection. Indices are zero-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListDelta<K, T> {
    /// Replace the collection with a new set of uniquely keyed rows.
    Reset(Vec<T>),
    /// Insert a row at or before the end of the collection.
    Insert {
        /// Position in the resulting collection.
        index: usize,
        /// A row with a new key.
        item: T,
    },
    /// Remove one existing row.
    Remove {
        /// Stable row identity.
        key: K,
    },
    /// Replace one existing row without changing its identity.
    Update {
        /// Stable row identity.
        key: K,
        /// Replacement carrying the same key.
        item: T,
    },
    /// Reorder one row, preserving the order of the remaining rows.
    Move {
        /// Stable row identity.
        key: K,
        /// Final position after removal and reinsertion.
        to_index: usize,
    },
    /// Remove all rows.
    Clear,
}

/// A rejected change leaves the collection untouched.
#[derive(Debug, Error, PartialEq, Eq, Clone, Copy)]
#[non_exhaustive]
pub enum ListDeltaError {
    /// The addressed row does not exist.
    #[error("missing row")]
    MissingKey,
    /// Multiple rows would have the same identity.
    #[error("duplicate row key")]
    DuplicateKey,
    /// A row has no valid key or a replacement changes the existing key.
    #[error("invalid row key")]
    InvalidKey,
    /// The destination is outside the resulting list.
    #[error("invalid list index")]
    IndexOutOfBounds,
    /// The destination or encoded value failed store admission.
    #[error("list write rejected")]
    Rejected,
}

use ListDeltaError::*;

impl<K, T> ListDelta<K, T> {
    /// Encodes only the rows supplied by this change, for example with a
    /// generated record's into_ui_value method.
    pub fn try_map<U>(self, mut encode: impl FnMut(T) -> Option<U>) -> Option<ListDelta<K, U>> {
        Some(match self {
            Self::Reset(rows) => {
                ListDelta::Reset(rows.into_iter().map(encode).collect::<Option<_>>()?)
            }
            Self::Insert { index, item } => ListDelta::Insert {
                index,
                item: encode(item)?,
            },
            Self::Remove { key } => ListDelta::Remove { key },
            Self::Update { key, item } => ListDelta::Update {
                key,
                item: encode(item)?,
            },
            Self::Move { key, to_index } => ListDelta::Move { key, to_index },
            Self::Clear => ListDelta::Clear,
        })
    }
}

// Primitive floats and packed vectors compare by stored bits, including signed
// zero. Domain records can supply their own equality via apply_to_vec_by.
fn storage_eq<T: PartialEq + 'static>(left: &T, right: &T) -> bool {
    let a = left as &dyn std::any::Any;
    let b = right as &dyn std::any::Any;
    macro_rules! compare {
        ($($ty:ty),*) => {$(
            if let (Some(a), Some(b)) = (a.downcast_ref::<$ty>(), b.downcast_ref::<$ty>()) {
                return a.storage_eq(b);
            }
        )*};
    }
    compare!(f32, f64, [f32; 2], [f32; 3], [f32; 4]);
    left == right
}

impl<K: Eq + Hash, T> ListDelta<K, T> {
    /// Applies one change without cloning rows. Returns whether the list changed.
    /// The input collection must already have unique keys.
    pub fn apply_to_vec(
        self,
        rows: &mut Vec<T>,
        key: impl Fn(&T) -> K,
    ) -> Result<bool, ListDeltaError>
    where
        T: PartialEq + 'static,
    {
        self.apply_to_vec_by(rows, key, storage_eq)
    }

    /// Applies a change with storage equality supplied by a domain record codec.
    pub fn apply_to_vec_by(
        self,
        rows: &mut Vec<T>,
        key: impl Fn(&T) -> K,
        equal: impl Fn(&T, &T) -> bool,
    ) -> Result<bool, ListDeltaError> {
        let Some(index) = self.validate(rows, |item| Some(key(item)), equal)? else {
            return Ok(false);
        };
        self.apply(rows, index);
        Ok(true)
    }

    // Resolve the key once before mutating either representation. For reset
    // and clear there is no addressed row, so the returned index is unused.
    fn validate(
        &self,
        rows: &[T],
        key_of: impl Fn(&T) -> Option<K>,
        equal: impl Fn(&T, &T) -> bool,
    ) -> Result<Option<usize>, ListDeltaError> {
        let find = |key: &K| {
            let mut found = None;
            for (index, row) in rows.iter().enumerate() {
                if &key_of(row).ok_or(InvalidKey)? == key && found.replace(index).is_some() {
                    return Err(DuplicateKey);
                }
            }
            Ok(found)
        };
        Ok(match self {
            Self::Reset(items) => {
                let mut keys = FxHashSet::default();
                for item in items {
                    if !keys.insert(key_of(item).ok_or(InvalidKey)?) {
                        return Err(DuplicateKey);
                    }
                }
                (items.len() != rows.len() || items.iter().zip(rows).any(|(a, b)| !equal(a, b)))
                    .then_some(0)
            }
            Self::Clear => (!rows.is_empty()).then_some(0),
            Self::Insert { index, item } => {
                if *index > rows.len() {
                    return Err(IndexOutOfBounds);
                }
                if find(&key_of(item).ok_or(InvalidKey)?)?.is_some() {
                    return Err(DuplicateKey);
                }
                Some(*index)
            }
            Self::Remove { key } => Some(find(key)?.ok_or(MissingKey)?),
            Self::Update { key, item } => {
                let index = find(key)?.ok_or(MissingKey)?;
                if &key_of(item).ok_or(InvalidKey)? != key {
                    return Err(InvalidKey);
                }
                (!equal(&rows[index], item)).then_some(index)
            }
            Self::Move { key, to_index } => {
                let index = find(key)?.ok_or(MissingKey)?;
                if *to_index >= rows.len() {
                    return Err(IndexOutOfBounds);
                }
                (index != *to_index).then_some(index)
            }
        })
    }

    fn apply(self, rows: &mut Vec<T>, index: usize) {
        match self {
            Self::Reset(items) => *rows = items,
            Self::Clear => rows.clear(),
            Self::Insert { item, .. } => rows.insert(index, item),
            Self::Remove { .. } => {
                rows.remove(index);
            }
            Self::Update { item, .. } => rows[index] = item,
            Self::Move { to_index, .. } => move_row(rows, index, to_index),
        }
    }
}

fn move_row<T>(rows: &mut [T], from: usize, to: usize) {
    if from < to {
        rows[from..=to].rotate_left(1);
    } else {
        rows[to..=from].rotate_right(1);
    }
}

impl DataStore {
    /// Applies a keyed change to a public host list. Reset and Clear can initialize a
    /// null slot. Existing keys must be unique. Updates and moves reuse owned
    /// storage, while length changes rebuild the fixed-size slice once.
    pub fn apply_list_delta<K: Eq + Hash>(
        &mut self,
        path: PathId,
        delta: ListDelta<K, UiValue>,
        key: impl Fn(&UiValue) -> Option<K>,
    ) -> Result<bool, ListDeltaError> {
        self.reap_dropped_mounts();
        if self.origin(path) != Some(Host)
            || self.state.projection_parent(path).is_some()
            || self
                .slot(path)
                .is_none_or(|slot| slot.computed.is_some() || slot.bundle_readback)
        {
            return Err(Rejected);
        }
        let current = self.public_value(path).ok_or(Rejected)?;
        let rows = match current {
            UiValue::List(rows) => rows.as_ref(),
            Null if matches!(delta, ListDelta::Reset(_) | ListDelta::Clear) => &[],
            _ => return Err(Rejected),
        };
        let index = delta.validate(rows, key, values_equal)?;
        if index.is_none() && !matches!(current, Null) {
            // Equal host writes still claim an inherited source.
            if !self.has_local_value(path) {
                return self.try_set(path, current.clone()).map_err(|_| Rejected);
            }
            return Ok(false);
        }
        let index = index.unwrap_or_default();
        let items = match delta {
            ListDelta::Update { item, .. } => {
                return self
                    .set_list_item(path, index, item)
                    .then_some(true)
                    .ok_or(Rejected);
            }
            ListDelta::Move { to_index, .. } => return self.move_list_row(path, index, to_index),
            ListDelta::Reset(items) => items,
            ListDelta::Clear => Vec::new(),
            delta => {
                let mut items = Vec::with_capacity(rows.len() + 1);
                items.extend_from_slice(rows);
                delta.apply(&mut items, index);
                items
            }
        };
        self.try_set(path, items.into()).map_err(|_| Rejected)
    }

    fn move_list_row(
        &mut self,
        path: PathId,
        from: usize,
        to: usize,
    ) -> Result<bool, ListDeltaError> {
        let index = self.state.interner.index(path).ok_or(Rejected)?;
        if let Some(shared) = self.state.values.shared(index) {
            let mut candidate = shared.as_ref().clone();
            let UiValue::List(rows) = &mut candidate else {
                return Err(Rejected);
            };
            move_row(Arc::make_mut(rows), from, to);
            return self.try_set(path, candidate).map_err(|_| Rejected);
        }
        self.touch(path);
        let slot = &mut self.state.paths[index];
        let value = self.state.values.dynamic_mut(index).ok_or(Rejected)?;
        let UiValue::List(rows) = value else {
            return Err(Rejected);
        };
        move_row(Arc::make_mut(rows), from, to);
        // A list can also encode a heterogeneous record or tuple.
        if !valid_host_value(value)
            || slot
                .extern_refs
                .as_ref()
                .is_some_and(|(contract, _)| !contract.accepts_value(value))
        {
            if let UiValue::List(rows) = value {
                move_row(Arc::make_mut(rows), to, from);
            }
            return Err(Rejected);
        }
        slot.initialized = true;
        slot.revision = slot.revision.wrapping_add(1);
        let cause = self.source_write_attribution(path, None);
        self.mark_fallback_shadowed(path);
        self.value_changed_from(path, None, None, cause);
        Ok(true)
    }
}
