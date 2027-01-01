use std::{collections::hash_map::Entry, ops::Range, sync::Arc};

use rustc_hash::{FxHashMap, FxHashSet};

use super::geometry::{GridGeometry, GridPlacement};
use super::{
    SnapshotData, VirtualAdapterError, VirtualAdapterSnapshot, VirtualKeyLease, stable_key,
};
use crate::{UiValue, ValueKey};

/// The provider lifetime and the immutable data/window revision within that lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VirtualRevision {
    pub(crate) generation: u64,
    pub(crate) revision: u64,
}

impl VirtualRevision {
    /// Pairs the provider generation with its data revision.
    pub const fn new(generation: u64, revision: u64) -> Self {
        Self {
            generation,
            revision,
        }
    }

    crate::macros::accessors! {
        /// Provider lifetime owning this snapshot.
        pub [const] fn generation(&self) -> u64 = self.generation;
        /// Data revision within the provider lifetime.
        pub [const] fn revision(&self) -> u64 = self.revision;
    }

    crate::macros::refinements! {
        [const] fn with_revision(revision: u64);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
/// An axis of a windowed collection.
pub enum VirtualAxis {
    /// The logical row axis.
    Row,
    /// The logical column axis.
    Column,
}

/// A retained reading position in one axis, expressed in logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualReadingAnchor {
    pub(crate) key: ValueKey,
    pub(crate) within_item_offset: f32,
}

impl VirtualReadingAnchor {
    /// Anchors a reading position to a stable key and a logical pixel offset.
    pub const fn new(key: ValueKey, within_item_offset: f32) -> Self {
        Self {
            key,
            within_item_offset,
        }
    }

    crate::macros::accessors! {
        /// Stable identity of the anchor item.
        pub [const] fn key(&self) -> &ValueKey = &self.key;
        /// Takes ownership of the key.
        pub fn into_key(self) -> ValueKey = self.key;
        /// Logical offset from the start of the item on this axis.
        pub [const] fn within_item_offset(&self) -> f32 = self.within_item_offset;
    }

    crate::macros::refinements! {
        [const] fn with_offset(within_item_offset: f32);
    }
}

/// A revisioned key index maintained by the provider. The provider verifies global key uniqueness
/// at ingestion or mutation. Queries use that index and must serve the requested revision or fail.
/// The mount verifies both directions for admitted occupants and explicit lookups.
pub trait VirtualKeyOracle: std::fmt::Debug + Send + Sync {
    /// Returns the generation and data revision served by the index oracle.
    fn revision(&self) -> VirtualRevision;

    /// Returns the stable identity at the requested logical index and revision.
    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError>;

    /// Resolves a stable identity to a logical index at the requested revision.
    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError>;
}

/// A constant extent or a default with sparse measurements, in logical pixels.
#[derive(Debug, Clone)]
pub enum VirtualAxisSize {
    /// Uses the same logical size for every item.
    Fixed(f32),
    /// Uses a default estimate with measured sizes for selected indices.
    Estimated {
        /// Logical size used until an item is measured.
        estimate: f32,
        /// Individual sizes indexed by logical position.
        measured: FxHashMap<usize, f32>,
    },
}

fn axis_sizes_equal(a: &VirtualAxisSize, b: &VirtualAxisSize) -> bool {
    match (a, b) {
        (VirtualAxisSize::Fixed(x), VirtualAxisSize::Fixed(y)) => x.to_bits() == y.to_bits(),
        (
            VirtualAxisSize::Estimated {
                estimate: ea,
                measured: ma,
            },
            VirtualAxisSize::Estimated {
                estimate: eb,
                measured: mb,
            },
        ) => {
            ea.to_bits() == eb.to_bits()
                && ma.len() == mb.len()
                && ma
                    .iter()
                    .all(|(k, v)| mb.get(k).is_some_and(|w| v.to_bits() == w.to_bits()))
        }
        _ => false,
    }
}

/// The provider's requested bands on one axis. Sticky and pinned indices are in ascending source
/// order. The admitted window includes each required index once, even when bands overlap.
#[derive(Debug, Clone)]
pub struct VirtualAxisWindow {
    pub(crate) count: usize,
    pub(crate) visible: Range<usize>,
    pub(crate) sticky: Vec<usize>,
    pub(crate) pinned: Vec<usize>,
    pub(crate) sizes: VirtualAxisSize,
}

impl VirtualAxisWindow {
    /// Creates an axis window with no sticky or pinned indices.
    pub const fn new(count: usize, visible: Range<usize>, sizes: VirtualAxisSize) -> Self {
        Self {
            count,
            visible,
            sticky: Vec::new(),
            pinned: Vec::new(),
            sizes,
        }
    }

    crate::macros::accessors! {
        /// Total number of items along this axis.
        pub [const] fn count(&self) -> usize = self.count;
        /// Contiguous range intersecting the viewport.
        pub fn visible(&self) -> Range<usize> = self.visible.clone();
        /// Indices held at a sticky edge while scrolling.
        pub [const] fn sticky(&self) -> &[usize] = self.sticky.as_slice();
        /// Indices kept available outside the visible range.
        pub [const] fn pinned(&self) -> &[usize] = self.pinned.as_slice();
        /// Logical size model for the axis.
        pub [const] fn sizes(&self) -> &VirtualAxisSize = &self.sizes;
    }

    crate::macros::refinements! {
        fn with_sticky(sticky: Vec<usize>);
        fn with_pinned(pinned: Vec<usize>);
        fn with_visible(visible: Range<usize>);
        fn with_sizes(sizes: VirtualAxisSize);
    }

    fn validate(&self) -> Result<(), VirtualAdapterError> {
        let valid = |extent: f32| extent.is_finite() && extent > 0.0;
        let valid_band = |band: &[usize]| {
            band.last().is_none_or(|&index| index < self.count)
                && band.windows(2).all(|pair| pair[0] < pair[1])
        };
        let sizes = match &self.sizes {
            VirtualAxisSize::Fixed(size) => valid(*size),
            VirtualAxisSize::Estimated { estimate, measured } => {
                valid(*estimate)
                    && measured
                        .iter()
                        .all(|(&index, &size)| index < self.count && valid(size))
            }
        };
        if self.visible.start > self.visible.end
            || self.visible.end > self.count
            || !valid_band(&self.sticky)
            || !valid_band(&self.pinned)
            || !sizes
            || i64::try_from(self.count).is_err()
        {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        Ok(())
    }

    /// Returns the measured or estimated size of a valid logical index.
    pub fn size_at(&self, index: usize) -> Option<f32> {
        (index < self.count).then(|| match &self.sizes {
            VirtualAxisSize::Fixed(size) => *size,
            VirtualAxisSize::Estimated { estimate, measured } => {
                measured.get(&index).copied().unwrap_or(*estimate)
            }
        })
    }

    fn select(
        &self,
        visible: &Range<usize>,
        limits: (usize, usize),
        overscan: usize,
        persisted: &[usize],
    ) -> Result<Vec<usize>, VirtualAdapterError> {
        select_axis(
            self.count,
            visible,
            [self.sticky.as_slice(), self.pinned.as_slice(), persisted],
            limits.0,
            limits.1,
            overscan,
        )
    }

    fn select_into(
        &self,
        visible: &Range<usize>,
        limits: (usize, usize),
        overscan: usize,
        persisted: &[usize],
        scratch: &mut AxisSelectScratch,
        out: &mut Vec<usize>,
    ) -> Result<(), VirtualAdapterError> {
        select_axis_into(
            self.count,
            visible,
            [self.sticky.as_slice(), self.pinned.as_slice(), persisted],
            limits.0,
            limits.1,
            overscan,
            scratch,
            out,
        )
    }
}

#[derive(Default)]
struct AxisSelectScratch {
    mandatory: Vec<usize>,
    present: FxHashSet<usize>,
    left: Vec<usize>,
    right: Vec<usize>,
}

/// Reusable scratch buffers for zero-allocation virtual window admission.
#[derive(Default)]
pub(crate) struct AdmissionScratch {
    axis: AxisSelectScratch,
    row_indices: Vec<usize>,
    col_indices: Vec<usize>,
    seen_keys: FxHashSet<ValueKey>,
    verified: VerifiedKeys,
}

impl AdmissionScratch {
    pub(crate) fn clear_keys(&mut self) {
        self.seen_keys.clear();
        self.verified.clear();
    }
}

fn select_axis(
    count: usize,
    visible: &Range<usize>,
    required: [&[usize]; 3],
    capacity: usize,
    frozen: usize,
    overscan: usize,
) -> Result<Vec<usize>, VirtualAdapterError> {
    let mut scratch = AxisSelectScratch::default();
    let mut selected = Vec::new();
    select_axis_into(
        count,
        visible,
        required,
        capacity,
        frozen,
        overscan,
        &mut scratch,
        &mut selected,
    )?;
    Ok(selected)
}

#[allow(clippy::too_many_arguments)]
fn select_axis_into(
    count: usize,
    visible: &Range<usize>,
    required: [&[usize]; 3],
    capacity: usize,
    frozen: usize,
    overscan: usize,
    scratch: &mut AxisSelectScratch,
    selected: &mut Vec<usize>,
) -> Result<(), VirtualAdapterError> {
    scratch.mandatory.clear();
    selected.clear();
    // Merge a constant number of sorted bands, stopping at the first excess occupant.
    let mut bands = [
        (0..frozen.min(count)).peekable(),
        visible.clone().peekable(),
    ];
    let mut extra = required.map(|indices| indices.iter().peekable());
    while let Some(index) = bands
        .iter_mut()
        .filter_map(|band| band.peek().copied())
        .chain(extra.iter_mut().filter_map(|band| band.peek().map(|&&i| i)))
        .min()
    {
        if scratch.mandatory.len() == capacity {
            return Err(VirtualAdapterError::Capacity);
        }
        scratch.mandatory.push(index);
        for band in &mut bands {
            band.next_if_eq(&index);
        }
        for band in &mut extra {
            band.next_if_eq(&&index);
        }
    }
    if overscan == 0 || visible.is_empty() || scratch.mandatory.len() == capacity {
        selected.extend_from_slice(&scratch.mandatory);
        return Ok(());
    }
    scratch.present.clear();
    scratch.present.extend(scratch.mandatory.iter().copied());
    let mut before = (visible.start.saturating_sub(overscan)..visible.start).rev();
    let mut after = visible.end..visible.end.saturating_add(overscan).min(count);
    scratch.left.clear();
    scratch.right.clear();
    let mut remaining = capacity - scratch.mandatory.len();
    while remaining > 0 {
        let preceding = before.find(|index| !scratch.present.contains(index));
        if let Some(index) = preceding {
            scratch.left.push(index);
            remaining -= 1;
        }
        if remaining == 0 {
            break;
        }
        let following = after.find(|index| !scratch.present.contains(index));
        if let Some(index) = following {
            scratch.right.push(index);
            remaining -= 1;
        } else if preceding.is_none() {
            break;
        }
    }
    let mut overscan_iter = scratch
        .left
        .iter()
        .copied()
        .rev()
        .chain(scratch.right.iter().copied())
        .peekable();
    for &index in &scratch.mandatory {
        while let Some(earlier) = overscan_iter.next_if(|&earlier| earlier < index) {
            selected.push(earlier);
        }
        selected.push(index);
    }
    selected.extend(overscan_iter);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
/// Region occupied by an item in a windowed grid.
pub enum VirtualRegion {
    /// Intersection of the row-header and column-header bands.
    Corner,
    /// Header band for columns.
    ColumnHeader,
    /// Header band for rows.
    RowHeader,
    /// Scrollable data region.
    Body,
}

impl VirtualRegion {
    pub(crate) fn for_axes(row_frozen: bool, column_frozen: bool) -> Self {
        match (row_frozen, column_frozen) {
            (true, true) => Self::Corner,
            (true, false) => Self::ColumnHeader,
            (false, true) => Self::RowHeader,
            (false, false) => Self::Body,
        }
    }

    /// Returns the region name used by authored projections.
    pub fn name(self) -> &'static str {
        match self {
            Self::Corner => "Corner",
            Self::ColumnHeader => "ColumnHeader",
            Self::RowHeader => "RowHeader",
            Self::Body => "Body",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
/// Stable identity of a row or a two-dimensional cell.
pub enum VirtualItemKey {
    /// A row identified by its application key.
    Row(ValueKey),
    /// A cell identified independently on both axes.
    Cell {
        /// Application key of the row.
        row: ValueKey,
        /// Application key of the column.
        column: ValueKey,
    },
}

/// The item binding for a two-dimensional window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualCell<T> {
    pub(crate) row_key: ValueKey,
    pub(crate) col_key: ValueKey,
    pub(crate) row_index: i64,
    pub(crate) col_index: i64,
    pub(crate) region: VirtualRegion,
    pub(crate) value: T,
}

impl<T> VirtualCell<T> {
    /// Pairs a grid value with its stable keys and current logical position.
    pub const fn new(
        row_key: ValueKey,
        col_key: ValueKey,
        row_index: i64,
        col_index: i64,
        region: VirtualRegion,
        value: T,
    ) -> Self {
        Self {
            row_key,
            col_key,
            row_index,
            col_index,
            region,
            value,
        }
    }

    crate::macros::accessors! {
        /// Stable row identity.
        pub [const] fn row_key(&self) -> &ValueKey = &self.row_key;
        /// Stable column identity.
        pub [const] fn col_key(&self) -> &ValueKey = &self.col_key;
        /// Logical row index in the adapter.
        pub [const] fn row_index(&self) -> i64 = self.row_index;
        /// Logical column index in the adapter.
        pub [const] fn col_index(&self) -> i64 = self.col_index;
        /// Window region occupied by the cell.
        pub [const] fn region(&self) -> VirtualRegion = self.region;
        /// Application data associated with the cell.
        pub [const] fn value(&self) -> &T = &self.value;
        /// Takes ownership of the value.
        pub fn into_value(self) -> T = self.value;
    }

    crate::macros::refinements! {
        fn with_value(value: T);
    }

    /// Returns row and column keys, both indices, the region and the owned value.
    pub fn into_parts(self) -> (ValueKey, ValueKey, i64, i64, VirtualRegion, T) {
        let Self {
            row_key,
            col_key,
            row_index,
            col_index,
            region,
            value,
        } = self;
        (row_key, col_key, row_index, col_index, region, value)
    }
}

/// Sparse row or cell values for a revision. Supply values for every required intersection and
/// any requested overscan. A row has no column coordinate.
#[derive(Debug, Clone)]
pub struct VirtualWindowItem {
    pub(crate) row: usize,
    pub(crate) column: Option<usize>,
    pub(crate) value: UiValue,
    pub(crate) fields: Vec<super::VirtualFieldSource>,
}

impl VirtualWindowItem {
    /// Creates a row item without column or field projections.
    pub const fn new(row: usize, value: UiValue) -> Self {
        Self {
            row,
            column: None,
            value,
            fields: Vec::new(),
        }
    }

    crate::macros::accessors! {
        /// Logical row index of the supplied item.
        pub [const] fn row(&self) -> usize = self.row;
        /// Logical column index for a two-dimensional item.
        pub [const] fn column(&self) -> Option<usize> = self.column;
        /// Runtime value of the supplied item.
        pub [const] fn value(&self) -> &UiValue = &self.value;
        /// Takes ownership of the value.
        pub fn into_value(self) -> UiValue = self.value;
        /// Writable field sources supplied by the adapter.
        pub [const] fn fields(&self) -> &[super::VirtualFieldSource] = self.fields.as_slice();
        /// Takes ownership of the fields.
        pub fn into_fields(self) -> Vec<super::VirtualFieldSource> = self.fields;
    }

    crate::macros::refinements! {
        [const] fn with_column(column: Option<usize>);
        fn with_fields(fields: Vec<super::VirtualFieldSource>);
        fn with_value(value: UiValue);
    }

    /// Returns the row, optional column, value and field projections.
    pub fn into_parts(
        self,
    ) -> (
        usize,
        Option<usize>,
        UiValue,
        Vec<super::VirtualFieldSource>,
    ) {
        let Self {
            row,
            column,
            value,
            fields,
        } = self;
        (row, column, value, fields)
    }
}

#[derive(Debug)]
struct WindowAxes {
    rows: VirtualAxisWindow,
    columns: Option<VirtualAxisWindow>,
    row_offsets: AxisOffsets,
    column_offsets: Option<AxisOffsets>,
}

fn coordinate(item: &VirtualWindowItem) -> (usize, Option<usize>) {
    (item.row, item.column)
}

/// A window-sized immutable data snapshot. Global dimensions are metadata. Off-window keys are
/// resolved lazily by the provider's oracle and off-window values are unavailable.
#[derive(Debug, Clone)]
pub struct VirtualWindowSnapshot {
    revision: VirtualRevision,
    order_revision: Option<u64>,
    live_remeasure: bool,
    oracle: Arc<dyn VirtualKeyOracle>,
    data: Arc<WindowAxes>,
    visible: [Range<usize>; 2],
    items: Option<Arc<[VirtualWindowItem]>>,
    geometry: Option<Arc<GridGeometry>>,
    persisted: Option<Arc<PersistedKeys>>,
}

#[derive(Debug)]
struct PersistedKeys {
    keys: Vec<VirtualKeyLease>,
    rows: Vec<usize>,
    columns: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct WindowBudget {
    pub(crate) rows: usize,
    pub(crate) columns: Option<usize>,
    pub(crate) cells: usize,
    pub(crate) frozen_rows: usize,
    pub(crate) frozen_columns: usize,
    pub(crate) overscan: usize,
}

#[derive(Default)]
pub(crate) struct AdmittedWindow {
    pub(crate) rows: Vec<(usize, ValueKey)>,
    pub(crate) columns: Option<Vec<(usize, ValueKey)>>,
}

impl AdmittedWindow {
    pub(crate) fn item_count(&self) -> usize {
        self.rows.len() * self.columns.as_ref().map_or(1, Vec::len)
    }

    pub(crate) fn address(&self, ordinal: usize) -> Option<(usize, Option<usize>, VirtualItemKey)> {
        if let Some(columns) = &self.columns {
            let width = columns.len();
            let (row, row_key) = self.rows.get(ordinal.checked_div(width)?)?;
            let (column, column_key) = columns.get(ordinal % width)?;
            Some((
                *row,
                Some(*column),
                VirtualItemKey::Cell {
                    row: row_key.clone(),
                    column: column_key.clone(),
                },
            ))
        } else {
            let (row, key) = self.rows.get(ordinal)?;
            Some((*row, None, VirtualItemKey::Row(key.clone())))
        }
    }

    pub(crate) fn ordinal(&self, row: usize, column: Option<usize>) -> Option<usize> {
        let row = self
            .rows
            .binary_search_by_key(&row, |(index, _)| *index)
            .ok()?;
        match (&self.columns, column) {
            (Some(columns), Some(column)) => {
                let column = columns
                    .binary_search_by_key(&column, |(index, _)| *index)
                    .ok()?;
                Some(row * columns.len() + column)
            }
            (None, None) => Some(row),
            _ => None,
        }
    }
}

/// An immutable prefix of deviations from the estimated size. Construction depends on the
/// supplied measurements, while a logical offset query never walks the provider's row count.
#[derive(Debug)]
struct AxisOffsets {
    estimate: f64,
    adjustments: Vec<(usize, f64)>,
}

impl AxisOffsets {
    fn new(axis: &VirtualAxisWindow) -> Result<Self, VirtualAdapterError> {
        let (estimate, mut adjustments) = match &axis.sizes {
            VirtualAxisSize::Fixed(size) => (f64::from(*size), Vec::new()),
            VirtualAxisSize::Estimated { estimate, measured } => {
                let estimate = f64::from(*estimate);
                (
                    estimate,
                    measured
                        .iter()
                        .map(|(&index, &size)| (index, f64::from(size) - estimate))
                        .collect(),
                )
            }
        };
        adjustments.sort_unstable_by_key(|&(index, _)| index);
        let mut sum = 0.0;
        for (_, adjustment) in &mut adjustments {
            sum += *adjustment;
            *adjustment = sum;
        }
        let offsets = Self {
            estimate,
            adjustments,
        };
        offsets
            .at(axis.count, true)
            .ok_or(VirtualAdapterError::InvalidGeometry)?;
        Ok(offsets)
    }

    fn at(&self, index: usize, measured: bool) -> Option<f32> {
        Some(self.with_estimate(index, measured, None)? as f32)
    }

    fn with_estimate(&self, index: usize, measured: bool, estimate: Option<f32>) -> Option<f64> {
        let count = self
            .adjustments
            .partition_point(|&(measured, _)| measured < index);
        let estimate = estimate.map_or(self.estimate, f64::from);
        let offset = if measured && count != 0 {
            estimate * (index - count) as f64
                + self.estimate * count as f64
                + self.adjustments[count - 1].1
        } else {
            estimate * index as f64
        };
        ((offset as f32).is_finite() && offset >= 0.0).then_some(offset)
    }
}

impl VirtualAdapterSnapshot {
    pub(crate) fn payload(&self, row: usize, column: Option<usize>) -> Option<&UiValue> {
        match &self.data {
            SnapshotData::Eager(_) if column.is_none() => self.row_at(row),
            SnapshotData::Eager(_) => None,
            SnapshotData::Window(window) => Some(&window.item(row, column)?.value),
        }
    }

    pub(crate) fn axis_offset(
        &self,
        axis: VirtualAxis,
        index: usize,
        measured: bool,
        estimate: Option<f32>,
    ) -> Option<f64> {
        match &self.data {
            SnapshotData::Window(window) => {
                window.offset_with_estimate(axis, index, measured, estimate)
            }
            SnapshotData::Eager(data) if axis == VirtualAxis::Row && index <= data.rows.len() => {
                let offset = match &data.sizes {
                    super::VirtualRowSize::Fixed(size) | super::VirtualRowSize::Estimated(size) => {
                        f64::from(estimate.unwrap_or(*size)) * index as f64
                    }
                    super::VirtualRowSize::Measured(_) => *data.offsets.get(index)?,
                };
                (offset as f32).is_finite().then_some(offset)
            }
            SnapshotData::Eager(_) => None,
        }
    }

    pub(crate) fn uniform_base_extent(
        &self,
        axis: VirtualAxis,
        measured: bool,
        estimate: Option<f32>,
    ) -> Option<f64> {
        match &self.data {
            SnapshotData::Eager(data) if axis == VirtualAxis::Row => match &data.sizes {
                super::VirtualRowSize::Fixed(size) | super::VirtualRowSize::Estimated(size) => {
                    Some(f64::from(estimate.unwrap_or(*size)))
                }
                super::VirtualRowSize::Measured(_) => None,
            },
            SnapshotData::Window(window) => {
                let axis_window = window.axis(axis)?;
                match &axis_window.sizes {
                    VirtualAxisSize::Fixed(size) => Some(f64::from(estimate.unwrap_or(*size))),
                    VirtualAxisSize::Estimated {
                        estimate: fallback,
                        measured: sizes,
                    } => (!measured || sizes.is_empty())
                        .then(|| f64::from(estimate.unwrap_or(*fallback))),
                }
            }
            SnapshotData::Eager(_) => None,
        }
    }

    pub(crate) fn axis_size(
        &self,
        axis: VirtualAxis,
        index: usize,
        measured: bool,
        estimate: Option<f32>,
    ) -> Option<f32> {
        match &self.data {
            SnapshotData::Window(window) => {
                let axis = window.axis(axis)?;
                if index >= axis.count {
                    return None;
                }
                Some(match &axis.sizes {
                    VirtualAxisSize::Fixed(size) => estimate.unwrap_or(*size),
                    VirtualAxisSize::Estimated {
                        estimate: fallback,
                        measured: sizes,
                    } => {
                        let fallback = estimate.unwrap_or(*fallback);
                        sizes
                            .get(&index)
                            .copied()
                            .filter(|_| measured)
                            .unwrap_or(fallback)
                    }
                })
            }
            SnapshotData::Eager(data) if axis == VirtualAxis::Row => {
                let size = self.row_size(index)?;
                Some(
                    if matches!(
                        data.sizes,
                        super::VirtualRowSize::Fixed(_) | super::VirtualRowSize::Estimated(_)
                    ) {
                        estimate.unwrap_or(size)
                    } else {
                        size
                    },
                )
            }
            SnapshotData::Eager(_) => None,
        }
    }
    pub(crate) fn admit_into(
        &self,
        budget: WindowBudget,
        scratch: &mut AdmissionScratch,
        out: &mut AdmittedWindow,
    ) -> Result<(), VirtualAdapterError> {
        match &self.data {
            SnapshotData::Eager(data) => {
                if budget.columns.is_some() {
                    return Err(VirtualAdapterError::Dimensions);
                }
                select_axis_into(
                    data.rows.len(),
                    &self.eager_visible,
                    [&[]; 3],
                    budget.rows.min(budget.cells),
                    budget.frozen_rows,
                    budget.overscan,
                    &mut scratch.axis,
                    &mut scratch.row_indices,
                )?;
                out.rows.clear();
                out.rows.extend(
                    scratch
                        .row_indices
                        .iter()
                        .map(|&index| (index, data.rows[index].0.clone())),
                );
                if let Some(columns) = &mut out.columns {
                    columns.clear();
                }
                out.columns = None;
                Ok(())
            }
            SnapshotData::Window(window) => {
                window.check_revision()?;
                window.admit_into(budget, scratch, out)
            }
        }
    }
}

type VerifiedKeys = FxHashMap<(VirtualAxis, usize), ValueKey>;

#[derive(Default)]
struct SnapshotAdmission {
    windows: FxHashMap<WindowBudget, Arc<AdmittedWindow>>,
    keys: VerifiedKeys,
}

/// Admission results for the staged adapters in one candidate pass.
#[derive(Default)]
pub(crate) struct VirtualAdmission<'a> {
    snapshots: FxHashMap<(&'a str, VirtualRevision), SnapshotAdmission>,
}

impl<'a> VirtualAdmission<'a> {
    pub(crate) fn admit(
        &mut self,
        adapter: &'a str,
        snapshot: &VirtualAdapterSnapshot,
        budget: WindowBudget,
    ) -> Result<Arc<AdmittedWindow>, VirtualAdapterError> {
        if let Some(window) = snapshot.as_window() {
            window.check_revision()?;
        }
        // The staged adapter revision identifies its immutable bands, including resolved pins.
        let revision = VirtualRevision {
            generation: snapshot.generation(),
            revision: snapshot.revision(),
        };
        let cache = self.snapshots.entry((adapter, revision)).or_default();
        let entry = match cache.windows.entry(budget) {
            Entry::Occupied(entry) => return Ok(Arc::clone(entry.get())),
            Entry::Vacant(entry) => entry,
        };
        let admitted = match &snapshot.data {
            SnapshotData::Eager(data) => {
                if budget.columns.is_some() {
                    return Err(VirtualAdapterError::Dimensions);
                }
                let indices = select_axis(
                    data.rows.len(),
                    &snapshot.eager_visible,
                    [&[]; 3],
                    budget.rows.min(budget.cells),
                    budget.frozen_rows,
                    budget.overscan,
                )?;
                AdmittedWindow {
                    rows: indices
                        .into_iter()
                        .map(|index| (index, data.rows[index].0.clone()))
                        .collect(),
                    columns: None,
                }
            }
            SnapshotData::Window(window) => window.admit(budget, &mut cache.keys)?,
        };
        Ok(Arc::clone(entry.insert(Arc::new(admitted))))
    }
}

impl VirtualWindowSnapshot {
    pub(super) fn same_admitted_window(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.order_revision == other.order_revision
            && self.live_remeasure == other.live_remeasure
            && Arc::ptr_eq(&self.oracle, &other.oracle)
            && Arc::ptr_eq(&self.data, &other.data)
            && self.visible == other.visible
            && match (&self.items, &other.items) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.geometry.as_ref().map(Arc::as_ptr) == other.geometry.as_ref().map(Arc::as_ptr)
            && self.persisted.as_ref().map(Arc::as_ptr) == other.persisted.as_ref().map(Arc::as_ptr)
            && self.check_revision().is_ok()
    }

    pub(super) fn same_order_and_provider_sizes(&self, other: &Self) -> bool {
        self.revision.generation == other.revision.generation
            && self.order_revision.is_some()
            && self.order_revision == other.order_revision
            && self.live_remeasure == other.live_remeasure
            && (Arc::ptr_eq(&self.data, &other.data) || self.provider_sizes_equal(other))
    }

    fn provider_sizes_equal(&self, other: &Self) -> bool {
        self.data.rows.count == other.data.rows.count
            && axis_sizes_equal(&self.data.rows.sizes, &other.data.rows.sizes)
            && match (&self.data.columns, &other.data.columns) {
                (None, None) => true,
                (Some(a), Some(b)) => a.count == b.count && axis_sizes_equal(&a.sizes, &b.sizes),
                _ => false,
            }
    }

    pub(super) fn same_sticky_bands(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.data, &other.data) {
            return true;
        }
        self.data.rows.sticky == other.data.rows.sticky
            && match (&self.data.columns, &other.data.columns) {
                (None, None) => true,
                (Some(a), Some(b)) => a.sticky == b.sticky,
                _ => false,
            }
    }

    /// Marks the data-order revision independently from scroll-only window slides.
    /// Change this value whenever a key is inserted, removed, replaced, or moved on either axis.
    /// Continue advancing the snapshot revision on every publication.
    /// Snapshots sharing the same provider generation and `order_revision` skip
    /// `O(M)` oracle key lookups in the measurement cache during scrolling.
    #[must_use]
    pub fn with_order_revision(mut self, order_revision: u64) -> Self {
        self.order_revision = Some(order_revision);
        self
    }

    /// Returns the provider's data-order revision when supplied.
    pub fn order_revision(&self) -> Option<u64> {
        self.order_revision
    }

    /// Enables live post-layout re-measurement for mounted `Estimated` rows even when
    /// the provider supplied an initial measured size hint for a row.
    #[must_use]
    pub fn with_live_remeasure(mut self, enabled: bool) -> Self {
        self.live_remeasure = enabled;
        self
    }

    /// Reports whether mounted `Estimated` rows participate in live post-layout re-measurement.
    pub fn live_remeasure(&self) -> bool {
        self.live_remeasure
    }

    /// Validates axis bounds, identities, and supplied items for a windowed snapshot.
    pub fn new(
        revision: VirtualRevision,
        oracle: Arc<dyn VirtualKeyOracle>,
        rows: VirtualAxisWindow,
        columns: Option<VirtualAxisWindow>,
        items: impl IntoIterator<Item = VirtualWindowItem>,
    ) -> Result<Self, VirtualAdapterError> {
        if revision.generation == 0 || oracle.revision() != revision {
            return Err(VirtualAdapterError::StaleRevision);
        }
        rows.validate()?;
        if let Some(columns) = &columns {
            columns.validate()?;
        }
        let row_offsets = AxisOffsets::new(&rows)?;
        let column_offsets = columns.as_ref().map(AxisOffsets::new).transpose()?;
        let visible = [
            rows.visible.clone(),
            columns.as_ref().map_or(0..0, |axis| axis.visible.clone()),
        ];
        let data = Arc::new(WindowAxes {
            rows,
            columns,
            row_offsets,
            column_offsets,
        });
        Self::publish(revision, oracle, data, visible, items)
    }

    /// Publishes a scroll-only revision using the same order, measurements, sticky and
    /// pinned bands. The oracle must serve the new revision in the same generation.
    /// Pass a column range only for grids. Supply fresh payloads and reapply any
    /// revision-specific grid placement and key leases. Use [Self::new] for axis changes.
    ///
    /// Sharing both axes costs O(1), independently of the number of measurements.
    /// An unknown order revision stays unknown, so retained keys are still checked.
    pub fn with_viewport(
        &self,
        revision: VirtualRevision,
        oracle: Arc<dyn VirtualKeyOracle>,
        rows: Range<usize>,
        columns: Option<Range<usize>>,
        items: impl IntoIterator<Item = VirtualWindowItem>,
    ) -> Result<Self, VirtualAdapterError> {
        if revision.generation != self.revision.generation
            || revision.revision <= self.revision.revision
            || oracle.revision() != revision
        {
            return Err(VirtualAdapterError::StaleRevision);
        }
        let valid = |range: &Range<usize>, count| range.start <= range.end && range.end <= count;
        let columns = match (columns, &self.data.columns) {
            (None, None) => 0..0,
            (Some(range), Some(axis)) if valid(&range, axis.count) => range,
            _ => return Err(VirtualAdapterError::InvalidWindow),
        };
        if !valid(&rows, self.data.rows.count) {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        let mut next = Self::publish(
            revision,
            oracle,
            Arc::clone(&self.data),
            [rows, columns],
            items,
        )?;
        next.order_revision = self.order_revision;
        next.live_remeasure = self.live_remeasure;
        Ok(next)
    }

    fn publish(
        revision: VirtualRevision,
        oracle: Arc<dyn VirtualKeyOracle>,
        data: Arc<WindowAxes>,
        visible: [Range<usize>; 2],
        items: impl IntoIterator<Item = VirtualWindowItem>,
    ) -> Result<Self, VirtualAdapterError> {
        let items = items.into_iter();
        let mut targets = super::VirtualWriteTargets::default();
        let mut validate = |item: &mut VirtualWindowItem| {
            if item.row >= data.rows.count
                || match (&data.columns, item.column) {
                    (None, None) => false,
                    (Some(axis), Some(index)) => index >= axis.count,
                    _ => true,
                }
            {
                return Err(VirtualAdapterError::InvalidWindow);
            }
            targets.admit(item)?;
            item.fields.sort_unstable_by(|a, b| a.field.cmp(&b.field));
            Ok(())
        };
        let (lower, upper) = items.size_hint();
        // Collect ordinary ranges and vectors straight into one shared allocation.
        // For unbounded providers validate as we go and cap the initial reservation.
        let mut values = if lower > 0 && upper == Some(lower) && lower <= 4096 {
            let mut values = items.collect::<Arc<[_]>>();
            for item in Arc::make_mut(&mut values) {
                validate(item)?;
            }
            Some(values)
        } else {
            let mut values = Vec::with_capacity(lower.min(4096));
            for mut item in items {
                validate(&mut item)?;
                values.push(item);
            }
            (!values.is_empty()).then(|| values.into())
        };
        if let Some(slice) = &mut values {
            let items = Arc::make_mut(slice);
            items.sort_unstable_by_key(coordinate);
            if items
                .windows(2)
                .any(|pair| coordinate(&pair[0]) == coordinate(&pair[1]))
            {
                return Err(VirtualAdapterError::InvalidWindow);
            }
        }
        Ok(Self {
            revision,
            order_revision: None,
            live_remeasure: false,
            oracle,
            data,
            visible,
            items: values,
            geometry: None,
            persisted: None,
        })
    }

    /// Pins live business keys in addition to the requested visible, sticky and pinned bands.
    /// Supply item payloads and, for positioned grids, offsets for the selected tracks.
    /// Each key is resolved against this revision when the adapter input is staged.
    pub fn with_persisted_keys(mut self, keys: impl IntoIterator<Item = VirtualKeyLease>) -> Self {
        let keys: Vec<_> = keys.into_iter().collect();
        self.persisted = (!keys.is_empty()).then(|| {
            Arc::new(PersistedKeys {
                keys,
                rows: Vec::new(),
                columns: Vec::new(),
            })
        });
        self
    }

    /// Adds persisted keys while retaining the caller's existing requests.
    pub fn pin_keys(self, keys: impl IntoIterator<Item = VirtualKeyLease>) -> Self {
        let pins: Vec<_> = self
            .persisted
            .iter()
            .flat_map(|pins| pins.keys.iter().cloned())
            .chain(keys)
            .collect();
        self.with_persisted_keys(pins)
    }

    /// Returns the persisted keys carried by the snapshot. Published snapshots contain the
    /// admitted set after expired requests and duplicates have been discarded.
    pub fn persisted_keys(&self) -> impl Iterator<Item = &VirtualItemKey> {
        self.persisted
            .iter()
            .flat_map(|pins| pins.keys.iter().map(VirtualKeyLease::key))
    }

    pub(super) fn resolve_persisted_keys(
        &mut self,
        mut resolve: impl FnMut(
            &Self,
            &VirtualKeyLease,
        ) -> Result<Option<(usize, Option<usize>)>, VirtualAdapterError>,
    ) -> Result<(), VirtualAdapterError> {
        let Some(pins) = &self.persisted else {
            return Ok(());
        };
        let mut keys = Vec::new();
        let mut rows = Vec::new();
        let mut columns = Vec::new();
        let mut seen = FxHashSet::default();
        for lease in &pins.keys {
            if !seen.contains(lease.key())
                && let Some((row, column)) = resolve(self, lease)?
            {
                seen.insert(lease.key());
                keys.push(lease.clone());
                rows.push(row);
                columns.extend(column);
            }
        }
        for axis in [&mut rows, &mut columns] {
            axis.sort_unstable();
            axis.dedup();
        }
        self.persisted = (!keys.is_empty()).then(|| {
            Arc::new(PersistedKeys {
                keys,
                rows,
                columns,
            })
        });
        Ok(())
    }

    /// Enables provider-positioned layout and clipping for a two-dimensional viewport.
    /// `size` is the viewport's logical `[width, height]`. Provide each admitted non-frozen
    /// track's start relative to the scrolling body's leading edge. Starts may be negative.
    /// Frozen tracks start at the viewport's top and left and use this revision's axis sizes.
    ///
    /// Use one direct virtual loop in a matching, non-scrolling viewport. The adapter owns
    /// root placement, size and clipping. Put independent transforms or clips on descendants.
    /// Publish a new revision when scrolling, adjusting measurements, or resizing the viewport.
    pub fn with_grid_geometry(
        mut self,
        size: [f32; 2],
        row_offsets: impl IntoIterator<Item = (usize, f32)>,
        column_offsets: impl IntoIterator<Item = (usize, f32)>,
    ) -> Result<Self, VirtualAdapterError> {
        let columns = self
            .data
            .columns
            .as_ref()
            .ok_or(VirtualAdapterError::Dimensions)?;
        self.geometry = Some(Arc::new(GridGeometry::new(
            [&self.data.rows, columns],
            size,
            row_offsets,
            column_offsets,
        )?));
        Ok(self)
    }

    pub(crate) fn grid_placement(
        &self,
        admitted: &AdmittedWindow,
        budget: WindowBudget,
    ) -> Result<Option<GridPlacement>, VirtualAdapterError> {
        self.geometry
            .as_ref()
            .zip(self.data.columns.as_ref())
            .map(|(geometry, columns)| {
                geometry.resolve([&self.data.rows, columns], admitted, budget)
            })
            .transpose()
    }

    /// Returns the generation and revision pinned by the window.
    pub fn revision(&self) -> VirtualRevision {
        self.revision
    }

    /// Returns the active viewport range, including changes made by [Self::with_viewport].
    pub fn visible_range(&self, axis: VirtualAxis) -> Option<Range<usize>> {
        match axis {
            VirtualAxis::Row => Some(self.visible[0].clone()),
            VirtualAxis::Column => self.data.columns.as_ref().map(|_| self.visible[1].clone()),
        }
    }

    /// Returns the immutable provider axis. Its original visible band is the initial
    /// viewport. Use [Self::visible_range] for the current scroll position.
    pub fn axis(&self, axis: VirtualAxis) -> Option<&VirtualAxisWindow> {
        match axis {
            VirtualAxis::Row => Some(&self.data.rows),
            VirtualAxis::Column => self.data.columns.as_ref(),
        }
    }

    /// Returns the logical start of an item, or total content extent at `count`.
    /// Pass `false` when measurements from this snapshot were made with stale constraints.
    pub fn axis_offset(&self, axis: VirtualAxis, index: usize, measured: bool) -> Option<f32> {
        Some(self.offset_with_estimate(axis, index, measured, None)? as f32)
    }

    fn offset_with_estimate(
        &self,
        axis: VirtualAxis,
        index: usize,
        measured: bool,
        estimate: Option<f32>,
    ) -> Option<f64> {
        let offsets = match axis {
            VirtualAxis::Row => &self.data.row_offsets,
            VirtualAxis::Column => self.data.column_offsets.as_ref()?,
        };
        (index <= self.axis(axis)?.count)
            .then(|| offsets.with_estimate(index, measured, estimate))
            .flatten()
    }

    /// Returns a supplied row or cell in O(log W) time for W supplied items.
    pub fn item(&self, row: usize, column: Option<usize>) -> Option<&VirtualWindowItem> {
        let items = self.items.as_deref()?;
        let index = items
            .binary_search_by_key(&(row, column), coordinate)
            .ok()?;
        Some(&items[index])
    }

    /// Finds the stable key at a logical index using the snapshot or its oracle.
    pub fn key_at(
        &self,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        self.check_revision()?;
        if self.axis(axis).is_none_or(|data| index >= data.count) {
            return Ok(None);
        }
        let key = self.oracle.key_at(self.revision, axis, index)?;
        self.check_revision()?;
        let key = key
            .filter(stable_key)
            .ok_or(VirtualAdapterError::InvalidKey)?;
        let reverse = self.oracle.index_of(self.revision, axis, &key)?;
        self.check_revision()?;
        if reverse != Some(index) {
            return Err(VirtualAdapterError::InvalidKey);
        }
        Ok(Some(key))
    }

    /// Finds the logical index for a stable key using the snapshot or its oracle.
    pub fn index_of(
        &self,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        self.check_revision()?;
        if self.axis(axis).is_none() {
            return Ok(None);
        }
        if !stable_key(key) {
            return Err(VirtualAdapterError::InvalidKey);
        }
        let index = self.oracle.index_of(self.revision, axis, key)?;
        self.check_revision()?;
        if let Some(index) = index
            && self.key_at(axis, index)?.as_ref() != Some(key)
        {
            return Err(VirtualAdapterError::InvalidKey);
        }
        Ok(index)
    }

    /// Resolves a business key to `(row, column)` in this revision, including off-window items.
    /// A row key belongs to a one-dimensional snapshot and resolves without a column.
    pub fn item_indices(
        &self,
        key: &VirtualItemKey,
    ) -> Result<Option<(usize, Option<usize>)>, VirtualAdapterError> {
        let (row_key, column_key) = match key {
            VirtualItemKey::Row(row) => (row, None),
            VirtualItemKey::Cell { row, column } => (row, Some(column)),
        };
        if column_key.is_some() != self.data.columns.is_some() {
            return Err(VirtualAdapterError::Dimensions);
        }
        let Some(row) = self.index_of(VirtualAxis::Row, row_key)? else {
            return Ok(None);
        };
        let column = if let Some(key) = column_key {
            let Some(column) = self.index_of(VirtualAxis::Column, key)? else {
                return Ok(None);
            };
            Some(column)
        } else {
            None
        };
        Ok(Some((row, column)))
    }

    /// Restores an anchor using only the keys captured by the caller in the prior window.
    /// Supply following neighbors nearest first, then preceding neighbors nearest first.
    /// A surviving neighbor uses its leading edge as the new anchor.
    pub fn resolve_reading_anchor(
        &self,
        axis: VirtualAxis,
        anchor: &VirtualReadingAnchor,
        neighbors: &[ValueKey],
    ) -> Result<Option<(usize, VirtualReadingAnchor)>, VirtualAdapterError> {
        if !anchor.within_item_offset.is_finite() || anchor.within_item_offset < 0.0 {
            return Err(VirtualAdapterError::InvalidWindow);
        }
        for (key, offset) in std::iter::once((&anchor.key, anchor.within_item_offset))
            .chain(neighbors.iter().map(|key| (key, 0.0)))
        {
            if let Some(index) = self.index_of(axis, key)? {
                let extent = self.axis(axis).and_then(|axis| axis.size_at(index));
                let extent = extent.ok_or(VirtualAdapterError::InvalidWindow)?;
                return Ok(Some((
                    index,
                    VirtualReadingAnchor {
                        key: key.clone(),
                        within_item_offset: offset.min(extent),
                    },
                )));
            }
        }
        Ok(None)
    }

    pub(in crate::patch) fn check_revision(&self) -> Result<(), VirtualAdapterError> {
        if self.oracle.revision() == self.revision {
            Ok(())
        } else {
            Err(VirtualAdapterError::StaleRevision)
        }
    }

    fn admit(
        &self,
        budget: WindowBudget,
        verified: &mut VerifiedKeys,
    ) -> Result<AdmittedWindow, VirtualAdapterError> {
        let rows = self.data.rows.select(
            &self.visible[0],
            (budget.rows, budget.frozen_rows),
            budget.overscan,
            self.persisted
                .as_ref()
                .map_or(&[], |pins| pins.rows.as_slice()),
        )?;
        let columns = match (&self.data.columns, budget.columns) {
            (None, None) => None,
            (Some(axis), Some(capacity)) => Some(
                axis.select(
                    &self.visible[1],
                    (capacity, budget.frozen_columns),
                    budget.overscan,
                    self.persisted
                        .as_ref()
                        .map_or(&[], |pins| pins.columns.as_slice()),
                )?,
            ),
            _ => return Err(VirtualAdapterError::Dimensions),
        };
        let count = rows.len().checked_mul(columns.as_ref().map_or(1, Vec::len));
        if count.is_none_or(|count| count > budget.cells) {
            return Err(VirtualAdapterError::Capacity);
        }
        let mut keys = |axis, indices: Vec<usize>| {
            let mut seen = FxHashSet::default();
            indices
                .into_iter()
                .map(|index| {
                    let key = match verified.entry((axis, index)) {
                        Entry::Occupied(entry) => entry.get().clone(),
                        Entry::Vacant(entry) => {
                            let key = self
                                .key_at(axis, index)?
                                .ok_or(VirtualAdapterError::InvalidKey)?;
                            entry.insert(key.clone());
                            key
                        }
                    };
                    if !seen.insert(key.clone()) {
                        return Err(VirtualAdapterError::InvalidKey);
                    }
                    Ok((index, key))
                })
                .collect::<Result<_, _>>()
        };
        let rows: Vec<_> = keys(VirtualAxis::Row, rows)?;
        let columns = columns
            .map(|indices| keys(VirtualAxis::Column, indices))
            .transpose()?;
        for &(row, _) in &rows {
            match &columns {
                None if self.item(row, None).is_none() => {
                    return Err(VirtualAdapterError::MissingItem);
                }
                Some(columns)
                    if columns
                        .iter()
                        .any(|&(column, _)| self.item(row, Some(column)).is_none()) =>
                {
                    return Err(VirtualAdapterError::MissingItem);
                }
                _ => {}
            }
        }
        self.check_revision()?;
        Ok(AdmittedWindow { rows, columns })
    }

    fn admit_into(
        &self,
        budget: WindowBudget,
        scratch: &mut AdmissionScratch,
        out: &mut AdmittedWindow,
    ) -> Result<(), VirtualAdapterError> {
        self.data.rows.select_into(
            &self.visible[0],
            (budget.rows, budget.frozen_rows),
            budget.overscan,
            self.persisted
                .as_ref()
                .map_or(&[], |pins| pins.rows.as_slice()),
            &mut scratch.axis,
            &mut scratch.row_indices,
        )?;
        let has_columns = match (&self.data.columns, budget.columns) {
            (None, None) => false,
            (Some(axis), Some(capacity)) => {
                axis.select_into(
                    &self.visible[1],
                    (capacity, budget.frozen_columns),
                    budget.overscan,
                    self.persisted
                        .as_ref()
                        .map_or(&[], |pins| pins.columns.as_slice()),
                    &mut scratch.axis,
                    &mut scratch.col_indices,
                )?;
                true
            }
            _ => return Err(VirtualAdapterError::Dimensions),
        };
        let col_len = if has_columns {
            scratch.col_indices.len()
        } else {
            1
        };
        if scratch
            .row_indices
            .len()
            .checked_mul(col_len)
            .is_none_or(|count| count > budget.cells)
        {
            return Err(VirtualAdapterError::Capacity);
        }
        scratch.verified.clear();
        scratch.seen_keys.clear();
        out.rows.clear();
        for &index in &scratch.row_indices {
            let key = match scratch.verified.entry((VirtualAxis::Row, index)) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => {
                    let key = self
                        .key_at(VirtualAxis::Row, index)?
                        .ok_or(VirtualAdapterError::InvalidKey)?;
                    entry.insert(key.clone());
                    key
                }
            };
            if !scratch.seen_keys.insert(key.clone()) {
                return Err(VirtualAdapterError::InvalidKey);
            }
            out.rows.push((index, key));
        }
        if has_columns {
            scratch.seen_keys.clear();
            let cols = out.columns.get_or_insert_with(Vec::new);
            cols.clear();
            for &index in &scratch.col_indices {
                let key = match scratch.verified.entry((VirtualAxis::Column, index)) {
                    Entry::Occupied(entry) => entry.get().clone(),
                    Entry::Vacant(entry) => {
                        let key = self
                            .key_at(VirtualAxis::Column, index)?
                            .ok_or(VirtualAdapterError::InvalidKey)?;
                        entry.insert(key.clone());
                        key
                    }
                };
                if !scratch.seen_keys.insert(key.clone()) {
                    return Err(VirtualAdapterError::InvalidKey);
                }
                cols.push((index, key));
            }
        } else {
            out.columns = None;
        }
        for &(row, _) in &out.rows {
            match &out.columns {
                None if self.item(row, None).is_none() => {
                    return Err(VirtualAdapterError::MissingItem);
                }
                Some(columns)
                    if columns
                        .iter()
                        .any(|&(column, _)| self.item(row, Some(column)).is_none()) =>
                {
                    return Err(VirtualAdapterError::MissingItem);
                }
                _ => {}
            }
        }
        self.check_revision()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

    use super::*;

    #[derive(Debug)]
    struct FormulaOracle {
        revision: AtomicU64,
        calls: AtomicUsize,
    }

    impl VirtualKeyOracle for FormulaOracle {
        fn revision(&self) -> VirtualRevision {
            VirtualRevision {
                generation: 1,
                revision: self.revision.load(Relaxed),
            }
        }

        fn key_at(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            self.calls.fetch_add(1, Relaxed);
            Ok(Some(ValueKey::U64(index as u64)))
        }

        fn index_of(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            self.calls.fetch_add(1, Relaxed);
            Ok(match key {
                ValueKey::U64(index) if *index < 100_000_000 => usize::try_from(*index).ok(),
                _ => None,
            })
        }
    }

    #[test]
    fn metadata_only_slides_share_extents_and_only_trust_known_order() {
        let oracle = Arc::new(FormulaOracle {
            revision: 1.into(),
            calls: 0.into(),
        });
        let axis = VirtualAxisWindow {
            count: 1_000_000,
            visible: 0..2,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Estimated {
                estimate: 18.0,
                measured: (0..20_000).map(|row| (row, 20.0)).collect(),
            },
        };
        let base =
            VirtualWindowSnapshot::new(oracle.revision(), oracle.clone(), axis, None, []).unwrap();
        for known in [false, true] {
            let mut adapters = super::super::VirtualAdapters::default();
            let mut current = base.clone();
            if known {
                current = current.with_order_revision(42);
            }
            oracle.revision.store(1, Relaxed);
            adapters.insert("list", current.clone()).unwrap();
            let lease = adapters
                .lease_key("list", VirtualItemKey::Row(ValueKey::U64(0)))
                .unwrap()
                .unwrap();
            oracle.calls.store(0, Relaxed);
            let alloc = allocation_counter::measure(|| {
                for i in 2..66 {
                    oracle.revision.store(i as u64, Relaxed);
                    let next = current
                        .with_viewport(oracle.revision(), oracle.clone(), i..i + 2, None, [])
                        .unwrap();
                    assert!(Arc::ptr_eq(&base.data, &next.data));
                    assert_eq!(current.same_order_and_provider_sizes(&next), known);
                    assert_eq!(
                        next.axis_offset(VirtualAxis::Row, 20_001, true),
                        Some(400_018.0)
                    );
                    adapters.insert("list", next.clone()).unwrap();
                    assert_eq!(adapters.get("list").unwrap().visible(), i..i + 2);
                    assert!(adapters.contains_key_lease("list", &lease));
                    current = next;
                }
            });
            assert_eq!(oracle.calls.load(Relaxed) == 0, known);
            if known {
                assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
                let others: Vec<_> = (1..100)
                    .map(|i| {
                        adapters
                            .lease_key("list", VirtualItemKey::Row(ValueKey::U64(i)))
                            .unwrap()
                            .unwrap()
                    })
                    .collect();
                oracle.revision.store(66, Relaxed);
                let pinned = current
                    .with_viewport(oracle.revision(), oracle.clone(), 66..68, None, [])
                    .unwrap()
                    .with_persisted_keys([lease.clone(), lease.clone()]);
                oracle.calls.store(0, Relaxed);
                adapters.insert("list", pinned).unwrap();
                assert_eq!(
                    adapters
                        .get("list")
                        .unwrap()
                        .as_window()
                        .unwrap()
                        .persisted_keys()
                        .count(),
                    1
                );
                assert_eq!(oracle.calls.load(Relaxed), 3);
                assert!(
                    others
                        .iter()
                        .all(|other| adapters.contains_key_lease("list", other))
                );
            }
        }
    }

    #[test]
    fn rotating_external_pins_reclaim_expired_proofs_before_growth() {
        let oracle = Arc::new(FormulaOracle {
            revision: 1.into(),
            calls: 0.into(),
        });
        let base = VirtualWindowSnapshot::new(
            oracle.revision(),
            oracle.clone(),
            VirtualAxisWindow {
                count: 100_000,
                visible: 0..0,
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Fixed(20.0),
            },
            None,
            [],
        )
        .unwrap()
        .with_order_revision(1);
        let mut adapters = super::super::VirtualAdapters::default();
        adapters.insert("rows", base.clone()).unwrap();
        let mut capacity = None;
        for row in 0..20_001 {
            let key = VirtualItemKey::Row(ValueKey::U64(row as u64));
            let lease = adapters.lease_key("rows", key).unwrap().unwrap();
            oracle.revision.store(row as u64 + 2, Relaxed);
            let next = base
                .with_viewport(
                    oracle.revision(),
                    oracle.clone(),
                    0..0,
                    None,
                    [VirtualWindowItem {
                        row,
                        column: None,
                        value: UiValue::Null,
                        fields: vec![],
                    }],
                )
                .unwrap()
                .with_persisted_keys([lease]);
            adapters.insert("rows", next).unwrap();
            let pool = adapters.entries["rows"].leases.lock().unwrap();
            let initial = *capacity.get_or_insert(pool.active.capacity());
            assert!(pool.active.len() <= initial / 2);
            assert!(pool.active.capacity() <= initial);
            assert_eq!(
                pool.active
                    .values()
                    .filter(|proof| proof.strong_count() != 0)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn shared_grid_validates_new_ranges_and_admits_only_fresh_items() {
        let oracle = Arc::new(FormulaOracle {
            revision: 1.into(),
            calls: 0.into(),
        });
        let axis = VirtualAxisWindow {
            count: 100,
            visible: 0..1,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(20.0),
        };
        let cell = |row, column| VirtualWindowItem {
            row,
            column: Some(column),
            value: UiValue::Null,
            fields: vec![],
        };
        let base = VirtualWindowSnapshot::new(
            oracle.revision(),
            oracle.clone(),
            axis.clone(),
            Some(axis),
            [cell(0, 0)],
        )
        .unwrap();
        assert!(matches!(
            base.with_viewport(oracle.revision(), oracle.clone(), 2..3, Some(4..5), []),
            Err(VirtualAdapterError::StaleRevision)
        ));
        oracle.revision.store(2, Relaxed);
        for (rows, columns) in [(2..3, None), (2..3, Some(99..101)), (99..101, Some(4..5))] {
            assert!(matches!(
                base.with_viewport(oracle.revision(), oracle.clone(), rows, columns, []),
                Err(VirtualAdapterError::InvalidWindow)
            ));
        }
        let duplicates = || [cell(2, 4), cell(3, 5), cell(2, 4)];
        assert!(matches!(
            base.with_viewport(
                oracle.revision(),
                oracle.clone(),
                2..3,
                Some(4..5),
                duplicates()
            ),
            Err(VirtualAdapterError::InvalidWindow)
        ));
        assert!(matches!(
            base.with_viewport(
                oracle.revision(),
                oracle.clone(),
                2..3,
                Some(4..5),
                duplicates().into_iter().filter(|_| true)
            ),
            Err(VirtualAdapterError::InvalidWindow)
        ));
        let next = base
            .with_viewport(
                oracle.revision(),
                oracle.clone(),
                2..3,
                Some(4..5),
                [cell(2, 4)],
            )
            .unwrap();
        assert!(next.item(0, Some(0)).is_none());
        assert_eq!(next.visible_range(VirtualAxis::Column), Some(4..5));
        let budget = WindowBudget {
            rows: 1,
            columns: Some(1),
            cells: 1,
            frozen_rows: 0,
            frozen_columns: 0,
            overscan: 0,
        };
        let expected = next.admit(budget, &mut VerifiedKeys::default()).unwrap();
        let mut actual = AdmittedWindow::default();
        next.admit_into(budget, &mut AdmissionScratch::default(), &mut actual)
            .unwrap();
        assert_eq!(actual.rows, expected.rows);
        assert_eq!(actual.columns, expected.columns);
        assert_eq!(actual.ordinal(2, Some(4)), Some(0));
    }

    #[test]
    fn admission_and_reveal_query_only_the_requested_keys() {
        let oracle = Arc::new(FormulaOracle {
            revision: 7.into(),
            calls: 0.into(),
        });
        let axis = VirtualAxisWindow {
            count: 100_000_000,
            visible: 60..62,
            sticky: vec![0, 60],
            pinned: vec![500],
            sizes: VirtualAxisSize::Estimated {
                estimate: 18.0,
                measured: [(60, 24.0)].into_iter().collect(),
            },
        };
        let snapshot = VirtualWindowSnapshot::new(
            oracle.revision(),
            oracle.clone(),
            axis,
            None,
            [0, 59, 60, 61, 500].map(|row| VirtualWindowItem {
                row,
                column: None,
                value: UiValue::Null,
                fields: vec![],
            }),
        )
        .unwrap();
        let budget = WindowBudget {
            rows: 5,
            columns: None,
            cells: 5,
            frozen_rows: 0,
            frozen_columns: 0,
            overscan: 20,
        };
        let input = VirtualAdapterSnapshot::from(snapshot.clone());
        let mut admission = VirtualAdmission::default();
        assert_eq!(oracle.calls.load(Relaxed), 0);
        assert!(matches!(
            admission.admit("rows", &input, WindowBudget { rows: 3, ..budget }),
            Err(VirtualAdapterError::Capacity)
        ));
        assert_eq!(oracle.calls.load(Relaxed), 0);
        let window = admission.admit("rows", &input, budget).unwrap();
        assert_eq!(
            window
                .rows
                .iter()
                .map(|&(index, _)| index)
                .collect::<Vec<_>>(),
            [0, 59, 60, 61, 500]
        );
        assert!(Arc::ptr_eq(
            &window,
            &admission.admit("rows", &input, budget).unwrap(),
        ));
        assert_eq!(oracle.calls.load(Relaxed), 10);
        assert_eq!(
            snapshot.axis(VirtualAxis::Row).unwrap().size_at(60),
            Some(24.0)
        );
        assert_eq!(
            snapshot.axis(VirtualAxis::Row).unwrap().size_at(999),
            Some(18.0)
        );
        assert_eq!(
            snapshot
                .item_indices(&VirtualItemKey::Row(ValueKey::U64(90_000_000)))
                .unwrap(),
            Some((90_000_000, None))
        );
        assert_eq!(oracle.calls.load(Relaxed), 13);
        let anchor = VirtualReadingAnchor {
            key: ValueKey::U64(60),
            within_item_offset: 21.0,
        };
        assert_eq!(
            snapshot
                .resolve_reading_anchor(VirtualAxis::Row, &anchor, &[])
                .unwrap(),
            Some((60, anchor.clone())),
        );
        let missing = VirtualReadingAnchor {
            key: ValueKey::U64(100_000_000),
            ..anchor
        };
        assert_eq!(
            snapshot
                .resolve_reading_anchor(
                    VirtualAxis::Row,
                    &missing,
                    &[ValueKey::U64(61), ValueKey::U64(59)]
                )
                .unwrap(),
            Some((
                61,
                VirtualReadingAnchor {
                    key: ValueKey::U64(61),
                    within_item_offset: 0.0
                }
            )),
        );
        let calls = oracle.calls.load(Relaxed);
        oracle.revision.store(8, Relaxed);
        assert!(matches!(
            snapshot.key_at(VirtualAxis::Row, 60),
            Err(VirtualAdapterError::StaleRevision)
        ));
        assert!(matches!(
            admission.admit("rows", &input, budget),
            Err(VirtualAdapterError::StaleRevision)
        ));
        assert_eq!(oracle.calls.load(Relaxed), calls);
    }
}
