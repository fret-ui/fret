use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use fret_core::{TransactionId, input::DropZone, layout::Direction};
use gridloom_core::{
    ColId, ColumnFlags, ColumnLayoutItemPatch, ColumnLayoutPatch, Effect, LayoutDirection, PinZone,
    SolvedColumns, SubPx, WidthPolicy,
};
use serde::{Deserialize, Serialize};

use crate::{
    ColumnKey, Table, TableError,
    source::Fields,
    viewport::{
        layout_direction, local_px, normalize_viewport_extent, px, reveal_band, size_subpx, subpx,
        subpx_ceil, subpx_floor,
    },
};

/// Physical pane that determines how a column responds to horizontal scrolling.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnPin {
    /// Stay at the physical left edge.
    Left,
    /// Scroll with the center pane.
    #[default]
    None,
    /// Stay at the physical right edge.
    Right,
}

impl From<ColumnPin> for PinZone {
    fn from(pin: ColumnPin) -> Self {
        match pin {
            ColumnPin::Left => Self::Left,
            ColumnPin::None => Self::Center,
            ColumnPin::Right => Self::Right,
        }
    }
}

impl From<PinZone> for ColumnPin {
    fn from(pin: PinZone) -> Self {
        match pin {
            PinZone::Left => Self::Left,
            PinZone::Center => Self::None,
            PinZone::Right => Self::Right,
        }
    }
}

/// A single keyed column drop, committed within the source pin region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableColumnMove {
    pub(crate) source: ColumnKey,
    pub(crate) target: ColumnKey,
    pub(crate) zone: DropZone,
}

impl TableColumnMove {
    /// Creates a keyed column drop proposal.
    pub const fn new(source: ColumnKey, target: ColumnKey, zone: DropZone) -> Self {
        Self {
            source,
            target,
            zone,
        }
    }

    /// Column being dragged.
    pub const fn source(&self) -> &ColumnKey {
        &self.source
    }

    /// Column used as the drop reference.
    pub const fn target(&self) -> &ColumnKey {
        &self.target
    }

    /// Insertion side relative to the reference column.
    pub const fn zone(&self) -> DropZone {
        self.zone
    }
}

/// Author-order indices before and after one committed column drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnOrderChange {
    pub(crate) column: ColumnKey,
    pub(crate) from: usize,
    pub(crate) to: usize,
}

impl ColumnOrderChange {
    /// Creates a record of a committed column drag.
    pub const fn new(column: ColumnKey, from: usize, to: usize) -> Self {
        Self { column, from, to }
    }

    /// Key of the moved column.
    pub const fn column(&self) -> &ColumnKey {
        &self.column
    }

    /// Zero-based schema index before the move.
    pub const fn from(&self) -> usize {
        self.from
    }

    /// Zero-based schema index after the move.
    pub const fn to(&self) -> usize {
        self.to
    }
}

/// Persisted presentation state; application definitions still own resize bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnState {
    pub(crate) key: String,
    pub(crate) size: f32,
    pub(crate) visible: bool,
    pub(crate) pin: ColumnPin,
}

impl ColumnState {
    /// Creates a saved column configuration.
    pub const fn new(key: String, size: f32, visible: bool, pin: ColumnPin) -> Self {
        Self {
            key,
            size,
            visible,
            pin,
        }
    }

    /// Serialized column identifier.
    pub const fn key(&self) -> &str {
        self.key.as_str()
    }

    /// Saved width in logical pixels.
    pub const fn size(&self) -> f32 {
        self.size
    }

    /// Whether the column participates in layout.
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// Saved horizontal pane assignment.
    pub const fn pin(&self) -> ColumnPin {
        self.pin
    }
}

/// Sizes are logical pixels. A new definition is clamped to its inclusive bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    pub(crate) key: ColumnKey,
    pub(crate) size: f32,
    pub(crate) min_size: f32,
    pub(crate) max_size: f32,
    pub(crate) visible: bool,
    pub(crate) pin: ColumnPin,
}

impl ColumnDef {
    /// Unique field identifier used to look up row values.
    pub const fn key(&self) -> &ColumnKey {
        &self.key
    }

    /// Requested width before clamping.
    pub const fn size(&self) -> f32 {
        self.size
    }

    /// Requests a width in logical pixels before the table applies its bounds.
    pub fn set_size(&mut self, size: f32) {
        self.size = size;
    }

    /// Inclusive lower resize bound.
    pub const fn min_size(&self) -> f32 {
        self.min_size
    }

    /// Sets the inclusive lower resize bound in logical pixels.
    pub fn set_min_size(&mut self, min_size: f32) {
        self.min_size = min_size;
    }

    /// Inclusive upper resize bound.
    pub const fn max_size(&self) -> f32 {
        self.max_size
    }

    /// Sets the inclusive upper resize bound in logical pixels.
    pub fn set_max_size(&mut self, max_size: f32) {
        self.max_size = max_size;
    }

    /// Include this column in the projected order.
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// Includes or hides this column in the projected order.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    /// Pane in which to lay out the column.
    pub const fn pin(&self) -> ColumnPin {
        self.pin
    }

    /// Assigns this column to a horizontal pane.
    pub fn set_pin(&mut self, pin: ColumnPin) {
        self.pin = pin;
    }

    /// A default resize floor of 32 pixels, reduced for initially narrower columns.
    pub fn new(key: impl Into<ColumnKey>, size: f32) -> Self {
        Self {
            key: key.into(),
            size,
            min_size: size.clamp(1.0, 32.0),
            max_size: f32::MAX,
            visible: true,
            pin: ColumnPin::None,
        }
    }
}

/// One column in the virtual window, positioned relative to the viewport's left edge.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleColumn {
    pub(crate) key: ColumnKey,
    pub(crate) index: usize,
    pub(crate) pin: ColumnPin,
    pub(crate) x: f64,
    pub(crate) width: f64,
    pub(crate) visible: bool,
}

impl VisibleColumn {
    /// Creates a column band in viewport coordinates.
    pub const fn new(
        key: ColumnKey,
        index: usize,
        pin: ColumnPin,
        x: f64,
        width: f64,
        visible: bool,
    ) -> Self {
        Self {
            key,
            index,
            pin,
            x,
            width,
            visible,
        }
    }

    /// Source column represented by this band.
    pub const fn key(&self) -> &ColumnKey {
        &self.key
    }

    /// Zero-based index in the full visible column order, including pinned columns.
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Pane that clips the band.
    pub const fn pin(&self) -> ColumnPin {
        self.pin
    }

    /// Viewport-local left edge in logical pixels.
    pub const fn x(&self) -> f64 {
        self.x
    }

    /// Resolved width in logical pixels.
    pub const fn width(&self) -> f64 {
        self.width
    }

    /// False for overscanned columns and fully clipped pinned columns.
    pub const fn visible(&self) -> bool {
        self.visible
    }
}

/// Borrowed API definitions and Fret resize leases; geometry is read from `SolvedColumns`.
#[derive(Debug, Default)]
pub(crate) struct ColumnBindings {
    defs: Vec<ColumnDef>,
    indices: HashMap<ColumnKey, usize>,
    revisions: Vec<TransactionId>,
}

fn min_size_subpx(value: f64) -> Option<u32> {
    let scaled = (value * f64::from(gridloom_core::SUBPX_PER_PX)).ceil();
    if !(scaled.is_finite() && scaled >= 1.0 && scaled <= f64::from(u32::MAX)) {
        return None;
    }
    Some(scaled as u32)
}

fn max_size_subpx(value: f64) -> Option<u32> {
    let scaled = (value * f64::from(gridloom_core::SUBPX_PER_PX)).floor();
    if !scaled.is_finite() || scaled < 1.0 {
        return None;
    }
    Some(scaled.min(f64::from(u32::MAX)) as u32)
}

impl ColumnBindings {
    fn new(
        mut defs: Vec<ColumnDef>,
        fields: &mut Fields,
    ) -> Result<(Self, Vec<gridloom_core::ColumnDef>), TableError> {
        let mut indices = HashMap::with_capacity(defs.len());
        for (index, column) in defs.iter().enumerate() {
            if indices.insert(column.key.clone(), index).is_some() {
                return Err(TableError::DuplicateColumn(column.key.clone()));
            }
            if !(column.size.is_finite()
                && column.min_size.is_finite()
                && column.max_size.is_finite()
                && column.min_size > 0.0
                && column.max_size >= column.min_size)
            {
                return Err(TableError::InvalidColumnSize(column.key.clone()));
            }
        }
        let mut schema = Vec::with_capacity(defs.len());
        for column in &mut defs {
            let (Some(min_subpx), Some(max_subpx)) = (
                min_size_subpx(f64::from(column.min_size)),
                max_size_subpx(f64::from(column.max_size)),
            ) else {
                return Err(TableError::InvalidColumnSize(column.key.clone()));
            };
            if min_subpx > max_subpx {
                return Err(TableError::InvalidColumnSize(column.key.clone()));
            }
            let field = fields.intern(&column.key);
            let width = size_subpx(f64::from(
                column.size.clamp(column.min_size, column.max_size),
            ))
            .clamp(min_subpx, max_subpx);
            column.size = px(u64::from(width)) as f32;
            schema.push(gridloom_core::ColumnDef {
                id: ColId(field.0),
                field,
                width: WidthPolicy::Auto {
                    fallback_subpx: width,
                },
                min_subpx,
                max_subpx,
                pin: column.pin.into(),
                visible: column.visible,
                pin_priority: 0,
                flags: ColumnFlags::RESIZABLE | ColumnFlags::SORTABLE | ColumnFlags::HEIGHT_DRIVING,
                format_id: 0,
                compare_id: crate::source::FRET_COMPARATOR,
                editor_id: None,
            });
        }
        let revisions = vec![TransactionId::allocate(); defs.len()];
        Ok((
            Self {
                defs,
                indices,
                revisions,
            },
            schema,
        ))
    }

    pub fn get(&self, key: &str) -> Option<&ColumnDef> {
        Some(&self.defs[*self.indices.get(key)?])
    }

    pub fn revision(&self, key: &str) -> Option<TransactionId> {
        Some(self.revisions[*self.indices.get(key)?])
    }

    pub fn view<'a>(&'a self, solved: &'a SolvedColumns) -> ColumnView<'a> {
        ColumnView {
            bindings: self,
            solved,
        }
    }
}

impl Table {
    /// Creates an empty table after validating the column schema.
    pub fn new(columns: Vec<ColumnDef>) -> Result<Self, TableError> {
        let mut table = Self::default();
        table.set_columns(columns)?;
        Ok(table)
    }

    /// Replaces columns and removes selections for deleted columns.
    pub fn set_columns(&mut self, columns: Vec<ColumnDef>) -> Result<(), TableError> {
        let (columns, schema) = ColumnBindings::new(columns, &mut self.fields)?;
        self.prepare_rows();
        self.freeze_cell_region();
        let previous = self.cell_order_before_removal(|key| columns.get(&key.column).is_none());
        self.engine
            .clear_measured_column_widths()
            .expect("validated column schema");
        self.engine
            .set_columns(schema)
            .expect("validated column schema");
        self.columns = columns;
        self.last_scroll_x = None;
        self.retain_selected_cells(previous);
        self.invalidate_row_measurements();
        self.columns_changed();
        self.geometry_changed(true);
        Ok(())
    }

    /// Borrows all definitions in author order, including hidden columns.
    pub fn columns(&self) -> &[ColumnDef] {
        &self.columns.defs
    }

    /// Looks up a definition independently of column visibility.
    pub fn column(&self, key: &str) -> Option<&ColumnDef> {
        self.columns.get(key)
    }

    /// Shows or hides a known column and reports whether its visibility changed.
    pub fn set_column_visible(&mut self, key: &str, visible: bool) -> bool {
        let Some(&index) = self.columns.indices.get(key) else {
            return false;
        };
        if self.columns.defs[index].visible == visible {
            return false;
        }
        self.freeze_cell_region();
        let id = self.engine.columns()[index].id;
        self.engine
            .set_column_visible(id, visible)
            .expect("known column");
        self.columns.defs[index].visible = self.engine.columns()[index].visible;
        self.last_scroll_x = None;
        self.sync_column_measurements();
        self.columns_changed();
        self.geometry_changed(true);
        true
    }

    /// Moves a known column between panes and reports whether it changed.
    pub fn set_column_pin(&mut self, key: &str, pin: ColumnPin) -> bool {
        let Some(&index) = self.columns.indices.get(key) else {
            return false;
        };
        if self.columns.defs[index].pin == pin {
            return false;
        }
        self.freeze_cell_region();
        let id = self.engine.columns()[index].id;
        self.engine
            .set_column_pin(id, pin.into())
            .expect("known column");
        self.columns.defs[index].pin = self.engine.columns()[index].pin.into();
        self.last_scroll_x = None;
        self.sync_column_measurements();
        self.columns_changed();
        self.geometry_changed(true);
        true
    }

    /// Sets an authoritative column width, clamped to its bounds. Returns whether the width changed.
    pub fn set_column_size(&mut self, key: &str, size: f64) -> bool {
        let Some(&index) = self.columns.indices.get(key).filter(|_| size.is_finite()) else {
            return false;
        };
        self.columns.revisions[index] = TransactionId::allocate();
        let width = clamped_width(&self.engine.columns()[index], size);
        self.set_manual_column_width(index, Some(width))
    }

    /// Clears a transient auto-fit measurement and reports whether one existed.
    /// An explicit width override continues to take precedence.
    pub fn clear_measured_column_width(&mut self, key: &str) -> bool {
        let Some(&index) = self.columns.indices.get(key) else {
            return false;
        };
        let before = self.column_width_subpx(index);
        let id = self.engine.columns()[index].id;
        let removed = self
            .engine
            .clear_measured_column_width(id)
            .expect("known column");
        if self.sync_column_width(index, before) {
            self.columns.revisions[index] = TransactionId::allocate();
        }
        removed
    }

    pub(crate) fn fit_column(&mut self, key: &str, size: f64) -> bool {
        let Some(&index) = self.columns.indices.get(key).filter(|_| size.is_finite()) else {
            return false;
        };
        let column = &self.engine.columns()[index];
        let id = column.id;
        let width = clamped_width(column, size);
        let before = self.column_width_subpx(index);
        self.engine
            .set_measured_column_width(id, width)
            .expect("known column and clamped width");
        // A divider double-click returns the column to measured sizing.
        if self.engine.manual_width(id).is_some() {
            self.engine.clear_column_width(id).expect("known column");
        }
        self.columns.revisions[index] = TransactionId::allocate();
        self.sync_column_width(index, before)
    }

    pub(crate) fn manual_column_width(&self, key: &str) -> Option<u32> {
        let &index = self.columns.indices.get(key)?;
        self.engine.manual_width(self.engine.columns()[index].id)
    }

    pub(crate) fn restore_column_width(&mut self, key: &str, width: Option<u32>) -> bool {
        let Some(&index) = self.columns.indices.get(key) else {
            return false;
        };
        self.set_manual_column_width(index, width)
    }

    pub(crate) fn resize_column(&mut self, key: &str, size: f64) -> bool {
        let Some(&index) = self.columns.indices.get(key).filter(|_| size.is_finite()) else {
            return false;
        };
        let column = &self.engine.columns()[index];
        let width = clamped_width(column, size);
        let before = self.column_width_subpx(index);
        if width == before {
            return false;
        }
        let effect = Effect::ColumnResizeCommit {
            // The mounted Fret pointer lease owns gesture freshness.
            gesture_id: 0,
            col: column.id,
            width_subpx: width,
        };
        Self::route_grid_effect(&mut self.engine, effect);
        self.sync_column_width(index, before)
    }

    fn set_manual_column_width(&mut self, index: usize, width: Option<u32>) -> bool {
        let id = self.engine.columns()[index].id;
        if self.engine.manual_width(id) == width {
            return false;
        }
        let before = self.column_width_subpx(index);
        match width {
            Some(width) => self.engine.set_column_width(id, width),
            None => self.engine.clear_column_width(id),
        }
        .expect("known column and clamped width");
        self.sync_column_width(index, before)
    }

    fn column_width_subpx(&self, index: usize) -> u32 {
        let column = &self.engine.columns()[index];
        let WidthPolicy::Auto { fallback_subpx } = column.width else {
            unreachable!("Fret column width policy")
        };
        self.engine
            .manual_width(column.id)
            .or_else(|| self.engine.measured_column_width(column.id))
            .unwrap_or(fallback_subpx)
            .clamp(column.min_subpx, column.max_subpx)
    }

    fn sync_column_width(&mut self, index: usize, before: u32) -> bool {
        let width = self.column_width_subpx(index);
        self.columns.defs[index].size = px(u64::from(width)) as f32;
        self.sync_column_measurements();
        if width != before {
            self.columns_changed();
        }
        self.geometry_changed(width != before);
        width != before
    }

    /// Moves a column in author order, independent of its pinned region.
    pub fn move_column(&mut self, key: &str, index: usize) -> bool {
        let Some(&from) = self.columns.indices.get(key) else {
            return false;
        };
        if from == index || index >= self.columns.defs.len() {
            return false;
        }
        self.freeze_cell_region();
        let id = self.engine.columns()[from].id;
        self.engine
            .reorder_column(id, index)
            .expect("known column and valid schema index");
        let bindings = &mut self.columns;
        let column = bindings.defs.remove(from);
        bindings.defs.insert(index, column);
        let revision = bindings.revisions.remove(from);
        bindings.revisions.insert(index, revision);
        for slot in from.min(index)..=from.max(index) {
            bindings
                .indices
                .insert(bindings.defs[slot].key.clone(), slot);
        }
        self.last_scroll_x = None;
        self.sync_column_measurements();
        self.columns_changed();
        self.geometry_changed(true);
        true
    }

    /// Applies a keyed drop within a pin region and reports the committed author-order change.
    pub fn apply_column_move(&mut self, movement: &TableColumnMove) -> Option<ColumnOrderChange> {
        let (from, to) = self.relative_move_indices(movement)?;
        self.move_column(&movement.source, to)
            .then(|| ColumnOrderChange {
                column: movement.source.clone(),
                from,
                to,
            })
    }

    pub(crate) fn relative_move_indices(
        &self,
        movement: &TableColumnMove,
    ) -> Option<(usize, usize)> {
        let &source = self.columns.indices.get(&movement.source)?;
        let &target = self.columns.indices.get(&movement.target)?;
        let schema = self.engine.columns();
        if source == target
            || !schema[source].visible
            || !schema[target].visible
            || schema[source].pin != schema[target].pin
            || !matches!(movement.zone, DropZone::Before | DropZone::After)
        {
            return None;
        }
        let to =
            target + usize::from(movement.zone == DropZone::After) - usize::from(source < target);
        (source != to).then_some((source, to))
    }

    /// Snapshots widths, visibility, and pinning in author order.
    pub fn column_state(&self) -> Vec<ColumnState> {
        self.columns()
            .iter()
            .map(|column| ColumnState {
                key: column.key.to_string(),
                size: column.size,
                visible: column.visible,
                pin: column.pin,
            })
            .collect()
    }

    /// Restores known columns atomically. Newly defined columns follow the saved order.
    pub fn restore_column_state(&mut self, state: &[ColumnState]) -> Result<(), TableError> {
        let mut restored = HashSet::with_capacity(state.len());
        let mut order = Vec::with_capacity(state.len());
        let mut items = Vec::with_capacity(state.len());
        for saved in state {
            if let Some(&index) = self.columns.indices.get(saved.key.as_str()) {
                let column = &self.engine.columns()[index];
                if !restored.insert(column.id) {
                    return Err(TableError::DuplicateColumn(
                        self.columns.defs[index].key.clone(),
                    ));
                }
                if !saved.size.is_finite() {
                    return Err(TableError::InvalidColumnSize(
                        self.columns.defs[index].key.clone(),
                    ));
                }
                order.push(column.id);
                items.push(ColumnLayoutItemPatch {
                    col_id: column.id,
                    visible: Some(saved.visible),
                    pin: Some(saved.pin.into()),
                    manual_width_subpx: Some(Some(clamped_width(column, f64::from(saved.size)))),
                });
            }
        }
        self.prepare_rows();
        self.freeze_cell_region();
        let changed = self
            .engine
            .apply_column_layout(&ColumnLayoutPatch {
                order: Some(order),
                items,
                ..ColumnLayoutPatch::default()
            })
            .expect("validated column layout");
        if changed {
            self.columns.defs = self
                .engine
                .columns()
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let key = self
                        .fields
                        .key(column.field)
                        .expect("registered column field");
                    let mut definition = self.column(key).expect("known column").clone();
                    definition.size = px(u64::from(self.column_width_subpx(index))) as f32;
                    definition.visible = column.visible;
                    definition.pin = column.pin.into();
                    definition
                })
                .collect();
            for (index, column) in self.columns.defs.iter().enumerate() {
                self.columns.indices.insert(column.key.clone(), index);
            }
            self.columns.revisions.fill(TransactionId::allocate());
            self.last_scroll_x = None;
            self.retain_selected_cells(None);
            self.sync_column_measurements();
            self.columns_changed();
            self.geometry_changed(true);
        }
        Ok(())
    }

    pub(crate) fn column_view(&self) -> ColumnView<'_> {
        self.columns.view(self.engine.solved_columns())
    }
}

fn clamped_width(column: &gridloom_core::ColumnDef, width: f64) -> u32 {
    size_subpx(width).clamp(column.min_subpx, column.max_subpx)
}

#[derive(Clone, Copy)]
pub(crate) struct ColumnView<'a> {
    bindings: &'a ColumnBindings,
    pub solved: &'a SolvedColumns,
}

impl<'a> ColumnView<'a> {
    pub fn rank(self, key: &str) -> Option<usize> {
        let &index = self.bindings.indices.get(key)?;
        let range = self.ranges()[match self.bindings.defs[index].pin {
            ColumnPin::Left => 0,
            ColumnPin::None => 1,
            ColumnPin::Right => 2,
        }]
        .clone();
        self.solved.cols[range.clone()]
            .binary_search_by_key(&index, |column| column.schema_index)
            .ok()
            .map(|offset| range.start + offset)
    }

    pub fn key(self, index: usize) -> &'a ColumnKey {
        &self.bindings.defs[self.solved.cols[index].schema_index].key
    }

    pub fn keys(
        self,
        range: Range<usize>,
    ) -> impl DoubleEndedIterator<Item = &'a ColumnKey> + Clone {
        range.map(move |index| self.key(index))
    }

    pub fn ranges(self) -> [Range<usize>; 3] {
        [
            0..self.solved.left_count,
            self.solved.left_count..self.solved.center_end,
            self.solved.center_end..self.solved.cols.len(),
        ]
    }

    pub fn navigation_candidates(
        self,
        rank: usize,
        forward: bool,
        direction: Direction,
    ) -> impl DoubleEndedIterator<Item = &'a ColumnKey> + Clone {
        let direction = layout_direction(direction);
        let rank = self
            .solved
            .display_to_visual(rank, direction)
            .expect("visible column rank");
        let candidates = if forward {
            rank + 1..self.solved.cols.len()
        } else {
            0..rank
        };
        self.visual_keys(candidates, direction)
    }

    pub fn visual_keys(
        self,
        candidates: Range<usize>,
        direction: gridloom_core::LayoutDirection,
    ) -> impl DoubleEndedIterator<Item = &'a ColumnKey> + Clone {
        candidates.map(move |rank| {
            self.key(
                self.solved
                    .visual_to_display(rank, direction)
                    .expect("visible column rank"),
            )
        })
    }

    pub fn center_clip(self, viewport: f64) -> Range<f64> {
        let (width, _) = normalize_viewport_extent(viewport);
        let (left, right) = self.solved.center_clip_subpx(width);
        local_px(left)..local_px(right)
    }

    pub fn center_content(self) -> Range<f64> {
        px(self.solved.edges[self.solved.left_count])..px(self.solved.edges[self.solved.center_end])
    }

    pub fn can_reveal(self, key: &str, viewport: f64) -> bool {
        let Some(rank) = self.rank(key) else {
            return false;
        };
        let clip = self.center_clip(viewport);
        let pane = match self.solved.cols[rank].effective_pin {
            PinZone::Left => 0.0..clip.start,
            PinZone::Center => return !clip.is_empty(),
            PinZone::Right => clip.end..viewport,
        };
        let band = self.local_span(rank, viewport, SubPx(0), LayoutDirection::Ltr);
        intersects(&pane, &band)
    }

    pub fn reveal(self, key: &str, scroll: f64, viewport: f64) -> f64 {
        let center = self.ranges()[1].clone();
        let Some(rank) = self.rank(key).filter(|rank| center.contains(rank)) else {
            return scroll;
        };
        let width = self.center_clip(viewport);
        let origin = self.solved.edges[center.start];
        reveal_band(
            px(self.solved.edges[rank] - origin)..px(self.solved.edges[rank + 1] - origin),
            self.solved.center_width.to_logical_f64(),
            scroll,
            width.end - width.start,
            0.0,
        )
    }

    pub fn local_span(
        self,
        index: usize,
        viewport: f64,
        scroll: SubPx,
        direction: LayoutDirection,
    ) -> Range<f64> {
        let (width, _) = normalize_viewport_extent(viewport);
        let (start, end) = self
            .solved
            .local_span_subpx(index..index + 1, width, scroll, direction)
            .expect("known column rank");
        local_px(start)..local_px(end)
    }

    pub fn offscreen_column(
        self,
        key: &str,
        viewport: f64,
        scroll: f64,
        direction: Direction,
    ) -> Option<VisibleColumn> {
        let index = self.rank(key)?;
        (self.solved.cols[index].effective_pin == PinZone::Center).then(|| {
            let span = self.local_span(index, viewport, subpx(scroll), layout_direction(direction));
            self.visible_column(index, span.start, false)
        })
    }

    pub fn visible_column(self, index: usize, x: f64, visible: bool) -> VisibleColumn {
        let column = self.solved.cols[index];
        VisibleColumn {
            key: self.key(index).clone(),
            index,
            pin: column.effective_pin.into(),
            x,
            width: px(u64::from(column.width_subpx)),
            visible,
        }
    }

    /// Intersects the marquee with the solved edges of each pane, in logical rank order.
    pub fn overlapping(self, range: Range<f64>, direction: Direction) -> [Range<usize>; 3] {
        self.ranges().map(|pane| {
            let edges = &self.solved.edges[pane.start..=pane.end];
            let interval = if direction.is_rtl()
                && pane.start == self.solved.left_count
                && pane.end == self.solved.center_end
            {
                let sum = px(edges[0]) + px(edges[pane.len()]);
                sum - range.end..sum - range.start
            } else {
                range.clone()
            };
            if interval.is_empty() || pane.is_empty() {
                return pane.start..pane.start;
            }
            let start = subpx_floor(interval.start);
            let end = subpx_ceil(interval.end);
            pane.start + edges[1..].partition_point(|&edge| edge <= start)
                ..pane.start + edges[..pane.len()].partition_point(|&edge| edge < end)
        })
    }
}

pub(crate) fn center_x(clip: &Range<f64>, direction: Direction, x: f64, width: f64) -> f64 {
    if direction.is_rtl() {
        clip.start + (clip.end - x) - width
    } else {
        x
    }
}

pub(crate) fn intersects(clip: &Range<f64>, span: &Range<f64>) -> bool {
    !clip.is_empty() && span.start < clip.end && span.end > clip.start
}
