use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use fret_core::{
    NodeId, TreeError, UiTree,
    layout::{AlignItems, Direction, EdgeInsets, Length, Position},
    runtime::AxisSizing,
    semantics::{SemanticsActions, SemanticsRole, SortDirection as SemanticSortDirection},
    text::TextVerticalAlign,
};

use super::{MountedTable, reorder_slots};
use crate::{ColumnKey, ColumnPin, SortDirection, TableWindow, VisibleColumn, columns::center_x};

const RESIZE_DIVIDER_KEY: &str = "data_table_resize";

impl MountedTable {
    /// Reapplies positioned header parts after authored styles have been projected.
    /// Use the window that configured the current headers through `reconcile_nodes`.
    pub fn sync_header_layout(
        &self,
        tree: &mut UiTree,
        window: &TableWindow,
    ) -> Result<(), TreeError> {
        for (&column, key) in &self.header_targets {
            let Some(header) = tree.parent(column).and_then(|clip| tree.parent(clip)) else {
                continue;
            };
            let Some((clip, divider)) = header_divider(tree, header, column) else {
                continue;
            };
            let Some(geometry) = window.columns.iter().find(|geometry| &geometry.key == key) else {
                continue;
            };
            let mut geometry = geometry.clone();
            geometry.x = column_x(window, &geometry, self.table.direction);
            position_header(
                tree,
                window.column_clip(geometry.pin),
                &geometry,
                clip,
                column,
                divider,
                resize_from_left(geometry.pin, self.table.direction),
            )?;
        }
        Ok(())
    }

    pub(super) fn publish_header_semantics(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        window_columns: &[VisibleColumn],
    ) -> Result<usize, TreeError> {
        let Some(root) = self.semantic_root else {
            return Ok(0);
        };
        let mut columns = Vec::new();
        let header = tree.children(root).iter().copied().find(|&node| {
            if node == self.root || !has_role(tree, node, SemanticsRole::Row) {
                return false;
            }
            collect_column_headers(tree, node, &mut columns);
            !columns.is_empty()
        });
        self.header_keys
            .retain(|node, _| tree.kind(*node).is_some());
        let count = window.row_count + usize::from(header.is_some());
        let keyed = header.is_some_and(|header| {
            columns.iter().any(|&column| {
                header_divider(tree, header, column).is_some()
                    || self
                        .header_keys
                        .get(&column)
                        .map(ColumnKey::as_str)
                        .or_else(|| tree.key(column))
                        .is_some_and(|key| self.table.columns.get(key).is_some())
            })
        });
        let column_count = if keyed {
            window.column_count
        } else {
            window.column_count.max(columns.len())
        };
        let mut sem = tree.authored_semantics(root).cloned().unwrap_or_default();
        sem.size_of_set = Some(count);
        tree.node_mut(root)?.set_semantics(Some(sem))?;
        let previous_targets = std::mem::take(&mut self.header_targets);
        self.hidden_headers
            .extend(self.previous_hidden_headers.drain());
        std::mem::swap(&mut self.previous_hidden_headers, &mut self.hidden_headers);
        self.resize_targets.clear();
        let Some(header) = header else {
            self.restore_header_height(tree)?;
            for node in previous_targets.into_keys() {
                clear_header_activation(tree, node);
            }
            for node in self.previous_hidden_headers.drain() {
                tree.set_control_hidden(node, false);
            }
            return Ok(0);
        };
        let mut sem = tree.authored_semantics(header).cloned().unwrap_or_default();
        sem.position_in_set = Some(1);
        sem.size_of_set = Some(column_count);
        tree.node_mut(header)?.set_semantics(Some(sem))?;
        let mut ranks = HashMap::new();
        let visible: HashMap<_, _> = window_columns
            .iter()
            .filter(|column| column.visible)
            .map(|column| (column.key.as_str(), column))
            .collect();
        let mut clip_height: f32 = 0.0;
        for (index, column) in columns.into_iter().enumerate() {
            let key = self
                .header_keys
                .get(&column)
                .map(ColumnKey::as_str)
                .or_else(|| tree.key(column))
                .and_then(|key| self.table.column(key))
                .map(|definition| definition.key.clone());
            let rank = if keyed {
                key.as_ref()
                    .and_then(|key| self.table.column_view().rank(key))
            } else {
                Some(index)
            };
            let mut sem = tree.authored_semantics(column).cloned().unwrap_or_default();
            if let Some((clip, divider)) = header_divider(tree, header, column) {
                if let Some(style) = tree.style(clip)
                    && let Some(
                        AxisSizing::Fixed(Length::Px(height))
                        | AxisSizing::Length(Length::Px(height)),
                    ) = style.h
                {
                    clip_height = clip_height.max(height);
                }
                let geometry = key.as_ref().and_then(|key| visible.get(key.as_str()));
                tree.set_control_hidden(clip, geometry.is_none());
                if let Some(geometry) = geometry {
                    position_header(
                        tree,
                        window.column_clip(geometry.pin),
                        geometry,
                        clip,
                        column,
                        divider,
                        resize_from_left(geometry.pin, self.table.direction),
                    )?;
                    self.header_targets.insert(column, geometry.key.clone());
                    if self
                        .table
                        .column(&geometry.key)
                        .is_some_and(|def| def.min_size < def.max_size)
                    {
                        self.resize_targets.insert(divider, geometry.key.clone());
                    }
                    tree.set_control_hidden(divider, !self.resize_targets.contains_key(&divider));
                } else {
                    self.hidden_headers.insert(clip);
                }
                let interactive = geometry.is_some();
                sem.actions.set(SemanticsActions::ACTIVATE, interactive);
                tree.set_control_activation(column, interactive);
                tree.set_control_hit_target(column, interactive);
                tree.set_control_focus_mode(
                    column,
                    interactive.then_some(fret_core::FocusMode::All),
                );
            } else if keyed && rank.is_none() {
                tree.set_control_hidden(column, true);
                self.hidden_headers.insert(column);
            }
            if keyed {
                let sort = key
                    .as_ref()
                    .and_then(|key| self.table.sort.iter().find(|sort| sort.column == *key));
                if sort.is_some()
                    || sem
                        .properties
                        .as_ref()
                        .is_some_and(|props| props.sort_direction.is_some())
                {
                    sem.properties_mut().sort_direction = sort.map(|sort| match sort.direction {
                        SortDirection::Ascending => SemanticSortDirection::Ascending,
                        SortDirection::Descending => SemanticSortDirection::Descending,
                    });
                }
            }
            sem.position_in_set = rank.map(|rank| rank + 1);
            tree.node_mut(column)?.set_semantics(Some(sem))?;
            ranks.insert(column, rank.unwrap_or(usize::MAX));
        }
        self.fit_header_to_positioned_clips(tree, header, clip_height)?;
        for node in previous_targets.into_keys() {
            if !self.header_targets.contains_key(&node) {
                clear_header_activation(tree, node);
            }
        }
        for node in revealed_headers(&self.previous_hidden_headers, &self.hidden_headers) {
            tree.set_control_hidden(node, false);
        }
        self.previous_hidden_headers.clear();
        if keyed {
            order_header_columns(tree, header, &ranks)?;
        }
        if root != self.root {
            reorder_slots(tree, root, vec![header, self.root])?;
        } else {
            let parts = std::iter::once(header)
                .chain(self.bands.iter().flatten().copied())
                .collect();
            reorder_slots(tree, root, parts)?;
        }
        Ok(1)
    }

    fn fit_header_to_positioned_clips(
        &mut self,
        tree: &mut UiTree,
        header: NodeId,
        clip_height: f32,
    ) -> Result<(), TreeError> {
        if clip_height <= 0.0
            || self
                .header_height
                .is_some_and(|(node, _, _)| node != header)
        {
            self.restore_header_height(tree)?;
        }
        if clip_height <= 0.0 {
            return Ok(());
        }
        let style = tree.style(header).ok_or(TreeError::MissingNode)?;
        let authored = self
            .header_height
            .filter(|&(_, _, applied)| style.h == Some(applied))
            .map_or(style.h, |(_, authored, _)| authored);
        if !matches!(authored, None | Some(AxisSizing::Auto | AxisSizing::Fit))
            || style.height != Length::Auto
        {
            self.header_height = None;
            return Ok(());
        }
        // Absolute clips contribute no intrinsic height to the header row.
        let applied = AxisSizing::BoundedFit {
            min: Length::Px(clip_height),
            max: None,
        };
        if style.h != Some(applied) {
            tree.node_mut(header)?
                .set_style(style.with(|style| style.h = Some(applied)))?;
        }
        self.header_height = Some((header, authored, applied));
        Ok(())
    }

    pub(super) fn restore_header_height(&mut self, tree: &mut UiTree) -> Result<(), TreeError> {
        if let Some((header, authored, applied)) = self.header_height.take()
            && let Some(style) = tree.style(header)
            && style.h == Some(applied)
        {
            tree.node_mut(header)?
                .set_style(style.with(|style| style.h = authored))?;
        }
        Ok(())
    }

    pub(super) fn sort_header(&mut self, column: &ColumnKey, shift: bool) -> bool {
        self.table.toggle_sort_column(column, shift)
    }
}

fn revealed_headers<'a>(
    previous: &'a HashSet<NodeId>,
    hidden: &'a HashSet<NodeId>,
) -> impl Iterator<Item = NodeId> + 'a {
    previous.difference(hidden).copied()
}

#[cfg(test)]
#[test]
fn wide_header_diff_reports_only_revealed_nodes() {
    use fret_core::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let mut previous = HashSet::new();
    let mut current = HashSet::new();
    for _ in 0..2048 {
        let header = tree.spawn(NodeKind::Box, NodeStyle::default());
        previous.insert(header);
        current.insert(header);
    }
    assert_eq!(revealed_headers(&previous, &current).count(), 0);
    let revealed = tree.spawn(NodeKind::Box, NodeStyle::default());
    previous.insert(revealed);
    assert_eq!(
        revealed_headers(&previous, &current).collect::<Vec<_>>(),
        [revealed]
    );
}

pub(super) fn has_role(tree: &UiTree, node: NodeId, role: SemanticsRole) -> bool {
    tree.authored_semantics(node)
        .is_some_and(|sem| sem.role == role)
}

fn collect_column_headers(tree: &UiTree, row: NodeId, columns: &mut Vec<NodeId>) {
    let mut pending: Vec<_> = tree.children(row).iter().copied().rev().collect();
    while let Some(node) = pending.pop() {
        match tree
            .authored_semantics(node)
            .map_or(SemanticsRole::Auto, |sem| sem.role)
        {
            SemanticsRole::ColumnHeader => columns.push(node),
            SemanticsRole::Box | SemanticsRole::Auto => {
                pending.extend(tree.children(node).iter().copied().rev())
            }
            _ => {}
        }
    }
}

fn header_divider(tree: &UiTree, header: NodeId, column: NodeId) -> Option<(NodeId, NodeId)> {
    let clip = tree.parent(column)?;
    if tree.parent(clip) != Some(header) || !tree.node_clips_children(clip) {
        return None;
    }
    tree.children(clip)
        .iter()
        .copied()
        .find(|&node| tree.key(node) == Some(RESIZE_DIVIDER_KEY))
        .map(|divider| (clip, divider))
}

pub(super) fn column_x(window: &TableWindow, column: &VisibleColumn, direction: Direction) -> f64 {
    if column.pin == ColumnPin::None && window.direction != direction {
        center_x(&window.center_clip, Direction::Rtl, column.x, column.width)
    } else {
        column.x
    }
}

pub(super) fn resize_from_left(pin: ColumnPin, direction: Direction) -> bool {
    pin == ColumnPin::Right || (pin == ColumnPin::None && direction.is_rtl())
}

fn position_header(
    tree: &mut UiTree,
    region: Range<f64>,
    geometry: &VisibleColumn,
    clip: NodeId,
    column: NodeId,
    divider: NodeId,
    from_left: bool,
) -> Result<(), TreeError> {
    let start = geometry.x.max(region.start);
    let end = (geometry.x + geometry.width).min(region.end);
    let edge = if from_left {
        geometry.x
    } else {
        geometry.x + geometry.width - 8.0_f64.min(geometry.width)
    };
    let clip_align = tree.style(clip).map(|style| style.align_items);
    position_inline(tree, clip, start, (end - start).max(0.0), false)?;
    position_inline(tree, column, geometry.x - start, geometry.width, true)?;
    if let Some(vertical) = clip_align.and_then(|align| match align {
        AlignItems::CENTER => Some(TextVerticalAlign::Center),
        AlignItems::END => Some(TextVerticalAlign::Bottom),
        AlignItems::START => Some(TextVerticalAlign::Top),
        _ => None,
    }) {
        tree.set_text_vertical_align(column, Some(vertical));
    }
    position_inline(
        tree,
        divider,
        edge - start,
        8.0_f64.min(geometry.width),
        false,
    )
}

pub(super) fn clear_header_activation(tree: &mut UiTree, node: NodeId) {
    tree.set_control_activation(node, false);
    tree.set_control_hit_target(node, false);
    tree.set_control_focus_mode(node, None);
    if let Some(mut sem) = tree.authored_semantics(node).cloned() {
        sem.actions.remove(SemanticsActions::ACTIVATE);
        tree.node_mut(node)
            .and_then(|mut node| node.set_semantics(Some(sem)))
            .unwrap_or_default();
    }
}

fn order_header_columns(
    tree: &mut UiTree,
    node: NodeId,
    ranks: &HashMap<NodeId, usize>,
) -> Result<Option<usize>, TreeError> {
    if let Some(&rank) = ranks.get(&node) {
        return Ok(Some(rank));
    }
    let mut children = Vec::new();
    for child in tree.children(node).to_vec() {
        if let Some(rank) = order_header_columns(tree, child, ranks)? {
            children.push((rank, child));
        }
    }
    children.sort_by_key(|(rank, _)| *rank);
    if children.len() > 1 {
        reorder_slots(
            tree,
            node,
            children.iter().map(|(_, child)| *child).collect(),
        )?;
    }
    Ok(children.first().map(|(rank, _)| *rank))
}

fn position_inline(
    tree: &mut UiTree,
    node: NodeId,
    x: f64,
    width: f64,
    fill_height: bool,
) -> Result<(), TreeError> {
    let left = Length::Px(x as f32);
    let width = Length::Px(width as f32);
    let style = tree.style(node).ok_or(TreeError::MissingNode)?;
    let stretch = fill_height && style.height == Length::Auto && style.h.is_none();
    let inset = EdgeInsets {
        left: Some(left),
        top: Length::Px(0.0),
        bottom: if stretch {
            Length::Px(0.0)
        } else {
            Length::Auto
        },
        ..Default::default()
    };
    let w = style.w.map(|_| AxisSizing::Fixed(width));
    if (style.position, style.width, style.w, style.inset) != (Position::Absolute, width, w, inset)
    {
        tree.node_mut(node)?.set_style(style.with(|style| {
            style.position = Position::Absolute;
            style.width = width;
            style.w = w;
            style.inset = inset;
        }))?;
    }
    Ok(())
}
