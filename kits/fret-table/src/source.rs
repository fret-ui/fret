use std::{cmp::Ordering, collections::HashMap};

use fret_core::UiValue;
use gridloom_core::{
    CellValue, Count, CustomFilterId, DataSource, FieldId, OccurrenceId, Read, RecordVersion,
    RowId, SortKeySpec, SourceCapabilities, SourceId, SubtreeCoverage, TopologyError, TreeIndex,
    TreeNodeMeta, TreeTopologySource, TriMatch, compare_read_cells,
};

use crate::{ColumnKey, Filter, GroupValue, Row, RowKey, TableError};

const GROUP_FIELD: u32 = 1 << 31;
const GROUP_CUSTOM: u64 = 1 << 63;
const NEGATIVE_ZERO: u64 = u64::MAX;
pub(crate) const FRET_COMPARATOR: u16 = 1;
pub(crate) const TABLE_SOURCE: SourceId = SourceId(1);

#[derive(Debug, Default)]
pub(crate) struct Fields {
    ids: HashMap<ColumnKey, FieldId>,
    names: Vec<ColumnKey>,
}

impl Fields {
    pub fn intern(&mut self, key: &ColumnKey) -> FieldId {
        *self.ids.entry(key.clone()).or_insert_with(|| {
            let ordinal = u32::try_from(self.names.len()).expect("field ID fits u32");
            assert!(ordinal < GROUP_FIELD, "field ID space exhausted");
            self.names.push(key.clone());
            FieldId(ordinal)
        })
    }

    pub fn id(&self, key: &str) -> Option<FieldId> {
        self.ids.get(key).copied()
    }

    pub fn key(&self, field: FieldId) -> Option<&ColumnKey> {
        self.names.get((field.0 & !GROUP_FIELD) as usize)
    }

    pub fn group_field(&mut self, key: &ColumnKey) -> FieldId {
        FieldId(self.intern(key).0 | GROUP_FIELD)
    }
}

#[derive(Debug)]
struct Record {
    id: RowId,
    row: Row,
}

#[derive(Debug)]
struct Forest {
    nodes: Vec<TreeNodeMeta>,
    roots: Vec<usize>,
    children: Vec<Vec<usize>>,
}

#[derive(Debug, Default)]
pub(crate) struct RawRows {
    records: Vec<Record>,
    by_key: HashMap<RowKey, usize>,
    by_id: HashMap<RowId, usize>,
    last_id: u64,
    revision: u64,
    forest: Option<Forest>,
    opaque_ids: HashMap<UiValue, u64>,
    opaque_values: Vec<UiValue>,
    textures: HashMap<u32, UiValue>,
}

impl RawRows {
    pub fn replacement(&self, rows: Vec<Row>) -> Result<Self, TableError> {
        let mut next = Self {
            records: Vec::with_capacity(rows.len()),
            by_key: HashMap::with_capacity(rows.len()),
            by_id: HashMap::with_capacity(rows.len()),
            last_id: self.last_id,
            revision: self.revision.wrapping_add(1),
            ..Self::default()
        };
        for row in rows {
            let index = next.records.len();
            if next.by_key.insert(row.key.clone(), index).is_some() {
                return Err(TableError::DuplicateRow(row.key));
            }
            let id = self.id(&row.key).unwrap_or_else(|| {
                next.last_id = next.last_id.checked_add(1).expect("row ID space exhausted");
                RowId(next.last_id)
            });
            next.by_id.insert(id, index);
            for value in row.cells.values().filter(|value| scalar(value).is_none()) {
                if let UiValue::Texture(texture) = value {
                    next.textures.insert(texture.0, value.clone());
                }
                next.opaque_ids.entry(value.clone()).or_insert_with(|| {
                    let id = next.opaque_values.len() as u64;
                    next.opaque_values.push(value.clone());
                    id
                });
            }
            next.records.push(Record { id, row });
        }
        next.forest = next.forest()?;
        if next.forest.is_some() {
            match TreeIndex::from_topology(&next) {
                Ok(_) => (),
                Err(TopologyError::ParentCycle(_)) => return Err(TableError::ParentCycle),
                Err(error) => panic!("invalid local topology: {error}"),
            }
        }
        Ok(next)
    }

    fn forest(&self) -> Result<Option<Forest>, TableError> {
        if self.iter().all(|row| row.parent.is_none()) {
            return Ok(None);
        }
        let mut forest = Forest {
            nodes: Vec::with_capacity(self.len()),
            roots: Vec::new(),
            children: vec![Vec::new(); self.len()],
        };
        for (index, record) in self.records.iter().enumerate() {
            let (parent, siblings) = if let Some(parent) = &record.row.parent {
                let Some(&slot) = self.by_key.get(parent) else {
                    return Err(TableError::MissingParent {
                        row: record.row.key.clone(),
                        parent: parent.clone(),
                    });
                };
                (
                    Some(OccurrenceId::from_flat_row(self.records[slot].id)),
                    &mut forest.children[slot],
                )
            } else {
                (None, &mut forest.roots)
            };
            forest.nodes.push(TreeNodeMeta {
                occurrence: OccurrenceId::from_flat_row(record.id),
                row: record.id,
                parent,
                sibling_rank: siblings.len() as u32,
                has_children: false,
                child_coverage: SubtreeCoverage::Complete,
            });
            siblings.push(index);
        }
        for (node, children) in forest.nodes.iter_mut().zip(&forest.children) {
            node.has_children = !children.is_empty();
        }
        Ok(Some(forest))
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn get(&self, key: &str) -> Option<&Row> {
        self.by_key.get(key).map(|&slot| &self.records[slot].row)
    }

    pub fn index(&self, key: &str) -> Option<usize> {
        self.by_key.get(key).copied()
    }

    pub fn id(&self, key: &str) -> Option<RowId> {
        self.by_key.get(key).map(|&slot| self.records[slot].id)
    }

    pub fn by_id(&self, id: RowId) -> Option<&Row> {
        self.by_id.get(&id).map(|&slot| &self.records[slot].row)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Row> {
        self.records.iter().map(|record| &record.row)
    }

    pub fn ids(&self) -> impl Iterator<Item = RowId> + '_ {
        self.records.iter().map(|record| record.id)
    }

    pub fn move_relative(&mut self, source: &str, target: &str, after: bool) -> bool {
        let (Some(&source), Some(&target)) = (self.by_key.get(source), self.by_key.get(target))
        else {
            return false;
        };
        let index = target + usize::from(after) - usize::from(source < target);
        if source == index {
            return false;
        }
        let record = self.records.remove(source);
        self.records.insert(index, record);
        for slot in source.min(index)..=source.max(index) {
            let record = &self.records[slot];
            self.by_key.insert(record.row.key.clone(), slot);
            self.by_id.insert(record.id, slot);
        }
        self.forest = self.forest().expect("reordering preserves ancestry");
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

impl TreeTopologySource for RawRows {
    fn topology_revision(&self) -> u64 {
        self.revision
    }

    fn occurrence_count(&self) -> Count {
        Count::Exact(self.len() as u64)
    }

    fn occurrence_at(&self, slot: u32) -> Read<TreeNodeMeta> {
        read(
            self.forest
                .as_ref()
                .and_then(|forest| forest.nodes.get(slot as usize))
                .copied(),
        )
    }

    fn root_count(&self) -> Count {
        Count::Exact(
            self.forest
                .as_ref()
                .map_or(0, |forest| forest.roots.len() as u64),
        )
    }

    fn root_at(&self, index: u64) -> Read<TreeNodeMeta> {
        read(self.forest.as_ref().and_then(|forest| {
            Some(forest.nodes[*forest.roots.get(usize::try_from(index).ok()?)?])
        }))
    }

    fn child_count(&self, parent: OccurrenceId) -> Count {
        Count::Exact(
            self.child_slots(parent)
                .map_or(0, |children| children.len() as u64),
        )
    }

    fn child_at(&self, parent: OccurrenceId, index: u64) -> Read<TreeNodeMeta> {
        read(self.child_slots(parent).and_then(|children| {
            let slot = *children.get(usize::try_from(index).ok()?)?;
            Some(self.forest.as_ref()?.nodes[slot])
        }))
    }

    fn node(&self, occurrence: OccurrenceId) -> Read<TreeNodeMeta> {
        read(
            self.by_id
                .get(&RowId(occurrence.0))
                .and_then(|&slot| Some(self.forest.as_ref()?.nodes[slot])),
        )
    }
}

impl RawRows {
    fn child_slots(&self, parent: OccurrenceId) -> Option<&[usize]> {
        Some(&self.forest.as_ref()?.children[*self.by_id.get(&RowId(parent.0))?])
    }
}

pub(crate) struct RowSource<'a> {
    pub raw: &'a RawRows,
    pub fields: &'a Fields,
    filters: &'a [Filter],
    facet_field: Option<FieldId>,
    export: bool,
}

impl<'a> RowSource<'a> {
    pub fn new(raw: &'a RawRows, fields: &'a Fields, filters: &'a [Filter]) -> Self {
        Self {
            raw,
            fields,
            filters,
            facet_field: None,
            export: false,
        }
    }

    /// Preserve distinct bits for signed zero in Fret's facet buckets.
    pub fn for_facets(mut self, field: FieldId) -> Self {
        self.facet_field = Some(field);
        self
    }

    pub fn for_export(mut self) -> Self {
        self.export = true;
        self
    }
}

impl RowSource<'_> {
    fn value(&self, row: RowId, field: FieldId) -> Option<&UiValue> {
        let row = self.raw.by_id(row)?;
        Some(
            self.fields
                .key(field)
                .and_then(|key| row.cell(key))
                .unwrap_or(&UiValue::Null),
        )
    }

    pub fn ui_value(&self, value: CellValue<'_>) -> UiValue {
        match value {
            CellValue::Null => UiValue::Null,
            CellValue::Bool(value) => UiValue::Bool(value),
            CellValue::Int(value) => UiValue::I64(value),
            CellValue::UInt(value) => UiValue::U64(value),
            CellValue::Float(value) => UiValue::F64(value),
            CellValue::Text(value) => value.into(),
            CellValue::Custom(NEGATIVE_ZERO) => UiValue::F64(-0.0),
            CellValue::Custom(id) => self.raw.opaque_values[id as usize].clone(),
            CellValue::Bytes(_) => unreachable!("Fret does not expose binary cells"),
        }
    }

    pub fn group_value(&self, value: &gridloom_core::GroupValue) -> GroupValue {
        let value = match value.as_cell_value() {
            CellValue::Custom(code) if code < GROUP_CUSTOM => UiValue::U64(code),
            CellValue::Custom(code) => {
                let payload = code & !GROUP_CUSTOM;
                if let Ok(texture) = u32::try_from(payload) {
                    self.raw.textures[&texture].clone()
                } else {
                    UiValue::F64(f64::from_bits(payload))
                }
            }
            value => self.ui_value(value),
        };
        GroupValue::of(&value)
    }
}

impl DataSource for RowSource<'_> {
    fn source_id(&self) -> SourceId {
        TABLE_SOURCE
    }

    fn revision(&self) -> u64 {
        self.raw.revision
    }

    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities::local_complete()
    }

    fn count(&self) -> Count {
        Count::Exact(self.raw.len() as u64)
    }

    fn row_at(&self, ordinal: u64) -> Read<RowId> {
        read(
            usize::try_from(ordinal)
                .ok()
                .and_then(|slot| self.raw.records.get(slot))
                .map(|record| record.id),
        )
    }

    fn record_version(&self, row: RowId) -> Read<RecordVersion> {
        read(
            self.raw
                .by_id
                .contains_key(&row)
                .then_some(RecordVersion(self.raw.revision)),
        )
    }

    fn cell(&self, row: RowId, field: FieldId) -> Read<CellValue<'_>> {
        read(self.value(row, field).map(|value| {
            if field.0 & GROUP_FIELD != 0 {
                group_cell(value)
            } else if self.export {
                scalar(value).unwrap_or(CellValue::Null)
            } else if self.facet_field == Some(field)
                && matches!(value, UiValue::F64(number) if number.to_bits() == (-0.0_f64).to_bits())
            {
                CellValue::Custom(NEGATIVE_ZERO)
            } else {
                scalar(value).unwrap_or_else(|| CellValue::Custom(self.raw.opaque_ids[value]))
            }
        }))
    }

    fn locate_row(&self, row: RowId) -> Option<u64> {
        self.raw.by_id.get(&row).map(|&slot| slot as u64)
    }

    fn topology(&self) -> Option<&dyn TreeTopologySource> {
        self.raw
            .forest
            .as_ref()
            .map(|_| self.raw as &dyn TreeTopologySource)
    }

    fn supports_custom_comparator(&self, id: u16, _field: FieldId) -> bool {
        id == FRET_COMPARATOR
    }

    fn compare_rows(
        &self,
        _id: u16,
        field: FieldId,
        left: RowId,
        right: RowId,
        spec: &SortKeySpec,
    ) -> Ordering {
        let sortable = |row| {
            Read::Value(
                self.value(row, field)
                    .and_then(scalar)
                    .unwrap_or(CellValue::Null),
            )
        };
        compare_read_cells(sortable(left), sortable(right), spec)
    }

    fn supports_custom_filter(&self, id: CustomFilterId, _field: Option<FieldId>) -> bool {
        usize::try_from(id.0).is_ok_and(|index| index < self.filters.len())
    }

    fn eval_custom_filter(
        &self,
        row: RowId,
        id: CustomFilterId,
        _field: Option<FieldId>,
    ) -> TriMatch {
        let Some(row) = self.raw.by_id(row) else {
            return TriMatch::Unknown;
        };
        match self.filters[id.0 as usize].host_matches(row) {
            true => TriMatch::True,
            false => TriMatch::False,
        }
    }
}

fn read<Value>(value: Option<Value>) -> Read<Value> {
    value.map_or(Read::Missing, Read::Value)
}

pub(crate) fn scalar(value: &UiValue) -> Option<CellValue<'_>> {
    Some(match value {
        UiValue::Null => CellValue::Null,
        UiValue::Bool(value) => CellValue::Bool(*value),
        UiValue::I64(value) => CellValue::Int(*value),
        UiValue::U64(value) => CellValue::UInt(*value),
        UiValue::F64(value) if value.is_finite() => CellValue::Float(*value),
        UiValue::Str(value) => CellValue::Text(value),
        _ => return None,
    })
}

/// Keeps Fret selector key types distinct where Gridloom would coalesce numeric groups.
fn group_cell(value: &UiValue) -> CellValue<'_> {
    match value {
        UiValue::U64(value) if *value < GROUP_CUSTOM => CellValue::Custom(*value),
        UiValue::F64(value) if (GROUP_CUSTOM as f64..u64::MAX as f64).contains(value) => {
            CellValue::Custom(GROUP_CUSTOM | value.to_bits())
        }
        UiValue::Texture(value) => CellValue::Custom(GROUP_CUSTOM | u64::from(value.0)),
        _ => scalar(value).unwrap_or(CellValue::Null),
    }
}
