use std::collections::{HashMap, HashSet};

use fret_core::{UiValue, input::DropZone};
use gridloom_core::{
    DisplayKey, FilterExpr, MissingOrder, NullOrder, OccurrenceId, ProjectionMode, SortKeySpec,
    SortSpec, SubPx, TextCollation, ViewRank,
};

use crate::{
    ColumnKey, Filter, GroupValue, Row, SortColumn, SortDirection, Table, TableError, TableRow,
    TableRowKey, TableRowMove,
    rows::{bind_rows, data_index, group_key, row_topology},
    source::{FRET_COMPARATOR, RawRows, RowSource},
};

/// Chooses who executes the table's sort, filter and grouping specification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableQueryMode {
    /// Gridloom projects the source rows locally.
    #[default]
    Local,
    /// The host supplies complete result sets via [`Table::apply_remote_rows`].
    Remote,
}

/// Monotonically increasing request identity scoped to one table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TableQueryGeneration(u64);

impl TableQueryGeneration {
    /// Returns the monotonic generation counter.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Complete logical query snapshot for a host-managed table.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct TableQueryRequest {
    /// Echo this identity when delivering the result.
    pub generation: TableQueryGeneration,
    /// Sort columns in descending priority.
    pub sort: Vec<SortColumn>,
    /// Predicates to combine with logical AND.
    pub filters: Vec<Filter>,
    /// Optional grouping column to resolve on the host.
    pub group_by: Option<ColumnKey>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadingAnchor {
    pub(crate) rank: u64,
    pub(crate) intra: SubPx,
    pub(crate) body_occluded: bool,
}

impl Table {
    /// Returns the current query executor.
    pub fn query_mode(&self) -> TableQueryMode {
        match self.engine.projection_mode() {
            ProjectionMode::Local => TableQueryMode::Local,
            ProjectionMode::RemotePassthrough => TableQueryMode::Remote,
        }
    }

    /// Entering remote mode exposes source order and requests the current spec.
    /// Returning to local mode projects that spec over the latest accepted rows.
    pub fn set_query_mode(&mut self, mode: TableQueryMode) {
        if self.query_mode() == mode {
            return;
        }
        self.engine.set_projection_mode(match mode {
            TableQueryMode::Local => ProjectionMode::Local,
            TableQueryMode::Remote => ProjectionMode::RemotePassthrough,
        });
        if mode == TableQueryMode::Remote {
            self.queue_query();
        } else {
            self.pending_query = None;
        }
        self.invalidate_focus_requests();
        self.invalidate_projection();
    }

    /// Identity of the latest remote request, initially zero.
    pub fn query_generation(&self) -> TableQueryGeneration {
        self.query_generation
    }

    fn queue_query(&mut self) {
        self.query_generation.0 = self
            .query_generation
            .0
            .checked_add(1)
            .expect("table query generation exhausted");
        self.pending_query = Some(TableQueryRequest {
            generation: self.query_generation,
            sort: self.sort.clone(),
            filters: self.filters.clone(),
            group_by: self.group_by.clone(),
        });
    }

    /// Borrows the latest unsent request. Newer requests supersede older ones.
    pub fn pending_query_request(&self) -> Option<&TableQueryRequest> {
        self.pending_query.as_ref()
    }

    /// Takes the latest unsent request. Its generation stays valid while in flight.
    pub fn take_query_request(&mut self) -> Option<TableQueryRequest> {
        self.pending_query.take()
    }

    /// Applies a complete host-ordered result for the current remote generation.
    /// Returns `Ok(false)` for other generations or local mode. Validation errors
    /// preserve the prior dataset and any queued request for a retry.
    pub fn apply_remote_rows(
        &mut self,
        generation: TableQueryGeneration,
        rows: Vec<Row>,
    ) -> Result<bool, TableError> {
        if self.query_mode() != TableQueryMode::Remote || generation != self.query_generation {
            return Ok(false);
        }
        self.set_rows(rows)?;
        self.pending_query = None;
        Ok(true)
    }

    /// Replaces the dataset atomically. Expansion follows application keys, and selection
    /// retains keys still present in the dataset.
    pub fn set_rows(&mut self, rows: Vec<Row>) -> Result<(), TableError> {
        let raw = self.raw.replacement(rows)?;
        self.prepare_rows();
        let is_identity_flat = self
            .engine
            .prepared()
            .is_some_and(gridloom_core::PreparedView::is_identity_flat);
        if self.last_scroll_y.is_some() && is_identity_flat {
            self.prepare_engine();
        }
        self.freeze_row_marquee();
        self.freeze_cell_region();
        let previous_cells = self.cell_order_before_removal(|key| raw.get(&key.row).is_none());
        let previous_rows = std::mem::take(&mut self.projected_rows);
        self.projected_data_count = 0;
        let anchor = self.reading_position();
        self.retire_row_heights(&raw);
        self.retain_expansion(&raw);
        self.raw = raw;
        self.binding_revision = self.binding_revision.wrapping_add(1);
        self.invalidate_focus_requests();
        self.invalidate_projection();
        self.prepare_projection(anchor, Some(&previous_rows));
        self.selected_rows.retain_with_topology(
            &row_topology(&previous_rows, &self.raw, None, |_| true),
            &row_topology(
                &self.projected_rows,
                &self.raw,
                self.engine.prepared(),
                |key| !self.disabled_rows.contains(key),
            ),
            &mut self.row_selection_delta,
            |_, _| true,
        );
        self.row_selection_delta.clear();
        self.retain_selected_cells(previous_cells);
        Ok(())
    }

    /// Requests matching rows. Local matches retain their ancestor path.
    pub fn set_filters(&mut self, filters: Vec<Filter>) {
        let remote = self.query_mode() == TableQueryMode::Remote;
        if self.filters != filters {
            self.filters = filters;
            let expression = (!self.filters.is_empty()).then(|| {
                FilterExpr::And(
                    self.filters
                        .iter()
                        .enumerate()
                        .map(|(index, filter)| filter.expression(index, &mut self.fields))
                        .collect(),
                )
            });
            self.engine.set_filter_expr(expression);
            if !remote {
                self.invalidate_focus_requests();
            }
            self.invalidate_projection();
        }
        if remote {
            self.queue_query();
        }
    }

    /// Sorts booleans, numbers, and strings in that type order. Missing or other values sort last.
    pub fn set_sort(&mut self, sort: Vec<SortColumn>) {
        if self.sort != sort {
            self.sort = sort;
            self.sort_revision = self.sort_revision.wrapping_add(1);
            let keys = self
                .sort
                .iter()
                .map(|entry| SortKeySpec {
                    field: self.fields.intern(&entry.column),
                    direction: grid_direction(entry.direction),
                    nulls: NullOrder::Last,
                    missing: MissingOrder::Last,
                    collation: TextCollation::Binary,
                    compare_id: FRET_COMPARATOR,
                })
                .collect();
            self.engine.set_sort(SortSpec { keys });
            self.invalidate_projection();
        }
        if self.query_mode() == TableQueryMode::Remote {
            self.queue_query();
        }
    }

    /// Sorting priority in primary-to-secondary order.
    pub fn sort_spec(&self) -> &[SortColumn] {
        &self.sort
    }

    /// Toggles a visible column, optionally retaining other sort priorities.
    pub fn toggle_sort_column(&mut self, column: &ColumnKey, append: bool) -> bool {
        if !self.column(column).is_some_and(|def| def.visible) {
            return false;
        }
        let mut sort = self.sort.clone();
        if append {
            if let Some(entry) = sort.iter_mut().find(|entry| entry.column == *column) {
                entry.direction = reverse(entry.direction);
            } else {
                sort.push(SortColumn {
                    column: column.clone(),
                    direction: SortDirection::Ascending,
                });
            }
        } else {
            let direction = sort
                .first()
                .filter(|entry| entry.column == *column)
                .map_or(SortDirection::Ascending, |entry| reverse(entry.direction));
            sort.clear();
            sort.push(SortColumn {
                column: column.clone(),
                direction,
            });
        }
        self.set_sort(sort);
        true
    }

    /// Groups sorted roots by a column. Each root keeps its own subtree in the group.
    pub fn set_group_by(&mut self, column: Option<ColumnKey>) {
        let remote = self.query_mode() == TableQueryMode::Remote;
        if self.group_by != column {
            self.group_by = column;
            let fields = self
                .group_by
                .iter()
                .map(|key| self.fields.group_field(key))
                .collect();
            self.engine
                .set_group_by(fields)
                .expect("one grouping field");
            if !remote {
                self.invalidate_focus_requests();
            }
            self.invalidate_projection();
        }
        if remote {
            self.queue_query();
        }
    }

    pub(crate) fn group_column(&self) -> Option<&ColumnKey> {
        (self.query_mode() == TableQueryMode::Local)
            .then_some(self.group_by.as_ref())
            .flatten()
    }

    /// Groups start open and data branches start closed. Overrides survive reordering.
    pub fn set_expanded(&mut self, key: TableRowKey, expanded: bool) -> bool {
        let changed = match &key {
            TableRowKey::Data(row) => self.raw.id(row).map(|id| {
                let id = OccurrenceId::from_flat_row(id);
                let changed = self.engine.tree_expansion().base_expanded(id, 0) != expanded;
                if changed {
                    self.engine.set_expanded(id, expanded);
                }
                changed
            }),
            TableRowKey::Group { .. } => self.group_ids.get(&key).map(|&id| {
                let changed = self.engine.group_expansion().is_expanded(id) != expanded;
                if changed {
                    self.engine.set_group_expanded(id, expanded);
                }
                changed
            }),
        }
        .unwrap_or_else(|| {
            if expanded == matches!(key, TableRowKey::Group { .. }) {
                self.pending_expansion.remove(&key)
            } else {
                self.pending_expansion.insert(key)
            }
        });
        if changed {
            // Pending focus is revalidated against the new projection by key.
            self.invalidate_projection();
        }
        changed
    }

    /// Prepares and borrows the full projected order, including synthetic headers.
    pub fn row_order(&mut self) -> &[TableRow] {
        self.prepare_rows();
        &self.projected_rows
    }

    pub(crate) fn row_index(&self, key: &TableRowKey) -> Option<usize> {
        match key {
            TableRowKey::Data(key) => self.data_index(key),
            TableRowKey::Group { .. } => self
                .engine
                .prepared()?
                .locate_display_key(DisplayKey::Group(*self.group_ids.get(key)?))
                .map(|rank| rank.0 as usize),
        }
    }

    pub(crate) fn data_index(&self, key: &str) -> Option<usize> {
        data_index(&self.raw, self.engine.prepared(), key)
    }

    fn invalidate_projection(&mut self) {
        self.freeze_row_marquee();
        self.freeze_cell_region();
        self.rows_dirty = true;
        self.geometry_changed(true);
    }

    pub(crate) fn prepare_rows(&mut self) {
        if self.rows_dirty {
            self.prepare_projection(self.reading_position(), None);
        }
    }

    pub(crate) fn reading_position(&self) -> Option<ReadingAnchor> {
        self.last_scroll_y?;
        let viewport = self.engine.viewport();
        let scroll_y = viewport.scroll_y;
        let axis = self.engine.row_axis();
        let stack = (viewport.max_sticky_depth > 0)
            .then(|| self.engine.prepared().and_then(|view| view.group_spans()))
            .flatten()
            .map(|spans| {
                gridloom_core::group::sticky_stack_at(
                    axis,
                    spans.spans_by_depth(),
                    scroll_y,
                    u64::from(viewport.height_subpx),
                    viewport.max_sticky_depth,
                )
            })
            .unwrap_or_default();
        let point = scroll_y.0.saturating_add(stack.sticky_inset_subpx);
        let body_occluded = stack.body_occluded || point >= axis.total_extent().0;
        let (rank, intra) = axis.locate(if body_occluded {
            scroll_y
        } else {
            SubPx(point)
        })?;
        Some(ReadingAnchor {
            rank,
            intra,
            body_occluded,
        })
    }

    pub(crate) fn prepare_projection(
        &mut self,
        anchor: Option<ReadingAnchor>,
        previous: Option<&[TableRow]>,
    ) {
        if !std::mem::take(&mut self.rows_dirty) {
            return;
        }
        let old_epoch = self
            .engine
            .prepared()
            .map(gridloom_core::PreparedView::view_epoch);
        self.engine.set_group_budget(
            gridloom_core::DEFAULT_GROUP_BUDGET
                .max(self.raw.len().saturating_add(self.group_ids.len())),
        );
        self.prepare_engine();
        let view = self.engine.prepared().expect("prepared local table");
        if Some(view.view_epoch()) == old_epoch {
            return;
        }
        self.group_ids
            .retain(|_, id| !self.engine.group_expansion().is_expanded(*id));
        if let Some(spans) = view.group_spans() {
            let source = RowSource::new(&self.raw, &self.fields, &self.filters);
            for span in spans.spans_by_depth().iter().flatten() {
                self.group_ids
                    .insert(group_key(&source, view, span.id), span.id);
            }
        }
        let mut changed = false;
        self.pending_expansion.retain(|key| {
            if let Some(&id) = self.group_ids.get(key) {
                changed |= self.engine.set_group_expanded(id, false);
                false
            } else {
                true
            }
        });
        if changed {
            self.prepare_engine();
        }
        let resolved = anchor.map(|anchor| {
            let rows = previous.unwrap_or(&self.projected_rows);
            let rank = anchor.rank as usize;
            let next = (0..rows.len())
                .flat_map(|distance| [rank.checked_add(distance), rank.checked_sub(distance)])
                .flatten()
                .find_map(|index| self.row_index(&rows.get(index)?.key));
            (next, anchor)
        });
        self.invalidate_row_eligibility();
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        self.projected_data_count = bind_rows(
            &mut self.projected_rows,
            &mut self.group_ranks,
            &source,
            self.engine.prepared().expect("prepared local table"),
        );
        if self.revalidate_measurement_shapes() {
            self.prepare_engine();
        }
        if let Some((rank, anchor)) = resolved {
            let viewport = self.engine.viewport();
            let current = self.reading_position();
            let offset = rank
                .and_then(|index| {
                    if current.is_some_and(|current| {
                        current.rank == index as u64 && current.intra == anchor.intra
                    }) {
                        // Retain the engine's exact position in a sticky push-off plateau.
                        return Some(viewport.scroll_y);
                    }
                    self.engine.scroll_offset_for_rank(
                        ViewRank(index as u64),
                        anchor.intra,
                        viewport.height_subpx,
                        if anchor.body_occluded {
                            0
                        } else {
                            viewport.max_sticky_depth
                        },
                    )
                })
                .unwrap_or(SubPx(0));
            if viewport.scroll_y != offset {
                let source = RowSource::new(&self.raw, &self.fields, &self.filters);
                self.engine
                    .scroll_to_with_source(
                        &source,
                        viewport.scroll_x,
                        offset,
                        self.engine.anchor_mode(),
                    )
                    .expect("validated table source");
            }
        }
    }

    fn prepare_engine(&mut self) {
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        self.engine
            .prepare(&source, &mut self.effects)
            .expect("validated complete local table source");
        self.flush_grid_effects();
    }

    fn retain_expansion(&mut self, raw: &RawRows) {
        for id in self.raw.ids() {
            if raw.by_id(id).is_none() {
                self.engine
                    .clear_tree_expansion_override(OccurrenceId::from_flat_row(id));
            }
        }
        let mut groups = HashMap::<ColumnKey, HashSet<GroupValue>>::new();
        let mut group_exists = |key: &TableRowKey| {
            let TableRowKey::Group { column, value } = key else {
                return false;
            };
            groups
                .entry(column.clone())
                .or_insert_with(|| {
                    raw.iter()
                        .filter(|row| row.parent.is_none())
                        .map(|row| GroupValue::of(row.cell(column).unwrap_or(&UiValue::Null)))
                        .collect()
                })
                .contains(value)
        };
        self.group_ids.retain(|key, id| {
            if !self.engine.group_expansion().is_expanded(*id) && !group_exists(key) {
                self.engine.clear_group_expansion_override(*id);
                false
            } else {
                true
            }
        });
        self.pending_expansion.retain(|key| match key {
            TableRowKey::Data(key) => {
                if let Some(id) = raw.id(key) {
                    self.engine
                        .set_expanded(OccurrenceId::from_flat_row(id), true);
                }
                false
            }
            TableRowKey::Group { .. } => group_exists(key),
        });
    }

    /// Reorders projected siblings in source order. A configured sort, a cross-group move,
    /// or a move into another row is not a manual reorder.
    pub fn can_move_row(&mut self, movement: &TableRowMove) -> bool {
        self.prepare_rows();
        let (Some(source), Some(target)) = (self.row(&movement.source), self.row(&movement.target))
        else {
            return false;
        };
        self.sort.is_empty()
            && source.key != target.key
            && source.parent == target.parent
            && matches!(movement.zone, DropZone::Before | DropZone::After)
            && self.data_index(&source.key).is_some()
            && self.data_index(&target.key).is_some()
            && (source.parent.is_some()
                || self.group_column().is_none_or(|column| {
                    let group =
                        |row: &Row| GroupValue::of(row.cell(column).unwrap_or(&UiValue::Null));
                    group(source) == group(target)
                }))
    }

    /// Applies the same rule used to prepare keyboard, gamepad, or pointer drop intents.
    pub fn apply_row_move(&mut self, movement: &TableRowMove) -> bool {
        if !self.can_move_row(movement) {
            return false;
        }
        if self.last_scroll_y.is_some()
            && self
                .engine
                .prepared()
                .is_some_and(gridloom_core::PreparedView::is_identity_flat)
        {
            self.prepare_engine();
        }
        if !self.raw.move_relative(
            &movement.source,
            &movement.target,
            movement.zone == DropZone::After,
        ) {
            return false;
        }
        self.invalidate_projection();
        true
    }
}

fn grid_direction(direction: SortDirection) -> gridloom_core::SortDirection {
    match direction {
        SortDirection::Ascending => gridloom_core::SortDirection::Ascending,
        SortDirection::Descending => gridloom_core::SortDirection::Descending,
    }
}

fn reverse(direction: SortDirection) -> SortDirection {
    match direction {
        SortDirection::Ascending => SortDirection::Descending,
        SortDirection::Descending => SortDirection::Ascending,
    }
}
