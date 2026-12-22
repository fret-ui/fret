use fret_core::{
    NodeEligibility, NodeId, UiTree,
    semantics::{SemanticsFlags, SemanticsNode, SemanticsProjection, SemanticsRole as Role},
};

use super::OracleFinding;

fn is_table(role: Role) -> bool {
    matches!(role, Role::Table | Role::Grid)
}

fn exposed(semantics: &SemanticsNode) -> bool {
    NodeEligibility::projects_semantics(semantics.flags)
        && !semantics
            .flags
            .intersects(SemanticsFlags::SECRET | SemanticsFlags::AGENT_HIDDEN)
}

fn managed(semantics: &SemanticsNode) -> bool {
    semantics.tree_grid
        || semantics.size_of_set.is_some()
        || semantics
            .properties
            .as_ref()
            .is_some_and(|props| props.column_count.is_some())
        || !semantics.owns.is_empty()
}

#[derive(Default)]
struct Columns {
    headers: usize,
    cells: usize,
}

/// Checks header and row column counts in an exposed, static Table or Grid.
/// Logical column spans count toward row width. Managed windows, semantic
/// reparenting, and row spans need placement data beyond the resident tree.
pub fn inspect_static_table_column_alignment(tree: &UiTree, root: NodeId) -> Vec<OracleFinding> {
    let mut projection = tree.semantics_projection();
    let mut findings = Vec::new();
    for table in tree
        .node_ids()
        .filter(|&node| node == root || tree.interaction_root(node) == root)
    {
        if projection.node(table).is_some_and(|semantics| {
            is_table(semantics.role) && exposed(&semantics) && !managed(&semantics)
        }) && let Some((expected, rows)) = table_columns(tree, &mut projection, table)
        {
            findings.extend(rows.into_iter().filter(|&(_, actual)| actual != expected).map(|(row, actual)| {
                OracleFinding::accessibility_failure(
                    "static_table_column_alignment",
                    &format!("semantic header exposes {expected} columns, but this data row exposes {actual}. Give each data row the same logical columns as the header"),
                    tree,
                    Some(row),
                )
            }));
        }
    }
    findings
}

fn table_columns(
    tree: &UiTree,
    projection: &mut SemanticsProjection<'_>,
    table: NodeId,
) -> Option<(usize, Vec<(NodeId, usize)>)> {
    let mut rows: Vec<(NodeId, Columns)> = Vec::new();
    let mut loose_headers = Columns::default();
    let mut pending = Vec::from([(table, None)]);
    while let Some((node, mut row)) = pending.pop() {
        if node != table && tree.layers().is_layer_root(node) {
            continue;
        }
        if node != table
            && let Some(semantics) = projection.node(node)
        {
            if !exposed(&semantics) || is_table(semantics.role) {
                continue;
            }
            let is_column = matches!(
                semantics.role,
                Role::ColumnHeader | Role::Cell | Role::GridCell
            );
            if !semantics.owns.is_empty()
                || (is_column || semantics.role == Role::Row)
                    && (managed(&semantics) || semantics.row_span.is_some_and(|span| span > 1))
            {
                return None;
            }
            match semantics.role {
                Role::Row => {
                    row = Some(rows.len());
                    rows.push((node, Columns::default()));
                }
                Role::ColumnHeader | Role::Cell | Role::GridCell => {
                    let span = semantics.col_span.unwrap_or(1).max(1);
                    if semantics.role == Role::ColumnHeader {
                        let columns = row.map_or(&mut loose_headers, |i| &mut rows[i].1);
                        columns.headers = columns.headers.saturating_add(span);
                    } else if let Some(index) = row {
                        let columns = &mut rows[index].1;
                        columns.cells = columns.cells.saturating_add(span);
                    }
                    continue;
                }
                _ => {}
            }
        }
        pending.extend(tree.children(node).iter().rev().map(|&child| (child, row)));
    }

    let mut headers = std::iter::once(loose_headers.headers)
        .chain(
            rows.iter()
                .filter(|(_, count)| count.cells == 0)
                .map(|(_, count)| count.headers),
        )
        .filter(|&count| count > 0);
    let expected = headers.next()?;
    if headers.any(|count| count != expected) {
        return None;
    }
    Some((
        expected,
        rows.into_iter()
            .filter(|(_, count)| count.headers == 0)
            .map(|(row, count)| (row, count.cells))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use fret_core::{NodeKind, NodeStyle};
    use std::sync::Arc;

    use super::*;

    fn add(tree: &mut UiTree, parent: Option<NodeId>, role: Role) -> NodeId {
        let node = if let Some(parent) = parent {
            tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
                .unwrap()
        } else {
            tree.spawn(NodeKind::Box, NodeStyle::default())
        };
        set(tree, node, SemanticsNode::new(role));
        node
    }

    fn set(tree: &mut UiTree, node: NodeId, semantics: SemanticsNode) {
        tree.node_mut(node)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
    }

    #[test]
    fn grid_counts_spans_and_ignores_hidden_cells_and_nested_grid_columns() {
        let mut tree = UiTree::new();
        let grid = add(&mut tree, None, Role::Grid);
        let header = add(&mut tree, Some(grid), Role::Row);
        add(&mut tree, Some(header), Role::ColumnHeader);
        add(&mut tree, Some(header), Role::ColumnHeader);
        let row = add(&mut tree, Some(grid), Role::Row);
        let group = add(&mut tree, Some(row), Role::Group);
        let cell = add(&mut tree, Some(group), Role::GridCell);
        set(
            &mut tree,
            cell,
            SemanticsNode::new(Role::GridCell).with(|sem| sem.col_span = Some(2)),
        );
        let hidden = add(&mut tree, Some(row), Role::GridCell);
        tree.set_aria_hidden(hidden, true);
        let inner = add(&mut tree, Some(group), Role::Grid);
        let inner_header = add(&mut tree, Some(inner), Role::Row);
        add(&mut tree, Some(inner_header), Role::ColumnHeader);
        let inner_row = add(&mut tree, Some(inner), Role::Row);
        add(&mut tree, Some(inner_row), Role::GridCell);
        assert!(inspect_static_table_column_alignment(&tree, grid).is_empty());
        tree.set_aria_hidden(hidden, false);
        let findings = inspect_static_table_column_alignment(&tree, grid);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].node_id, Some(row));
        assert!(findings[0].message.contains("row exposes 3"));
    }

    #[test]
    fn managed_columns_and_cross_row_spans_are_outside_static_coverage() {
        let mut tree = UiTree::new();
        let table = add(&mut tree, None, Role::Table);
        let header = add(&mut tree, Some(table), Role::Row);
        add(&mut tree, Some(header), Role::ColumnHeader);
        add(&mut tree, Some(header), Role::ColumnHeader);
        let row = add(&mut tree, Some(table), Role::Row);
        let cell = add(&mut tree, Some(row), Role::Cell);
        assert_eq!(inspect_static_table_column_alignment(&tree, table).len(), 1);

        set(
            &mut tree,
            table,
            SemanticsNode::new(Role::Table).with(|sem| {
                let mut properties = fret_core::semantics::SemanticsProperties::default();
                properties.column_count = Some(20);
                sem.properties = Some(Arc::new(properties));
            }),
        );
        assert!(inspect_static_table_column_alignment(&tree, table).is_empty());
        set(&mut tree, table, SemanticsNode::new(Role::Table));
        set(
            &mut tree,
            cell,
            SemanticsNode::new(Role::Cell).with(|sem| sem.row_span = Some(2)),
        );
        assert!(inspect_static_table_column_alignment(&tree, table).is_empty());
    }
}
