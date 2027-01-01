use std::iter::successors;

use fret_base::NodeSlotToken;
use fret_core::{
    InputDeviceId, InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, OccupantId,
    PointerButton, PointerFilter, PointerId, SeatStamp, TransactionId, UiTree,
    behaviors::Interaction,
    input::{DropZone, PointerCapture, PointerLease, PointerRoute, SlopDragLease},
};

use super::{MountedTable, headers::resize_from_left, position, within};
use crate::{
    ColumnKey, ColumnOrderChange, ColumnPin, MarqueeTarget, Table, TableColumnMove, TableMarquee,
    TableRowKey, TableWindow, VisibleColumn,
    auto_fit::{AUTO_FIT_SAMPLE_LIMIT, AutoFitRequest, text_probes},
    marquee::MarqueeViewport,
};

/// The proposed insertion edge in viewport pixels. The skin may paint this projection.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDropSlot {
    pub(crate) movement: TableColumnMove,
    pub(crate) pin: ColumnPin,
    pub(crate) x: f64,
}

impl ColumnDropSlot {
    /// Creates a projected insertion edge.
    pub const fn new(movement: TableColumnMove, pin: ColumnPin, x: f64) -> Self {
        Self { movement, pin, x }
    }

    /// Keyed reorder to apply if the pointer is released here.
    pub const fn movement(&self) -> &TableColumnMove {
        &self.movement
    }

    /// Pane containing the insertion marker.
    pub const fn pin(&self) -> ColumnPin {
        self.pin
    }

    /// Horizontal marker position relative to the viewport.
    pub const fn x(&self) -> f64 {
        self.x
    }
}

#[derive(Debug)]
pub(super) struct PointerGesture {
    drag: SlopDragLease,
    origin: OccupantId,
    point: [f32; 2],
    revision: u64,
    kind: GestureKind,
}

#[derive(Debug)]
enum GestureKind {
    Column(ColumnKey),
    Marquee(TableMarquee),
}

impl MountedTable {
    /// Current column drop slot while a header is being dragged.
    pub fn column_drop_slot(&self) -> Option<&ColumnDropSlot> {
        self.drop_slot.as_ref()
    }

    /// Takes the author-order update committed on the last header release.
    pub fn take_column_order_change(&mut self) -> Option<ColumnOrderChange> {
        self.column_order_change.take()
    }

    /// Takes a double-click's measurement request once. Apply it with the retained
    /// `TextLayoutCache`, then recompute and reconcile the window.
    pub fn take_auto_fit_request(&mut self) -> Option<AutoFitRequest> {
        self.auto_fit.take()
    }

    /// Active content-space marquee for painting by an external skin.
    pub fn marquee(&self) -> Option<TableMarquee> {
        let gesture = self
            .gesture
            .as_ref()
            .filter(|gesture| gesture.drag.is_active())?;
        match gesture.kind {
            GestureKind::Marquee(rect) => Some(rect),
            _ => None,
        }
    }

    /// Requests a deterministic edge-scroll step for the active marquee. The host
    /// supplies the edge margin and maximum scroll distance for this tick. Feed the
    /// offsets into the next window and reconcile to extend the selection in place.
    pub fn marquee_scroll_request(
        &self,
        tree: &UiTree,
        margin: f64,
        step: f64,
    ) -> Option<[f64; 2]> {
        if !margin.is_finite() || margin <= 0.0 || !step.is_finite() || step <= 0.0 {
            return None;
        }
        let gesture = self.gesture.as_ref().filter(|gesture| {
            gesture.drag.is_active()
                && gesture.drag.pointer_lease().has_capture(tree)
                && self.gesture_current(tree, gesture)
        })?;
        let GestureKind::Marquee(rect) = gesture.kind else {
            return None;
        };
        let viewport = self.gesture_viewport.as_ref()?;
        let mut direction =
            viewport.scroll_direction(local_point(tree, self.root, gesture.point)?, margin);
        if rect.target == MarqueeTarget::Rows {
            direction[0] = 0.0;
        }
        let limit = viewport.scroll_limit();
        let scroll = std::array::from_fn(|axis| {
            (viewport.scroll[axis] + step * direction[axis]).clamp(0.0, limit[axis])
        });
        (scroll != viewport.scroll).then_some(scroll)
    }

    pub(super) fn queue_auto_fit(&mut self, tree: &UiTree, column: &ColumnKey, divider: NodeId) {
        let mut probes = self
            .header_targets
            .iter()
            .find(|(_, target)| *target == column)
            .map_or_else(Vec::new, |(&header, _)| text_probes(tree, header));
        let mut template = None;
        let mut seen = std::collections::HashSet::new();
        // Use stable projected order for measurements and sample selection.
        let mut resident: Vec<_> = self
            .cells
            .slots()
            .filter(|(key, _)| key.column == *column)
            .collect();
        resident.sort_by_key(|(key, _)| self.table.data_index(&key.row));
        for (key, node) in resident {
            if let Some(occupant) = self.cells.slot_token(key).map(NodeSlotToken::occupant)
                && occupant.is_live_in(tree)
                && within(tree, node, self.root)
            {
                let cell = text_probes(tree, node);
                if !cell.is_empty() {
                    seen.insert(key.row.clone());
                    if template.is_none() {
                        template = cell.first().cloned();
                    }
                    probes.extend(cell);
                }
            }
        }
        let template = template
            .or_else(|| probes.first().cloned())
            .unwrap_or_else(|| crate::auto_fit::FitProbe::fallback(tree, divider));
        self.table.prepare_rows();
        let rows = self.table.projected_rows.as_slice();
        let spans = self
            .table
            .engine
            .prepared()
            .and_then(gridloom_core::PreparedView::group_spans)
            .and_then(|groups| groups.spans_by_depth().first())
            .map_or(&[][..], Vec::as_slice);
        let data_count = rows.len() - spans.len();
        let count = data_count.min(AUTO_FIT_SAMPLE_LIMIT);
        for sample in 0..count {
            let index = if count == 1 {
                0
            } else {
                sample * (data_count - 1) / (count - 1)
            };
            // Find the number of group headers preceding this data-only ordinal.
            let mut before = 0;
            let mut end = spans.len();
            while before < end {
                let middle = before + (end - before) / 2;
                if spans[middle].start_rank.0 as usize - middle <= index {
                    before = middle + 1;
                } else {
                    end = middle;
                }
            }
            let TableRowKey::Data(key) = &rows[index + before].key else {
                unreachable!("data ordinal")
            };
            if !seen.contains(key)
                && let Some(value) = self.table.row(key).and_then(|row| row.cell(column))
            {
                probes.push(template.sample(value));
            }
        }
        self.auto_fit = Some(AutoFitRequest::new(
            tree,
            column.clone(),
            &self.table,
            probes,
        ));
    }

    pub(super) fn refresh_gesture_window(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        columns: &[VisibleColumn],
    ) {
        let mut viewport = MarqueeViewport::from(window);
        viewport.set_direction(self.table.direction);
        let changed =
            self.gesture_viewport.as_ref() != Some(&viewport) || self.gesture_columns != columns;
        self.gesture_viewport = Some(viewport);
        if changed {
            self.gesture_columns.clear();
            self.gesture_columns.extend_from_slice(columns);
        }
        if let Some(mut gesture) = self.gesture.take() {
            let active = gesture.drag.is_active();
            if !self.gesture_current(tree, &gesture)
                || active && !gesture.drag.pointer_lease().has_capture(tree)
            {
                self.end_pointer_gesture(tree, gesture, active, false);
            } else {
                if changed && active {
                    self.update_pointer_gesture(tree, &mut gesture);
                }
                self.gesture = Some(gesture);
            }
        }
    }

    pub(super) fn handle_pointer_gesture(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let route = PointerRoute::from_response(tree.interaction_root(self.root), event, response);
        if let Some(mut gesture) = self.gesture.take() {
            let lease = gesture.drag.pointer_lease();
            let active = gesture.drag.is_active();
            if lease.is_stale_termination(tree, route) {
                self.gesture = Some(gesture);
                return false;
            }
            let cancelled = lease.matches_cancel(route);
            if cancelled || !self.gesture_current(tree, &gesture) {
                self.end_pointer_gesture(tree, gesture, active, false);
                response.consumed |= active && cancelled;
                return active;
            }
            if let InputEvent::PointerUp { point, button, .. } = *event
                && lease.matches_input(route)
                && button == lease.button()
            {
                if active {
                    let commit =
                        released_to_owner(tree, lease, route, response.released_pointer_capture());
                    if commit {
                        gesture.point = point;
                        self.update_pointer_gesture(tree, &mut gesture);
                    }
                    self.end_pointer_gesture(tree, gesture, active, commit);
                    response.consumed = true;
                    return true;
                }
                return false;
            }
            let moved = gesture.drag.update(tree, route);
            if !gesture.drag.is_armed() && !gesture.drag.is_active() {
                response.consumed |= active
                    && lease.matches_input(route)
                    && matches!(event, InputEvent::PointerMove { .. });
                self.end_pointer_gesture(tree, gesture, active, false);
                return active;
            }
            if moved && let InputEvent::PointerMove { point, .. } = *event {
                gesture.point = point;
                self.update_pointer_gesture(tree, &mut gesture);
                response.consumed = true;
            }
            self.gesture = Some(gesture);
            return moved;
        }
        let InputEvent::PointerDown {
            id,
            button: PointerButton::Primary,
            point,
            ..
        } = *event
        else {
            return false;
        };
        if route.is_cleanup_only() || self.resize.is_some() || matches!(id, PointerId::Touch(_)) {
            return false;
        }
        let Some(node) = response.target else {
            return false;
        };
        let header = successors(Some(node), |&node| tree.parent(node))
            .find_map(|node| Some((node, self.header_targets.get(&node)?.clone())));
        let (owner, kind) = if let Some((header, column)) = header {
            (header, GestureKind::Column(column))
        } else {
            let Some(target) = self.table.marquee_target() else {
                return false;
            };
            // Body taps and interactive descendants retain their ordinary activation.
            if node != self.root
                && !self.row_targets.contains_key(&node)
                && !self.cell_targets.contains_key(&node)
            {
                return false;
            }
            if tree.is_text_editing(node) {
                return false;
            }
            let Some(start) = self.gesture_viewport.as_ref().and_then(|viewport| {
                Some(viewport.content_point(local_point(tree, self.root, point)?))
            }) else {
                return false;
            };
            (
                node,
                GestureKind::Marquee(TableMarquee {
                    target,
                    start,
                    end: start,
                }),
            )
        };
        let capture_owner = match kind {
            GestureKind::Column(_) => owner,
            GestureKind::Marquee(_) => self.root,
        };
        let (Some(origin), Some(lease)) = (
            tree.occupant_id(owner),
            PointerLease::new(tree, route, capture_owner),
        ) else {
            return false;
        };
        self.gesture = Some(PointerGesture {
            drag: SlopDragLease::new(tree, lease, point),
            origin,
            point,
            revision: self.table.geometry_revision,
            kind,
        });
        false
    }

    fn gesture_current(&self, tree: &UiTree, gesture: &PointerGesture) -> bool {
        let lease = gesture.drag.pointer_lease();
        if gesture.revision != self.table.geometry_revision
            || !lease.is_live(tree)
            || gesture.drag.is_armed() && !gesture.origin.is_live_in(tree)
        {
            return false;
        }
        match &gesture.kind {
            GestureKind::Column(column) => self
                .header_targets
                .get(&lease.owner().node())
                .is_some_and(|target| target == column),
            GestureKind::Marquee(_) => {
                gesture.drag.is_active() || within(tree, gesture.origin.node(), self.root)
            }
        }
    }

    fn update_pointer_gesture(&mut self, tree: &mut UiTree, gesture: &mut PointerGesture) {
        let Some(point) = local_point(tree, self.root, gesture.point) else {
            return;
        };
        let lease = gesture.drag.pointer_lease();
        match &mut gesture.kind {
            GestureKind::Column(column) => {
                self.drop_slot = self.drop_slot_at(column, point[0]);
                self.paint_drop_slot(tree, lease.owner().node());
            }
            GestureKind::Marquee(rect) => {
                let Some(viewport) = &self.gesture_viewport else {
                    return;
                };
                rect.end = viewport.content_point(point);
                // Synchronize live restrictions before merging the offscreen vetoes.
                self.snapshot_slot_eligibility(tree);
                let seat = lease.seat();
                let access = self.interaction(tree, tree.interaction_root(self.root), seat);
                let (rows, cells, row_eligibility, cell_eligibility) = (
                    &self.rows,
                    &self.cells,
                    &self.row_eligibility,
                    &self.cell_eligibility,
                );
                // Offscreen keys inherit root access and the table's cached restrictions.
                // Only a resident slot can add a live, seat-specific veto.
                if !tree.can_interact_for_seat(
                    tree.interaction_root(self.root),
                    seat,
                    self.root,
                    Interaction::Activate,
                ) {
                    self.table.cancel_marquee(seat, rect.target);
                    return;
                }
                let row_allowed = |key: &TableRowKey| {
                    access.allows(rows, row_eligibility, key, Interaction::Activate)
                };
                self.table.preview_marquee_with(
                    seat,
                    *rect,
                    |key| row_allowed(&TableRowKey::Data(key.clone())),
                    self.row_targets.values().filter_map(|(key, _)| match key {
                        TableRowKey::Data(row) if !row_allowed(key) => Some(row),
                        _ => None,
                    }),
                    self.cell_targets.values().filter_map(|(key, _)| {
                        (!access.allows(cells, cell_eligibility, key, Interaction::Activate))
                            .then_some(key)
                    }),
                );
            }
        }
    }

    fn drop_slot_at(&self, source: &ColumnKey, x: f64) -> Option<ColumnDropSlot> {
        let pin = self.table.column(source)?.pin;
        let viewport = self.gesture_viewport.as_ref()?;
        let clip = match pin {
            ColumnPin::Left => 0.0..viewport.center_clip.start,
            ColumnPin::None => viewport.center_clip.clone(),
            ColumnPin::Right => viewport.center_clip.end..viewport.size[0],
        };
        if x < clip.start || x > clip.end || clip.is_empty() {
            return None;
        }
        let mut visible = self
            .gesture_columns
            .iter()
            .filter(|column| column.pin == pin && column.visible);
        let rtl = pin == ColumnPin::None && viewport.direction.is_rtl();
        let mut next = || {
            if rtl {
                visible.next_back()
            } else {
                visible.next()
            }
        };
        let mut last = next()?;
        let (target, zone, edge) = loop {
            let start = last.x.max(clip.start);
            let end = (last.x + last.width).min(clip.end);
            if x < (start + end) * 0.5 {
                break (
                    last,
                    if rtl {
                        DropZone::After
                    } else {
                        DropZone::Before
                    },
                    start,
                );
            }
            if let Some(column) = next() {
                last = column;
            } else {
                break (
                    last,
                    if rtl {
                        DropZone::Before
                    } else {
                        DropZone::After
                    },
                    end,
                );
            }
        };
        let movement = TableColumnMove {
            source: source.clone(),
            target: target.key.clone(),
            zone,
        };
        self.table.relative_move_indices(&movement)?;
        Some(ColumnDropSlot {
            movement,
            pin,
            x: edge,
        })
    }

    fn paint_drop_slot(&mut self, tree: &mut UiTree, heading: NodeId) {
        let Some(slot) = &self.drop_slot else {
            self.clear_drop_indicator(tree);
            return;
        };
        let Some(header) = tree.parent(heading).and_then(|clip| tree.parent(clip)) else {
            return;
        };
        let Some(height) = tree.bounds(header).map(|bounds| f64::from(bounds.height)) else {
            return;
        };
        let color =
            tree.node_foreground(tree.children(heading).first().copied().unwrap_or(heading));
        let node = if let Some(node) = self
            .drop_indicator
            .filter(|&node| tree.kind(node).is_some())
        {
            if let Ok(mut marker) = tree.node_mut(node) {
                let _ = marker.edit_style(|style| style.background = color);
            }
            node
        } else {
            let Ok(node) = tree.spawn_child(
                header,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.pointer_filter = PointerFilter::IgnoreTree;
                    style.background = color;
                    style.z_index = 2;
                }),
            ) else {
                return;
            };
            self.drop_indicator = Some(node);
            node
        };
        let x = slot.x.clamp(
            0.0,
            (self.gesture_viewport.as_ref().map_or(0.0, |v| v.size[0]) - 2.0).max(0.0),
        );
        let _ = position(tree, node, [x, 0.0, 2.0, height]);
    }

    fn clear_drop_indicator(&mut self, tree: &mut UiTree) {
        if let Some(node) = self.drop_indicator.take() {
            let _ = tree.remove_subtree(node);
        }
    }

    fn end_pointer_gesture(
        &mut self,
        tree: &mut UiTree,
        mut gesture: PointerGesture,
        active: bool,
        commit: bool,
    ) {
        let seat = gesture.drag.pointer_lease().seat();
        if active {
            match gesture.kind {
                GestureKind::Column(_) => {
                    if commit && let Some(slot) = &self.drop_slot {
                        self.column_order_change = self.table.apply_column_move(&slot.movement);
                    }
                }
                GestureKind::Marquee(rect) => {
                    if commit {
                        self.table.finish_marquee(seat, rect.target);
                    } else {
                        self.table.cancel_marquee(seat, rect.target);
                    }
                }
            }
        }
        gesture.drag.end(tree);
        self.drop_slot = None;
        self.clear_drop_indicator(tree);
    }

    pub(super) fn cancel_pointer_gesture(&mut self, tree: &mut UiTree) {
        if let Some(gesture) = self.gesture.take() {
            let active = gesture.drag.is_active();
            self.end_pointer_gesture(tree, gesture, active, false);
        }
    }
}

fn local_point(tree: &UiTree, node: NodeId, point: [f32; 2]) -> Option<[f64; 2]> {
    let [x, y] = tree.layout_point(node, point)?;
    let bounds = tree.bounds(node)?;
    let point = [f64::from(x - bounds.x), f64::from(y - bounds.y)];
    point.into_iter().all(f64::is_finite).then_some(point)
}

#[derive(Debug)]
pub(super) struct Resize {
    lease: PointerLease,
    column: ColumnKey,
    column_revision: TransactionId,
    x: f32,
    width: f32,
    manual_width: Option<u32>,
    direction: f64,
    pin: ColumnPin,
    point: [f32; 2],
    slop: f32,
    dragged: bool,
    double_click: bool,
}

#[derive(Debug)]
pub(super) struct ResizeClick {
    seat: SeatStamp,
    device: InputDeviceId,
    pointer: PointerId,
    occupant: OccupantId,
    column: ColumnKey,
    point: [f32; 2],
    at: f64,
}

impl Resize {
    fn column_is_current(&self, table: &Table) -> bool {
        table.columns.revision(&self.column) == Some(self.column_revision)
    }

    pub(super) fn captured(&self, tree: &UiTree) -> bool {
        self.lease.has_capture(tree)
    }

    pub(super) fn divider(&self) -> NodeId {
        self.lease.owner().node()
    }

    fn update(&mut self, tree: &UiTree, table: &mut Table, root: NodeId, point: [f32; 2]) {
        self.dragged |= pointer_distance(self.point, point) > self.slop;
        if self.dragged
            && let Some([x, _]) = tree.layout_point(root, point)
        {
            self.apply(table, x);
        }
    }

    fn apply(&self, table: &mut Table, x: f32) {
        let size = f64::from(self.width) + (f64::from(x) - f64::from(self.x)) * self.direction;
        table.resize_column(&self.column, size);
    }
}

impl MountedTable {
    /// Call after dispatch to route sorting, column drags, resizing, and body marquees.
    /// A double-click queues a request for `take_auto_fit_request`.
    /// Recompute and reconcile the window after a handled input.
    pub fn handle_input(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        if self.handle_resize_input(tree, None, event, response) {
            return true;
        }
        if self.handle_pointer_gesture(tree, event, response) {
            return true;
        }
        let Some(column) = tree
            .input_activation()
            .and_then(|node| self.sort_targets.get(&node))
            .cloned()
        else {
            return false;
        };
        let surface = tree.interaction_root(self.root);
        let handled = !response.suppressed
            && self.sort_header(
                &column,
                tree.input_modifiers_for_seat(surface, response.seat).shift,
            );
        response.consumed |= handled;
        handled
    }

    /// Call after `UiTree::dispatch`. On primary down, supply the skin's divider node and
    /// its column key, or pass `None` to use the default skin's registered divider.
    /// Subsequent events use the captured divider, even outside its bounds.
    /// Right-pinned and RTL center columns resize from their left edge. Primary up commits the gesture.
    /// Cancellation restores the starting width while its column specification remains current.
    pub fn handle_resize_input(
        &mut self,
        tree: &mut UiTree,
        divider: Option<(NodeId, &str)>,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let route = PointerRoute::from_response(tree.interaction_root(self.root), event, response);
        if let Some(mut resize) = self.resize.take() {
            let lease = resize.lease;
            let owns_pointer = lease.matches_input(route) && !route.is_cleanup_only();
            let cancelled = lease.matches_cancel(route) && !lease.is_stale_termination(tree, route);
            let released = owns_pointer
                && matches!(event, InputEvent::PointerUp { button, .. } if *button == lease.button());
            let live_column = self
                .table
                .column(&resize.column)
                .is_some_and(|column| column.visible && column.pin == resize.pin);
            if cancelled
                || !lease.is_live(tree)
                || !live_column
                || !resize.column_is_current(&self.table)
                || !self.owns_divider(tree, resize.divider())
            {
                self.resize = Some(resize);
                let rolled_back = self.cancel_resize(tree);
                response.consumed |= cancelled || rolled_back && released;
                if cancelled || rolled_back {
                    return true;
                }
            } else if resize.captured(tree) {
                let movement = owns_pointer && matches!(event, InputEvent::PointerMove { .. });
                if movement && let InputEvent::PointerMove { point, .. } = *event {
                    resize.update(tree, &mut self.table, self.root, point);
                    response.consumed = true;
                }
                self.resize = Some(resize);
                return movement;
            } else {
                let commit = released
                    && released_to_owner(tree, lease, route, response.released_pointer_capture());
                if commit && let InputEvent::PointerUp { point, .. } = *event {
                    resize.update(tree, &mut self.table, self.root, point);
                    if !resize.dragged {
                        if resize.double_click {
                            self.queue_auto_fit(tree, &resize.column, resize.divider());
                        } else {
                            self.last_resize_click = Some(ResizeClick {
                                seat: lease.seat_stamp(),
                                device: lease.device(),
                                pointer: lease.pointer(),
                                occupant: lease.owner(),
                                column: resize.column,
                                point,
                                at: tree.input_time(),
                            });
                        }
                    }
                } else {
                    self.resize = Some(resize);
                    let rolled_back = self.cancel_resize(tree);
                    response.consumed |= rolled_back && released;
                    return rolled_back;
                }
                response.consumed = true;
                return true;
            }
        }
        let InputEvent::PointerDown {
            id,
            button: PointerButton::Primary,
            point,
            ..
        } = *event
        else {
            return false;
        };
        let previous_click = self.last_resize_click.take();
        if route.is_cleanup_only() || self.gesture.is_some() {
            return false;
        }
        let Some(target) = response.target else {
            return false;
        };
        let divider = divider.or_else(|| {
            successors(Some(target), |&node| tree.parent(node))
                .find_map(|node| Some((node, self.resize_targets.get(&node)?.as_str())))
        });
        let Some((divider, column)) = divider else {
            return false;
        };
        let Some(col) = self
            .table
            .column(column)
            .filter(|col| col.visible && col.min_size < col.max_size)
        else {
            return false;
        };
        let Some([x, _]) = tree
            .layout_point(self.root, point)
            .filter(|point| point[0].is_finite())
        else {
            return false;
        };
        if !within(tree, target, divider) || !self.owns_divider(tree, divider) {
            return false;
        }
        let (Some(mut lease), Some(column_revision)) = (
            PointerLease::new(tree, route, target)
                .filter(|lease| lease.has_capture(tree))
                .and_then(|lease| lease.for_owner(tree, divider)),
            self.table.columns.revision(column),
        ) else {
            return false;
        };
        let slop = tree.gesture_slop(id);
        let double_click = previous_click.is_some_and(|click| {
            tree.is_seat_stamp_live(click.seat)
                && click.seat == lease.seat_stamp()
                && click.device == lease.device()
                && click.pointer == id
                && click.occupant == lease.owner()
                && click.column == col.key
                && (0.0..=0.5).contains(&(tree.input_time() - click.at))
                && pointer_distance(click.point, point) <= slop
        });
        if !lease.claim_pressed(tree, None) {
            return false;
        }
        let resize = Resize {
            lease,
            pin: col.pin,
            point,
            slop,
            dragged: false,
            double_click,
            column: col.key.clone(),
            column_revision,
            x,
            width: col.size,
            manual_width: self.table.manual_column_width(column),
            direction: if resize_from_left(col.pin, tree.resolved_layout_direction(self.root)) {
                -1.0
            } else {
                1.0
            },
        };
        self.auto_fit = None;
        self.resize = Some(resize);
        response.consumed = true;
        true
    }

    fn owns_divider(&self, tree: &UiTree, divider: NodeId) -> bool {
        within(tree, divider, self.root)
            || self.semantic_root.is_some_and(|root| {
                self.resize_targets.contains_key(&divider) && within(tree, divider, root)
            })
    }

    pub(super) fn release_resize(&mut self, tree: &mut UiTree) {
        if let Some(resize) = self.resize.take() {
            resize.lease.release(tree);
        }
    }

    pub(super) fn cancel_resize(&mut self, tree: &mut UiTree) -> bool {
        self.last_resize_click = None;
        self.auto_fit = None;
        if let Some((resize, changed)) = self.rollback_resize() {
            resize.lease.release(tree);
            return changed;
        }
        false
    }

    pub(super) fn rollback_resize(&mut self) -> Option<(Resize, bool)> {
        let resize = self.resize.take()?;
        let changed = resize.column_is_current(&self.table)
            && self
                .table
                .restore_column_width(&resize.column, resize.manual_width);
        Some((resize, changed))
    }
}

fn released_to_owner(
    tree: &UiTree,
    lease: PointerLease,
    route: PointerRoute<'_>,
    capture_before: Option<PointerCapture>,
) -> bool {
    lease.accepts_release(route, capture_before, lease.owner().node())
        && tree
            .pointer_capture_for_device(lease.device(), lease.pointer())
            .is_none()
}

fn pointer_distance(start: [f32; 2], point: [f32; 2]) -> f32 {
    (point[0] - start[0]).hypot(point[1] - start[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leaf_heading_paints_a_drop_indicator_with_its_own_ink() {
        let mut tree = UiTree::new();
        let header = tree.spawn(NodeKind::Box, NodeStyle::default());
        let clip = tree
            .spawn_child(header, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let heading = tree
            .spawn_child(clip, NodeKind::Text("Title".into()), NodeStyle::default())
            .unwrap();
        let mut table = MountedTable::new(header);
        table.drop_slot = Some(ColumnDropSlot {
            movement: TableColumnMove {
                source: "from".into(),
                target: "to".into(),
                zone: DropZone::Before,
            },
            pin: ColumnPin::None,
            x: 4.0,
        });
        table.paint_drop_slot(&mut tree, heading);
        let marker = table.drop_indicator.unwrap();
        assert_eq!(
            tree.style(marker).unwrap().background,
            tree.style(heading).unwrap().text_color
        );
        assert_eq!(tree.parent(marker), Some(header));
        use fret_core::runtime::{LayoutNodeFlags, TextMetrics};
        for red in [0.25, 0.75] {
            let mut color = tree.style(header).unwrap().text_color;
            color.r = red;
            tree.node_mut(header)
                .unwrap()
                .edit_style(|style| style.text_color = color)
                .unwrap();
            tree.project_node_typography(
                header,
                TextMetrics::default(),
                LayoutNodeFlags::OVERRIDE_COLOR,
            );
            let inherited = tree.node_foreground(heading);
            assert_ne!(inherited, tree.style(heading).unwrap().text_color);
            table.paint_drop_slot(&mut tree, heading);
            assert_eq!(table.drop_indicator, Some(marker));
            assert_eq!(tree.style(marker).unwrap().background, inherited);
        }
    }
}
