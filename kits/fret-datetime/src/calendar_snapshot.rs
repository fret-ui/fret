//! Typed rows shared by calendar data publication and mounted semantics.

use std::{collections::BTreeMap, ops::Range};

use smol_str::SmolStr;

use crate::{
    CalendarCell, CalendarPeriod, CalendarState, CalendarView, Date, DateFormatSpec,
    calendar::{MAX_WEEKS_PER_MONTH, month_number},
};

const MONTH_ROWS: [&str; 3] = ["month-1", "month-2", "month-3"];
const YEAR_ROWS: [&str; 3] = ["year-1", "year-2", "year-3"];

#[derive(Debug)]
pub(crate) struct CalendarSnapshot {
    pub mode: CalendarView,
    pub months: Vec<SnapshotMonth>,
    pub rows: Vec<SnapshotWeek>,
    positions: BTreeMap<SmolStr, usize>,
}

#[derive(Debug)]
pub(crate) struct SnapshotMonth {
    pub date: Date,
    pub rows: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct SnapshotWeek {
    pub key: SmolStr,
    pub cells: Vec<SnapshotCell>,
}

#[derive(Debug)]
pub(crate) struct SnapshotCell {
    pub key: SmolStr,
    pub column: usize,
    pub kind: SnapshotCellKind,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SnapshotCellKind {
    Day(CalendarCell),
    Period(CalendarPeriod),
}

#[derive(PartialEq, Eq)]
enum RangeBand {
    Selection,
    Preview,
}

impl CalendarSnapshot {
    pub fn new(state: &CalendarState) -> Self {
        let mode = state.view();
        let mut months = Vec::new();
        let mut rows = Vec::new();
        if mode == CalendarView::Day {
            let grids = state.month_grids();
            rows.reserve(grids.len() * MAX_WEEKS_PER_MONTH);
            for grid in grids {
                let date = grid.month();
                let start = rows.len();
                let month_id = month_number(date) * MAX_WEEKS_PER_MONTH as i32;
                rows.extend(grid.rows().enumerate().map(|(row, cells)| {
                    SnapshotWeek {
                        key: smol_str::format_smolstr!("week-{}", month_id + row as i32),
                        cells: cells
                            .iter()
                            .enumerate()
                            .filter_map(|(column, cell)| {
                                let cell =
                                    cell.filter(|cell| state.owner_month(cell.date) == date)?;
                                Some(SnapshotCell::new(
                                    cell.date,
                                    column,
                                    SnapshotCellKind::Day(cell),
                                ))
                            })
                            .collect(),
                    }
                }));
                months.push(SnapshotMonth {
                    date,
                    rows: start..rows.len(),
                });
            }
        } else {
            let keys = if mode == CalendarView::Month {
                MONTH_ROWS
            } else {
                YEAR_ROWS
            };
            rows.extend(keys.map(|key| SnapshotWeek {
                key: SmolStr::new_static(key),
                cells: Vec::with_capacity(mode.columns()),
            }));
            for period in state.periods() {
                rows[period.row].cells.push(SnapshotCell::new(
                    period.date,
                    period.column,
                    SnapshotCellKind::Period(period),
                ));
            }
        }
        let positions = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.key.clone(), i))
            .collect();
        Self {
            mode,
            months,
            rows,
            positions,
        }
    }

    pub fn row(&self, key: &str) -> Option<usize> {
        self.positions.get(key).copied()
    }
}

impl SnapshotWeek {
    pub fn range_joins(&self, index: usize) -> (bool, bool) {
        let cell = &self.cells[index];
        let Some(band) = cell.band() else {
            return (false, false);
        };
        let before = index.checked_sub(1).and_then(|i| self.cells.get(i));
        let after = self.cells.get(index + 1);
        (
            before.is_some_and(|before| {
                before.column + 1 == cell.column && before.band().as_ref() == Some(&band)
            }),
            after.is_some_and(|after| {
                cell.column + 1 == after.column && after.band().as_ref() == Some(&band)
            }),
        )
    }
}

impl SnapshotCell {
    fn new(date: Date, column: usize, kind: SnapshotCellKind) -> Self {
        Self {
            key: DateFormatSpec::ISO.format(date),
            column,
            kind,
        }
    }

    fn band(&self) -> Option<RangeBand> {
        match self.kind {
            SnapshotCellKind::Day(cell) if !cell.is_disabled => {
                if cell.is_in_range {
                    Some(RangeBand::Selection)
                } else if cell.is_in_preview_range {
                    Some(RangeBand::Preview)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

pub(crate) fn is_period_row(key: &str) -> bool {
    MONTH_ROWS.contains(&key) || YEAR_ROWS.contains(&key)
}
