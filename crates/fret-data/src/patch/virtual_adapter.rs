use std::{
    ops::Range,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use fret_core::OccupantId;
use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use thiserror::Error;

use crate::{UiValue, UiValueCodec, ValueKey};

pub(crate) mod extent_index;
pub(super) mod geometry;
pub(super) mod window;
pub use super::row_pool::VirtualFieldSource;
pub(super) use window::WindowBudget;
pub use window::{
    VirtualAxis, VirtualItemKey, VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
};

use super::row_pool::VirtualWriteTargets;

/// The size model supplied by a virtual adapter, in logical pixels.
#[derive(Debug, Clone)]
pub enum VirtualRowSize {
    /// A fixed size shared by all rows.
    Fixed(f32),
    /// Resolved size for each row in order.
    Measured(Arc<[f32]>),
    /// Default estimate in logical pixels; mounted rows measure intrinsically after layout.
    Estimated(f32),
}

#[derive(Debug, Error)]
/// A windowed collection snapshot or update failed validation.
#[non_exhaustive]
pub enum VirtualAdapterError {
    #[error("invalid virtual adapter window or row size")]
    /// The visible or pinned range falls outside the logical extent.
    InvalidWindow,
    #[error("virtual adapter keys must be unique nonempty strings or integers")]
    /// A stable key is invalid or repeats in the supplied window.
    InvalidKey,
    #[error("virtual adapter generation or revision is stale")]
    /// The snapshot would regress the provider generation or revision.
    StaleRevision,
    #[error("virtual window exceeds capacity")]
    /// The snapshot exceeds its admitted occupant budget.
    Capacity,
    #[error(
        "two-dimensional virtual adapter snapshots require row and column axes matching the descriptor"
    )]
    /// The snapshot axes do not match the configured dimensions.
    Dimensions,
    #[error("virtual snapshot is missing an admitted row or cell")]
    /// A required visible, pinned, or sticky item has no value.
    MissingItem,
    #[error("invalid virtual grid geometry or missing admitted track offset")]
    /// A size or offset is outside the supported geometry domain.
    InvalidGeometry,
    #[error("invalid or ambiguous virtual row write source")]
    /// A field source does not identify an admitted writable target.
    InvalidWriteSource,
}

/// Identifies one logical occupant of a retained virtual row root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VirtualRowLease(pub(super) OccupantId);

impl VirtualRowLease {
    /// Returns the credential issued by Core for the row root.
    pub fn occupant(self) -> OccupantId {
        self.0
    }
}

/// A persisted or deferred request for a business key in one provider lifetime.
#[derive(Debug, Clone)]
pub struct VirtualKeyLease {
    generation: u64,
    key: VirtualItemKey,
    proof: Arc<()>,
}

impl VirtualKeyLease {
    /// Returns the generation of the provider that issued this handle.
    pub fn provider_generation(&self) -> u64 {
        self.generation
    }

    /// Returns the stable item identity recorded by the handle.
    pub fn key(&self) -> &VirtualItemKey {
        &self.key
    }

    fn matches(&self, generation: u64, proof: &Weak<()>) -> bool {
        self.generation == generation && proof.as_ptr() == Arc::as_ptr(&self.proof)
    }
}

/// An immutable revision of an adapter's rows, global key index, and visible window.
#[derive(Debug, Clone)]
pub struct VirtualAdapterSnapshot {
    generation: u64,
    revision: u64,
    data: SnapshotData,
    eager_visible: Range<usize>,
    eager_order_revision: u64,
}

#[derive(Debug, Clone)]
enum SnapshotData {
    Eager(Arc<EagerSnapshot>),
    Window(VirtualWindowSnapshot),
}

#[derive(Debug)]
struct EagerSnapshot {
    rows: Arc<[(ValueKey, UiValue)]>,
    lookup: FxHashMap<ValueKey, usize>,
    sizes: VirtualRowSize,
    offsets: Box<[f64]>,
}

impl VirtualAdapterSnapshot {
    pub(crate) fn same_admitted_snapshot(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.revision == other.revision
            && match (&self.data, &other.data) {
                (SnapshotData::Eager(old), SnapshotData::Eager(next)) => {
                    self.eager_visible == other.eager_visible && Arc::ptr_eq(old, next)
                }
                (SnapshotData::Window(old), SnapshotData::Window(next)) => {
                    old.same_admitted_window(next)
                }
                _ => false,
            }
    }

    /// Creates a snapshot over a complete one-dimensional row sequence.
    pub fn new(
        generation: u64,
        revision: u64,
        rows: Vec<(ValueKey, UiValue)>,
        visible: Range<usize>,
        sizes: VirtualRowSize,
    ) -> Result<Self, VirtualAdapterError> {
        if generation == 0 {
            return Err(VirtualAdapterError::StaleRevision);
        }
        let valid_size = |size: f32| size.is_finite() && size > 0.0;
        let valid_sizes = match &sizes {
            VirtualRowSize::Fixed(size) | VirtualRowSize::Estimated(size) => valid_size(*size),
            VirtualRowSize::Measured(sizes) => {
                sizes.len() == rows.len() && sizes.iter().copied().all(valid_size)
            }
        };
        if visible.start > visible.end || visible.end > rows.len() || !valid_sizes {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        let offsets = match &sizes {
            VirtualRowSize::Fixed(_) | VirtualRowSize::Estimated(_) => Box::default(),
            VirtualRowSize::Measured(sizes) => {
                let mut offsets = Vec::with_capacity(sizes.len() + 1);
                let mut total = 0.0;
                offsets.push(total);
                for size in sizes.iter().copied() {
                    total += f64::from(size);
                    offsets.push(total);
                }
                offsets.into_boxed_slice()
            }
        };
        let mut lookup = FxHashMap::with_capacity_and_hasher(rows.len(), Default::default());
        for (index, (key, _)) in rows.iter().enumerate() {
            if !stable_key(key) || lookup.insert(key.clone(), index).is_some() {
                return Err(VirtualAdapterError::InvalidKey);
            }
        }
        Ok(Self {
            generation,
            revision,
            eager_visible: visible,
            eager_order_revision: revision,
            data: SnapshotData::Eager(Arc::new(EagerSnapshot {
                rows: rows.into(),
                lookup,
                sizes,
                offsets,
            })),
        })
    }

    /// Returns the provider generation pinned by the snapshot.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the data revision pinned by the snapshot.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the data-order revision independently from scroll-only window updates.
    /// Snapshots sharing the same provider generation and `order_revision` preserve
    /// cached row measurements in `O(1)` without re-querying keys.
    #[must_use]
    pub fn with_order_revision(mut self, order_revision: u64) -> Self {
        match &mut self.data {
            SnapshotData::Eager(_) => self.eager_order_revision = order_revision,
            SnapshotData::Window(window) => {
                *window = window.clone().with_order_revision(order_revision);
            }
        }
        self
    }

    /// Returns the data-order revision when available.
    pub fn order_revision(&self) -> Option<u64> {
        match &self.data {
            SnapshotData::Eager(_) => Some(self.eager_order_revision),
            SnapshotData::Window(window) => window.order_revision(),
        }
    }

    pub(crate) fn is_eager_estimated(&self) -> bool {
        matches!(
            &self.data,
            SnapshotData::Eager(data) if matches!(data.sizes, VirtualRowSize::Estimated(_))
        )
    }

    pub(crate) fn same_order_and_provider_sizes(&self, other: &Self) -> bool {
        if self.generation != other.generation {
            return false;
        }
        let Some(order_rev) = self.order_revision() else {
            return false;
        };
        if other.order_revision() != Some(order_rev) {
            return false;
        }
        match (&self.data, &other.data) {
            (SnapshotData::Eager(old), SnapshotData::Eager(next)) => {
                Arc::ptr_eq(old, next)
                    || (old.rows.len() == next.rows.len()
                        && match (&old.sizes, &next.sizes) {
                            (VirtualRowSize::Fixed(a), VirtualRowSize::Fixed(b))
                            | (VirtualRowSize::Estimated(a), VirtualRowSize::Estimated(b)) => {
                                a.to_bits() == b.to_bits()
                            }
                            (VirtualRowSize::Measured(a), VirtualRowSize::Measured(b)) => {
                                Arc::ptr_eq(a, b)
                            }
                            _ => false,
                        })
            }
            (SnapshotData::Window(old), SnapshotData::Window(next)) => {
                old.same_order_and_provider_sizes(next)
            }
            _ => false,
        }
    }

    pub(crate) fn same_sticky_bands(&self, other: &Self) -> bool {
        match (&self.data, &other.data) {
            (SnapshotData::Eager(_), SnapshotData::Eager(_)) => true,
            (SnapshotData::Window(old), SnapshotData::Window(next)) => old.same_sticky_bands(next),
            _ => false,
        }
    }

    /// Returns the full logical row count, including rows outside the window.
    pub fn row_count(&self) -> usize {
        match &self.data {
            SnapshotData::Eager(data) => data.rows.len(),
            SnapshotData::Window(data) => data.axis(VirtualAxis::Row).map_or(0, |axis| axis.count),
        }
    }

    /// Returns a borrowed key from an eager snapshot. Window snapshots expose a fallible oracle.
    pub fn key_at(&self, index: usize) -> Option<&ValueKey> {
        let SnapshotData::Eager(data) = &self.data else {
            return None;
        };
        Some(&data.rows.get(index)?.0)
    }

    /// Looks up an eager key. Use `as_window().index_of(...)` for the revisioned oracle.
    pub fn lookup(&self, key: &ValueKey) -> Option<usize> {
        let SnapshotData::Eager(data) = &self.data else {
            return None;
        };
        data.lookup.get(key).copied()
    }

    /// Returns the supplied value at a logical row index, if available.
    pub fn row_at(&self, index: usize) -> Option<&UiValue> {
        match &self.data {
            SnapshotData::Eager(data) => Some(&data.rows.get(index)?.1),
            SnapshotData::Window(data) => Some(&data.item(index, None)?.value),
        }
    }

    /// Returns the logical height at a row index, if known.
    pub fn row_size(&self, index: usize) -> Option<f32> {
        let SnapshotData::Eager(data) = &self.data else {
            return self.as_window()?.axis(VirtualAxis::Row)?.size_at(index);
        };
        data.rows.get(index)?;
        match &data.sizes {
            VirtualRowSize::Fixed(size) | VirtualRowSize::Estimated(size) => Some(*size),
            VirtualRowSize::Measured(sizes) => sizes.get(index).copied(),
        }
    }

    /// Returns the visible row indices.
    pub fn visible(&self) -> Range<usize> {
        match &self.data {
            SnapshotData::Eager(_) => self.eager_visible.clone(),
            SnapshotData::Window(data) => data.visible_range(VirtualAxis::Row).unwrap_or_default(),
        }
    }

    /// Returns the windowed snapshot when this adapter uses sparse data.
    pub fn as_window(&self) -> Option<&VirtualWindowSnapshot> {
        match &self.data {
            SnapshotData::Window(snapshot) => Some(snapshot),
            SnapshotData::Eager(_) => None,
        }
    }

    fn item_indices(
        &self,
        key: &VirtualItemKey,
    ) -> Result<Option<(usize, Option<usize>)>, VirtualAdapterError> {
        match &self.data {
            SnapshotData::Window(snapshot) => snapshot.item_indices(key),
            SnapshotData::Eager(data) => match key {
                VirtualItemKey::Row(key) if stable_key(key) => {
                    Ok(data.lookup.get(key).map(|&row| (row, None)))
                }
                VirtualItemKey::Row(_) => Err(VirtualAdapterError::InvalidKey),
                VirtualItemKey::Cell { .. } => Err(VirtualAdapterError::Dimensions),
            },
        }
    }
}

impl From<VirtualWindowSnapshot> for VirtualAdapterSnapshot {
    fn from(snapshot: VirtualWindowSnapshot) -> Self {
        let version = snapshot.revision();
        Self {
            generation: version.generation,
            revision: version.revision,
            data: SnapshotData::Window(snapshot),
            eager_visible: 0..0,
            eager_order_revision: 0,
        }
    }
}

type RowEncoder<T> = dyn Fn(&T) -> Option<UiValue> + Send + Sync;

/// A vector-backed provider of stable keyed rows and revisioned snapshots.
///
/// Snapshot encoding is lazy, and successive window changes reuse the key index and row data.
pub struct KeyedVecAdapter<K, T> {
    items: Vec<T>,
    key: Box<dyn Fn(&T) -> K + Send + Sync>,
    encode: Box<RowEncoder<T>>,
    generation: u64,
    revision: u64,
    order_revision: u64,
    visible: Range<usize>,
    sizes: VirtualRowSize,
    cached: Option<VirtualAdapterSnapshot>,
}

impl<K, T> std::fmt::Debug for KeyedVecAdapter<K, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyedVecAdapter")
            .field("len", &self.items.len())
            .field("generation", &self.generation)
            .field("revision", &self.revision)
            .field("visible", &self.visible)
            .finish_non_exhaustive()
    }
}

impl<K: Into<ValueKey>, T> KeyedVecAdapter<K, T> {
    /// Creates a provider with an initially empty visible window and a custom row encoder.
    pub fn new(
        generation: u64,
        items: Vec<T>,
        sizes: VirtualRowSize,
        key: impl Fn(&T) -> K + Send + Sync + 'static,
        encode: impl Fn(&T) -> Option<UiValue> + Send + Sync + 'static,
    ) -> Self {
        Self {
            items,
            key: Box::new(key),
            encode: Box::new(encode),
            generation,
            revision: 0,
            order_revision: 0,
            visible: 0..0,
            sizes,
            cached: None,
        }
    }

    /// Creates a provider that encodes each row through its existing value codec.
    pub fn with_codec(
        generation: u64,
        items: Vec<T>,
        sizes: VirtualRowSize,
        key: impl Fn(&T) -> K + Send + Sync + 'static,
    ) -> Self
    where
        T: Clone + UiValueCodec,
    {
        Self::new(generation, items, sizes, key, |item| item.clone().encode())
    }

    /// Returns a reusable immutable snapshot after validating keys, values, and dimensions.
    pub fn snapshot(&mut self) -> Result<VirtualAdapterSnapshot, VirtualAdapterError> {
        let visible =
            self.visible.start.min(self.items.len())..self.visible.end.min(self.items.len());
        if let Some(snapshot) = &mut self.cached {
            snapshot.revision = self.revision;
            snapshot.eager_visible = visible;
            snapshot.eager_order_revision = self.order_revision;
            return Ok(snapshot.clone());
        }
        let rows = self
            .items
            .iter()
            .map(|item| {
                let value = (self.encode)(item).ok_or(VirtualAdapterError::MissingItem)?;
                Ok(((self.key)(item).into(), value))
            })
            .collect::<Result<Vec<_>, VirtualAdapterError>>()?;
        let snapshot = VirtualAdapterSnapshot::new(
            self.generation,
            self.revision,
            rows,
            visible,
            self.sizes.clone(),
        )?
        .with_order_revision(self.order_revision);
        self.cached = Some(snapshot.clone());
        Ok(snapshot)
    }

    /// Borrows the current rows in logical order.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Borrows the rows for editing and invalidates the encoded snapshot.
    pub fn items_mut(&mut self) -> &mut Vec<T> {
        self.revision = self.revision.saturating_add(1);
        self.order_revision = self.order_revision.saturating_add(1);
        self.cached = None;
        &mut self.items
    }

    /// Applies a batch of changes under a single revision.
    pub fn mutate<R>(&mut self, edit: impl FnOnce(&mut Vec<T>) -> R) -> R {
        edit(self.items_mut())
    }

    /// Sets the visible range within the current row count.
    pub fn set_visible(&mut self, visible: Range<usize>) -> Result<(), VirtualAdapterError> {
        if visible.start > visible.end || visible.end > self.items.len() {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        if self.visible != visible {
            self.visible = visible;
            self.revision = self.revision.saturating_add(1);
        }
        Ok(())
    }

    /// Updates the size model, for example after changing measured rows.
    pub fn set_row_size(&mut self, sizes: VirtualRowSize) {
        self.sizes = sizes;
        self.cached = None;
        self.revision = self.revision.saturating_add(1);
        self.order_revision = self.order_revision.saturating_add(1);
    }

    /// Appends a logical row.
    pub fn push(&mut self, item: T) {
        self.items_mut().push(item);
    }

    /// Keeps rows selected by the predicate in their original order.
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.items_mut().retain(keep);
    }

    /// Resolves a stable key using the current snapshot's index.
    pub fn index_of(&mut self, key: &ValueKey) -> Result<Option<usize>, VirtualAdapterError> {
        Ok(self.snapshot()?.lookup(key))
    }
}

fn stable_key(key: &ValueKey) -> bool {
    match key {
        ValueKey::I64(_) | ValueKey::U64(_) => true,
        ValueKey::Str(value) => !value.is_empty(),
        _ => false,
    }
}

/// A mount's host-injected virtual input. Increment the revision when either the data or window
/// changes. A different provider or an attachment after removal uses a new generation.
#[derive(Clone, Debug, Default)]
pub struct VirtualAdapters {
    entries: FxHashMap<SmolStr, AdapterEntry>,
}

#[derive(Debug, Default)]
struct LeasePool {
    active: FxHashMap<VirtualItemKey, Weak<()>>,
    free_proofs: Vec<Arc<()>>,
}

#[derive(Clone, Debug)]
struct AdapterEntry {
    revision: VirtualRevision,
    snapshot: Option<VirtualAdapterSnapshot>,
    // Clones of one unpublished/published revision share its registrations. An insert
    // forks the map on structural/data changes so rejecting an update cannot revoke
    // credentials on the live revision; pure same-order scroll slides reuse it in place.
    leases: Arc<Mutex<LeasePool>>,
}

impl VirtualAdapters {
    /// Copies all adapter entries from `other`, reusing existing map capacity (`0 B` steady state).
    pub(crate) fn copy_from(&mut self, other: &Self) {
        self.entries
            .retain(|key, _| other.entries.contains_key(key));
        for (key, entry) in &other.entries {
            if let Some(slot) = self.entries.get_mut(key) {
                slot.clone_from(entry);
            } else {
                self.entries.insert(key.clone(), entry.clone());
            }
        }
    }

    /// Publishes a checked snapshot under the named adapter.
    pub fn insert(
        &mut self,
        id: impl Into<SmolStr>,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> Result<(), VirtualAdapterError> {
        let id = id.into();
        let mut snapshot = snapshot.into();
        let revision = VirtualRevision {
            generation: snapshot.generation(),
            revision: snapshot.revision(),
        };
        if let Some(old) = self.entries.get_mut(&id) {
            if revision.generation < old.revision.generation
                || revision.generation == old.revision.generation
                    && (revision.revision <= old.revision.revision || old.snapshot.is_none())
            {
                return Err(VirtualAdapterError::StaleRevision);
            }
            if old
                .snapshot
                .as_ref()
                .is_some_and(|prior| prior.same_order_and_provider_sizes(&snapshot))
            {
                if let SnapshotData::Window(window) = &mut snapshot.data {
                    window.check_revision()?;
                    // Only requested pins need coordinates. Keep the lease pool and
                    // release its lock before calling the revisioned oracle.
                    window.resolve_persisted_keys(|window, lease| {
                        let valid = old
                            .leases
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .active
                            .get(lease.key())
                            .is_some_and(|proof| lease.matches(revision.generation, proof));
                        if valid {
                            window.item_indices(lease.key())
                        } else {
                            Ok(None)
                        }
                    })?;
                }
                old.revision = revision;
                old.snapshot = Some(snapshot);
                return Ok(());
            }
        }
        let mut leases = FxHashMap::default();
        let need_positions = snapshot
            .as_window()
            .is_some_and(|window| window.persisted_keys().next().is_some());
        let mut positions = FxHashMap::default();
        if let Some(old) = self.entries.get(&id)
            && revision.generation == old.revision.generation
        {
            leases = old
                .leases
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .active
                .clone();
            // Release the pool lock before calling a provider. Filter the copy in place.
            for (key, proof) in leases.iter_mut() {
                if proof.strong_count() != 0 {
                    if let Some(position) = snapshot.item_indices(key)? {
                        if need_positions {
                            positions.insert(key.clone(), position);
                        }
                    } else {
                        *proof = Weak::new();
                    }
                }
            }
            leases.retain(|_, proof| proof.strong_count() != 0);
        }
        if let SnapshotData::Window(window) = &mut snapshot.data {
            window.check_revision()?;
            window.resolve_persisted_keys(|_, lease| {
                Ok(leases
                    .get(lease.key())
                    .is_some_and(|proof| lease.matches(revision.generation, proof))
                    .then(|| positions[lease.key()]))
            })?;
        }
        self.entries.insert(
            id,
            AdapterEntry {
                revision,
                snapshot: Some(snapshot),
                leases: Arc::new(Mutex::new(LeasePool {
                    active: leases,
                    free_proofs: Vec::new(),
                })),
            },
        );
        Ok(())
    }

    /// Removes a registered adapter and reports whether it existed.
    pub fn remove(&mut self, id: &str) -> bool {
        self.entries.get_mut(id).is_some_and(|entry| {
            entry.leases = Default::default();
            entry.snapshot.take().is_some()
        })
    }

    /// Returns the current snapshot for the registered adapter.
    pub fn get(&self, id: &str) -> Option<&VirtualAdapterSnapshot> {
        self.entries.get(id)?.snapshot.as_ref()
    }

    /// Returns the last published provider revision, including after removal.
    pub fn last_revision(&self, id: &str) -> Option<VirtualRevision> {
        self.entries.get(id).map(|entry| entry.revision)
    }

    /// Captures a key for persistence or reveal, including a key outside the realized window.
    pub fn lease_key(
        &mut self,
        id: &str,
        key: VirtualItemKey,
    ) -> Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        let Some(entry) = self.entries.get(id) else {
            return Ok(None);
        };
        let Some(snapshot) = &entry.snapshot else {
            return Ok(None);
        };
        if snapshot.item_indices(&key)?.is_none() {
            return Ok(None);
        }
        Ok(self.lease_admitted_key(id, key))
    }

    pub(crate) fn lease_admitted_key(
        &self,
        id: &str,
        key: VirtualItemKey,
    ) -> Option<VirtualKeyLease> {
        let entry = self.entries.get(id)?;
        let mut pool = entry.leases.lock().unwrap_or_else(PoisonError::into_inner);
        let proof = pool
            .active
            .get(&key)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let proof = pool.free_proofs.pop().unwrap_or_else(|| Arc::new(()));
                // Keep load factor well below 50% so steady-state delete+insert cycles
                // rehash in-place without reallocating.
                let len = pool.active.len();
                let needed = len.saturating_add(1);
                if pool.active.capacity() < needed.saturating_mul(2).max(16) {
                    let target = needed.saturating_mul(4).max(32);
                    pool.active.reserve(target - len);
                }
                pool.active.insert(key.clone(), Arc::downgrade(&proof));
                proof
            });
        Some(VirtualKeyLease {
            generation: entry.revision.generation,
            key,
            proof,
        })
    }

    pub(crate) fn release_row_lease(&self, id: &str, lease: VirtualKeyLease) {
        if let Some(entry) = self.entries.get(id) {
            let mut pool = entry.leases.lock().unwrap_or_else(PoisonError::into_inner);
            Self::release_proof(&mut pool, entry.revision.generation, lease);
        }
    }

    fn release_proof(pool: &mut LeasePool, generation: u64, old_lease: VirtualKeyLease) {
        if old_lease.generation == generation
            && Arc::strong_count(&old_lease.proof) == 1
            && pool
                .active
                .get(&old_lease.key)
                .is_some_and(|weak| weak.as_ptr() == Arc::as_ptr(&old_lease.proof))
        {
            pool.active.remove(&old_lease.key);
            if Arc::weak_count(&old_lease.proof) == 0 && pool.free_proofs.len() < 128 {
                pool.free_proofs.push(old_lease.proof);
            }
        }
    }

    /// Reclaims a retiring row's unshared proof into the pool and leases `new_key` in place.
    pub(crate) fn recycle_row_lease(
        &self,
        id: &str,
        old_lease: VirtualKeyLease,
        new_key: VirtualItemKey,
    ) -> Option<VirtualKeyLease> {
        let entry = self.entries.get(id)?;
        let mut pool = entry.leases.lock().unwrap_or_else(PoisonError::into_inner);
        Self::release_proof(&mut pool, entry.revision.generation, old_lease);
        let proof = pool
            .active
            .get(&new_key)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let proof = pool.free_proofs.pop().unwrap_or_else(|| Arc::new(()));
                let len = pool.active.len();
                let needed = len.saturating_add(1);
                if pool.active.capacity() < needed.saturating_mul(2).max(16) {
                    let target = needed.saturating_mul(4).max(32);
                    pool.active.reserve(target - len);
                }
                pool.active.insert(new_key.clone(), Arc::downgrade(&proof));
                proof
            });
        Some(VirtualKeyLease {
            generation: entry.revision.generation,
            key: new_key,
            proof,
        })
    }

    pub(crate) fn contains_key_lease(&self, id: &str, lease: &VirtualKeyLease) -> bool {
        self.entries.get(id).is_some_and(|entry| {
            entry
                .leases
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .active
                .get(lease.key())
                .is_some_and(|proof| lease.matches(entry.revision.generation, proof))
        })
    }

    /// Resolves the request against the latest staged provider revision.
    /// Removal of a key or replacement of its provider expires the request permanently.
    pub fn resolve_key_lease(
        &self,
        id: &str,
        lease: &VirtualKeyLease,
    ) -> Result<Option<(usize, Option<usize>)>, VirtualAdapterError> {
        let Some(entry) = self.entries.get(id) else {
            return Ok(None);
        };
        if let Some(snapshot) = &entry.snapshot
            && self.contains_key_lease(id, lease)
        {
            snapshot.item_indices(lease.key())
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyed_vec_reuses_window_data_and_reindexes_mutated_rows() {
        let mut adapter = KeyedVecAdapter::new(
            1,
            vec![10_i64, 20, 30],
            VirtualRowSize::Fixed(12.0),
            |item| *item,
            |item| Some(UiValue::I64(*item)),
        );
        let initial = adapter.snapshot().unwrap();
        adapter.set_visible(1..3).unwrap();
        let window = adapter.snapshot().unwrap();
        let (SnapshotData::Eager(old), SnapshotData::Eager(new)) = (&initial.data, &window.data)
        else {
            panic!("vector adapters produce eager snapshots");
        };
        assert!(Arc::ptr_eq(old, new));
        assert!(window.revision() > initial.revision());
        assert_eq!(window.visible(), 1..3);
        adapter.retain(|item| *item != 20);
        let updated = adapter.snapshot().unwrap();
        assert!(updated.revision() > window.revision());
        assert_eq!(updated.visible(), 1..2);
        assert_eq!(updated.lookup(&ValueKey::I64(30)), Some(1));
        assert_eq!(window.lookup(&ValueKey::I64(30)), Some(2));
        adapter.push(30);
        assert!(adapter.snapshot().is_err());
    }

    #[test]
    fn eager_measured_snapshot_indexes_prefixes_through_the_total_extent() {
        let count = 50_000;
        let snapshot = VirtualAdapterSnapshot::new(
            1,
            1,
            (0..count)
                .map(|row| (ValueKey::U64(row as u64), 0_i64.into()))
                .collect(),
            count - 2..count,
            VirtualRowSize::Measured(
                (0..count)
                    .map(|row| if row % 2 == 0 { 10.0 } else { 15.0 })
                    .collect(),
            ),
        )
        .unwrap();
        let SnapshotData::Eager(eager) = &snapshot.data else {
            panic!("expected an eager snapshot");
        };
        assert_eq!(eager.offsets.len(), count + 1);
        for (index, start) in [
            (0, 0.0),
            (1, 10.0),
            (2, 25.0),
            (count - 1, 624_985.0),
            (count, 625_000.0),
        ] {
            assert_eq!(eager.offsets[index], start);
            assert_eq!(
                snapshot.axis_offset(VirtualAxis::Row, index, true, None),
                Some(start)
            );
        }
        assert_eq!(
            snapshot.axis_offset(VirtualAxis::Row, count + 1, true, None),
            None
        );
    }
}
