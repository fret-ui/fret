use std::{hash::Hash, iter::successors, ops::Range};

use fret_base::{CachedEligibility, NodePool, NodeSlotToken, VirtualFocusAnchor};
use fret_core::{
    ItemEligibility, NodeEligibility, NodeId, OccupantId, SeatId, UiTree, behaviors::Interaction,
    semantics::SemanticsFlags,
};

use super::{MountedTable, headers::column_x, slot_target, within};
use crate::{CellKey, RowKey, SelectionOp, Table, TableRowKey, TableWindow};

#[derive(Clone, Copy)]
pub(super) struct TableInteraction<'a> {
    tree: &'a UiTree,
    root: NodeId,
    surface: NodeId,
    pub(super) seat: SeatId,
    generation: u64,
}

impl TableInteraction<'_> {
    pub(super) fn allows<K: Eq + Hash>(
        self,
        pool: &NodePool<K>,
        cached: &CachedEligibility<K>,
        key: &K,
        intent: Interaction,
    ) -> bool {
        let node = match pool.slot_token(key).map(NodeSlotToken::occupant) {
            Some(occupant)
                if occupant.is_live_in(self.tree)
                    && within(self.tree, occupant.node(), self.root) =>
            {
                occupant.node()
            }
            Some(_) => return false,
            None => {
                if cached
                    .get(key, self.generation)
                    .is_some_and(|(flags, read_only)| {
                        !flags.is_selectable() || intent == Interaction::Edit && read_only
                    })
                {
                    return false;
                }
                self.root
            }
        };
        self.tree
            .can_interact_for_seat(self.surface, self.seat, node, intent)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FocusTarget {
    Row(TableRowKey),
    Cell(CellKey),
}

impl FocusTarget {
    fn row(&self) -> TableRowKey {
        match self {
            Self::Row(key) => key.clone(),
            Self::Cell(key) => TableRowKey::Data(key.row.clone()),
        }
    }

    pub(super) fn occupant(
        &self,
        rows: &NodePool<TableRowKey>,
        cells: &NodePool<CellKey>,
    ) -> Option<OccupantId> {
        match self {
            Self::Row(key) => rows.slot_token(key),
            Self::Cell(key) => cells.slot_token(key),
        }
        .map(NodeSlotToken::occupant)
    }
}

#[derive(Debug)]
pub(super) struct FocusRequest {
    anchor: VirtualFocusAnchor<FocusTarget>,
    pub(super) reveal: bool,
    owner_revision: u64,
}

impl FocusRequest {
    pub(super) fn target(&self) -> &FocusTarget {
        self.anchor.key()
    }

    fn row_index(&self, table: &Table) -> Option<usize> {
        let key = self.target().row();
        let previous = self.anchor.previous_index();
        if table
            .projected_rows
            .get(previous)
            .is_some_and(|row| row.key == key)
        {
            Some(previous)
        } else {
            table.row_index(&key)
        }
    }
}

#[derive(Debug)]
pub(super) struct ReadyFocus {
    sequence: u64,
    occupant: OccupantId,
    wait_for_layout: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RevealViewport {
    pub(super) scroll: [f64; 2],
    pub(super) size: [f64; 2],
    pub(super) sticky_groups: bool,
}

impl From<&TableWindow> for RevealViewport {
    fn from(window: &TableWindow) -> Self {
        Self {
            scroll: window.scroll,
            size: window.viewport,
            sticky_groups: window.sticky_groups,
        }
    }
}

impl MountedTable {
    pub(super) fn snapshot_slot_eligibility(&mut self, tree: &UiTree) {
        let generation = self.table.binding_revision;
        let root_flags = tree.semantic_flags(self.root);
        for (&node, (key, occupant)) in &self.row_targets {
            if occupant.is_live_in(tree) && within(tree, node, self.root) {
                self.table.record_row(
                    &mut self.row_eligibility,
                    key,
                    root_flags,
                    tree.semantic_flags(node),
                );
            }
        }
        for (&node, (key, occupant)) in &self.cell_targets {
            if occupant.is_live_in(tree) && within(tree, node, self.root) {
                let inherited = self
                    .rows
                    .get(&TableRowKey::Data(key.row.clone()))
                    .map_or(root_flags, |row| tree.semantic_flags(row));
                self.table.record_cell(
                    &mut self.cell_eligibility,
                    key,
                    inherited,
                    tree.semantic_flags(node),
                );
            }
        }
        self.row_eligibility.retain_current(|key| {
            (match key {
                TableRowKey::Data(key) => self.table.raw.get(key).is_some(),
                TableRowKey::Group { column, .. } => self.table.group_column() == Some(column),
            })
            .then_some(generation)
        });
        self.cell_eligibility.retain_current(|key| {
            (self.table.raw.get(&key.row).is_some()
                && self.table.columns.get(&key.column).is_some())
            .then_some(generation)
        });
    }

    /// Reveals a projected row. Take the offset with [`Self::take_scroll_request_in`],
    /// reconcile, run layout, and call [`Self::settle_focus`]. Report external focus
    /// and surface transitions while the request is pending.
    pub fn focus_item(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        key: TableRowKey,
        window: &TableWindow,
    ) -> bool {
        self.validate_focus_requests(tree);
        self.focus.cancel(seat);
        self.focus_ready.remove(&seat);
        if self.table.row_index(&key).is_none() {
            return false;
        }
        if !self.row_eligible(tree, surface, seat, &key, Interaction::Activate) {
            return false;
        }
        self.request_focus(tree, surface, seat, FocusTarget::Row(key), true, window)
    }

    pub(super) fn request_focus(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        target: FocusTarget,
        reveal: bool,
        window: &TableWindow,
    ) -> bool {
        let Some(index) = self.table.row_index(&target.row()) else {
            return false;
        };
        if tree.focus_mode(self.root) == fret_core::FocusMode::None {
            tree.set_control_focus_mode(self.root, Some(fret_core::FocusMode::Accessibility));
            self.managed_focus_mode = true;
        }
        if !tree.window_has_focus(surface)
            || !tree.can_interact_for_seat(surface, seat, self.root, Interaction::Activate)
        {
            return false;
        }
        if (tree.focused_for_seat(seat) != Some(self.root)
            || tree.focus_surface(seat) != Some(surface))
            && !tree.set_focus_for_seat(surface, seat, self.root)
        {
            return false;
        }
        if !self.focus.request(
            tree,
            surface,
            self.root,
            seat,
            FocusRequest {
                anchor: VirtualFocusAnchor::new(target, index),
                reveal,
                owner_revision: tree.focus_revision_for_seat(seat),
            },
        ) {
            return false;
        }
        self.focus_ready.remove(&seat);
        self.reveal_viewport = Some(window.into());
        self.refresh_scroll_requests();
        self.publish_active_descendant(tree);
        true
    }

    pub(super) fn park_recycled_focus(&mut self, tree: &mut UiTree, window: &TableWindow) {
        let leaving: Vec<_> = tree
            .focused_seats()
            .filter(|&(_, node)| !tree.is_text_editing(node))
            .filter_map(|(seat, node)| {
                if node == self.root {
                    return None;
                }
                let target = self.focused_item(tree, seat)?;
                if let FocusTarget::Cell(key) = &target
                    && self.table.column_view().rank(&key.column).is_none()
                {
                    return None;
                }
                self.table.row_index(&target.row())?;
                self.focus_rect(window, &target).is_none().then_some((
                    seat,
                    target,
                    tree.focus_surface(seat)?,
                ))
            })
            .collect();
        for (seat, target, surface) in leaving {
            self.request_focus(tree, surface, seat, target, false, window);
        }
    }

    fn validate_focus_model(&mut self) {
        self.table.prepare_rows();
        if self.focus_revision != self.table.focus_revision {
            self.focus.clear();
            self.typeahead.clear();
            self.focus_revision = self.table.focus_revision;
        }
        self.focus.retain(|request| {
            request.key.row_index(&self.table).is_some()
                && match request.key.target() {
                    FocusTarget::Row(_) => true,
                    FocusTarget::Cell(key) => self.table.column_view().rank(&key.column).is_some(),
                }
        });
    }

    pub(super) fn validate_focus_requests(&mut self, tree: &UiTree) {
        self.validate_focus_model();
        let root = self.root;
        self.focus.retain(|request| {
            if request.key.owner_revision != tree.focus_revision_for_seat(request.seat)
                || !request.is_current(tree, root)
            {
                return false;
            }
            let access = TableInteraction {
                tree,
                root,
                surface: request.surface,
                seat: request.seat,
                generation: self.table.binding_revision,
            };
            match request.key.target() {
                FocusTarget::Row(key) => access.allows(
                    &self.rows,
                    &self.row_eligibility,
                    key,
                    Interaction::Activate,
                ),
                FocusTarget::Cell(key) => {
                    access.allows(
                        &self.rows,
                        &self.row_eligibility,
                        &TableRowKey::Data(key.row.clone()),
                        Interaction::Activate,
                    ) && access.allows(
                        &self.cells,
                        &self.cell_eligibility,
                        key,
                        Interaction::Activate,
                    )
                }
            }
        });
        self.focus_ready
            .retain(|seat, _| self.focus.get(*seat).is_some());
        self.retain_scroll_requests();
    }

    fn retain_scroll_requests(&mut self) {
        self.scroll_requests.retain(|(seat, sequence)| {
            self.focus
                .get(*seat)
                .is_some_and(|request| request.sequence == *sequence)
        });
    }

    fn refresh_scroll_requests(&mut self) {
        self.scroll_requests.clear();
        self.scroll_requests.extend(
            self.focus
                .iter()
                .filter(|request| {
                    request.key.reveal && !self.focus_ready.contains_key(&request.seat)
                })
                .map(|request| (request.seat, request.sequence)),
        );
    }

    pub(super) fn stage_focus(
        &mut self,
        tree: &UiTree,
        window: &TableWindow,
        existing: &[(SeatId, OccupantId)],
    ) {
        self.focus_ready.clear();
        for request in self.focus.iter() {
            let target = request.key.target();
            let (Some([x, y, width, height]), Some(occupant)) = (
                self.focus_rect(window, target),
                target.occupant(&self.rows, &self.cells),
            ) else {
                continue;
            };
            let node = occupant.node();
            let already_laid_out = existing.contains(&(request.seat, occupant))
                && tree.settled_layout_revision() != 0
                && tree
                    .bounds(self.root)
                    .zip(tree.bounds(node))
                    .is_some_and(|(root, bounds)| {
                        [
                            bounds.x - root.x,
                            bounds.y - root.y,
                            bounds.width,
                            bounds.height,
                        ]
                        .into_iter()
                        .map(f64::from)
                        .zip([x, y, width, height])
                        .all(|(actual, planned)| (actual - planned).abs() < 0.01)
                    })
                && laid_out_clips_allow_focus(tree, self.root, node);
            self.focus_ready.insert(
                request.seat,
                ReadyFocus {
                    sequence: request.sequence,
                    occupant,
                    wait_for_layout: (!already_laid_out).then(|| tree.settled_layout_revision()),
                },
            );
        }
        self.reveal_viewport = Some(window.into());
        self.refresh_scroll_requests();
    }

    fn focus_rect(&self, window: &TableWindow, target: &FocusTarget) -> Option<[f64; 4]> {
        let key = target.row();
        let index = self.table.row_index(&key)?;
        let slot = window
            .rows
            .binary_search_by_key(&index, |row| row.index)
            .ok()?;
        let row = &window.rows[slot];
        let clip = if row.sticky {
            0.0..window.sticky_inset
        } else {
            window.sticky_inset..window.viewport[1]
        };
        if !row.visible || row.row.key != key || !band_fits_clip(row.y, row.height, clip) {
            return None;
        }
        let (x, width) = match target {
            FocusTarget::Row(_) => (0.0, window.viewport[0]),
            FocusTarget::Cell(key) => {
                let rank = self.table.column_view().rank(&key.column)?;
                let slot = window
                    .columns
                    .binary_search_by_key(&rank, |column| column.index)
                    .ok()?;
                let column = &window.columns[slot];
                let x = column_x(window, column, self.table.direction);
                if !column.visible
                    || column.key != key.column
                    || !band_fits_clip(x, column.width, window.column_clip(column.pin))
                {
                    return None;
                }
                (x, column.width)
            }
        };
        Some([x, row.y, width, row.height])
    }

    /// Commits the staged slot after the host has laid out its surface.
    pub fn settle_focus(&mut self, tree: &mut UiTree) {
        self.commit_ready_focus(tree, true);
    }

    pub(super) fn commit_ready_focus(&mut self, tree: &mut UiTree, layout_completed: bool) {
        self.validate_focus_requests(tree);
        self.focus.retain(|request| {
            let Some(ready) = self.focus_ready.get(&request.seat) else {
                return true;
            };
            if !layout_completed && ready.wait_for_layout == Some(tree.settled_layout_revision()) {
                return true;
            }
            if ready.sequence != request.sequence
                || request.key.target().occupant(&self.rows, &self.cells) != Some(ready.occupant)
            {
                return false;
            }
            let Some(node) = request
                .resolve_occupant(tree, ready.occupant)
                .filter(|&node| within(tree, node, self.root))
            else {
                return false;
            };
            if !laid_out_clips_allow_focus(tree, self.root, node) {
                return true;
            }
            if !tree.navigate_focus_for_seat(request.surface, request.seat, node) {
                let _ = tree.set_focus_for_seat(request.surface, request.seat, node);
            }
            false
        });
        self.focus_ready
            .retain(|seat, _| self.focus.get(*seat).is_some());
        self.retain_scroll_requests();
        self.publish_active_descendant(tree);
    }

    pub(super) fn publish_active_descendant(&self, tree: &mut UiTree) {
        let Some(root) = self.semantic_root else {
            return;
        };
        let active = tree.focused().filter(|node| {
            within(tree, *node, self.root)
                && (slot_target(&self.row_targets, tree, *node).is_some()
                    || slot_target(&self.cell_targets, tree, *node).is_some())
                && tree.focus_surface(SeatId::PRIMARY).is_some_and(|surface| {
                    tree.can_interact_for_seat(
                        surface,
                        SeatId::PRIMARY,
                        *node,
                        Interaction::Activate,
                    )
                })
        });
        if let Some(mut sem) = tree.authored_semantics(root).cloned()
            && sem.active_descendant != active
        {
            sem.active_descendant = active;
            tree.node_mut(root)
                .and_then(|mut node| node.set_semantics(Some(sem)))
                .unwrap_or_default();
        }
    }

    pub(super) fn row_eligible(
        &self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        key: &TableRowKey,
        intent: Interaction,
    ) -> bool {
        self.interaction(tree, surface, seat)
            .allows(&self.rows, &self.row_eligibility, key, intent)
    }

    pub(super) fn interaction<'a>(
        &self,
        tree: &'a UiTree,
        surface: NodeId,
        seat: SeatId,
    ) -> TableInteraction<'a> {
        TableInteraction {
            tree,
            root: self.root,
            surface,
            seat,
            generation: self.table.binding_revision,
        }
    }

    pub(super) fn select_row_for_seat(
        &mut self,
        access: TableInteraction<'_>,
        key: &RowKey,
        op: SelectionOp,
    ) -> bool {
        let (pool, disabled) = (&self.rows, &self.row_eligibility);
        self.table
            .select_projected_row(access.seat, key, op, |key| {
                access.allows(
                    pool,
                    disabled,
                    &TableRowKey::Data(key.clone()),
                    Interaction::Activate,
                )
            })
    }

    pub(super) fn select_cell_for_seat(
        &mut self,
        access: TableInteraction<'_>,
        key: &CellKey,
        op: SelectionOp,
    ) -> bool {
        // A resident target can be re-enabled between reconciliation and dispatch.
        if op == SelectionOp::Extend
            || self.table.disabled_rows.contains(&key.row)
            || self.table.mounted_disabled_cells.contains(key)
        {
            self.snapshot_slot_eligibility(access.tree);
        }
        let (rows, cells, row_eligibility, cell_eligibility) = (
            &self.rows,
            &self.cells,
            &self.row_eligibility,
            &self.cell_eligibility,
        );
        self.table
            .select_projected_cell(access.seat, key, op, |key| {
                access.allows(
                    rows,
                    row_eligibility,
                    &TableRowKey::Data(key.row.clone()),
                    Interaction::Activate,
                ) && access.allows(cells, cell_eligibility, key, Interaction::Activate)
            })
    }

    pub(super) fn focused_item(&self, tree: &UiTree, seat: SeatId) -> Option<FocusTarget> {
        let node = tree.focused_for_seat(seat)?;
        if node == self.root {
            self.focus
                .get(seat)
                .map(|request| request.key.target().clone())
        } else if !within(tree, node, self.root) {
            None
        } else if let Some(key) = slot_target(&self.cell_targets, tree, node) {
            Some(FocusTarget::Cell(key.clone()))
        } else {
            slot_target(&self.row_targets, tree, node)
                .cloned()
                .map(FocusTarget::Row)
        }
    }

    /// Takes a model-validated reveal offset for hosts that report focus and surface transitions.
    /// Use [`Self::take_scroll_request_in`] when the receiving tree is available.
    pub fn take_scroll_request(&mut self) -> Option<f64> {
        self.take_scroll_offsets(None, None)
            .map(|offsets| offsets[1])
    }

    pub(super) fn take_scroll_offsets(
        &mut self,
        tree: Option<&UiTree>,
        viewport_override: Option<RevealViewport>,
    ) -> Option<[f64; 2]> {
        if let Some(tree) = tree {
            self.validate_focus_requests(tree);
        } else {
            self.validate_focus_model();
            self.retain_scroll_requests();
        }
        let RevealViewport {
            scroll,
            size: viewport,
            sticky_groups,
        } = viewport_override.or(self.reveal_viewport)?;
        if self.scroll_requests.is_empty() {
            return None;
        }
        while let Some((seat, _)) = self.scroll_requests.pop() {
            let request = self.focus.get(seat)?;
            let key = request.key.target().row();
            let index = request.key.row_index(&self.table)?;
            let Some(y) = self.table.reveal_row(
                index,
                scroll[1],
                viewport[1],
                sticky_groups && matches!(key, TableRowKey::Data(_)),
            ) else {
                continue;
            };
            let x = match request.key.target() {
                FocusTarget::Row(_) => scroll[0],
                FocusTarget::Cell(key) => {
                    if !self
                        .table
                        .column_view()
                        .can_reveal(&key.column, viewport[0])
                    {
                        continue;
                    }
                    self.table
                        .column_view()
                        .reveal(&key.column, scroll[0], viewport[0])
                }
            };
            self.table.last_scroll_x = None;
            self.table.last_scroll_y = None;
            self.table.last_at_tail = false;
            return Some([x, y]);
        }
        None
    }

    /// Validates live seat focus before taking the reveal offset.
    pub fn take_scroll_request_in(&mut self, tree: &UiTree) -> Option<f64> {
        self.take_scroll_offsets_in(tree).map(|offsets| offsets[1])
    }

    /// Takes both reveal offsets for hosts with keyboard navigation between body cells.
    pub fn take_scroll_offsets_in(&mut self, tree: &UiTree) -> Option<[f64; 2]> {
        self.take_scroll_offsets(Some(tree), None)
    }

    /// Reports a focus ownership transition, including changes between input passes.
    pub fn note_focus_ownership_changed(&mut self, seat: SeatId) {
        self.focus.note_focus_ownership_changed(seat);
        self.focus.cancel(seat);
        self.focus_ready.remove(&seat);
        self.refresh_scroll_requests();
    }

    /// Reports a transition of the presenting surface, including a window blur.
    pub fn note_surface_presentation_changed(&mut self, surface: NodeId) {
        self.focus.note_surface_presentation_changed(surface);
        self.focus.retain(|request| request.surface != surface);
        self.focus_ready
            .retain(|seat, _| self.focus.get(*seat).is_some());
        self.refresh_scroll_requests();
    }
}

impl Table {
    // Preserve sparse restrictions for lazy selection after a slot is recycled.
    pub(super) fn record_row(
        &mut self,
        cache: &mut CachedEligibility<TableRowKey>,
        key: &TableRowKey,
        inherited: SemanticsFlags,
        flags: SemanticsFlags,
    ) {
        let selectable = record_eligibility(cache, key, self.binding_revision, inherited, flags);
        if let TableRowKey::Data(row) = key {
            let changed = if selectable {
                self.disabled_rows.remove(row)
            } else {
                self.disabled_rows.insert(row.clone())
            };
            if changed {
                self.invalidate_row_eligibility();
            }
        }
    }

    pub(super) fn record_cell(
        &mut self,
        cache: &mut CachedEligibility<CellKey>,
        key: &CellKey,
        inherited: SemanticsFlags,
        flags: SemanticsFlags,
    ) {
        if record_eligibility(cache, key, self.binding_revision, inherited, flags) {
            self.mounted_disabled_cells.remove(key);
        } else {
            self.mounted_disabled_cells.insert(key.clone());
        }
    }
}

fn record_eligibility<K: Eq + Hash + Clone>(
    cache: &mut CachedEligibility<K>,
    key: &K,
    generation: u64,
    inherited: SemanticsFlags,
    semantics: SemanticsFlags,
) -> bool {
    let (mut flags, mut read_only) = cache
        .get(key, generation)
        .unwrap_or((ItemEligibility::all(), false));
    if NodeEligibility::projects_semantics(inherited) {
        flags.set(
            ItemEligibility::VISIBLE,
            NodeEligibility::projects_semantics(semantics),
        );
    }
    if !inherited.contains(SemanticsFlags::DISABLED) {
        flags.set(
            ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
            !semantics.contains(SemanticsFlags::DISABLED),
        );
    }
    if !inherited.contains(SemanticsFlags::READ_ONLY) {
        read_only = semantics.contains(SemanticsFlags::READ_ONLY);
    }
    cache.record(key, generation, flags, read_only);
    flags.is_selectable()
}

fn band_fits_clip(start: f64, size: f64, clip: Range<f64>) -> bool {
    let available = clip.end - clip.start;
    let overlap = (start + size).min(clip.end) - start.max(clip.start);
    overlap > 0.0 && overlap + 0.0001 >= size.min(available)
}

fn laid_out_clips_allow_focus(tree: &UiTree, root: NodeId, node: NodeId) -> bool {
    let Some(bounds) = tree.bounds(node) else {
        return false;
    };
    successors(tree.parent(node), |&parent| tree.parent(parent))
        .take_while(|&parent| parent != root)
        .filter(|&parent| tree.style(parent).is_some_and(|style| style.clip_children))
        .all(|parent| {
            tree.bounds(parent).is_some_and(|clip| {
                band_fits_clip(
                    f64::from(bounds.y),
                    f64::from(bounds.height),
                    f64::from(clip.y)..f64::from(clip.y + clip.height),
                ) && (bounds.width == 0.0
                    || band_fits_clip(
                        f64::from(bounds.x),
                        f64::from(bounds.width),
                        f64::from(clip.x)..f64::from(clip.x + clip.width),
                    ))
            })
        })
}
