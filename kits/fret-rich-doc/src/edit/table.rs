use super::*;

/// Checked operations on a rectangular grid. Indices are zero-based.
#[derive(Debug, Clone)]
pub enum TableMutation {
    /// Add one row without reassigning the existing cells.
    InsertRow {
        /// Gap in the table's child list.
        index: usize,
        /// One cell per column in column order.
        cells: Vec<Block>,
    },
    /// Remove a row, retaining at least one row.
    DeleteRow {
        /// Row to remove.
        index: usize,
    },
    /// Insert a column in all rows.
    InsertColumn {
        /// Gap in the column list.
        index: usize,
        /// Column key.
        column: String,
        /// One cell per row in row order.
        cells: Vec<Block>,
    },
    /// Remove a column, retaining at least one column.
    DeleteColumn {
        /// Column to remove.
        index: usize,
    },
    /// Replace all row and cell identities in the grid.
    ReplaceGrid(Box<Block>),
}

impl Candidate {
    fn insert_grid_child(&mut self, parent: ParentId, index: usize, block: Block) -> Result<()> {
        let node = self.create(block, None)?;
        let id = node.id;
        self.insert_node(parent, index, node)?;
        self.mapping.push(StepMap::InsertSubtree(id, parent, index));
        Ok(())
    }
    fn remove_grid_child(&mut self, parent: ParentId, index: usize) -> Result<()> {
        let id = self.state.child(parent, index).ok_or(InvalidBoundary)?;
        let (_, _, ids) = self.take(id, true)?;
        self.mapping.push(StepMap::DeleteSubtree(
            id,
            ids.into(),
            self.gap(parent, index)?,
        ));
        Ok(())
    }
    fn set_columns(&mut self, id: RichBlockId, columns: Vec<String>) -> Result<()> {
        let mut table = self.state.block_by_id(id)?.clone();
        table.kind = Arc::new(BlockKind::Table { columns });
        self.change(table)
    }
    pub(super) fn table_mutation(
        &mut self,
        id: RichBlockId,
        mutation: TableMutation,
    ) -> Result<()> {
        let owner = ParentId::Block(id);
        let table = self.state.block_by_id(id)?;
        let BlockKind::Table { columns } = table.kind.as_ref() else {
            return Err(Schema);
        };
        let height = table.child_count();
        let width = columns.len();
        let depth = self.state.depth(owner)?;
        let validate_cells = |cells: &[Block], expected| -> Result<()> {
            if cells.len() != expected {
                return Err(Schema);
            }
            for cell in cells {
                if cell.kind != BlockKind::TableCell {
                    return Err(Schema);
                }
                cell.validate(
                    depth.checked_add(2).ok_or(CapacityExhausted)?,
                    self.state.schema.max_depth,
                )?;
            }
            Ok(())
        };
        match mutation {
            TableMutation::InsertRow { index, cells } => {
                if index > height {
                    return Err(InvalidBoundary);
                }
                validate_cells(&cells, width)?;
                self.insert_grid_child(
                    owner,
                    index,
                    Block::new(BlockKind::TableRow, "").with_children(cells),
                )?;
            }
            TableMutation::DeleteRow { index } => {
                if height == 1 {
                    return Err(Schema);
                }
                self.remove_grid_child(owner, index)?;
            }
            TableMutation::InsertColumn {
                index,
                column,
                cells,
            } => {
                if index > width {
                    return Err(InvalidBoundary);
                }
                validate_cells(&cells, height)?;
                let mut updated = columns.clone();
                updated.insert(index, column);
                for (i, cell) in cells.into_iter().enumerate() {
                    let row = self.state.child(owner, i).ok_or(Schema)?;
                    self.insert_grid_child(ParentId::Block(row), index, cell)?;
                }
                self.set_columns(id, updated)?;
            }
            TableMutation::DeleteColumn { index } => {
                if width == 1 {
                    return Err(Schema);
                }
                if index >= width {
                    return Err(InvalidBoundary);
                }
                let mut updated = columns.clone();
                updated.remove(index);
                for i in 0..height {
                    let row = self.state.child(owner, i).ok_or(Schema)?;
                    self.remove_grid_child(ParentId::Block(row), index)?;
                }
                self.set_columns(id, updated)?;
            }
            TableMutation::ReplaceGrid(block) => {
                if !matches!(block.kind, BlockKind::Table { .. }) {
                    return Err(Schema);
                }
                block.validate(depth, self.state.schema.max_depth)?;
                // Capture detached rows separately. The surviving table must never
                // be marked as a deleted subtree or mirrored as an insertion.
                let old = self.state.list(owner)?;
                let mut ids = vec![];
                self.state.detach(old, true, &mut ids);
                self.touched.extend_from_slice(&ids);
                let node = self.create(*block, Some(id))?;
                self.state.update((*node).clone())?;
                let fallback = self.gap(owner, 0)?;
                // Detach walks in preorder, one row followed by exactly width cells.
                for row in ids.chunks_exact(width + 1) {
                    self.mapping
                        .push(StepMap::DeleteSubtree(row[0], row.into(), fallback));
                }
                for index in 0..node.child_count() {
                    let row = self.state.child(owner, index).ok_or(Schema)?;
                    self.mapping.push(StepMap::InsertSubtree(row, owner, index));
                }
            }
        }
        Ok(())
    }
}
