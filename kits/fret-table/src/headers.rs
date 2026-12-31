use std::collections::HashMap;

use gridloom_core::{ColId, GridError, HeaderId, TopologyError};

use crate::{ColumnKey, ColumnPin, RowKey, Table, TableError, viewport::local_px};

/// A tree of header labels over the table's keyed leaf columns. Presentation order,
/// visibility, and pinning remain properties of the leaf columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnGroup {
    /// Identifier shared by all visible spans of this group.
    pub key: RowKey,
    /// Display text for each span.
    pub label: RowKey,
    /// Nested groups and keyed leaves under this label.
    pub children: Vec<ColumnGroupChild>,
}

/// One entry in a column group's header tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnGroupChild {
    /// Reference to a column in the table schema.
    Leaf(ColumnKey),
    /// Nested header with its own children.
    Group(ColumnGroup),
}

/// Content occupying one logical header span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderKind {
    /// Label spanning a run of grouped columns.
    Group {
        /// Identity of the source group.
        key: RowKey,
        /// Text supplied by the group definition.
        label: RowKey,
    },
    /// Header for one data column.
    Leaf(ColumnKey),
    /// A logical slot already covered by a leaf's row span. Skip it when painting.
    Placeholder(ColumnKey),
}

/// One span in a header row. Its logical span includes virtualized leaves, while
/// its geometry is expressed in viewport-local logical pixels. Clip to the pin region.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderCell {
    /// Label, leaf, or covered slot represented by this span.
    pub kind: HeaderKind,
    /// Pane to which this span must be clipped.
    pub pin: ColumnPin,
    /// Zero-based index of the first covered visible column.
    pub first_column: usize,
    /// Number of logical columns covered, including offscreen leaves.
    pub col_span: usize,
    /// Number of header levels covered.
    pub row_span: usize,
    /// Left edge relative to the body viewport.
    pub x: f64,
    /// Unclipped horizontal extent in logical pixels.
    pub width: f64,
    /// Whether the span intersects its visible pane.
    pub visible: bool,
}

/// One level of the projected column header tree.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderRow {
    /// Zero-based level measured from the top.
    pub depth: usize,
    /// Resident spans in logical pane order.
    pub cells: Vec<HeaderCell>,
}

impl Table {
    /// Sets the header tree atomically. Columns outside the tree are top-level leaves.
    pub fn set_column_groups(&mut self, groups: Vec<ColumnGroup>) -> Result<(), TableError> {
        let mut labels = Vec::new();
        let mut ids = HashMap::new();
        let mut encode = |key: &ColumnKey| {
            self.column(key)
                .and_then(|_| self.fields.id(key))
                .map(|field| ColId(field.0))
                .ok_or_else(|| TableError::UnknownGroupLeaf(key.clone()))
        };
        let encoded = groups
            .iter()
            .map(|group| encode_group(group, &mut labels, &mut ids, &mut encode))
            .collect::<Result<_, _>>()?;
        match self.engine.set_header_groups(encoded) {
            Ok(()) => (),
            Err(GridError::Topology(TopologyError::DuplicateHeaderGroup(id))) => {
                return Err(TableError::DuplicateColumnGroup(
                    labels[id.0 as usize].0.clone(),
                ));
            }
            Err(GridError::Topology(TopologyError::RepeatedGroupLeaf(id))) => {
                return Err(TableError::RepeatedGroupLeaf(self.column_key(id).clone()));
            }
            Err(GridError::Topology(TopologyError::InvalidColumnSize(id))) => {
                return Err(TableError::InvalidColumnSize(self.column_key(id).clone()));
            }
            Err(error) => panic!("invalid local header schema: {error}"),
        }
        self.header_labels = labels;
        self.geometry_changed(true);
        Ok(())
    }

    pub(crate) fn update_headers(&self, rows: &mut Vec<HeaderRow>) {
        let depth_count = self.engine.compiled_headers().rows.len();
        rows.truncate(depth_count);
        rows.reserve_exact(depth_count - rows.len());
        let mut cells = self.logical_headers.iter().peekable();
        for depth in 0..depth_count {
            if depth == rows.len() {
                rows.push(HeaderRow {
                    depth,
                    cells: Vec::new(),
                });
            }
            let row = &mut rows[depth].cells;
            row.clear();
            row.extend(
                std::iter::from_fn(|| cells.next_if(|cell| usize::from(cell.depth) == depth)).map(
                    |cell| HeaderCell {
                        kind: self.header_kind(cell.kind),
                        pin: cell.pin.into(),
                        first_column: cell.col_start as usize,
                        col_span: (cell.col_end - cell.col_start) as usize,
                        row_span: usize::from(cell.row_span),
                        x: local_px(cell.local_x0),
                        width: local_px(cell.local_x1 - cell.local_x0),
                        visible: cell.visible,
                    },
                ),
            );
            if self.direction.is_rtl() {
                // Fret indexes headers in display order, while their x positions mirror in RTL.
                let start = row.partition_point(|cell| cell.pin == ColumnPin::Left);
                let end = row.partition_point(|cell| cell.pin != ColumnPin::Right);
                row[start..end].reverse();
            }
        }
    }

    fn header_kind(&self, kind: gridloom_core::HeaderKind) -> HeaderKind {
        match kind {
            gridloom_core::HeaderKind::Group(id) => {
                let (key, label) = &self.header_labels[id.0 as usize];
                HeaderKind::Group {
                    key: key.clone(),
                    label: label.clone(),
                }
            }
            gridloom_core::HeaderKind::Leaf(id) => HeaderKind::Leaf(self.column_key(id).clone()),
            gridloom_core::HeaderKind::Placeholder(id) => {
                HeaderKind::Placeholder(self.column_key(id).clone())
            }
        }
    }

    fn column_key(&self, id: ColId) -> &ColumnKey {
        self.fields
            .key(gridloom_core::FieldId(id.0))
            .expect("registered column field")
    }
}

fn encode_group<'a>(
    group: &'a ColumnGroup,
    labels: &mut Vec<(RowKey, RowKey)>,
    ids: &mut HashMap<&'a str, HeaderId>,
    leaf_id: &mut impl FnMut(&ColumnKey) -> Result<ColId, TableError>,
) -> Result<gridloom_core::ColumnGroup, TableError> {
    let id = *ids.entry(group.key.as_str()).or_insert_with(|| {
        let id = HeaderId(labels.len() as u32);
        labels.push((group.key.clone(), group.label.clone()));
        id
    });
    let mut children = Vec::with_capacity(group.children.len());
    for child in &group.children {
        children.push(match child {
            ColumnGroupChild::Leaf(key) => gridloom_core::ColumnGroupChild::Leaf(leaf_id(key)?),
            ColumnGroupChild::Group(child) => {
                gridloom_core::ColumnGroupChild::Group(encode_group(child, labels, ids, leaf_id)?)
            }
        });
    }
    Ok(gridloom_core::ColumnGroup { id, children })
}
