#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(missing_debug_implementations)]
//! Headless table projection, selection, and two-axis virtualization for Fret.
//!
//! [`Table`] adapts Gridloom's prepared view to Fret keys and logical pixels.
//! [`Tables`] follows mount deltas, and [`MountedTable`] supplies pooled nodes
//! and pointer capture for an external skin.

mod analytics;
mod auto_fit;
mod cell_regions;
mod columns;
mod headers;
mod marquee;
mod measurements;
mod mount;
mod query;
mod rows;
mod selection;
mod source;
mod viewport;

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use fret_core::{
    behaviors::{SelectionCore, SelectionDelta},
    input::DropZone,
    layout::Direction,
};
use gridloom_core::{
    CellRange, ClipboardSink, Effect, EffectOwner, EffectQueue, ExpandDepth, FilterExpandPolicy,
    FrameBuffers, GridEngine, GridError, GroupId, GroupSortPolicy, HorizontalAnchorMode,
    LogicalHeaderCell, PinDemotionPolicy, RowId, SUBPX_PER_PX, TsvDialect,
};
use thiserror::Error;

pub use fret_base::{PoolChange, ScrollAnchor};
pub use fret_core::behaviors::{RowKey, SelectionMode, SelectionOp};
pub use gridloom_core;
pub use viewport::{TableProjection, TableWindowBuffers, VisibleRowRef};

pub use analytics::{Aggregation, ColumnFacets, Filter, RowPredicate};
pub use auto_fit::{AUTO_FIT_SAMPLE_LIMIT, AutoFitRequest};
pub use columns::{
    ColumnDef, ColumnOrderChange, ColumnPin, ColumnState, TableColumnMove, VisibleColumn,
};
pub use headers::{ColumnGroup, ColumnGroupChild, HeaderCell, HeaderKind, HeaderRow};
pub use marquee::{MarqueeTarget, TableMarquee};
pub use mount::{
    ColumnDropSlot, DATA_TABLE_TAG, MountedTable, RowMeasurementToken, TableNodeChange, Tables,
};
pub use query::{TableQueryGeneration, TableQueryMode, TableQueryRequest};
pub use rows::{GroupValue, Row, SortColumn, SortDirection, TableRow, TableRowKey};
pub use selection::RowSelection;

use columns::ColumnBindings;
use measurements::{MeasurementRevision, MeasurementState};
use selection::{CellSelection, seed_anchor, selection_op};
use source::{Fields, RawRows, RowSource};

/// Stable application identifier for a column, independent of its display rank.
pub type ColumnKey = RowKey;
/// Initial height of an unmeasured row in logical pixels.
pub const DEFAULT_ROW_HEIGHT: f32 = 24.0;

/// Validation failure while installing source rows, columns, or header groups.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TableError {
    /// Two source records share a key.
    #[error("duplicate row key `{0}`")]
    DuplicateRow(RowKey),
    /// A child names a parent outside the supplied dataset.
    #[error("row `{row}` refers to missing parent `{parent}`")]
    MissingParent {
        /// Child whose parent link failed validation.
        row: RowKey,
        /// Missing parent key.
        parent: RowKey,
    },
    /// Following parent links revisits a record.
    #[error("row parents form a cycle")]
    ParentCycle,
    /// Two column definitions share a key.
    #[error("duplicate column key `{0}`")]
    DuplicateColumn(ColumnKey),
    /// The requested width or its resize bounds cannot be represented.
    #[error("column `{0}` needs a finite width and positive, ordered finite bounds")]
    InvalidColumnSize(ColumnKey),
    /// Two header groups share a key.
    #[error("duplicate column group key `{0}`")]
    DuplicateColumnGroup(RowKey),
    /// A leaf occurs more than once in the header tree.
    #[error("column `{0}` is already included in a group")]
    RepeatedGroupLeaf(ColumnKey),
    /// A header leaf names a column outside the schema.
    #[error("column group refers to missing column `{0}`")]
    UnknownGroupLeaf(ColumnKey),
}

/// Stable identity of a data cell across sorting, filtering, and virtualization.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellKey {
    /// Source record containing the cell.
    pub row: RowKey,
    /// Field identifying the cell within the record.
    pub column: ColumnKey,
}

/// A logical, sibling-relative move. Both endpoints are revalidated when applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRowMove {
    source: RowKey,
    target: RowKey,
    zone: DropZone,
}

impl TableRowMove {
    /// Creates a sibling-relative row drop proposal.
    pub const fn new(source: RowKey, target: RowKey, zone: DropZone) -> Self {
        Self {
            source,
            target,
            zone,
        }
    }

    /// Record to move.
    pub const fn source(&self) -> &RowKey {
        &self.source
    }

    /// Sibling used as the insertion reference.
    pub const fn target(&self) -> &RowKey {
        &self.target
    }

    /// Insertion side relative to the target sibling.
    pub const fn zone(&self) -> DropZone {
        self.zone
    }
}

/// Viewport geometry in logical pixels, in `[horizontal, vertical]` order.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowRequest<'a> {
    viewport: [f64; 2],
    scroll: [f64; 2],
    overscan: [usize; 2],
    row_anchor: ScrollAnchor,
    sticky_groups: bool,
    pinned_rows: &'a [RowKey],
}

impl<'a> WindowRequest<'a> {
    /// Creates a window request for the given body size.
    pub fn new(viewport: [f64; 2]) -> Self {
        Self {
            viewport,
            ..Self::default()
        }
    }

    /// Available body width and height.
    pub const fn viewport(&self) -> [f64; 2] {
        self.viewport
    }

    /// Sets the body width and height in logical pixels.
    #[must_use]
    pub const fn with_viewport(mut self, viewport: [f64; 2]) -> Self {
        self.viewport = viewport;
        self
    }

    /// Requested horizontal and vertical offsets.
    pub const fn scroll(&self) -> [f64; 2] {
        self.scroll
    }

    /// Requests horizontal and vertical scroll offsets in logical pixels.
    #[must_use]
    pub const fn with_scroll(mut self, scroll: [f64; 2]) -> Self {
        self.scroll = scroll;
        self
    }

    /// Extra columns and rows to materialize outside the viewport.
    pub const fn overscan(&self) -> [usize; 2] {
        self.overscan
    }

    /// Requests additional columns and rows outside the viewport.
    #[must_use]
    pub const fn with_overscan(mut self, overscan: [usize; 2]) -> Self {
        self.overscan = overscan;
        self
    }

    /// Vertical anchoring policy for changes in row geometry.
    pub const fn row_anchor(&self) -> ScrollAnchor {
        self.row_anchor
    }

    /// Selects how to preserve the vertical position when row geometry changes.
    #[must_use]
    pub const fn with_row_anchor(mut self, row_anchor: ScrollAnchor) -> Self {
        self.row_anchor = row_anchor;
        self
    }

    /// Keep ancestor group headers at the top of the viewport.
    pub const fn sticky_groups(&self) -> bool {
        self.sticky_groups
    }

    /// Controls whether ancestor headers stick to the top of the viewport.
    #[must_use]
    pub const fn with_sticky_groups(mut self, sticky_groups: bool) -> Self {
        self.sticky_groups = sticky_groups;
        self
    }

    /// Projected data rows to keep resident, such as a focused row.
    pub const fn pinned_rows(&self) -> &'a [RowKey] {
        self.pinned_rows
    }

    /// Keeps the specified data rows resident even outside the visible range.
    #[must_use]
    pub const fn with_pinned_rows(mut self, pinned_rows: &'a [RowKey]) -> Self {
        self.pinned_rows = pinned_rows;
        self
    }
}

/// Owned row band in a virtualized body window.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleRow {
    row: TableRow,
    index: usize,
    y: f64,
    height: f64,
    sticky: bool,
    visible: bool,
}

impl VisibleRow {
    /// Creates a row band in viewport coordinates.
    pub const fn new(
        row: TableRow,
        index: usize,
        y: f64,
        height: f64,
        sticky: bool,
        visible: bool,
    ) -> Self {
        Self {
            row,
            index,
            y,
            height,
            sticky,
            visible,
        }
    }

    /// Projected record or synthetic header occupying this band.
    pub const fn row(&self) -> &TableRow {
        &self.row
    }

    /// Zero-based index in the full projected row order, including group headers.
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Top edge relative to the body viewport.
    pub const fn y(&self) -> f64 {
        self.y
    }

    /// Resolved band height in logical pixels.
    pub const fn height(&self) -> f64 {
        self.height
    }

    /// Whether this header is held above the scrolling rows.
    pub const fn sticky(&self) -> bool {
        self.sticky
    }

    /// False for overscanned and offscreen pinned rows.
    pub const fn visible(&self) -> bool {
        self.visible
    }
}

/// Owned snapshot of the virtualized body and its aligned headers.
#[derive(Debug, Clone, PartialEq)]
pub struct TableWindow {
    /// Resident bands, including overscan and requested pinned rows.
    pub rows: Vec<VisibleRow>,
    /// Resident columns across the pinned and scrolling panes.
    pub columns: Vec<VisibleColumn>,
    /// Header rows from top to bottom, with cells in left, center, right order.
    pub header_groups: Vec<HeaderRow>,
    /// Resolved body width and height in logical pixels.
    pub viewport: [f64; 2],
    /// Full projected width and height before viewport clipping.
    pub content_size: [f64; 2],
    /// Resolved `[x, y]` after clamping and any keyed or end-anchor compensation.
    pub scroll: [f64; 2],
    /// Add to the requested scroll position before presenting this window.
    pub scroll_delta: [f64; 2],
    center_clip: Range<f64>,
    center_content: Range<f64>,
    center_content_offset: f64,
    direction: Direction,
    sticky_groups: bool,
    sticky_inset: f64,
    measurement_revision: Option<MeasurementRevision>,
    row_count: usize,
    column_count: usize,
}

impl TableWindow {
    /// Total projected body rows, including group rows but excluding the skin's header.
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// Total visible columns, including columns outside the horizontal window.
    pub fn column_count(&self) -> usize {
        self.column_count
    }

    /// The horizontal viewport interval available to this pin region.
    pub fn column_clip(&self, pin: ColumnPin) -> Range<f64> {
        match pin {
            ColumnPin::Left => 0.0..self.center_clip.start,
            ColumnPin::None => self.center_clip.clone(),
            ColumnPin::Right => self.center_clip.end..self.viewport[0],
        }
    }
}

/// Application data and Fret interaction state around one headless grid engine.
#[derive(Debug)]
pub struct Table {
    instance_id: u64,
    engine: GridEngine,
    raw: RawRows,
    fields: Fields,
    columns: ColumnBindings,
    header_labels: Vec<(RowKey, RowKey)>,
    filters: Vec<Filter>,
    sort: Vec<SortColumn>,
    group_by: Option<ColumnKey>,
    query_generation: TableQueryGeneration,
    pending_query: Option<TableQueryRequest>,
    group_ids: HashMap<TableRowKey, GroupId>,
    pending_expansion: HashSet<TableRowKey>,
    projected_rows: Vec<TableRow>,
    projected_data_count: usize,
    group_ranks: Vec<usize>,
    rows_dirty: bool,
    frame_buffers: FrameBuffers,
    logical_headers: Vec<LogicalHeaderCell>,
    effects: EffectQueue,
    last_scroll_x: Option<f64>,
    last_scroll_y: Option<f64>,
    last_at_tail: bool,
    pinned_rows: Vec<gridloom_core::DisplayKey>,
    measurements: MeasurementState,
    resize_requests: HashMap<RowId, u32>,
    selected_rows: SelectionCore<RowKey>,
    selected_cells: SelectionCore<CellKey>,
    row_marquee: marquee::RowMarqueeOverlay,
    cell_regions: cell_regions::CellRegions,
    row_count_cache: std::sync::OnceLock<usize>,
    disabled_rows: HashSet<RowKey>,
    disabled_cells: HashSet<CellKey>,
    mounted_disabled_cells: HashSet<CellKey>,
    row_selection_delta: SelectionDelta<RowKey>,
    cell_selection_delta: SelectionDelta<CellKey>,
    binding_revision: u64,
    column_revision: u64,
    sort_revision: u64,
    focus_revision: u64,
    geometry_revision: u64,
    direction: Direction,
}

impl Default for Table {
    fn default() -> Self {
        let mut engine = GridEngine::new(Vec::new(), DEFAULT_ROW_HEIGHT as u32 * SUBPX_PER_PX)
            .expect("empty table schema")
            .with_tree_expand_depth(ExpandDepth::None)
            .with_filter_expand_policy(FilterExpandPolicy::PreserveExpansion)
            .with_pin_demotion_policy(PinDemotionPolicy::Never)
            .expect("empty table layout")
            .with_horizontal_anchor_mode(HorizontalAnchorMode::KeepLeadingCenterColumn)
            .with_resize_handle_half_width(0);
        engine.set_group_sort_policy(GroupSortPolicy::ByFirstMember);
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            instance_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            engine,
            raw: RawRows::default(),
            fields: Fields::default(),
            columns: ColumnBindings::default(),
            header_labels: Vec::new(),
            filters: Vec::new(),
            sort: Vec::new(),
            group_by: None,
            query_generation: TableQueryGeneration::default(),
            pending_query: None,
            group_ids: HashMap::new(),
            pending_expansion: HashSet::new(),
            projected_rows: Vec::new(),
            projected_data_count: 0,
            group_ranks: Vec::new(),
            rows_dirty: true,
            frame_buffers: FrameBuffers::default(),
            logical_headers: Vec::new(),
            effects: EffectQueue::new(8),
            last_scroll_x: None,
            last_scroll_y: None,
            last_at_tail: false,
            pinned_rows: Vec::new(),
            measurements: MeasurementState::default(),
            resize_requests: HashMap::new(),
            selected_rows: SelectionCore::default(),
            selected_cells: SelectionCore::default(),
            row_marquee: Default::default(),
            cell_regions: Default::default(),
            row_count_cache: Default::default(),
            disabled_rows: HashSet::new(),
            disabled_cells: HashSet::new(),
            mounted_disabled_cells: HashSet::new(),
            row_selection_delta: SelectionDelta::default(),
            cell_selection_delta: SelectionDelta::default(),
            binding_revision: 0,
            column_revision: 0,
            sort_revision: 0,
            focus_revision: 0,
            geometry_revision: 0,
            direction: Direction::Ltr,
        }
    }
}

impl Table {
    /// Returns the engine and its last prepared view. Local query changes are materialized
    /// when requesting a window, row order, or aggregates. Fret manages selection
    /// separately against the projected axes and stable source keys.
    pub fn engine(&self) -> &GridEngine {
        &self.engine
    }

    /// Exports a rectangle in the current projected row and physical column order.
    /// Group rows and cells without a scalar representation are exported as empty fields.
    pub fn export_tsv(
        &mut self,
        range: CellRange,
        dialect: TsvDialect,
        sink: &mut dyn ClipboardSink,
    ) -> Result<(), GridError> {
        self.prepare_rows();
        self.engine.export_range_tsv(
            &self.source().for_export(),
            self.engine.current_token(),
            range,
            dialect,
            sink,
        )
    }

    /// Exports the same visual rectangle as [`Self::export_tsv`] using RFC 4180 quoting.
    pub fn export_csv(
        &mut self,
        range: CellRange,
        crlf: bool,
        sink: &mut dyn ClipboardSink,
    ) -> Result<(), GridError> {
        self.prepare_rows();
        self.engine.export_range_csv(
            &self.source().for_export(),
            self.engine.current_token(),
            range,
            crlf,
            sink,
        )
    }

    /// Looks up a source record even when filtered out or collapsed.
    pub fn row(&self, key: &str) -> Option<&Row> {
        self.raw.get(key)
    }

    /// Requests an in-place bind refresh, for example after changing the skin palette.
    pub fn refresh_bindings(&mut self) {
        self.binding_revision = self.binding_revision.wrapping_add(1);
        self.invalidate_row_measurements();
    }

    fn invalidate_focus_requests(&mut self) {
        self.focus_revision = self.focus_revision.wrapping_add(1);
    }

    pub(crate) fn columns_changed(&mut self) {
        self.column_revision = self.column_revision.wrapping_add(1);
    }

    fn geometry_changed(&mut self, changed: bool) {
        if changed {
            self.geometry_revision = self.geometry_revision.wrapping_add(1);
        }
    }

    fn route_grid_effect(engine: &mut GridEngine, effect: Effect) -> bool {
        match effect.owner() {
            EffectOwner::Engine => engine
                .apply_grid_effect(effect)
                .expect("validated table effect"),
            EffectOwner::Host => {
                // Fret owns input capture, editing, and app writes. Gridloom can only
                // request a redraw through the layout and preparation calls used here.
                debug_assert_eq!(effect, Effect::NeedsRedraw);
                effect == Effect::NeedsRedraw
            }
        }
    }

    fn flush_grid_effects(&mut self) {
        self.engine
            .flush_layout_effects(&mut self.effects)
            .expect("bounded table layout effects");
        let mut changed = false;
        for effect in self.effects.drain() {
            changed |= Self::route_grid_effect(&mut self.engine, effect);
        }
        self.geometry_changed(changed);
    }

    fn source(&self) -> RowSource<'_> {
        RowSource::new(&self.raw, &self.fields, &self.filters)
    }
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}
