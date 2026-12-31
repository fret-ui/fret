use std::collections::{BTreeMap, HashSet};
use std::hash::Hash;

use fret_core::UiValue;

use crate::RowKey;

/// Controlled selection for one host-defined query or collection epoch.
/// Pass only distinct identities from that scope to membership operations.
/// Keep the epoch stable across sorting and paging. Advance it on a new query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridSelectionExpr<K: Eq + Hash = RowKey> {
    scope: u64,
    all: bool,
    // Keys whose membership differs from the default for this scope.
    keys: HashSet<K>,
}

impl<K: Eq + Hash> GridSelectionExpr<K> {
    /// Selects only the given keys in the specified collection epoch.
    pub fn explicit(scope: u64, keys: impl IntoIterator<Item = K>) -> Self {
        Self {
            scope,
            all: false,
            keys: keys.into_iter().collect(),
        }
    }

    /// Selects every key in the epoch except the given exclusions.
    pub fn all_except(scope: u64, excluded: impl IntoIterator<Item = K>) -> Self {
        Self {
            all: true,
            ..Self::explicit(scope, excluded)
        }
    }

    /// Returns the host-defined collection epoch.
    pub fn scope(&self) -> u64 {
        self.scope
    }

    /// Returns whether stored keys represent exclusions.
    pub fn is_all_except(&self) -> bool {
        self.all
    }

    /// Explicit members or exclusions, depending on the current default.
    pub fn stored_keys(&self) -> &HashSet<K> {
        &self.keys
    }

    /// Selects the whole scope and discards previously stored keys.
    pub fn select_all(&mut self) {
        self.all = true;
        self.keys = HashSet::new();
    }

    /// Tests membership for a key belonging to this scope.
    pub fn is_selected(&self, key: &K) -> bool {
        self.all != self.keys.contains(key)
    }

    /// Counts membership after applying any removals to the stored keys.
    pub fn selected_count(&self, total_in_scope: usize) -> usize {
        if self.all {
            total_in_scope.saturating_sub(self.keys.len())
        } else {
            self.keys.len().min(total_in_scope)
        }
    }

    /// Returns the new membership.
    pub fn toggle(&mut self, key: K) -> bool {
        let removed = self.keys.remove(&key);
        if !removed {
            self.keys.insert(key);
        }
        self.all == removed
    }

    /// Deselects each supplied key without enumerating the rest of the scope.
    pub fn subtract(&mut self, keys: impl IntoIterator<Item = K>) {
        if self.all {
            self.keys.extend(keys);
        } else {
            for key in keys {
                self.keys.remove(&key);
            }
        }
    }

    /// Complements membership in constant time.
    pub fn invert(&mut self) {
        self.all = !self.all;
    }

    /// Applies permanent removals in the current epoch. A newer epoch starts
    /// empty. Returns false for a late update from an older epoch.
    pub fn reconcile(&mut self, scope: u64, removed: impl IntoIterator<Item = K>) -> bool {
        if scope < self.scope {
            return false;
        }
        if scope > self.scope {
            *self = Self::explicit(scope, []);
        } else {
            for key in removed {
                self.keys.remove(&key);
            }
        }
        true
    }
}

impl GridSelectionExpr<RowKey> {
    /// Compact value for a multiple-selection port bound to a record with
    /// fields `scope: u64`, `all: Bool`, and `keys: List<RowKey>`.
    pub fn to_value(&self) -> UiValue {
        let mut keys: Vec<_> = self.keys.iter().collect();
        keys.sort_by_cached_key(|key| key.focus_key());
        UiValue::from(BTreeMap::from([
            ("scope".into(), UiValue::U64(self.scope)),
            ("all".into(), UiValue::Bool(self.all)),
            (
                "keys".into(),
                UiValue::List(keys.into_iter().map(RowKey::to_value).collect()),
            ),
        ]))
    }

    /// Reject malformed records and duplicate identities.
    pub fn from_value(value: &UiValue) -> Option<Self> {
        let UiValue::Object(record) = value else {
            return None;
        };
        let UiValue::U64(scope) = record.get("scope")? else {
            return None;
        };
        let UiValue::Bool(all) = record.get("all")? else {
            return None;
        };
        let UiValue::List(values) = record.get("keys")? else {
            return None;
        };
        let keys: HashSet<_> = values
            .iter()
            .map(RowKey::from_value)
            .collect::<Option<_>>()?;
        (record.len() == 3 && keys.len() == values.len()).then_some(Self {
            scope: *scope,
            all: *all,
            keys,
        })
    }
}
