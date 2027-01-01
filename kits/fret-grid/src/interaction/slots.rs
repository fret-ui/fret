use super::a11y::publish_semantics;
use super::drag::drop_target;
use super::{ResidentSlot, SyncBuffers, VisibleWindow};
use crate::{Cell, Grid, GridError, GridPlan, GridSlot, GridTile, Place, PoolChange};
use fret_base::NodePool;
use fret_core::behaviors::SelectionMode;
use fret_core::input::{ControlKeys, DropZones};
use fret_core::layout::{EdgeInsets, Length, Position};
use fret_core::semantics::{SemanticsActions, SemanticsRole};
use fret_core::{FocusMode, NodeId, NodeKind, NodeStyle, PseudoState, TreeError, UiTree};
use std::collections::HashSet;

impl Grid {
    pub(crate) fn sticky_inset(&self, row: usize) -> f64 {
        self.geometry
            .flow()
            .filter(|rows| {
                self.options.sticky_headers
                    && rows.header_height < self.viewport[1]
                    && rows.has_header_before(row)
            })
            .map_or(0.0, |rows| rows.header_height)
    }

    /// Reuses nodes for surviving keys and assigns layout and collection metadata to the slots.
    /// `bind` supplies content on each new or recycled slot. Run Fret layout after this call.
    pub fn sync_nodes(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) -> Result<GridPlan, GridError> {
        self.sync_nodes_borrowed(tree, parent, pins, &mut bind)?;
        Ok(std::mem::take(&mut self.slots.buffers.plan))
    }

    /// Reuses the previous tile storage and sort buffers. The plan lives until the next mutation.
    pub fn sync_nodes_borrowed(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) -> Result<&GridPlan, GridError> {
        let mut buffers = std::mem::take(&mut self.slots.buffers);
        let result = self.sync_into(tree, parent, pins, &mut bind, &mut buffers);
        self.slots.buffers = buffers;
        result?;
        Ok(&self.slots.buffers.plan)
    }

    fn sync_into(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
        buffers: &mut SyncBuffers,
    ) -> Result<(), GridError> {
        let owner = tree.occupant_id(parent).ok_or(TreeError::MissingNode)?;
        if self.slots.tree.is_some_and(|id| id != tree.id()) {
            return Err(TreeError::MissingNode.into());
        }
        self.slots
            .focus
            .retain(|request| self.slots.parent == Some(owner) && request.is_current(tree, parent));
        self.prune_focus();
        self.reveal_pending_focus(tree);
        self.refresh_marquee(tree);
        let focused_before = self
            .slots
            .focus
            .first()
            .and_then(|request| self.visible_occupant(tree, &request.key));
        let live_pins = self.slots.targets.keys().filter_map(|&node| {
            (self.slots.parent == Some(owner) && tree.drag_source_active(node))
                .then(|| self.cell_of(self.resident_item(tree, node)?))?
        });
        let edit_pins = tree
            .focused_seats()
            .map(|(_, node)| node)
            .chain(tree.pointer_captures().map(|(node, _)| node))
            .filter_map(|node| {
                if self.slots.parent != Some(owner) || !tree.is_text_editing(node) {
                    return None;
                }
                let occupant = self.item_at_node(tree, parent, node)?;
                self.cell_of(self.resident_item(tree, occupant.node())?)
            });
        let pins = pins.iter().copied().chain(live_pins).chain(edit_pins);
        let SyncBuffers {
            plan,
            pins: retained,
            slot_keys,
            order,
            root_order,
            managed,
            row_order,
            occupancies,
        } = buffers;
        *plan = self.plan_cells(pins, std::mem::take(&mut plan.tiles), retained);
        if plan
            .tiles
            .iter()
            .any(|tile| !pixel_rect(tile).iter().all(|value| value.is_finite()))
        {
            return Err(GridError::InvalidSize);
        }
        if self.slots.parent != Some(owner) {
            if self.slots.parent.is_some()
                || self
                    .slots
                    .collection
                    .as_ref()
                    .is_some_and(|root| root.owner != owner)
            {
                self.detach_nodes(tree, &mut bind);
            }
            self.slots.parent = Some(owner);
        }
        self.slots.tree = Some(tree.id());
        // Authored empty grids can later be populated by a host-backed node pool.
        if let Some(empty) = self.slots.placeholder.filter(|part| part.is_live_in(tree)) {
            tree.set_control_hidden(empty.node(), !self.locations.is_empty());
        }
        if tree.focus_mode(parent) == FocusMode::None {
            tree.set_control_focus_mode(parent, Some(FocusMode::Accessibility));
            self.slots.managed_focus = true;
        }
        self.recover_recycled_focus(tree, parent, plan);
        let mut keys = ControlKeys::HORIZONTAL
            | ControlKeys::VERTICAL
            | ControlKeys::EDGES
            | ControlKeys::PAGE
            | ControlKeys::SPACE
            | ControlKeys::PRIMARY_SPACE
            | ControlKeys::TYPEAHEAD
            | ControlKeys::ALT_UP
            | ControlKeys::ALT_DOWN;
        keys.set(
            ControlKeys::SELECT_ALL,
            self.selected().mode() == SelectionMode::Multiple,
        );
        tree.set_control_keys(parent, keys);
        let responsive = self.geometry.flow().is_some();
        self.sync_root_drop(tree, parent, responsive && self.locations.is_empty())?;
        let retired = self
            .slots
            .targets
            .values()
            .filter(|resident| !resident.token.occupant().is_live_in(tree))
            .map(|resident| {
                if responsive {
                    resident.tile.slot.clone()
                } else {
                    GridSlot::Empty(resident.tile.cell)
                }
            })
            .collect::<HashSet<_>>();
        if !retired.is_empty() {
            self.change_drop_occupancies(|slot| slot.is_some_and(|slot| retired.contains(slot)));
        }
        slot_keys.clear();
        slot_keys.extend(plan.tiles.iter().map(|tile| {
            self.slots
                .slot_key(tile.slot.clone(), (!responsive).then_some(tile.cell))
        }));
        self.snapshot_live_eligibility(tree, parent);
        self.refresh_group_revision();
        let inherited =
            tree.pseudo_state(parent) & (PseudoState::DISABLED | PseudoState::READ_ONLY);
        let mut pool = std::mem::take(&mut self.slots.pool);
        pool.reconcile_revision(
            tree,
            slot_keys.iter().cloned(),
            self.content_revision,
            |tree, change| {
                // A full refresh, recycling or retirement supersedes keyed work.
                let node = match &change {
                    PoolChange::Bind { node, .. } | PoolChange::Remove { node, .. } => *node,
                };
                self.slots.cached_eligibility.invalidate_snapshot();
                let dirty = self.slots.dirty_items.remove(&node);
                if !dirty && !inherited.is_empty() {
                    let retiring = match &change {
                        PoolChange::Bind { key, previous, .. } => previous.filter(|old| old != key),
                        PoolChange::Remove { key, .. } => Some(*key),
                    };
                    if let Some(GridSlot::Item(key)) = retiring.map(|old| &old.slot) {
                        self.snapshot_masked_restrictions(tree, node, key, inherited);
                    }
                }
                match &change {
                    PoolChange::Bind {
                        key,
                        node,
                        previous,
                    } if *previous != Some(*key) => {
                        self.slots.payloads.remove(node);
                        if previous.is_some() {
                            tree.set_pseudo_state(
                                *node,
                                PseudoState::DISABLED | PseudoState::READ_ONLY,
                                false,
                            );
                        }
                        tree.set_spring_load(*node, None);
                        let item = matches!(&key.slot, GridSlot::Item(_));
                        if let GridSlot::Item(key) = &key.slot {
                            self.sync_slot_drag(tree, *node, key, true);
                            tree.set_control_pointer_focus(*node, Some(parent));
                        } else {
                            tree.set_drag_source(*node, None);
                            tree.set_control_pointer_focus(*node, None);
                        }
                        tree.set_control_activation(*node, item);
                        tree.set_drop_target(
                            *node,
                            Some(drop_target(if responsive && item {
                                DropZones::Horizontal
                            } else {
                                DropZones::Inside
                            })),
                        );
                    }
                    PoolChange::Remove { node, .. } => {
                        self.slots.payloads.remove(node);
                    }
                    PoolChange::Bind { .. } => {}
                }
                bind(
                    tree,
                    match change {
                        PoolChange::Bind {
                            key,
                            node,
                            previous,
                        } => PoolChange::Bind {
                            key: &key.slot,
                            node,
                            previous: previous.map(|key| &key.slot),
                        },
                        PoolChange::Remove { key, node } => PoolChange::Remove {
                            key: &key.slot,
                            node,
                        },
                    },
                );
            },
        );
        self.slots.pool = pool;
        if !self.slots.dirty_items.is_empty() {
            for slot in &slot_keys[..] {
                if let Some(node) = self.slots.pool.get(slot)
                    && self.slots.dirty_items.remove(&node)
                {
                    self.slots.cached_eligibility.invalidate_snapshot();
                    bind(
                        tree,
                        PoolChange::Bind {
                            key: &slot.slot,
                            node,
                            previous: Some(&slot.slot),
                        },
                    );
                }
            }
            self.slots.dirty_items.clear();
        }
        self.slots.targets.clear();
        self.slots.bound_item_generation = self.item_generation;
        let total = if responsive {
            self.locations.len()
        } else {
            self.lanes()
        };
        order.clear();
        order.extend(0..plan.tiles.len());
        let sticky = order.pop_if(|&mut i| matches!(&plan.tiles[i].slot, GridSlot::Header(key) if plan.sticky.as_ref() == Some(key)));
        order.sort_unstable_by_key(|&i| plan.tiles[i].cell);
        order.extend(sticky);
        root_order.clear();
        row_order.clear();
        occupancies.clear();
        let mut current_row = None;
        for &index in order.iter() {
            let (tile, slot_key) = (&plan.tiles[index], &slot_keys[index]);
            let role = match tile.slot {
                GridSlot::Header(_) => SemanticsRole::Text,
                _ if responsive => SemanticsRole::Option,
                _ => SemanticsRole::GridCell,
            };
            let position = (|| {
                let index = if let Some(flow) = self.geometry.flow() {
                    let GridSlot::Item(key) = &tile.slot else {
                        return None;
                    };
                    let Place::Flow { section, index } = self.locations.get(key)?.place else {
                        return None;
                    };
                    flow.starts[section].item + index
                } else {
                    tile.cell.column
                };
                Some((index, total))
            })();
            let node = self
                .slots
                .pool
                .set_item_semantics(tree, slot_key, role, position, None)
                .ok_or(TreeError::MissingNode)?;
            let mut semantics = tree.authored_semantics(node).cloned().unwrap_or_default();
            semantics.actions.set(
                SemanticsActions::ACTIVATE,
                matches!(tile.slot, GridSlot::Item(_)),
            );
            tree.node_mut(node)?.set_semantics(Some(semantics))?;
            let occupancy = if responsive {
                tile.slot.clone()
            } else {
                GridSlot::Empty(tile.cell)
            };
            occupancies.insert(occupancy, slot_key.generation);
            let mut rect = tile.rect;
            let container = if responsive {
                root_order.push(node);
                parent
            } else {
                if current_row.is_none_or(|(row, _)| row != tile.cell.row) {
                    if let Some((_, row_node)) = current_row {
                        order_children(tree, row_node, row_order, managed)?;
                        row_order.clear();
                    }
                    let row_node = self.matrix_row(tree, parent, tile)?;
                    current_row = Some((tile.cell.row, row_node));
                    root_order.push(row_node);
                }
                row_order.push(node);
                rect.y = 0.0;
                current_row
                    .expect("matrix row is realized before its cells")
                    .1
            };
            tree.append_child(container, node)?;
            set_slot_geometry(tree, node, rect)?;
            if let GridSlot::Item(key) = &tile.slot {
                self.sync_slot_drag(tree, node, key, false);
            }
            tree.set_spring_load(node, self.slots.spring_targets.get(&tile.slot).copied());
            let token = self
                .slots
                .pool
                .slot_token(slot_key)
                .ok_or(TreeError::MissingNode)?;
            self.slots.targets.insert(
                node,
                ResidentSlot {
                    tile: tile.clone(),
                    token,
                    generation: slot_key.generation,
                },
            );
            let selected = matches!(&tile.slot, GridSlot::Item(key) if self.projected_selection(tree, node, key));
            tree.set_pseudo_state(node, PseudoState::SELECTED, selected);
        }
        if let Some((_, row_node)) = current_row {
            order_children(tree, row_node, row_order, managed)?;
        }
        self.slots.rows.retain(|_, row| {
            if tree.children(*row).is_empty() {
                let _ = tree.remove_subtree(*row);
                false
            } else {
                true
            }
        });
        order_children(tree, parent, root_order, managed)?;
        std::mem::swap(&mut self.slots.occupancies, occupancies);
        let sticky_bottom = plan
            .sticky
            .as_ref()
            .and_then(|_| plan.tiles.last())
            .map_or(0.0, |header| header.rect.y + header.rect.height);
        self.slots.visible = Some(VisibleWindow {
            scroll: self.scroll,
            viewport: self.viewport,
            rows: plan.visible_rows.clone(),
            columns: plan.visible_columns.clone(),
            sticky_bottom,
        });
        self.prepare_focus_handoff(tree, parent, focused_before);
        self.refresh_drag_sources(tree, parent);
        self.publish_collection_semantics(tree, parent);
        Ok(())
    }

    fn matrix_row(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        tile: &GridTile,
    ) -> Result<NodeId, TreeError> {
        let row = tile.cell.row;
        let node = self
            .slots
            .rows
            .entry(row)
            .or_insert_with(|| tree.spawn(NodeKind::Box, NodeStyle::default()));
        if tree.kind(*node).is_none() {
            *node = tree.spawn(NodeKind::Box, NodeStyle::default());
        }
        let node = *node;
        tree.append_child(parent, node)?;
        set_slot_geometry(
            tree,
            node,
            crate::GridRect {
                x: 0.0,
                y: tile.rect.y,
                width: self.viewport[0].min(f64::from(f32::MAX)),
                height: tile.rect.height,
            },
        )?;
        publish_semantics(
            tree,
            node,
            SemanticsRole::Row,
            Some(row + 1),
            Some(self.lanes()),
            None,
            false,
        );
        Ok(node)
    }

    /// Detaches the grid from its parent and reports each retired slot to `change`.
    pub fn detach_nodes(
        &mut self,
        tree: &mut UiTree,
        mut change: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) {
        if self.slots.tree.is_some_and(|id| id != tree.id()) {
            return;
        }
        if let Some(owner) = self
            .slots
            .parent
            .take()
            .filter(|owner| owner.is_live_in(tree))
        {
            tree.set_control_keys(owner.node(), ControlKeys::empty());
            if self.slots.managed_focus {
                tree.set_control_focus_mode(owner.node(), None);
            }
        }
        if let Some(empty) = self.slots.placeholder.filter(|part| part.is_live_in(tree)) {
            tree.set_control_hidden(empty.node(), false);
        }
        self.slots.managed_focus = false;
        self.slots.cached_eligibility.clear();
        self.slots.eligibility_revision = self.slots.eligibility_revision.wrapping_add(1);
        self.slots.occupancies.clear();
        if let Some(drop) = self.slots.root_drop.take() {
            let _ = tree.remove_subtree(drop.node);
        }
        self.slots.visible = None;
        if let Some(root) = self.slots.collection.take()
            && root.owner.is_live_in(tree)
            && let Some(mut sem) = tree.authored_semantics(root.owner.node()).cloned()
        {
            if sem.role == root.published_role {
                sem.role = root.original_role;
            }
            sem.size_of_set = None;
            sem.active_descendant = None;
            sem.multiselectable = false;
            tree.node_mut(root.owner.node())
                .and_then(|mut node| node.set_semantics(Some(sem)))
                .unwrap_or_default();
        }
        self.slots.pool.reconcile(tree, [], |tree, event| {
            if let PoolChange::Remove { key, node } = event {
                change(
                    tree,
                    PoolChange::Remove {
                        key: &key.slot,
                        node,
                    },
                );
            }
        });
        for (_, row) in self.slots.rows.drain() {
            let _ = tree.remove_subtree(row);
        }
        self.slots.pool = NodePool::default();
        self.slots.dirty_items.clear();
        self.slots.tree = None;
        self.slots.targets.clear();
        self.slots.payloads.clear();
        self.reset_sessions(tree);
    }
}

fn order_children(
    tree: &mut UiTree,
    parent: NodeId,
    ordered: &mut Vec<NodeId>,
    managed: &mut HashSet<NodeId>,
) -> Result<(), TreeError> {
    let children = tree.children(parent);
    if children.starts_with(ordered) {
        return Ok(());
    }
    if ordered.len() != children.len() {
        // Marquees and other host children stay after the managed tile order.
        managed.clear();
        managed.extend(ordered.iter().copied());
        ordered.extend(
            children
                .iter()
                .copied()
                .filter(|node| !managed.contains(node)),
        );
    }
    tree.reorder_children(parent, ordered)
}

pub(super) fn pixel_rect(tile: &GridTile) -> [f32; 4] {
    rect_pixels(tile.rect)
}

fn rect_pixels(rect: crate::GridRect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height].map(|value| value as f32)
}

pub(crate) fn set_slot_geometry(
    tree: &mut UiTree,
    node: NodeId,
    rect: crate::GridRect,
) -> Result<(), TreeError> {
    let [x, y, width, height] = rect_pixels(rect).map(Length::Px);
    let inset = EdgeInsets {
        left: Some(x),
        top: y,
        ..Default::default()
    };
    let style = tree.style(node).ok_or(TreeError::MissingNode)?;
    if (style.position, style.inset, style.width, style.height)
        != (Position::Absolute, inset, width, height)
    {
        let mut style = style.clone();
        style.position = Position::Absolute;
        style.inset = inset;
        style.width = width;
        style.height = height;
        tree.node_mut(node)
            .and_then(|mut node| node.set_style(style))?;
    }
    Ok(())
}
