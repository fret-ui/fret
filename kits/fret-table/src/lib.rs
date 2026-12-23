#![forbid(unsafe_code)]
//! Headless table projection, selection, and two-axis virtualization for Fret.
//!
//! [`Table`] adapts Gridloom's prepared view to Fret keys and logical pixels.
//! [`Tables`] follows mount deltas, and [`MountedTable`] supplies pooled nodes
//! and pointer capture for an external skin.

mod analytics;
mod auto_fit;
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

pub type ColumnKey = RowKey;
pub const DEFAULT_ROW_HEIGHT: f32 = 24.0;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TableError {
    #[error("duplicate row key `{0}`")]
    DuplicateRow(RowKey),
    #[error("row `{row}` refers to missing parent `{parent}`")]
    MissingParent { row: RowKey, parent: RowKey },
    #[error("row parents form a cycle")]
    ParentCycle,
    #[error("duplicate column key `{0}`")]
    DuplicateColumn(ColumnKey),
    #[error("column `{0}` needs a finite width and positive, ordered finite bounds")]
    InvalidColumnSize(ColumnKey),
    #[error("duplicate column group key `{0}`")]
    DuplicateColumnGroup(RowKey),
    #[error("column `{0}` is already included in a group")]
    RepeatedGroupLeaf(ColumnKey),
    #[error("column group refers to missing column `{0}`")]
    UnknownGroupLeaf(ColumnKey),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellKey {
    pub row: RowKey,
    pub column: ColumnKey,
}

/// A logical, sibling-relative move. Both endpoints are revalidated when applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRowMove {
    pub source: RowKey,
    pub target: RowKey,
    pub zone: DropZone,
}

/// Viewport geometry in logical pixels, in `[horizontal, vertical]` order.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowRequest<'a> {
    pub viewport: [f64; 2],
    pub scroll: [f64; 2],
    pub overscan: [usize; 2],
    pub row_anchor: ScrollAnchor,
    pub sticky_groups: bool,
    /// Projected data rows to keep resident, such as a focused row.
    pub pinned_rows: &'a [RowKey],
}

#[derive(Debug, Clone, PartialEq)]
pub struct VisibleRow {
    pub row: TableRow,
    /// Zero-based index in the full projected row order, including group headers.
    pub index: usize,
    pub y: f64,
    pub height: f64,
    pub sticky: bool,
    /// False for overscanned and offscreen pinned rows.
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableWindow {
    pub rows: Vec<VisibleRow>,
    pub columns: Vec<VisibleColumn>,
    /// Header rows from top to bottom, with cells in left, center, right order.
    pub header_groups: Vec<HeaderRow>,
    pub viewport: [f64; 2],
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
    cell_region: Option<selection::CellRegion>,
    disabled_rows: HashSet<RowKey>,
    disabled_cells: HashSet<CellKey>,
    row_selection_delta: SelectionDelta<RowKey>,
    cell_selection_delta: SelectionDelta<CellKey>,
    cell_selection_keys: Vec<CellKey>,
    binding_revision: u64,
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
            cell_region: None,
            disabled_rows: HashSet::new(),
            disabled_cells: HashSet::new(),
            row_selection_delta: SelectionDelta::default(),
            cell_selection_delta: SelectionDelta::default(),
            cell_selection_keys: Vec::new(),
            binding_revision: 0,
            focus_revision: 0,
            geometry_revision: 0,
            direction: Direction::Ltr,
        }
    }
}

impl Table {
    /// Returns the engine and its last prepared view. Local query changes are materialized
    /// when requesting a window, row order, or aggregates. Multi-seat row and cell
    /// selection (`row_selection` / `selected_cells`) remains managed by Fret's
    /// `SelectionCore` on top of the engine's projected order.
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
