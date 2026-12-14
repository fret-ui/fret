use std::{
    ops::Range,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use fret_core::OccupantId;
use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use thiserror::Error;

use crate::{UiValue, ValueKey};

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
    visible: Range<usize>,
    sizes: VirtualRowSize,
    offsets: Box<[f64]>,
}

impl VirtualAdapterSnapshot {
    pub(crate) fn same_admitted_snapshot(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.revision == other.revision
            && match (&self.data, &other.data) {
                (SnapshotData::Eager(old), SnapshotData::Eager(next)) => Arc::ptr_eq(old, next),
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
            VirtualRowSize::Fixed(size) => valid_size(*size),
            VirtualRowSize::Measured(sizes) => {
                sizes.len() == rows.len() && sizes.iter().copied().all(valid_size)
            }
        };
        if visible.start > visible.end || visible.end > rows.len() || !valid_sizes {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        let offsets = match &sizes {
            VirtualRowSize::Fixed(_) => Box::default(),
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
            data: SnapshotData::Eager(Arc::new(EagerSnapshot {
                rows: rows.into(),
                lookup,
                visible,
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
            VirtualRowSize::Fixed(size) => Some(*size),
            VirtualRowSize::Measured(sizes) => sizes.get(index).copied(),
        }
    }

    /// Returns the visible row indices.
    pub fn visible(&self) -> Range<usize> {
        match &self.data {
            SnapshotData::Eager(data) => data.visible.clone(),
            SnapshotData::Window(data) => data
                .axis(VirtualAxis::Row)
                .map_or(0..0, |axis| axis.visible.clone()),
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
        }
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

#[derive(Clone, Debug)]
struct AdapterEntry {
    revision: VirtualRevision,
    snapshot: Option<VirtualAdapterSnapshot>,
    // Clones of one unpublished/published revision share its registrations. An insert
    // forks the map, so rejecting an update cannot revoke credentials on the live revision.
    leases: Arc<Mutex<FxHashMap<VirtualItemKey, Weak<()>>>>,
}

impl VirtualAdapters {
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
        let mut leases = FxHashMap::default();
        let mut positions = FxHashMap::default();
        if let Some(old) = self.entries.get(&id) {
            if revision.generation < old.revision.generation
                || revision.generation == old.revision.generation
                    && (revision.revision <= old.revision.revision || old.snapshot.is_none())
            {
                return Err(VirtualAdapterError::StaleRevision);
            }
            if revision.generation == old.revision.generation {
                let registered = old
                    .leases
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                for (key, proof) in registered {
                    if proof.strong_count() != 0
                        && let Some(position) = snapshot.item_indices(&key)?
                    {
                        positions.insert(key.clone(), position);
                        leases.insert(key, proof);
                    }
                }
            }
        }
        if let SnapshotData::Window(window) = &mut snapshot.data {
            window.check_revision()?;
            window.resolve_persisted_keys(|lease| {
                lease
                    .matches(revision.generation, leases.get(lease.key())?)
                    .then(|| positions[lease.key()])
            });
        }
        self.entries.insert(
            id,
            AdapterEntry {
                revision,
                snapshot: Some(snapshot),
                leases: Arc::new(Mutex::new(leases)),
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
        let mut leases = entry.leases.lock().unwrap_or_else(PoisonError::into_inner);
        let proof = leases.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let proof = Arc::new(());
            leases.insert(key.clone(), Arc::downgrade(&proof));
            proof
        });
        Some(VirtualKeyLease {
            generation: entry.revision.generation,
            key,
            proof,
        })
    }

    pub(crate) fn contains_key_lease(&self, id: &str, lease: &VirtualKeyLease) -> bool {
        self.entries.get(id).is_some_and(|entry| {
            entry
                .leases
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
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
    use fret_core::{NodeKind, UiTree};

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

    #[test]
    fn provider_replacement_generation_is_independent_of_a_slot_epoch() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, fret_core::NodeStyle::default());
        let first = tree.occupant_id(root).unwrap();
        let mut adapters = VirtualAdapters::default();
        let snapshot = |generation, revision| {
            VirtualAdapterSnapshot::new(
                generation,
                revision,
                vec![(ValueKey::I64(1), UiValue::I64(1))],
                0..1,
                VirtualRowSize::Fixed(18.0),
            )
            .unwrap()
        };
        adapters.insert("rows", snapshot(1, 5)).unwrap();
        tree.retire_occupant(root).unwrap();
        assert!(!first.is_live_in(&tree));
        assert_eq!(adapters.get("rows").unwrap().generation(), 1);

        assert!(adapters.remove("rows"));
        assert!(matches!(
            adapters.insert("rows", snapshot(1, 6)),
            Err(VirtualAdapterError::StaleRevision)
        ));
        let recycled = tree.occupant_id(root).unwrap();
        adapters.insert("rows", snapshot(2, 0)).unwrap();
        assert!(recycled.is_live_in(&tree));
        assert_eq!(adapters.get("rows").unwrap().generation(), 2);
    }
}
