use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    sync::Arc,
};

use fret_core::UiValue;
use gridloom_core::{
    CellValue, CustomFilterId, FacetOrder, FilterExpr, FilterOp, NumericBound, OwnedValue,
    TypedValueKey, cmp_numeric, compute_column_facets,
};

use crate::{
    ColumnKey, Row, RowKey, Table, TableRowKey,
    source::{Fields, RowSource, scalar},
};

/// A pure host-supplied row test. Install a new predicate when its inputs change.
#[derive(Clone)]
pub struct RowPredicate(Arc<dyn Fn(&Row) -> bool + Send + Sync>);

impl RowPredicate {
    /// Wraps a shared predicate whose identity is preserved when cloned.
    pub fn new(predicate: impl Fn(&Row) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(predicate))
    }
}

impl fmt::Debug for RowPredicate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RowPredicate")
            .finish_non_exhaustive()
    }
}

impl PartialEq for RowPredicate {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// All configured filters must match. Missing cells compare as `UiValue::Null`.
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    /// Matches the specified cell value exactly.
    Equals {
        /// Field to compare.
        column: ColumnKey,
        /// Required value, including its type.
        value: UiValue,
    },
    /// Matches a case-sensitive substring of a text cell.
    Contains {
        /// Text field to search.
        column: ColumnKey,
        /// Literal substring to find.
        text: RowKey,
    },
    /// Matches a substring after Unicode lowercasing.
    ContainsInsensitive {
        /// Text field to search.
        column: ColumnKey,
        /// Substring to compare without case distinctions.
        text: RowKey,
    },
    /// Inclusive bounds. `None` leaves a side open. Non-finite bounds match nothing.
    NumberRange {
        /// Numeric field to test.
        column: ColumnKey,
        /// Smallest accepted value.
        min: Option<f64>,
        /// Largest accepted value.
        max: Option<f64>,
    },
    /// Matches any member of a set of cell values.
    OneOf {
        /// Field to test for membership.
        column: ColumnKey,
        /// Allowed values.
        values: HashSet<UiValue>,
    },
    /// A column-scoped predicate is omitted from that column's facet. `None` is global.
    Custom {
        /// Field whose facets should ignore this filter, if any.
        column: Option<ColumnKey>,
        /// Host test applied to the entire source record.
        predicate: RowPredicate,
    },
}

impl Filter {
    pub(crate) fn expression(&self, index: usize, fields: &mut Fields) -> FilterExpr {
        use FilterOp as Op;
        let (column, op) = match self {
            Self::Equals { column, value } => (Some(column), exact_key(value).map(Op::Equals)),
            Self::OneOf { column, values } => (
                Some(column),
                values
                    .iter()
                    .map(exact_key)
                    .collect::<Option<Vec<_>>>()
                    .map(Op::OneOf),
            ),
            Self::Contains { column, text } => {
                (Some(column), Some(Op::Contains(text.as_str().into())))
            }
            Self::ContainsInsensitive { column, text } => (Some(column), lowercase_op(text)),
            Self::NumberRange { column, min, max } => {
                let bound = |value: f64| {
                    NumericBound::Float(if value.is_finite() { value } else { f64::NAN }.into())
                };
                (
                    Some(column),
                    Some(Op::NumberRange {
                        min: min.map(bound),
                        max: max.map(bound),
                    }),
                )
            }
            Self::Custom { column, .. } => (column.as_ref(), None),
        };
        let field = column.map(|key| fields.intern(key));
        match op {
            Some(op) => FilterExpr::Predicate {
                field: field.expect("column predicate"),
                op,
            },
            None => FilterExpr::Custom {
                id: CustomFilterId(u32::try_from(index).expect("filter ID fits u32")),
                field,
            },
        }
    }

    pub(crate) fn host_matches(&self, row: &Row) -> bool {
        let cell = |column| row.cell(column).unwrap_or(&UiValue::Null);
        match self {
            Self::Equals { column, value } => cell(column) == value,
            Self::OneOf { column, values } => values.contains(cell(column)),
            Self::ContainsInsensitive { column, text } => cell(column)
                .as_str()
                .is_some_and(|value| value.to_lowercase().contains(&text.to_lowercase())),
            Self::Custom { predicate, .. } => (predicate.0)(row),
            _ => unreachable!("native Gridloom predicate"),
        }
    }
}

/// Use Fret's string lowercase for needles affected by contextual final sigma.
fn lowercase_op(text: &str) -> Option<FilterOp> {
    (!text.contains(['Σ', 'σ', 'ς'])).then(|| FilterOp::ContainsUnicodeLowercase(text.into()))
}

fn exact_key(value: &UiValue) -> Option<TypedValueKey> {
    match scalar(value)? {
        CellValue::Float(0.0) => None,
        value => Some(TypedValueKey::from_cell(value)),
    }
}

/// Distribution and numeric extent of a field under the other filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnFacets {
    unique_counts: Vec<(UiValue, usize)>,
    min_max: Option<[UiValue; 2]>,
}

impl ColumnFacets {
    /// Creates a summary of value counts and numeric bounds.
    pub const fn new(unique_counts: Vec<(UiValue, usize)>, min_max: Option<[UiValue; 2]>) -> Self {
        Self {
            unique_counts,
            min_max,
        }
    }

    /// Distinct values and counts in source order of first occurrence.
    pub fn unique_counts(&self) -> &[(UiValue, usize)] {
        &self.unique_counts
    }

    /// Exact typed minimum and maximum among finite numbers.
    pub const fn min_max(&self) -> Option<&[UiValue; 2]> {
        self.min_max.as_ref()
    }
}

/// `Count` counts matching records. The other operations use finite numeric cells only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregation {
    /// Total of finite values.
    Sum,
    /// Arithmetic mean of finite values.
    Avg,
    /// Smallest finite value.
    Min,
    /// Largest finite value.
    Max,
    /// Number of matching records, regardless of cell type.
    Count,
}

impl From<Aggregation> for gridloom_core::Aggregation {
    fn from(op: Aggregation) -> Self {
        match op {
            Aggregation::Sum => Self::Sum,
            Aggregation::Avg => Self::Avg,
            Aggregation::Min => Self::Min,
            Aggregation::Max => Self::Max,
            Aggregation::Count => Self::CountRows,
        }
    }
}

impl Table {
    /// Counts values and measures numeric bounds after every filter except this column's own.
    /// Includes collapsed records. Missing cells contribute to the null bucket.
    pub fn column_facets(&self, column: &str) -> Option<ColumnFacets> {
        self.column(column)?;
        let field = self.fields.id(column)?;
        let source = self.source().for_facets(field);
        let filter = self
            .engine
            .query()
            .filter
            .as_ref()
            .map(|(_, filter)| filter);
        let facets = compute_column_facets(&source, field, filter, FacetOrder::FirstSeen)
            .expect("complete local facet source");
        let unique_counts: Vec<_> = facets
            .unique_counts
            .into_iter()
            .map(|(_, value, count)| (source.ui_value(value.as_cell_value()), count as usize))
            .collect();
        let mut min_max = facets.min_max.map(|(min, max)| {
            [
                source.ui_value(min.as_cell_value()),
                source.ui_value(max.as_cell_value()),
            ]
        });
        include_facet_negative_zero(&unique_counts, &mut min_max);
        Some(ColumnFacets {
            unique_counts,
            min_max,
        })
    }

    /// Aggregates all directly matching records in this group, including collapsed descendants.
    pub fn group_aggregates(
        &mut self,
        group: &TableRowKey,
        specs: &BTreeMap<ColumnKey, Aggregation>,
    ) -> Option<BTreeMap<ColumnKey, UiValue>> {
        self.prepare_rows();
        let id = *self.group_ids.get(group)?;
        self.engine.prepared()?.group_node(id)?;
        let requests = specs
            .iter()
            .map(|(key, &op)| (self.fields.intern(key), op.into()))
            .collect::<Vec<_>>();
        let source = self.source();
        let results = self
            .engine
            .group_aggregates(&source, id, &requests)
            .expect("complete local group membership");
        Some(aggregate_results(&source, specs, results))
    }

    /// Aggregates directly matching records across the table, independent of the window.
    pub fn footer_aggregates(
        &mut self,
        specs: &BTreeMap<ColumnKey, Aggregation>,
    ) -> BTreeMap<ColumnKey, UiValue> {
        let requests = specs
            .iter()
            .map(|(key, &op)| (self.fields.intern(key), op.into()))
            .collect::<Vec<_>>();
        self.prepare_rows();
        let source = self.source();
        let results = self
            .engine
            .footer_aggregates(&source, &requests)
            .expect("complete local membership");
        aggregate_results(&source, specs, results)
    }
}

/// The distinct -0.0 bucket is opaque to Gridloom. Restore its extrema with
/// source-order tie breaking against the other representations of zero.
fn include_facet_negative_zero(counts: &[(UiValue, usize)], extent: &mut Option<[UiValue; 2]>) {
    fn numeric(value: &UiValue) -> Option<NumericBound> {
        scalar(value).and_then(NumericBound::from_cell)
    }
    let zero = NumericBound::Int(0);
    if counts
        .iter()
        .find(|(value, _)| numeric(value) == Some(zero))
        .is_some_and(|(value, _)| *value == UiValue::F64(-0.0))
    {
        let [min, max] = extent.get_or_insert([UiValue::F64(-0.0), UiValue::F64(-0.0)]);
        if numeric(min).is_some_and(|min| !cmp_numeric(min, zero).is_lt()) {
            *min = UiValue::F64(-0.0);
        }
        if numeric(max).is_some_and(|max| !cmp_numeric(max, zero).is_gt()) {
            *max = UiValue::F64(-0.0);
        }
    }
}

fn aggregate_results(
    source: &RowSource<'_>,
    specs: &BTreeMap<ColumnKey, Aggregation>,
    results: Vec<OwnedValue>,
) -> BTreeMap<ColumnKey, UiValue> {
    specs
        .iter()
        .zip(results)
        .map(|((key, &op), value)| {
            let value = if op == Aggregation::Sum && value == OwnedValue::Null {
                UiValue::F64(0.0)
            } else {
                source.ui_value(value.as_cell_value())
            };
            (key.clone(), value)
        })
        .collect()
}
