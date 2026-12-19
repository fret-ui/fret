use std::collections::BTreeMap;

use fret_core::{
    UiValue,
    behaviors::{CollectionTopology, ItemEligibility},
};
use fret_data::ValueKey;
use gridloom_core::{DisplayKey, GroupId, OccurrenceId, PreparedView, ViewRank};

use crate::{
    ColumnKey, RowKey,
    source::{RawRows, RowSource},
};

/// A record in source order. Parent keys refer to other records in the same dataset.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: RowKey,
    pub parent: Option<RowKey>,
    pub cells: BTreeMap<ColumnKey, UiValue>,
}

impl Row {
    pub fn new(key: impl Into<RowKey>) -> Self {
        Self {
            key: key.into(),
            parent: None,
            cells: BTreeMap::new(),
        }
    }

    pub fn cell(&self, column: &str) -> Option<&UiValue> {
        self.cells.get(column)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// Earlier entries have higher priority. Ties preserve source order among siblings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortColumn {
    pub column: ColumnKey,
    pub direction: SortDirection,
}

/// Stable group identity. Values supported by Fret's selector keys use `Key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GroupValue {
    Key(ValueKey),
    /// IEEE 754 bits for finite floats that do not fit an integer selector key.
    Float(u64),
}

impl GroupValue {
    pub(crate) fn of(value: &UiValue) -> Self {
        match ValueKey::try_from(value) {
            Ok(key) => Self::Key(key),
            Err(_) => match value {
                UiValue::F64(value) if value.is_finite() => Self::Float(value.to_bits()),
                _ => Self::Key(ValueKey::Null),
            },
        }
    }
}

/// A synthetic group header has a separate identity from every application row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TableRowKey {
    Data(RowKey),
    Group {
        column: ColumnKey,
        value: GroupValue,
    },
}

/// A row in the filtered, sorted, and expanded order before virtualization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    pub key: TableRowKey,
    pub depth: usize,
    pub has_children: bool,
    pub expanded: bool,
}

impl crate::Table {
    pub(crate) fn hierarchical(&self) -> bool {
        self.group_column().is_some()
            || gridloom_core::DataSource::topology(&self.source()).is_some()
    }

    /// Resolve a logical parent without walking the filtered row prefix.
    pub(crate) fn parent_key(&self, row: &TableRow) -> Option<TableRowKey> {
        if row.depth == 0 {
            return None;
        }
        let TableRowKey::Data(key) = &row.key else {
            return None;
        };
        let source = self.row(key)?;
        if let Some(parent) = &source.parent {
            return Some(TableRowKey::Data(parent.clone()));
        }
        let column = self.group_column()?;
        Some(TableRowKey::Group {
            column: column.clone(),
            value: GroupValue::of(source.cell(column).unwrap_or(&UiValue::Null)),
        })
    }
}

/// Converts the prepared view to the borrowed slice exposed by the Fret API and returns the data-row count.
pub(crate) fn bind_rows(
    rows: &mut Vec<TableRow>,
    source: &RowSource<'_>,
    view: &PreparedView,
) -> usize {
    let mut data_count = 0;
    rows.clear();
    rows.reserve(view.row_count() as usize);
    let lease = view
        .is_identity_flat()
        .then_some(source as &dyn gridloom_core::DataSource);
    for rank in 0..view.row_count() {
        let info = view
            .row_info(ViewRank(rank), lease)
            .expect("prepared local row");
        let key = match info.key {
            DisplayKey::Data(_) => TableRowKey::Data(
                source
                    .raw
                    .by_id(info.row.expect("data row ID"))
                    .expect("local row ID")
                    .key
                    .clone(),
            ),
            DisplayKey::Group(id) => group_key(source, view, id),
            _ => unreachable!("local table has no summary rows or gaps"),
        };
        data_count += usize::from(matches!(key, TableRowKey::Data(_)));
        let has_children = info.has_kept_children();
        rows.push(TableRow {
            key,
            depth: info.structural_depth as usize + usize::from(info.group_depth),
            has_children,
            expanded: has_children && info.expanded,
        });
    }
    data_count
}

pub(crate) fn data_index(raw: &RawRows, view: Option<&PreparedView>, key: &str) -> Option<usize> {
    let view = view?;
    if view.is_identity_flat() {
        return raw
            .index(key)
            .filter(|&index| index < view.row_count() as usize);
    }
    let occurrence = OccurrenceId::from_flat_row(raw.id(key)?);
    view.locate_display_key(DisplayKey::Data(occurrence))
        .map(|rank| rank.0 as usize)
}

pub(crate) fn data_keys(rows: &[TableRow]) -> impl DoubleEndedIterator<Item = &RowKey> + Clone {
    rows.iter().filter_map(|row| match &row.key {
        TableRowKey::Data(key) => Some(key),
        TableRowKey::Group { .. } => None,
    })
}

pub(crate) fn row_topology<'a>(
    rows: &'a [TableRow],
    raw: &'a RawRows,
    view: Option<&'a PreparedView>,
    eligible: impl Fn(&RowKey) -> bool + 'a,
) -> impl CollectionTopology<RowKey> + 'a {
    RowSelection {
        rows,
        raw,
        view,
        eligible,
    }
}

pub(crate) fn group_key(source: &RowSource<'_>, view: &PreparedView, id: GroupId) -> TableRowKey {
    let node = view.group_node(id).expect("prepared group ID");
    TableRowKey::Group {
        column: source
            .fields
            .key(node.field)
            .expect("registered group field")
            .clone(),
        value: source.group_value(&node.value),
    }
}

struct RowSelection<'a, F> {
    rows: &'a [TableRow],
    view: Option<&'a PreparedView>,
    raw: &'a RawRows,
    eligible: F,
}

impl<F: Fn(&RowKey) -> bool> CollectionTopology<RowKey> for RowSelection<'_, F> {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        use ItemEligibility as E;
        if data_index(self.raw, self.view, key).is_some() {
            let mut flags = E::EXISTS | E::VISIBLE;
            flags.set(E::SELECTABLE | E::FOCUSABLE, (self.eligible)(key));
            flags
        } else if self.raw.get(key).is_some() {
            E::EXISTS
        } else {
            E::empty()
        }
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        data_keys(self.rows)
    }

    fn range<'a>(&'a self, anchor: &RowKey, head: &RowKey) -> impl Iterator<Item = &'a RowKey>
    where
        RowKey: Eq + 'a,
    {
        data_index(self.raw, self.view, anchor)
            .zip(data_index(self.raw, self.view, head))
            .into_iter()
            .flat_map(|(first, last)| data_keys(&self.rows[first.min(last)..=first.max(last)]))
    }
}
