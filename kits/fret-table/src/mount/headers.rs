use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use fret_core::{
    NodeId, TreeError, UiTree,
    layout::{AlignItems, Direction, EdgeInsets, Length, Position, ViewportMetrics},
    runtime::AxisSizing,
    semantics::{
        SemanticsActions, SemanticsFlags, SemanticsRole, SortDirection as SemanticSortDirection,
    },
    text::TextVerticalAlign,
};

use super::{MountedTable, reorder_slots};
use crate::{ColumnKey, ColumnPin, SortDirection, TableWindow, VisibleColumn, columns::center_x};

const RESIZE_DIVIDER_KEY: &str = "data_table_resize";
const DEFAULT_RESIZE_DIVIDER_WIDTH: f64 = 12.0;

#[derive(Debug)]
struct ManagedSort {
    authored: Option<SemanticSortDirection>,
    applied: Option<SemanticSortDirection>,
}

impl ManagedSort {
    fn restore(self, tree: &mut UiTree, node: NodeId) -> Result<(), TreeError> {
        if tree.kind(node).is_none() {
            return Ok(());
        }
        tree.node_mut(node)?.edit_semantics(|slot| {
            let Some(sem) = slot.as_mut() else {
                return false;
            };
            if sem.properties.as_ref().and_then(|p| p.sort_direction) == self.applied {
                sem.properties_mut().sort_direction = self.authored;
                true
            } else {
                false
            }
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct DividerWidth {
    authored: Option<Length>,
    authored_px: f64,
    applied_px: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeaderCacheKey {
    semantic_root: NodeId,
    table_id: u64,
    column_revision: u64,
    sort_revision: u64,
    row_count: usize,
    column_count: usize,
    header_revision: u64,
    direction: Direction,
    scroll_x_bits: u64,
    viewport_w_bits: u64,
    center_start_bits: u64,
    center_end_bits: u64,
    window_columns_len: usize,
    header_groups_len: usize,
    bands: [Option<NodeId>; 3],
}

#[derive(Debug, Default)]
pub(super) struct HeaderScratch {
    offsets: HashMap<NodeId, [NodeId; 3]>,
    divider_widths: HashMap<NodeId, DividerWidth>,
    managed_sort: HashMap<NodeId, ManagedSort>,
    rows: Vec<NodeId>,
    labels: Vec<(usize, usize, NodeId)>,
    paths: Vec<(usize, Arc<[NodeId]>)>,
    resident: Vec<usize>,
    unkeyed: HashMap<NodeId, ColumnKey>,
    columns: Vec<NodeId>,
    pending: Vec<NodeId>,
    row_stack: Vec<NodeId>,
    row_parents: Vec<NodeId>,
    previous: HashMap<NodeId, ColumnKey>,
    ranks: HashMap<NodeId, usize>,
    visible: HashMap<usize, usize>,
    ranked: Vec<(usize, usize, NodeId)>,
    cached_key: Option<HeaderCacheKey>,
    cached_projected_rows: usize,
    cached_resident: Vec<usize>,
    cached_root_children_len: usize,
    cached_header_children_lens: Vec<(NodeId, usize)>,
    cached_header_state: Vec<(NodeId, SemanticsFlags, Option<NodeId>)>,
}

fn release_offsets(tree: &mut UiTree, [clip, column, divider]: [NodeId; 3]) {
    for node in [clip, column, divider] {
        tree.set_virtual_offset(node, [0.0; 2]);
    }
}

impl HeaderScratch {
    pub(super) fn targets(&self, index: usize) -> Option<&Arc<[NodeId]>> {
        self.paths
            .binary_search_by_key(&index, |p| p.0)
            .ok()
            .map(|i| &self.paths[i].1)
    }

    fn share_paths(&mut self) {
        self.labels.sort_unstable();
        let mut n = 0;
        for group in self.labels.chunk_by(|a, b| a.0 == b.0) {
            let rank = group[0].0;
            let ids = group.iter().map(|entry| entry.2);
            if let Some((key, path)) = self.paths.get_mut(n) {
                *key = rank;
                if !path.iter().copied().eq(ids.clone()) {
                    *path = ids.collect();
                }
            } else {
                self.paths.push((rank, ids.collect()));
            }
            n += 1;
        }
        self.paths.truncate(n);
    }

    pub(super) fn retain_offsets(
        &mut self,
        tree: &mut UiTree,
        root: Option<NodeId>,
        viewport_root: NodeId,
        keep: impl Fn(NodeId) -> bool,
    ) {
        self.offsets
            .retain(|&column, &mut [header, clip, divider]| {
                if keep(column)
                    && root.is_some_and(|table_root| {
                        header_belongs_to_table(tree, header, table_root, viewport_root)
                    })
                    && has_role(tree, header, SemanticsRole::Row)
                    && has_role(tree, column, SemanticsRole::ColumnHeader)
                    && header_geometry_nodes(tree, header, column) == Some((clip, divider))
                {
                    return true;
                }
                release_offsets(tree, [clip, column, divider]);
                self.divider_widths.remove(&divider);
                false
            });
        self.divider_widths
            .retain(|node, _| tree.kind(*node).is_some());
    }

    pub(super) fn restore_sorts(&mut self, tree: &mut UiTree) -> Result<(), TreeError> {
        self.cached_key = None;
        for (node, sort) in self.managed_sort.drain() {
            sort.restore(tree, node)?;
        }
        Ok(())
    }
}

pub(super) fn bind_header_key(
    keys: &mut HashMap<NodeId, ColumnKey>,
    store: &fret_data::DataStore,
    mounted: &fret_data::runtime::MountedBundle,
    id: NodeId,
) {
    if let Some(key) = mounted
        .active_prop(store, id, "item_key")
        .as_ref()
        .and_then(fret_base::RowKey::from_value)
    {
        keys.insert(id, key.focus_key());
    } else {
        keys.remove(&id);
    }
}

impl MountedTable {
    pub(super) fn rebind_headers(
        &mut self,
        tree: &UiTree,
        store: &fret_data::DataStore,
        mounted: &fret_data::runtime::MountedBundle,
    ) {
        self.header_keys.clear();
        self.header_revision = self.header_revision.wrapping_add(1);
        self.header_scratch.cached_key = None;
        let Some(root) = self.semantic_root else {
            return;
        };
        let scratch = &mut self.header_scratch;
        scratch.rows.clear();
        collect_header_rows(
            tree,
            root,
            self.root,
            &mut scratch.rows,
            &mut scratch.columns,
            &mut scratch.pending,
            &mut scratch.row_stack,
        );
        for &row in &scratch.rows {
            scratch.columns.clear();
            collect_column_headers(tree, row, &mut scratch.columns, &mut scratch.pending);
            for &column in &scratch.columns {
                bind_header_key(&mut self.header_keys, store, mounted, column);
            }
        }
    }

    /// Reapplies positioned header parts after authored styles have been projected.
    /// Use the window that configured the current headers through `reconcile_nodes`.
    pub fn sync_header_layout(
        &self,
        tree: &mut UiTree,
        window: &TableWindow,
    ) -> Result<(), TreeError> {
        tree.with_virtual_offsets(|tree| {
            for (&column, key) in &self.header_targets {
                let Some(&[header, clip, divider]) = self.header_scratch.offsets.get(&column)
                else {
                    continue;
                };
                if !self.semantic_root.is_some_and(|table_root| {
                    header_belongs_to_table(tree, header, table_root, self.root)
                }) || !has_role(tree, header, SemanticsRole::Row)
                    || !has_role(tree, column, SemanticsRole::ColumnHeader)
                    || header_geometry_nodes(tree, header, column) != Some((clip, divider))
                {
                    release_offsets(tree, [clip, column, divider]);
                    continue;
                }
                let Some(geometry) = window.columns.iter().find(|geometry| &geometry.key == key)
                else {
                    continue;
                };
                let mut geometry = geometry.clone();
                geometry.x = column_x(window, &geometry, self.table.direction);
                let viewport = self.header_viewport(tree, divider);
                let (authored_width, _) = authored_divider_width(
                    tree,
                    divider,
                    viewport,
                    self.header_scratch.divider_widths.get(&divider).copied(),
                );
                position_header(
                    tree,
                    window.column_clip(geometry.pin),
                    &geometry,
                    [clip, column, divider],
                    authored_width,
                    resize_from_left(geometry.pin, self.table.direction),
                )?;
            }
            Ok(())
        })
    }

    pub(super) fn publish_header_semantics(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        window_columns: &[VisibleColumn],
        pins: &[(crate::VisibleRow, VisibleColumn)],
    ) -> Result<usize, TreeError> {
        let Some(root) = self.semantic_root else {
            self.header_scratch
                .retain_offsets(tree, self.semantic_root, self.root, |_| true);
            self.header_scratch.labels.clear();
            self.header_scratch.paths.clear();
            self.header_scratch.cached_key = None;
            return Ok(0);
        };
        self.header_scratch.resident.clear();
        self.header_scratch.resident.extend(
            window_columns
                .iter()
                .map(|col| col.index)
                .chain(pins.iter().map(|(_, col)| col.index)),
        );
        self.header_scratch.resident.sort_unstable();
        self.header_scratch.resident.dedup();
        let cache_key = HeaderCacheKey {
            semantic_root: root,
            table_id: self.table.instance_id,
            column_revision: self.table.column_revision,
            sort_revision: self.table.sort_revision,
            row_count: window.row_count,
            column_count: window.column_count,
            header_revision: self.header_revision,
            direction: self.table.direction,
            scroll_x_bits: window.scroll[0].to_bits(),
            viewport_w_bits: window.viewport[0].to_bits(),
            center_start_bits: window.center_clip.start.to_bits(),
            center_end_bits: window.center_clip.end.to_bits(),
            window_columns_len: window_columns.len(),
            header_groups_len: window.header_groups.len(),
            bands: self.bands,
        };
        if self.header_scratch.cached_key == Some(cache_key)
            && self.header_scratch.resident == self.header_scratch.cached_resident
            && tree.kind(root).is_some()
            && tree.children(root).len() == self.header_scratch.cached_root_children_len
            && self
                .header_scratch
                .cached_header_children_lens
                .iter()
                .all(|&(node, len)| tree.kind(node).is_some() && tree.children(node).len() == len)
            && self
                .header_scratch
                .cached_header_state
                .iter()
                .all(|&(node, flags, parent)| {
                    tree.kind(node).is_some()
                        && tree.parent(node) == parent
                        && tree.semantic_flags(node) == flags
                })
        {
            return Ok(self.header_scratch.cached_projected_rows);
        }
        self.header_scratch
            .retain_offsets(tree, self.semantic_root, self.root, |_| true);
        self.header_scratch.labels.clear();
        self.header_scratch.cached_key = None;
        self.header_scratch.cached_header_children_lens.clear();
        self.header_scratch.cached_header_state.clear();
        let HeaderScratch {
            offsets,
            divider_widths,
            managed_sort,
            rows,
            labels,
            resident,
            unkeyed,
            paths,
            columns,
            pending,
            row_stack,
            row_parents,
            previous,
            ranks,
            visible,
            ranked,
            cached_header_children_lens,
            cached_header_state,
            ..
        } = &mut self.header_scratch;
        columns.clear();
        unkeyed.retain(|node, _| tree.kind(*node).is_some());
        ranks.clear();
        ranked.clear();
        rows.clear();
        collect_header_rows(tree, root, self.root, rows, columns, pending, row_stack);
        let _ = row_parents;
        // The last physical header row owns resizing and sorting. Earlier rows
        // contribute spanning labels, using the solved logical column ranks.
        let header = rows.last().copied();
        let mut projected_rows = 0;
        for (depth, &row) in rows.iter().enumerate() {
            columns.clear();
            collect_column_headers(tree, row, columns, pending);
            cached_header_children_lens.push((row, tree.children(row).len()));
            cached_header_state.push((row, tree.semantic_flags(row), tree.parent(row)));
            let projected =
                fret_core::NodeEligibility::projects_semantics(tree.semantic_flags(row));
            projected_rows += usize::from(projected);
            if Some(row) == header {
                break;
            }
            for &node in columns.iter() {
                cached_header_state.push((node, tree.semantic_flags(node), tree.parent(node)));
            }
            if !projected {
                continue;
            }
            tree.node_mut(row)?.edit_semantics(|slot| {
                let inserted = slot.is_none();
                let sem = slot.get_or_insert_with(Default::default);
                let pos = Some(projected_rows);
                let size = Some(window.column_count);
                let changed = sem.position_in_set != pos || sem.size_of_set != size;
                if changed {
                    sem.position_in_set = pos;
                    sem.size_of_set = size;
                }
                inserted || changed
            })?;
            let spans = window
                .header_groups
                .get(depth)
                .map_or(&[][..], |group| group.cells.as_slice());
            for (index, &node) in columns.iter().enumerate() {
                if !fret_core::NodeEligibility::projects_semantics(tree.semantic_flags(node)) {
                    continue;
                }
                // Pinning can split one keyed group into several logical spans.
                // A hidden or missing group must not fall back to a sibling's rank.
                let mut first = None;
                let mut col_span = None;
                let mut row_span = None;
                for (slot, span) in spans.iter().enumerate() {
                    let key = match &span.kind {
                        crate::HeaderKind::Group { key, .. } => key.as_str(),
                        crate::HeaderKind::Leaf(key) => key.as_str(),
                        crate::HeaderKind::Placeholder(_) => continue,
                    };
                    if !span.visible || tree.key(node).map_or(index != slot, |k| key != k) {
                        continue;
                    }
                    // Expose the first contiguous segment on this physical node.
                    // All segments contribute labels, but never bridge unrelated columns.
                    if first.is_none() {
                        first = Some(span.first_column);
                        col_span = Some(span.col_span);
                        row_span = Some(span.row_span);
                    }
                    let start = resident.partition_point(|&rank| rank < span.first_column);
                    for &rank in resident[start..]
                        .iter()
                        .take_while(|&&rank| rank < span.first_column + span.col_span)
                    {
                        labels.push((rank, depth, node));
                    }
                }
                tree.node_mut(node)?.edit_semantics(|slot| {
                    let inserted = slot.is_none();
                    let sem = slot.get_or_insert_with(Default::default);
                    let pos = first.map(|rank| rank + 1);
                    let changed = sem.col_span != col_span
                        || sem.row_span != row_span
                        || sem.position_in_set != pos;
                    if changed {
                        sem.col_span = col_span;
                        sem.row_span = row_span;
                        sem.position_in_set = pos;
                    }
                    inserted || changed
                })?;
            }
        }
        self.header_keys
            .retain(|node, _| tree.kind(*node).is_some());
        let count = window.row_count + projected_rows;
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
        if !keyed {
            for (node, sort) in managed_sort.drain() {
                sort.restore(tree, node)?;
            }
        }
        let column_count = if keyed || !self.table.columns().is_empty() {
            window.column_count
        } else {
            window.column_count.max(columns.len())
        };
        tree.node_mut(root)?.edit_semantics(|slot| {
            let inserted = slot.is_none();
            let sem = slot.get_or_insert_with(Default::default);
            let size = Some(count);
            let changed = sem.size_of_set != size;
            if changed {
                sem.size_of_set = size;
            }
            inserted || changed
        })?;
        previous.clear();
        std::mem::swap(previous, &mut self.header_targets);
        self.hidden_headers
            .extend(self.previous_hidden_headers.drain());
        std::mem::swap(&mut self.previous_hidden_headers, &mut self.hidden_headers);
        self.sort_targets.clear();
        self.resize_targets.clear();
        let Some(header) = header else {
            paths.clear();
            for (column, [_, clip, divider]) in offsets.drain() {
                release_offsets(tree, [clip, column, divider]);
            }
            for (node, _) in previous.drain() {
                clear_header_activation(tree, node);
            }
            for node in self.previous_hidden_headers.drain() {
                tree.set_control_hidden(node, false);
            }
            self.restore_header_height(tree)?;
            self.header_scratch.cached_resident.clear();
            self.header_scratch
                .cached_resident
                .extend_from_slice(&self.header_scratch.resident);
            self.header_scratch.cached_root_children_len = tree.children(root).len();
            self.header_scratch.cached_projected_rows = 0;
            self.header_scratch.cached_key = Some(cache_key);
            return Ok(0);
        };
        tree.node_mut(header)?.edit_semantics(|slot| {
            let inserted = slot.is_none();
            let sem = slot.get_or_insert_with(Default::default);
            let pos = Some(projected_rows);
            let size = Some(column_count);
            let changed = sem.position_in_set != pos || sem.size_of_set != size;
            if changed {
                sem.position_in_set = pos;
                sem.size_of_set = size;
            }
            inserted || changed
        })?;
        visible.clear();
        visible.extend(
            window_columns
                .iter()
                .enumerate()
                .filter(|(_, column)| column.visible)
                .map(|(i, column)| (column.index, i)),
        );
        let mut clip_height: f32 = 0.0;
        for (index, column) in columns.iter().copied().enumerate() {
            cached_header_state.push((column, tree.semantic_flags(column), tree.parent(column)));
            let key: Option<&str> = if keyed {
                self.header_keys
                    .get(&column)
                    .map(ColumnKey::as_str)
                    .or_else(|| tree.key(column))
                    .and_then(|key| self.table.column(key))
                    .map(|definition| definition.key.as_str())
            } else {
                if let Some(def) = self.table.columns().get(index) {
                    unkeyed.entry(column).or_insert_with(|| def.key.clone());
                }
                unkeyed.get(&column).map(ColumnKey::as_str)
            };
            let rank = key.and_then(|k| self.table.column_view().rank(k));
            let trigger = tree.find_by_key(column, "data_table_sort");
            if let Some(trigger) = trigger
                && let Some(key) = key
                && rank.is_some()
            {
                self.sort_targets.insert(trigger, key.into());
            }
            let mut activate_target = None;
            if let Some((clip, divider)) = header_geometry_nodes(tree, header, column) {
                if clip != column {
                    cached_header_state.push((clip, tree.semantic_flags(clip), tree.parent(clip)));
                }
                let clip_viewport = self
                    .surface_viewport
                    .or_else(|| tree.layout_view(clip))
                    .or_else(|| tree.layout_view(self.root))
                    .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]));
                if let Some(height) = resolved_clip_height(tree, clip, clip_viewport) {
                    clip_height = clip_height.max(height);
                }
                let geometry = rank
                    .and_then(|r| visible.get(&r).copied())
                    .map(|i| &window_columns[i])
                    .filter(|col| key.is_some_and(|k| col.key.as_str() == k));
                tree.set_control_hidden(clip, geometry.is_none());
                if let Some(geometry) = geometry {
                    offsets.insert(column, [header, clip, divider]);
                    let divider_viewport = self
                        .surface_viewport
                        .or_else(|| tree.layout_view(divider))
                        .or_else(|| tree.layout_view(self.root))
                        .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]));
                    let (authored_width, authored_length) = authored_divider_width(
                        tree,
                        divider,
                        divider_viewport,
                        divider_widths.get(&divider).copied(),
                    );
                    let applied_width = position_header(
                        tree,
                        window.column_clip(geometry.pin),
                        geometry,
                        [clip, column, divider],
                        authored_width,
                        resize_from_left(geometry.pin, self.table.direction),
                    )?;
                    divider_widths.insert(
                        divider,
                        DividerWidth {
                            authored: authored_length,
                            authored_px: authored_width,
                            applied_px: applied_width,
                        },
                    );
                    self.header_targets.insert(column, geometry.key.clone());
                    if divider != column
                        && self
                            .table
                            .column(&geometry.key)
                            .is_some_and(|def| def.min_size < def.max_size)
                    {
                        self.resize_targets.insert(divider, geometry.key.clone());
                    }
                    if divider != column {
                        tree.set_control_hidden(
                            divider,
                            !self.resize_targets.contains_key(&divider),
                        );
                    }
                } else {
                    self.hidden_headers.insert(clip);
                }
                // Compound headings delegate activation to their headless Button.
                // Unadorned host headers retain the original direct interaction.
                let interactive = geometry.is_some()
                    && trigger.is_none()
                    && !matches!(
                        tree.key(column),
                        Some("data_table_static_header" | "data_table_sortable_header")
                    );
                if interactive && let Some(geometry) = geometry {
                    self.sort_targets.insert(column, geometry.key.clone());
                }
                activate_target = Some(interactive);
                tree.set_control_activation(column, interactive);
                tree.set_control_hit_target(column, interactive);
                tree.set_control_focus_mode(
                    column,
                    interactive.then_some(fret_core::FocusMode::All),
                );
            } else if rank.is_none() && (keyed || key.is_some()) {
                tree.set_control_hidden(column, true);
                self.hidden_headers.insert(column);
            }
            let sort_target = keyed.then(|| {
                key.and_then(|key| self.table.sort.iter().find(|sort| sort.column == key))
                    .map(|sort| match sort.direction {
                        SortDirection::Ascending => SemanticSortDirection::Ascending,
                        SortDirection::Descending => SemanticSortDirection::Descending,
                    })
            });
            let pos = rank.map(|rank| rank + 1);
            tree.node_mut(column)?.edit_semantics(|slot| {
                let inserted = slot.is_none();
                let sem = slot.get_or_insert_with(Default::default);
                let mut changed = false;
                if let Some(interactive) = activate_target
                    && sem.actions.contains(SemanticsActions::ACTIVATE) != interactive
                {
                    sem.actions.set(SemanticsActions::ACTIVATE, interactive);
                    changed = true;
                }
                if let Some(target) = sort_target {
                    let current = sem.properties.as_ref().and_then(|p| p.sort_direction);
                    if current != target {
                        let authored = managed_sort
                            .get(&column)
                            .filter(|sort| sort.applied == current)
                            .map_or(current, |sort| sort.authored);
                        if target == authored {
                            managed_sort.remove(&column);
                        } else {
                            managed_sort.insert(
                                column,
                                ManagedSort {
                                    authored,
                                    applied: target,
                                },
                            );
                        }
                        sem.properties_mut().sort_direction = target;
                        changed = true;
                    }
                }
                if sem.position_in_set != pos {
                    sem.position_in_set = pos;
                    changed = true;
                }
                inserted || changed
            })?;
            ranks.insert(column, rank.unwrap_or(usize::MAX));
        }
        for (node, sort) in managed_sort.extract_if(|node, _| !ranks.contains_key(node)) {
            sort.restore(tree, node)?;
        }
        for (node, _) in previous.drain() {
            if !self.header_targets.contains_key(&node) {
                clear_header_activation(tree, node);
            }
        }
        for node in revealed_headers(&self.previous_hidden_headers, &self.hidden_headers) {
            tree.set_control_hidden(node, false);
        }
        self.previous_hidden_headers.clear();
        for &node in columns.iter() {
            let rank = ranks[&node];
            if rank != usize::MAX
                && fret_core::NodeEligibility::projects_semantics(tree.semantic_flags(node))
            {
                labels.push((rank, rows.len() - 1, node));
            }
        }
        self.header_scratch.share_paths();
        order_header_columns(
            tree,
            header,
            &self.header_scratch.ranks,
            &mut self.header_scratch.ranked,
            &mut self.slot_order,
        )?;
        self.header_scratch
            .retain_offsets(tree, self.semantic_root, self.root, |node| {
                self.header_targets.contains_key(&node)
            });
        self.fit_header_to_positioned_clips(tree, header, clip_height)?;
        // Reorder header rows strictly inside their owning section container (e.g. TableHeader)
        // when wrapped, without touching non-header siblings such as TableFooter or TableCaption.
        self.header_scratch.row_parents.clear();
        for &row in &self.header_scratch.rows {
            if let Some(parent) = tree.parent(row)
                && parent != root
                && !self.header_scratch.row_parents.contains(&parent)
            {
                self.header_scratch.row_parents.push(parent);
            }
        }
        for i in 0..self.header_scratch.row_parents.len() {
            let parent = self.header_scratch.row_parents[i];
            self.slot_order.clear();
            self.slot_order.extend(
                self.header_scratch
                    .rows
                    .iter()
                    .copied()
                    .filter(|&row| tree.parent(row) == Some(parent)),
            );
            reorder_slots(tree, parent, &self.slot_order)?;
        }
        self.slot_order.clear();
        for &row in &self.header_scratch.rows {
            if let Some(anchor) = direct_child_under(tree, root, row)
                && !self.slot_order.contains(&anchor)
            {
                self.slot_order.push(anchor);
            }
        }
        if root != self.root {
            if let Some(viewport_anchor) = direct_child_under(tree, root, self.root)
                && !self.slot_order.contains(&viewport_anchor)
            {
                self.slot_order.push(viewport_anchor);
            }
        } else {
            for &band in self.bands.iter().flatten() {
                if !self.slot_order.contains(&band) {
                    self.slot_order.push(band);
                }
            }
        }
        reorder_slots(tree, root, &self.slot_order)?;
        for i in 0..self.header_scratch.row_parents.len() {
            let parent = self.header_scratch.row_parents[i];
            self.header_scratch
                .cached_header_children_lens
                .push((parent, tree.children(parent).len()));
            self.header_scratch.cached_header_state.push((
                parent,
                tree.semantic_flags(parent),
                tree.parent(parent),
            ));
        }
        // Snapshot post-update semantic flags (e.g. after control_hidden updates).
        for entry in &mut self.header_scratch.cached_header_state {
            entry.1 = tree.semantic_flags(entry.0);
            entry.2 = tree.parent(entry.0);
        }
        self.header_scratch.cached_resident.clear();
        self.header_scratch
            .cached_resident
            .extend_from_slice(&self.header_scratch.resident);
        self.header_scratch.cached_root_children_len = tree.children(root).len();
        self.header_scratch.cached_projected_rows = projected_rows;
        self.header_scratch.cached_key = Some(cache_key);
        Ok(projected_rows)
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

    fn header_viewport(&self, tree: &UiTree, node: NodeId) -> ViewportMetrics {
        self.surface_viewport
            .or_else(|| tree.layout_view(node))
            .or_else(|| tree.layout_view(self.root))
            .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]))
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

fn node_role(tree: &UiTree, node: NodeId) -> SemanticsRole {
    tree.authored_semantics(node)
        .map_or(SemanticsRole::Auto, |sem| sem.role)
}

fn header_belongs_to_table(
    tree: &UiTree,
    header: NodeId,
    table_root: NodeId,
    viewport_root: NodeId,
) -> bool {
    let mut cursor = tree.parent(header);
    while let Some(node) = cursor {
        if node == table_root {
            return true;
        }
        if node == viewport_root
            || !matches!(
                node_role(tree, node),
                SemanticsRole::Box | SemanticsRole::Auto
            )
        {
            return false;
        }
        cursor = tree.parent(node);
    }
    false
}

fn direct_child_under(tree: &UiTree, root: NodeId, mut node: NodeId) -> Option<NodeId> {
    while let Some(parent) = tree.parent(node) {
        if parent == root {
            return Some(node);
        }
        node = parent;
    }
    None
}

fn collect_header_rows(
    tree: &UiTree,
    root: NodeId,
    viewport_root: NodeId,
    rows: &mut Vec<NodeId>,
    columns: &mut Vec<NodeId>,
    pending: &mut Vec<NodeId>,
    stack: &mut Vec<NodeId>,
) {
    stack.clear();
    stack.extend(tree.children(root).iter().copied().rev());
    while let Some(node) = stack.pop() {
        if node == viewport_root {
            // A raw host may supply a direct header row after its viewport.
            // A sectioned body, however, ends the header region before the footer.
            if tree.parent(node) == Some(root) && rows.is_empty() {
                continue;
            }
            break;
        }
        match node_role(tree, node) {
            SemanticsRole::Row => {
                columns.clear();
                collect_column_headers(tree, node, columns, pending);
                if !columns.is_empty() {
                    rows.push(node);
                }
            }
            SemanticsRole::Box | SemanticsRole::Auto => {
                stack.extend(tree.children(node).iter().copied().rev());
            }
            SemanticsRole::Table | SemanticsRole::Grid => {}
            _ => {}
        }
    }
}

fn collect_column_headers(
    tree: &UiTree,
    row: NodeId,
    columns: &mut Vec<NodeId>,
    pending: &mut Vec<NodeId>,
) {
    pending.extend(tree.children(row).iter().copied().rev());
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

// A non-resizable compound heading is its own clip. It must follow the
// positioned columns in a mixed row even though it has no resize affordance.
fn header_geometry_nodes(
    tree: &UiTree,
    header: NodeId,
    column: NodeId,
) -> Option<(NodeId, NodeId)> {
    header_divider(tree, header, column).or_else(|| {
        (tree.parent(column) == Some(header)
            && tree.find_by_key(column, "data_table_sort").is_some())
        .then_some((column, column))
    })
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

fn resolved_clip_height(tree: &UiTree, clip: NodeId, viewport: ViewportMetrics) -> Option<f32> {
    let style = tree.style(clip)?;
    let raw_height = match style.h {
        Some(AxisSizing::Length(len) | AxisSizing::Clamp { value: len, .. }) => Some(len),
        _ => (style.height != Length::Auto).then_some(style.height),
    }?;
    let resolved = match raw_height {
        Length::Calc(_) => tree.local_bounds(clip).map(|rect| rect.height),
        other => viewport.resolve_length(other),
    };
    resolved.filter(|height| height.is_finite() && *height > 0.0)
}

fn resolve_divider_length(
    tree: &UiTree,
    divider: NodeId,
    viewport: ViewportMetrics,
    len: Length,
) -> Option<f64> {
    let px = match len {
        Length::Calc(_) => tree.local_bounds(divider).map(|rect| rect.width),
        other => viewport.resolve_length(other),
    }?;
    (px.is_finite() && px > 0.0).then_some(f64::from(px))
}

fn authored_divider_width(
    tree: &UiTree,
    divider: NodeId,
    viewport: ViewportMetrics,
    previous: Option<DividerWidth>,
) -> (f64, Option<Length>) {
    let raw_length = tree.style(divider).and_then(|s| match s.w {
        Some(AxisSizing::Length(len) | AxisSizing::Clamp { value: len, .. }) => Some(len),
        _ => (s.width != Length::Auto).then_some(s.width),
    });
    if let Some(Length::Px(px)) = raw_length
        && px.is_finite()
        && px > 0.0
        && let Some(prev) = previous
        && ((px - prev.applied_px).abs() <= 0.01 || (px - prev.authored_px as f32).abs() <= 0.01)
    {
        let resolved = prev
            .authored
            .and_then(|len| resolve_divider_length(tree, divider, viewport, len))
            .unwrap_or(prev.authored_px);
        return (resolved, prev.authored);
    }
    let resolved = raw_length.and_then(|len| resolve_divider_length(tree, divider, viewport, len));
    match (resolved, previous) {
        (Some(current), _) => (current, raw_length),
        (None, Some(prev)) => {
            let fallback = prev
                .authored
                .and_then(|len| resolve_divider_length(tree, divider, viewport, len))
                .unwrap_or(prev.authored_px);
            (fallback, prev.authored)
        }
        (None, None) => (DEFAULT_RESIZE_DIVIDER_WIDTH, None),
    }
}

fn position_header(
    tree: &mut UiTree,
    region: Range<f64>,
    geometry: &VisibleColumn,
    [clip, column, divider]: [NodeId; 3],
    authored_divider_width: f64,
    from_left: bool,
) -> Result<f32, TreeError> {
    let start = geometry.x.max(region.start);
    let end = (geometry.x + geometry.width).min(region.end);
    if clip == column {
        position_inline(tree, column, start, (end - start).max(0.0), true, None)?;
        return Ok(0.0);
    }
    let divider_width = authored_divider_width.min(geometry.width).max(0.0);
    let edge = if from_left {
        geometry.x
    } else {
        geometry.x + geometry.width - divider_width
    };
    let clip_align = tree.style(clip).map(|style| style.align_items);
    position_inline(tree, clip, start, (end - start).max(0.0), false, None)?;
    position_inline(tree, column, geometry.x - start, geometry.width, true, None)?;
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
        divider_width,
        false,
        Some(authored_divider_width as f32),
    )?;
    Ok(divider_width as f32)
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
    ranked: &mut Vec<(usize, usize, NodeId)>,
    order: &mut Vec<NodeId>,
) -> Result<Option<usize>, TreeError> {
    if let Some(&rank) = ranks.get(&node) {
        return Ok(Some(rank));
    }
    // Descendants can reorder their own children, never this node's list.
    let start = ranked.len();
    for index in 0..tree.children(node).len() {
        let child = tree.children(node)[index];
        if let Some(rank) = order_header_columns(tree, child, ranks, ranked, order)? {
            ranked.push((rank, index, child));
        }
    }
    let children = &mut ranked[start..];
    if !children.is_sorted_by_key(|entry| entry.0) {
        children.sort_unstable_by_key(|&(rank, index, _)| (rank, index));
        order.clear();
        order.extend(children.iter().map(|entry| entry.2));
        reorder_slots(tree, node, order)?;
    }
    let first = children.first().map(|entry| entry.0);
    ranked.truncate(start);
    Ok(first)
}

fn position_inline(
    tree: &mut UiTree,
    node: NodeId,
    x: f64,
    width: f64,
    fill_height: bool,
    preferred: Option<f32>,
) -> Result<(), TreeError> {
    let left = Length::Px(0.0);
    let width_px = width as f32;
    let width = Length::Px(width_px);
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
    let w = match preferred {
        Some(px) if px > width_px => Some(AxisSizing::Clamp {
            min: Length::Px(0.),
            value: Length::Px(px),
            max: Some(width),
        }),
        _ => style.w.map(|_| AxisSizing::Length(width)),
    };
    if (style.position, style.width, style.w, style.inset) != (Position::Absolute, width, w, inset)
    {
        tree.node_mut(node)?.set_style(style.with(|style| {
            style.position = Position::Absolute;
            style.width = width;
            style.w = w;
            style.inset = inset;
        }))?;
    }
    tree.set_virtual_offset(node, [x as f32, 0.0]);
    Ok(())
}

#[cfg(test)]
#[test]
fn wide_group_materializes_only_resident_relations() {
    use crate::{ColumnDef, ColumnGroup, ColumnGroupChild, Table, WindowRequest};
    use fret_core::{NodeKind, NodeStyle, semantics::SemanticsNode};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut mounted = MountedTable::new(root);
    mounted.semantic_root = Some(root);
    let columns: Vec<_> = (0..10_000)
        .map(|i| ColumnDef::new(format!("c{i}"), 48.))
        .collect();
    let children = columns
        .iter()
        .map(|col| ColumnGroupChild::Leaf(col.key.clone()))
        .collect();
    mounted.table = Table::new(columns).unwrap();
    mounted
        .table
        .set_column_groups(vec![ColumnGroup {
            key: "tools".into(),
            label: "Tools".into(),
            children,
        }])
        .unwrap();
    for key in ["tools", "c0"] {
        let row = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let cell = tree
            .spawn_child(row, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(row)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(SemanticsRole::Row)))
            .unwrap();
        tree.node_mut(cell)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(SemanticsRole::ColumnHeader)))
            .unwrap();
        tree.node_mut(cell).unwrap().set_key(key).unwrap();
    }
    for x in [0., 1., 120000.] {
        let window = mounted.table.window(WindowRequest {
            viewport: [160., 120.],
            scroll: [x, 0.],
            ..Default::default()
        });
        assert_eq!(window.header_groups[0].cells[0].col_span, 10000);
        mounted
            .publish_header_semantics(&mut tree, &window, &window.columns, &[])
            .unwrap();
        assert!(window.columns.len() < 32);
        assert_eq!(
            mounted.header_scratch.labels.len(),
            window.columns.len() + 1
        );
    }
}
