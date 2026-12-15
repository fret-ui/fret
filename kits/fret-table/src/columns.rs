use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use fret_core::{TransactionId, input::DropZone, layout::Direction};
use gridloom_core::{ColId, ColumnFlags, PinZone, SolvedColumns, WidthPolicy};
use serde::{Deserialize, Serialize};

use crate::{
    ColumnKey, Table, TableError,
    source::Fields,
    viewport::{layout_direction, px, reveal_band, size_subpx, subpx_ceil, subpx_floor},
};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnPin {
    Left,
    #[default]
    None,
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
    pub source: ColumnKey,
    pub target: ColumnKey,
    pub zone: DropZone,
}

/// Author-order indices before and after one committed column drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnOrderChange {
    pub column: ColumnKey,
    pub from: usize,
    pub to: usize,
}

/// Persisted presentation state; application definitions still own resize bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnState {
    pub key: String,
    pub size: f32,
    pub visible: bool,
    pub pin: ColumnPin,
}

/// Sizes are logical pixels. A new definition is clamped to its inclusive bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    pub key: ColumnKey,
    pub size: f32,
    pub min_size: f32,
    pub max_size: f32,
    pub visible: bool,
    pub pin: ColumnPin,
}

impl ColumnDef {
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
    pub key: ColumnKey,
    /// Zero-based index in the full visible column order, including pinned columns.
    pub index: usize,
    pub pin: ColumnPin,
    pub x: f64,
    pub width: f64,
    /// False for overscanned columns and fully clipped pinned columns.
    pub visible: bool,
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
                width: WidthPolicy::Fixed(width),
                min_subpx,
                max_subpx,
                pin: column.pin.into(),
                visible: column.visible,
                pin_priority: 0,
                flags: ColumnFlags::RESIZABLE | ColumnFlags::SORTABLE,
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
        let previous = self.selected_cell_candidates();
        self.engine
            .set_columns(schema)
            .expect("validated fixed column schema");
        self.columns = columns;
        self.last_scroll_x = None;
        self.retain_selected_cells(&previous);
        self.invalidate_row_measurements();
        self.geometry_changed(true);
        Ok(())
    }

    pub fn columns(&self) -> &[ColumnDef] {
        &self.columns.defs
    }

    pub fn column(&self, key: &str) -> Option<&ColumnDef> {
        self.columns.get(key)
    }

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
            .expect("known fixed column");
        self.columns.defs[index].visible = self.engine.columns()[index].visible;
        self.last_scroll_x = None;
        self.invalidate_row_measurements();
        self.geometry_changed(true);
        true
    }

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
            .expect("known fixed column");
        self.columns.defs[index].pin = self.engine.columns()[index].pin.into();
        self.last_scroll_x = None;
        self.geometry_changed(true);
        true
    }

    /// Sets an authoritative column width, clamped to its bounds. Returns whether the width changed.
    pub fn set_column_size(&mut self, key: &str, size: f64) -> bool {
        if size.is_finite()
            && let Some(&index) = self.columns.indices.get(key)
        {
            self.columns.revisions[index] = TransactionId::allocate();
        }
        self.resize_column(key, size)
    }

    pub(crate) fn resize_column(&mut self, key: &str, size: f64) -> bool {
        let Some(&index) = self.columns.indices.get(key).filter(|_| size.is_finite()) else {
            return false;
        };
        let column = &self.engine.columns()[index];
        let id = column.id;
        let pin = column.pin;
        let width = size_subpx(size).clamp(column.min_subpx, column.max_subpx);
        let WidthPolicy::Fixed(authored) = column.width else {
            unreachable!("Fret column width policy")
        };
        if width == self.engine.manual_width(id).unwrap_or(authored) {
            return false;
        }
        let horizontal_anchor = (pin == PinZone::Center && self.last_scroll_x.is_some())
            .then(|| {
                let solved = self.engine.solved_columns();
                let center_len = solved.center_end - solved.left_count;
                if center_len == 0 {
                    return None;
                }
                let scroll_x = self.engine.viewport().scroll_x.0;
                let center_offset = solved.left_width.0.saturating_add(scroll_x);
                let center_edges = &solved.edges[solved.left_count..=solved.center_end];
                let band = center_edges[1..].partition_point(|&edge| edge <= center_offset);
                (band < center_len).then(|| {
                    let col_idx = solved.left_count + band;
                    (
                        solved.cols[col_idx].col_id,
                        center_offset - solved.edges[col_idx],
                    )
                })
            })
            .flatten();
        self.engine
            .set_column_width(id, width)
            .expect("known fixed column");
        if let Some((anchor_col, intra)) = horizontal_anchor {
            let solved = self.engine.solved_columns();
            if let Some(col_idx) = solved.col_index_by_id(anchor_col)
                && solved.cols[col_idx].effective_pin == PinZone::Center
            {
                let new_start = solved.edges[col_idx] - solved.left_width.0;
                let col_w = u64::from(solved.cols[col_idx].width_subpx);
                let clamped_intra = intra.min(col_w.saturating_sub(1));
                let scroll_y = self.engine.viewport().scroll_y;
                let mode = self.engine.anchor_mode();
                self.engine.scroll_to(
                    gridloom_core::SubPx(new_start.saturating_add(clamped_intra)),
                    scroll_y,
                    mode,
                );
            }
        }
        self.columns.defs[index].size =
            px(u64::from(self.engine.manual_width(id).unwrap_or(authored))) as f32;
        self.invalidate_row_measurements();
        self.geometry_changed(true);
        true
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
        let mut columns = Vec::with_capacity(self.columns().len());
        for saved in state {
            if let Some(mut column) = self.column(&saved.key).cloned() {
                if !restored.insert(saved.key.as_str()) {
                    return Err(TableError::DuplicateColumn(column.key));
                }
                column.size = saved.size;
                column.visible = saved.visible;
                column.pin = saved.pin;
                columns.push(column);
            }
        }
        columns.extend(
            self.columns()
                .iter()
                .filter(|column| !restored.contains(column.key.as_str()))
                .cloned(),
        );
        self.set_columns(columns)
    }

    pub(crate) fn column_view(&self) -> ColumnView<'_> {
        self.columns.view(self.engine.solved_columns())
    }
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
        let left = self.solved.left_width.to_logical_f64().min(viewport);
        left..(viewport - self.solved.right_width.to_logical_f64()).max(left)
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
        let band = self.local_span(rank..rank + 1, &clip, viewport, 0.0, Direction::Ltr);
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
        range: Range<usize>,
        clip: &Range<f64>,
        viewport: f64,
        scroll: f64,
        direction: Direction,
    ) -> Range<f64> {
        let start = self.solved.edges[range.start];
        let end = self.solved.edges[range.end];
        let width = px(end - start);
        let x = match self.solved.cols[range.start].effective_pin {
            PinZone::Left => px(start),
            PinZone::Right => viewport - px(self.solved.total_width.0 - start),
            PinZone::Center => center_x(
                clip,
                direction,
                clip.start + px(start - self.solved.left_width.0) - scroll,
                width,
            ),
        };
        x..x + width
    }

    pub fn offscreen_column(
        self,
        key: &str,
        clip: &Range<f64>,
        scroll: f64,
        direction: Direction,
    ) -> Option<VisibleColumn> {
        let index = self.rank(key)?;
        (self.solved.cols[index].effective_pin == PinZone::Center).then(|| {
            let span = self.local_span(index..index + 1, clip, clip.end, scroll, direction);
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
