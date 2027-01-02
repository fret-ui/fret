mod focus;
mod gestures;
mod headers;
mod keyboard;
mod measurements;

use focus::{FocusRequest, ReadyFocus, RevealViewport};
pub use gestures::ColumnDropSlot;
use gestures::{PointerGesture, Resize, ResizeClick};
use headers::{clear_header_activation, column_x, has_role};
use measurements::ResidentMeasurements;
pub use measurements::RowMeasurementToken;

use crate::{AutoFitRequest, ColumnOrderChange, marquee::MarqueeViewport};

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    iter::successors,
};

use fret_base::{CachedEligibility, NodePool, NodeSlotToken, PoolChange, Typeahead, VirtualFocus};
use fret_core::{
    Modifiers, NodeId, NodeKind, NodeStyle, OccupantId, PointerFilter, PseudoState, SeatId,
    SeatStamp, TreeError, UiTree,
    behaviors::Interaction,
    layout::{
        CalcLengths, CalcOp, DEFAULT_ROOT_FONT_SIZE, EdgeInsets, Length, OverflowAnchor, Position,
        ViewportMetrics,
    },
    runtime::AxisSizing,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::{
    DataStore, ValueKind,
    patch::{CustomPropSpec, CustomTagSpec, MountDelta},
    runtime::MountedBundle,
    schema::{AdapterDescriptor, AdapterTopology, VirtualSourcePolicy},
};

use crate::{
    CellKey, ColumnKey, ColumnPin, DEFAULT_ROW_HEIGHT, RowKey, Table, TableRowKey, TableWindow,
    TableWindowBuffers, VisibleColumn, VisibleRow, WindowRequest, finite, selection_op,
};

const ROW_HEIGHT_PROP: &str = "row_height";

/// Compile with this spec and enable `MountOptions::track_changes` when mounting.
/// `row_height` accepts a positive logical pixel length and defaults to 24.
/// A viewport with `role: .box` can share its parent table's semantics with a fixed header.
pub const DATA_TABLE_TAG: CustomTagSpec = CustomTagSpec::new(
    "data_table",
    &[CustomPropSpec::new(
        ROW_HEIGHT_PROP,
        ValueKind::Length,
        false,
    )],
)
.with_virtual_source_policy(VirtualSourcePolicy::SlotThenRows {
    slot: "row",
    rows: "rows",
})
.with_adapters(table_adapters)
.with_projected_contract("fret-table", 1);

fn table_adapters() -> Vec<AdapterDescriptor> {
    vec![
        AdapterDescriptor::new(
            "data-table".into(),
            "root".into(),
            AdapterTopology::Bounded,
            1,
            128,
            fret_base::VIRTUAL_ROW_RESET.id().into(),
            "fret-table.rows".into(),
        )
        .with_row_type(Some("Any".into())),
    ]
}

/// Dispatch the same delta to every kit that owns nodes in this tree.
#[derive(Debug, Default)]
pub struct Tables {
    tables: HashMap<NodeId, MountedTable>,
}

impl Tables {
    /// Applies `MountedBundle::take_delta` after a mount, flush, or hot reload.
    /// Pass `None` for `mounted` with the final delta returned by `unmount`.
    /// `on_remove` receives each removed cell and row before deletion if it is still in the tree.
    pub fn apply_delta(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mounted: Option<&MountedBundle>,
        delta: &MountDelta,
        mut on_remove: impl FnMut(&UiTree, NodeId),
    ) {
        for &id in &delta.removed {
            self.remove(tree, id, false, &mut on_remove);
        }
        let mut reset = Vec::new();
        for &id in &delta.sessions_reset {
            if let Some(table) = self.tables.get_mut(&id) {
                table.focus.clear();
                table.focus_ready.clear();
                table.typeahead.clear();
                table.cancel_pointer_gesture(tree);
                table.last_resize_click = None;
                table.auto_fit = None;
                table.resident_measurements = None;
                table.table.invalidate_row_measurements();
                table.table.geometry_changed(true);
                let divider = table
                    .rollback_resize()
                    .filter(|(resize, _)| resize.captured(tree));
                reset.extend(divider.map(|(resize, _)| resize.divider()));
                reset.extend(table.rows.nodes().chain(table.cells.nodes()));
            }
        }
        tree.reset_interactive_subtrees(reset);
        tree.with_virtual_offsets(|tree| {
            for table in self.tables.values_mut() {
                let reset = delta.sessions_reset.contains(&table.root);
                table.header_scratch.retain_offsets(
                    tree,
                    table.semantic_root,
                    table.root,
                    |column| {
                        !reset
                            && !delta.removed.contains(&column)
                            && !delta.parts_changed.contains(&column)
                    },
                );
            }
        });
        let Some(mounted) = mounted else { return };
        for (&id, refresh) in delta
            .spawned
            .iter()
            .map(|id| (id, false))
            .chain(delta.props_changed.iter().map(|id| (id, true)))
        {
            if mounted.tag(id) != Some(DATA_TABLE_TAG.tag) || tree.kind(id).is_none() {
                let keep_role = self.tables.contains_key(&id)
                    && mounted.active_prop(store, id, "role").is_some_and(|value| {
                        value.as_str().and_then(SemanticsRole::from_name)
                            == Some(SemanticsRole::Table)
                    });
                self.remove(tree, id, keep_role, &mut on_remove);
                continue;
            }
            let state = self
                .tables
                .entry(id)
                .or_insert_with(|| MountedTable::new(id));
            state.sync_direction(tree);
            if refresh {
                state.table.refresh_bindings();
            }

            let viewport = mounted
                .surface_viewport(tree, store)
                .or_else(|| tree.layout_view(id));
            state.authored_row_height_value = mounted.active_prop(store, id, ROW_HEIGHT_PROP);
            let height = state
                .authored_row_height_value
                .as_ref()
                .and_then(|value| resolve_row_height(viewport, value))
                .filter(|px| px.is_finite() && *px > 0.0)
                .unwrap_or(DEFAULT_ROW_HEIGHT);
            state.last_viewport = viewport;
            if state.authored_row_height != height {
                state.authored_row_height = height;
                state.table.set_row_height(height);
            }
        }
        let surface_viewport = mounted.surface_viewport(tree, store);
        let headers_dirty = !delta.spawned.is_empty()
            || !delta.removed.is_empty()
            || !delta.props_changed.is_empty()
            || !delta.dirty_parents.is_empty()
            || !delta.parts_changed.is_empty()
            || !delta.sessions_reset.is_empty();
        for table in self.tables.values_mut() {
            if headers_dirty {
                table.header_revision = table.header_revision.wrapping_add(1);
            }
            let viewport = surface_viewport.or_else(|| tree.layout_view(table.root));
            table.refresh_row_height(viewport);
            let old_root = table.semantic_root;
            if old_root.is_none()
                || !delta.dirty_parents.is_empty()
                || !delta.props_changed.is_empty()
            {
                table.publish_collection_semantics(tree, None);
            }
            if old_root != table.semantic_root {
                table.rebind_headers(tree, store, mounted);
            }
        }
        for &id in delta.spawned.iter().chain(&delta.props_changed) {
            if !has_role(tree, id, SemanticsRole::ColumnHeader) {
                continue;
            }
            let root = successors(tree.parent(id), |&node| tree.parent(node)).find(|&node| {
                has_role(tree, node, SemanticsRole::Table)
                    || has_role(tree, node, SemanticsRole::Grid)
            });
            if let Some(table) = root
                .and_then(|root| self.find_viewport_under_table(tree, root))
                .and_then(|node| self.tables.get_mut(&node))
            {
                headers::bind_header_key(&mut table.header_keys, store, mounted, id);
                table.header_revision = table.header_revision.wrapping_add(1);
            }
        }
    }

    /// Borrows the adapter mounted at the given table viewport.
    pub fn get(&self, id: NodeId) -> Option<&MountedTable> {
        self.tables.get(&id)
    }

    /// Borrows the viewport adapter for model changes or event dispatch.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut MountedTable> {
        self.tables.get_mut(&id)
    }

    fn find_viewport_under_table(&self, tree: &UiTree, table_root: NodeId) -> Option<NodeId> {
        // Registration alone does not establish ownership. A nested data_table
        // can be a semantic table itself, even before the outer body mounts.
        if self
            .tables
            .get(&table_root)
            .is_some_and(|table| table.semantic_root == Some(table_root))
        {
            return Some(table_root);
        }
        self.tables
            .values()
            .find(|table| {
                table.semantic_root == Some(table_root)
                    && has_role(tree, table_root, SemanticsRole::Table)
            })
            .map(|table| table.root)
    }

    fn remove(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        keep_role: bool,
        on_remove: &mut impl FnMut(&UiTree, NodeId),
    ) {
        if let Some(mut table) = self.tables.remove(&root) {
            table.release_resize(tree);
            table.cancel_pointer_gesture(tree);
            table.clear_nodes(tree, |tree, change| {
                if let TableNodeChange::Cell(PoolChange::Remove { node, .. })
                | TableNodeChange::Row(PoolChange::Remove { node, .. }) = change
                {
                    on_remove(tree, node);
                }
            });
            table.clear_collection_semantics(tree, keep_role);
            if table.disabled_core_anchor
                && let Ok(mut node) = tree.node_mut(root)
            {
                let _ = node.edit_style(|style| style.overflow_anchor = OverflowAnchor::Auto);
            }
        }
    }
}

/// The skin can replace node content and subscriptions when a key changes.
#[derive(Debug)]
pub enum TableNodeChange<'a> {
    /// A pooled record or group header changed occupants or needs rebinding.
    Row(PoolChange<'a, TableRowKey>),
    /// A pooled data cell changed occupants or needs rebinding.
    Cell(PoolChange<'a, CellKey>),
}

type SlotTargets<K> = HashMap<NodeId, (K, OccupantId)>;

/// The table model, retained node slots, and active resize gesture for one custom tag.
#[derive(Debug)]
pub struct MountedTable {
    /// Headless model presented by this viewport.
    pub table: Table,
    root: NodeId,
    authored_row_height: f32,
    authored_row_height_value: Option<fret_data::UiValue>,
    last_viewport: Option<ViewportMetrics>,
    header_revision: u64,
    semantic_root: Option<NodeId>,
    defaulted_role: bool,
    header_height: Option<(NodeId, Option<AxisSizing>, AxisSizing)>,
    hidden_headers: HashSet<NodeId>,
    previous_hidden_headers: HashSet<NodeId>,
    /// Authored RowKeys encoded as column addresses, the same way as logical focus keys.
    header_keys: HashMap<NodeId, ColumnKey>,
    header_targets: HashMap<NodeId, ColumnKey>,
    sort_targets: HashMap<NodeId, ColumnKey>,
    resize_targets: HashMap<NodeId, ColumnKey>,
    rows: NodePool<TableRowKey>,
    cells: NodePool<CellKey>,
    header_scratch: headers::HeaderScratch,
    row_bands: HashMap<TableRowKey, usize>,
    band_order: [Vec<NodeId>; 3],
    cell_order: [Vec<(usize, NodeId)>; 3],
    slot_order: Vec<NodeId>,
    existing_focus: Vec<(SeatId, OccupantId)>,
    pending_cells: Vec<(CellKey, NodeId, Option<CellKey>)>,
    bands: [Option<NodeId>; 3],
    clips: HashMap<NodeId, [Option<NodeId>; 3]>,
    row_targets: SlotTargets<TableRowKey>,
    cell_targets: SlotTargets<CellKey>,
    row_eligibility: CachedEligibility<TableRowKey>,
    cell_eligibility: CachedEligibility<CellKey>,
    bound_table: (u64, u64),
    pool_revision: u64,
    editing: EditingScratch,
    resident_measurements: Option<ResidentMeasurements>,
    disabled_core_anchor: bool,
    focus: VirtualFocus<FocusRequest>,
    focus_ready: HashMap<SeatId, ReadyFocus>,
    focus_revision: u64,
    managed_focus_mode: bool,
    typeahead: HashMap<SeatId, (SeatStamp, Typeahead)>,
    scroll_requests: Vec<(SeatId, u64)>,
    reveal_viewport: Option<RevealViewport>,
    resize: Option<Resize>,
    last_resize_click: Option<ResizeClick>,
    auto_fit: Option<AutoFitRequest>,
    gesture: Option<PointerGesture>,
    gesture_viewport: Option<MarqueeViewport>,
    gesture_columns: Vec<VisibleColumn>,
    drop_slot: Option<ColumnDropSlot>,
    drop_indicator: Option<NodeId>,
    column_order_change: Option<ColumnOrderChange>,
}

impl MountedTable {
    fn new(root: NodeId) -> Self {
        let table = Table::default();
        let bound_table = (table.instance_id, table.binding_revision);
        Self {
            table,
            root,
            authored_row_height: DEFAULT_ROW_HEIGHT,
            authored_row_height_value: None,
            last_viewport: None,
            header_revision: 0,
            semantic_root: None,
            defaulted_role: false,
            header_height: None,
            hidden_headers: HashSet::new(),
            previous_hidden_headers: HashSet::new(),
            header_keys: HashMap::new(),
            header_targets: HashMap::new(),
            sort_targets: HashMap::new(),
            resize_targets: HashMap::new(),
            rows: NodePool::default(),
            cells: NodePool::default(),
            header_scratch: Default::default(),
            row_bands: HashMap::new(),
            band_order: Default::default(),
            cell_order: Default::default(),
            slot_order: Vec::new(),
            existing_focus: Vec::new(),
            pending_cells: Vec::new(),
            bands: [None; 3],
            clips: HashMap::new(),
            row_targets: HashMap::new(),
            cell_targets: HashMap::new(),
            row_eligibility: CachedEligibility::default(),
            cell_eligibility: CachedEligibility::default(),
            bound_table,
            pool_revision: 0,
            editing: EditingScratch::default(),
            resident_measurements: None,
            disabled_core_anchor: false,
            focus: VirtualFocus::default(),
            focus_ready: HashMap::new(),
            focus_revision: 0,
            managed_focus_mode: false,
            typeahead: HashMap::new(),
            scroll_requests: Vec::new(),
            reveal_viewport: None,
            resize: None,
            last_resize_click: None,
            auto_fit: None,
            gesture: None,
            gesture_viewport: None,
            gesture_columns: Vec::new(),
            drop_slot: None,
            drop_indicator: None,
            column_order_change: None,
        }
    }

    /// Finds the current pooled node for a resident record or group header.
    pub fn row_node(&self, key: &TableRowKey) -> Option<NodeId> {
        self.rows.get(key)
    }

    /// Finds the current pooled node for a resident data cell.
    pub fn cell_node(&self, key: &CellKey) -> Option<NodeId> {
        self.cells.get(key)
    }

    /// Plans the next window using settled resident heights. A live navigation reveal
    /// takes precedence over reading-anchor compensation. Feed `TableWindow::scroll`
    /// back to the table's scroll owner and reconcile the returned window.
    pub fn window(&mut self, tree: &UiTree, request: WindowRequest<'_>) -> TableWindow {
        let explicit = self.table.scroll_was_requested(finite(request.scroll[1]));
        self.plan_window(tree, request, explicit, None)
    }

    /// Plans an explicit scroll, including a user gesture that resolves to the previous
    /// offset. The user scroll supersedes any pending reveal and reading-anchor compensation.
    pub fn window_at(&mut self, tree: &UiTree, request: WindowRequest<'_>) -> TableWindow {
        self.plan_window(tree, request, true, None)
    }

    /// Plan and reconcile in one pass, borrowing the result only from the caller's storage.
    pub fn sync_window_into<'b>(
        &mut self,
        tree: &mut UiTree,
        request: WindowRequest<'_>,
        buffers: &'b mut TableWindowBuffers,
        change: impl FnMut(&mut UiTree, TableNodeChange<'_>),
    ) -> Result<&'b TableWindow, TreeError> {
        let explicit = self.table.scroll_was_requested(finite(request.scroll[1]));
        let window = buffers.update(|previous| self.plan_window(tree, request, explicit, previous));
        self.reconcile_nodes(tree, window, change)?;
        Ok(window)
    }

    fn refresh_row_height(&mut self, viewport: Option<ViewportMetrics>) {
        if self.last_viewport == viewport {
            return;
        }
        self.last_viewport = viewport;
        let height = self
            .authored_row_height_value
            .as_ref()
            .and_then(|value| resolve_row_height(viewport, value))
            .filter(|px| px.is_finite() && *px > 0.0)
            .unwrap_or(DEFAULT_ROW_HEIGHT);
        if self.authored_row_height != height {
            self.authored_row_height = height;
            self.table.set_row_height(height);
        }
    }

    fn plan_window(
        &mut self,
        tree: &UiTree,
        request: WindowRequest<'_>,
        explicit: bool,
        previous: Option<TableWindow>,
    ) -> TableWindow {
        self.sync_direction(tree);
        if let Some(viewport) = tree.layout_view(self.root) {
            self.refresh_row_height(Some(viewport));
        }
        let size = request
            .viewport
            .map(|size| crate::viewport::normalize_viewport_extent(size).1);
        self.table.update_measurement_width(size[0]);
        self.measure_resident_rows(tree);
        if explicit {
            self.focus.retain(|request| !request.key.reveal);
            self.validate_focus_requests(tree);
            return self.table.plan_window(request, true, previous);
        }
        let viewport = RevealViewport {
            scroll: request.scroll.map(finite),
            size,
            sticky_groups: request.sticky_groups,
        };
        if let Some(scroll) = self.take_scroll_offsets(Some(tree), Some(viewport)) {
            let mut window =
                self.table
                    .plan_window(WindowRequest { scroll, ..request }, true, previous);
            window.scroll_delta =
                std::array::from_fn(|axis| window.scroll[axis] - viewport.scroll[axis]);
            window
        } else {
            self.table.plan_window(request, false, previous)
        }
    }

    fn sync_direction(&mut self, tree: &UiTree) {
        let direction = tree.resolved_layout_direction(self.root);
        if self.table.direction != direction {
            self.table.direction = direction;
            self.table.columns_changed();
            self.table.geometry_changed(true);
        }
    }

    /// Captures the current row binding for work deferred past reconciliation.
    pub fn row_slot_token(&self, key: &TableRowKey) -> Option<NodeSlotToken> {
        self.rows.slot_token(key)
    }

    /// Returns the row if the captured binding still occupies its slot in this tree.
    pub fn resolve_row_slot(
        &self,
        tree: &UiTree,
        key: &TableRowKey,
        token: NodeSlotToken,
    ) -> Option<NodeId> {
        self.rows
            .resolve_slot(tree, key, token)
            .filter(|&node| within(tree, node, self.root))
    }

    /// Applies a body row's selection gesture using the slot captured at activation time.
    pub fn select_row_slot(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        seat: SeatId,
        token: NodeSlotToken,
        modifiers: Modifiers,
    ) -> bool {
        let Some(key @ TableRowKey::Data(row)) =
            slot_target(&self.row_targets, tree, token.occupant().node())
        else {
            return false;
        };
        if self.resolve_row_slot(tree, key, token).is_none() {
            return false;
        }
        let row = row.clone();
        let access = self.interaction(tree, surface, seat);
        self.select_row_for_seat(
            access,
            &row,
            selection_op(
                modifiers.shift,
                tree.shortcut_platform().is_primary(modifiers),
            ),
        )
    }

    /// Reconciles absolute, clipped row and cell slots. The callback binds content and subscriptions.
    /// Recycled cells move to their new row before they receive a bind notification.
    pub fn reconcile_nodes(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        change: impl FnMut(&mut UiTree, TableNodeChange<'_>),
    ) -> Result<(), TreeError> {
        tree.with_virtual_offsets(|tree| self.reconcile_batch(tree, window, change))
    }

    fn reconcile_batch(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        mut change: impl FnMut(&mut UiTree, TableNodeChange<'_>),
    ) -> Result<(), TreeError> {
        let root = self.root;
        let style = tree.style(root).ok_or(TreeError::MissingNode)?;
        if style.overflow_anchor != OverflowAnchor::None {
            // The resolved table offset already positions every pooled row.
            tree.node_mut(root)?
                .edit_style(|style| style.overflow_anchor = OverflowAnchor::None)?;
            self.disabled_core_anchor = true;
        }
        self.sync_direction(tree);
        if let Some(viewport) = tree.layout_view(self.root) {
            self.refresh_row_height(Some(viewport));
        }
        let direction = self.table.direction;
        let columns = if window.direction == direction {
            Cow::Borrowed(window.columns.as_slice())
        } else {
            let mut columns = window.columns.clone();
            for column in &mut columns {
                column.x = column_x(window, column, direction);
            }
            Cow::Owned(columns)
        };
        self.resident_measurements = None;
        self.validate_focus_requests(tree);
        let mut existing_focus = std::mem::take(&mut self.existing_focus);
        existing_focus.clear();
        existing_focus.extend(self.focus.iter().filter_map(|request| {
            Some((
                request.seat,
                request.key.target().occupant(&self.rows, &self.cells)?,
            ))
        }));
        self.park_recycled_focus(tree, window);
        let mut editing = std::mem::take(&mut self.editing);
        self.editing_pins(tree, window, &columns, &mut editing.pins);
        let slots = ResidentSlots::new(window, &columns, &mut editing, &self.table);
        let [width, height] = window.viewport;
        let sticky_row = slots.rows.iter().find(|row| row.sticky);
        let header = window.sticky_inset;
        let body = clip_node(
            tree,
            root,
            &mut self.bands[0],
            [0.0, header, width, height - header],
            0,
        )?;
        let sticky = clip_node(tree, root, &mut self.bands[1], [0.0, 0.0, width, header], 1)?;
        let body_after = if sticky_row.is_some() {
            clip_node(
                tree,
                root,
                &mut self.bands[2],
                [0.0, header, width, height - header],
                0,
            )?
        } else {
            body
        };
        let mut error = None;
        let cells = slots.rows.iter().flat_map(|row| {
            slots.columns(row).map(move |(key, column)| CellKey {
                row: key.clone(),
                column: column.key.clone(),
            })
        });
        let binding = (self.table.instance_id, self.table.binding_revision);
        if self.bound_table == binding {
            self.snapshot_slot_eligibility(tree);
        } else {
            self.table.invalidate_row_eligibility();
            self.table.disabled_rows.clear();
            self.table.mounted_disabled_cells.clear();
            self.row_eligibility.clear();
            self.cell_eligibility.clear();
            self.bound_table = binding;
            // Pool revisions are local to the mount, even when model revisions coincide.
            self.pool_revision = self.pool_revision.wrapping_add(1);
        }
        let revision = self.pool_revision;
        let row_bands = &mut self.row_bands;
        row_bands.clear();
        let parents = [body, sticky, body_after];
        row_bands.extend(slots.rows.iter().map(|row| {
            let band = if row.sticky {
                1
            } else if sticky_row.is_some_and(|sticky| row.index > sticky.index) {
                2
            } else {
                0
            };
            (row.row.key.clone(), band)
        }));
        let pending = &mut self.pending_cells;
        pending.clear();
        self.cells
            .reconcile_revision(tree, cells, revision, |tree, event| match event {
                PoolChange::Bind {
                    key,
                    node,
                    previous,
                } => {
                    if previous.is_some_and(|previous| previous != key)
                        && let Err(err) = tree.detach_subtree(node)
                    {
                        error = Some(err);
                    }
                    pending.push((key.clone(), node, previous.cloned()));
                }
                PoolChange::Remove { .. } => change(tree, TableNodeChange::Cell(event)),
            });
        if error.is_none() {
            self.rows.reconcile_revision(
                tree,
                slots.rows.iter().map(|row| row.row.key.clone()),
                revision,
                |tree, event| {
                    if let PoolChange::Bind {
                        key,
                        node,
                        previous,
                    } = event
                    {
                        if let Some(&band) = row_bands.get(key)
                            && let Err(err) = attach(tree, parents[band], node)
                        {
                            error = Some(err);
                        }
                        if let Some(previous) = previous
                            && previous != key
                            && let Some(mut sem) = tree.authored_semantics(node).cloned()
                            && sem.label.as_deref() == Some(row_name(previous))
                        {
                            sem.label = None;
                            tree.node_mut(node)
                                .and_then(|mut node| node.set_semantics(Some(sem)))
                                .unwrap_or_default();
                        }
                    }
                    change(tree, TableNodeChange::Row(event));
                },
            );
        }
        if error.is_none() {
            error = self.position_nodes(tree, &slots, header).err();
        }
        let pending = &mut self.pending_cells;
        if error.is_none() {
            // Row callbacks can start an edit on a detached cell before its new binding arrives.
            tree.reset_interactive_subtrees(pending.iter().filter_map(|(key, node, previous)| {
                previous
                    .as_ref()
                    .is_some_and(|previous| previous != key)
                    .then_some(*node)
            }));
            for (key, node, previous) in pending.drain(..) {
                change(
                    tree,
                    TableNodeChange::Cell(PoolChange::Bind {
                        key: &key,
                        node,
                        previous: previous.as_ref(),
                    }),
                );
            }
        }
        pending.clear();
        if let Some(error) = error {
            self.clear_nodes(tree, change);
            return Err(error);
        }
        let hierarchical = self.table.hierarchical();
        self.publish_collection_semantics(tree, Some(window));
        let header_count = self.publish_header_semantics(tree, window, &columns, slots.pins)?;
        self.refresh_gesture_window(tree, window, &columns);
        self.row_targets.clear();
        self.cell_targets.clear();
        let root_flags = tree.semantic_flags(root);
        for row in slots.rows.iter() {
            let mut row_flags = root_flags;
            if let Some(node) = self.rows.set_item_semantics(
                tree,
                &row.row.key,
                SemanticsRole::Row,
                Some((row.index + header_count, window.row_count + header_count)),
                Some(window.column_count),
            ) {
                row_flags = tree.semantic_flags(node);
                self.table.record_row(
                    &mut self.row_eligibility,
                    &row.row.key,
                    root_flags,
                    row_flags,
                );
                if let Some(token) = self.rows.slot_token(&row.row.key) {
                    self.row_targets
                        .insert(node, (row.row.key.clone(), token.occupant()));
                }
                let mut sem = tree.authored_semantics(node).cloned().unwrap_or_default();
                sem.level = hierarchical.then_some(row.row.depth);
                sem.row_parent = self
                    .table
                    .parent_key(&row.row)
                    .and_then(|parent| self.rows.get(&parent));
                sem.actions.set(
                    SemanticsActions::EXPAND,
                    row.row.has_children && !row.row.expanded,
                );
                sem.actions
                    .set(SemanticsActions::COLLAPSE, row.row.expanded);
                sem.flags.set(SemanticsFlags::EXPANDED, row.row.expanded);
                sem.flags.set(
                    SemanticsFlags::COLLAPSED,
                    row.row.has_children && !row.row.expanded,
                );
                sem.label
                    .get_or_insert_with(|| row_name(&row.row.key).into());
                if let TableRowKey::Data(key) = &row.row.key {
                    sem.actions.insert(SemanticsActions::ACTIVATE);
                    let selected = self.table.is_row_selected(key);
                    sem.flags.set(SemanticsFlags::SELECTED, selected);
                    tree.set_pseudo_state(node, PseudoState::SELECTED, selected);
                } else {
                    sem.actions.remove(SemanticsActions::ACTIVATE);
                    sem.flags.remove(SemanticsFlags::SELECTED);
                    tree.set_pseudo_state(node, PseudoState::SELECTED, false);
                }
                tree.node_mut(node)?.set_semantics(Some(sem))?;
                let style = tree.style(node).ok_or(TreeError::MissingNode)?;
                if style.focus_mode == fret_core::FocusMode::None {
                    tree.node_mut(node)?.set_style(
                        style.with(|style| style.focus_mode = fret_core::FocusMode::All),
                    )?;
                }
            }
            for (key, column) in slots.columns(row) {
                let key = CellKey {
                    row: key.clone(),
                    column: column.key.clone(),
                };
                if let Some(node) = self.cells.set_item_semantics(
                    tree,
                    &key,
                    SemanticsRole::Cell,
                    Some((column.index, window.column_count)),
                    None,
                ) {
                    self.table.record_cell(
                        &mut self.cell_eligibility,
                        &key,
                        row_flags,
                        tree.semantic_flags(node),
                    );
                    let selected = self.table.is_cell_selected(&key);
                    tree.set_pseudo_state(node, PseudoState::SELECTED, selected);
                    let targets = self.header_scratch.targets(column.index);
                    let current = tree.authored_semantics(node);
                    if !current.is_some_and(|sem| {
                        sem.flags.contains(SemanticsFlags::SELECTED) == selected
                            && sem.actions.contains(SemanticsActions::ACTIVATE)
                            && sem
                                .column_header_targets()
                                .eq(targets.map_or(&[][..], |p| p.as_ref()).iter().copied())
                    }) {
                        let mut sem = current.cloned().unwrap_or_default();
                        sem.flags.set(SemanticsFlags::SELECTED, selected);
                        sem.set_shared_column_header_targets(targets.cloned());
                        sem.actions.insert(SemanticsActions::ACTIVATE);
                        tree.node_mut(node)?.set_semantics(Some(sem))?;
                    }
                    if tree.focus_mode(node) == fret_core::FocusMode::None {
                        tree.set_control_focus_mode(
                            node,
                            Some(fret_core::FocusMode::Accessibility),
                        );
                    }
                    if let Some(token) = self.cells.slot_token(&key) {
                        self.cell_targets.insert(node, (key, token.occupant()));
                    }
                }
            }
        }
        self.editing = editing;
        self.stage_focus(tree, window, &existing_focus);
        self.existing_focus = existing_focus;
        self.commit_ready_focus(tree, false);
        self.resident_measurements = ResidentMeasurements::for_window(window);
        Ok(())
    }

    fn position_nodes(
        &mut self,
        tree: &mut UiTree,
        slots: &ResidentSlots<'_>,
        header: f64,
    ) -> Result<(), TreeError> {
        self.clips.retain(|row, _| tree.kind(*row).is_some());
        let window = slots.window;
        let width = window.viewport[0];
        let regions =
            [ColumnPin::Left, ColumnPin::None, ColumnPin::Right].map(|pin| window.column_clip(pin));
        for band in &mut self.band_order {
            band.clear();
        }
        for row in slots.rows.iter() {
            let node = self.rows.get(&row.row.key).ok_or(TreeError::MissingNode)?;
            let band = self.row_bands[&row.row.key];
            let parent = self.bands[band].ok_or(TreeError::MissingNode)?;
            let offset = if row.sticky { row.y } else { row.y - header };
            attach(tree, parent, node)?;
            position(tree, node, [0.0, offset, width, row.height])?;
            self.band_order[band].push(node);
            if !matches!(&row.row.key, TableRowKey::Data(_)) {
                continue;
            }
            for order in &mut self.cell_order {
                order.clear();
            }
            let clips = self.clips.entry(node).or_default();
            for clip in clips.iter_mut() {
                if clip.is_some_and(|id| tree.kind(id).is_none()) {
                    *clip = None;
                }
            }
            let mut positioned = [false; 3];
            for (row_key, column) in slots.columns(row) {
                let index = match column.pin {
                    ColumnPin::Left => 0,
                    ColumnPin::None => 1,
                    ColumnPin::Right => 2,
                };
                let clip = &regions[index];
                if !positioned[index] {
                    clip_node(
                        tree,
                        node,
                        &mut clips[index],
                        [clip.start, 0.0, clip.end - clip.start, row.height],
                        0,
                    )?;
                    positioned[index] = true;
                }
                let parent = clips[index].ok_or(TreeError::MissingNode)?;
                let key = CellKey {
                    row: row_key.clone(),
                    column: column.key.clone(),
                };
                let cell = self.cells.get(&key).ok_or(TreeError::MissingNode)?;
                attach(tree, parent, cell)?;
                self.cell_order[index].push((column.index, cell));
                position_slot(
                    tree,
                    cell,
                    [
                        column.x - regions[index].start,
                        0.0,
                        column.width,
                        row.height,
                    ],
                    window.measurement_revision.is_some(),
                )?;
            }
            for (clip, order) in clips.iter().zip(&mut self.cell_order) {
                if let Some(clip) = clip {
                    order.sort_unstable_by_key(|&(index, _)| index);
                    self.slot_order.clear();
                    self.slot_order.extend(order.iter().map(|&(_, node)| node));
                    reorder_slots(tree, *clip, &self.slot_order)?;
                }
            }
            self.slot_order.clear();
            self.slot_order.extend(clips.iter().flatten().copied());
            reorder_slots(tree, node, &self.slot_order)?;
        }
        for (band, order) in self.bands.iter().zip(&self.band_order) {
            if let Some(band) = band
                && !order.is_empty()
            {
                reorder_slots(tree, *band, order)?;
            }
        }
        Ok(())
    }

    fn publish_collection_semantics(&mut self, tree: &mut UiTree, window: Option<&TableWindow>) {
        use SemanticsRole::{Auto, Box, Table};

        let role = |id| tree.authored_semantics(id).map_or(Auto, |sem| sem.role);
        let root = match role(self.root) {
            Auto | Table => Some(self.root),
            Box => successors(tree.parent(self.root), |&node| tree.parent(node))
                .find(|&node| !matches!(role(node), Auto | Box))
                .filter(|&node| role(node) == Table),
            _ => None,
        };
        if self.semantic_root != root {
            self.clear_collection_semantics(tree, false);
        }
        let Some(root) = root else {
            return;
        };
        let current = tree.authored_semantics(root);
        self.semantic_root = Some(root);
        self.defaulted_role |= current.is_none_or(|sem| sem.role == Auto);
        let mut sem = current.cloned().unwrap_or_default();
        sem.role = Table;
        sem.tree_grid = self.table.hierarchical();
        if let Some(window) = window {
            sem.multiselectable = self.table.selected_rows.mode() == crate::SelectionMode::Multiple
                || self.table.selected_cells.mode() == crate::SelectionMode::Multiple;
            sem.size_of_set.get_or_insert(window.row_count);
        } else {
            sem.size_of_set.get_or_insert(0);
        }
        tree.node_mut(root)
            .and_then(|mut node| node.set_semantics(Some(sem)))
            .unwrap_or_default();
    }

    fn editing_pins(
        &self,
        tree: &UiTree,
        window: &TableWindow,
        columns: &[VisibleColumn],
        pins: &mut Vec<(VisibleRow, VisibleColumn)>,
    ) {
        pins.clear();
        for (seat, node) in tree.focused_seats() {
            if !tree.is_text_editing(node)
                || !tree.focus_surface(seat).is_some_and(|surface| {
                    tree.can_interact_for_seat(surface, seat, node, Interaction::Edit)
                })
            {
                continue;
            }
            let Some(key) = successors(Some(node), |&node| tree.parent(node))
                .take_while(|&node| node != self.root)
                .find_map(|node| slot_target(&self.cell_targets, tree, node))
            else {
                continue;
            };
            let Some(index) = self.table.data_index(&key.row) else {
                continue;
            };
            let natural_row = window
                .rows
                .binary_search_by_key(&index, |row| row.index)
                .ok();
            let Some(rank) = self.table.column_view().rank(&key.column) else {
                continue;
            };
            let natural_column = columns.binary_search_by_key(&rank, |col| col.index).ok();
            if natural_row.is_some() && natural_column.is_some() {
                continue;
            }
            let row = natural_row
                .map(|index| window.rows[index].clone())
                .or_else(|| self.table.offscreen_row(index, window));
            let column = natural_column
                .map(|index| columns[index].clone())
                .or_else(|| {
                    self.table.column_view().offscreen_column(
                        &key.column,
                        window.viewport[0],
                        window.scroll[0],
                        self.table.direction,
                    )
                });
            if let (Some(row), Some(column)) = (row, column) {
                pins.push((row, column));
            }
        }
    }

    fn clear_collection_semantics(&mut self, tree: &mut UiTree, keep_role: bool) {
        tree.with_virtual_offsets(|tree| {
            self.header_scratch
                .retain_offsets(tree, None, self.root, |_| false)
        });
        self.header_scratch.restore_sorts(tree).unwrap_or_default();
        self.restore_header_height(tree).unwrap_or_default();
        for node in self
            .hidden_headers
            .drain()
            .chain(self.previous_hidden_headers.drain())
        {
            tree.set_control_hidden(node, false);
        }
        for (node, _) in self.header_targets.drain() {
            clear_header_activation(tree, node);
        }
        self.sort_targets.clear();
        self.resize_targets.clear();
        let defaulted_role = std::mem::take(&mut self.defaulted_role);
        let Some(root) = self.semantic_root.take() else {
            return;
        };
        let Some(mut sem) = tree.authored_semantics(root).cloned() else {
            return;
        };
        if defaulted_role && !keep_role && sem.role == SemanticsRole::Table {
            sem.role = SemanticsRole::Auto;
        }
        sem.tree_grid = false;
        sem.size_of_set = None;
        sem.active_descendant = None;
        tree.node_mut(root)
            .and_then(|mut node| node.set_semantics(Some(sem)))
            .unwrap_or_default();
    }

    fn clear_nodes(
        &mut self,
        tree: &mut UiTree,
        mut change: impl FnMut(&mut UiTree, TableNodeChange<'_>),
    ) {
        self.cancel_pointer_gesture(tree);
        self.gesture_viewport = None;
        self.gesture_columns.clear();
        self.cells.reconcile(tree, [], |tree, event| {
            change(tree, TableNodeChange::Cell(event))
        });
        self.rows.reconcile(tree, [], |tree, event| {
            change(tree, TableNodeChange::Row(event))
        });
        self.clips.clear();
        self.row_targets.clear();
        self.cell_targets.clear();
        self.table.invalidate_row_eligibility();
        self.table.disabled_rows.clear();
        self.table.mounted_disabled_cells.clear();
        self.row_eligibility.clear();
        self.cell_eligibility.clear();
        self.resident_measurements = None;
        self.focus.clear();
        self.focus_ready.clear();
        self.typeahead.clear();
        if std::mem::take(&mut self.managed_focus_mode)
            && tree.focus_mode(self.root) == fret_core::FocusMode::Accessibility
        {
            tree.set_control_focus_mode(self.root, None);
        }
        self.scroll_requests.clear();
        self.reveal_viewport = None;
        for band in self.bands.iter_mut().filter_map(Option::take) {
            let _ = tree.remove_subtree(band);
        }
    }
}

#[derive(Debug, Default)]
struct EditingScratch {
    pins: Vec<(VisibleRow, VisibleColumn)>,
    rows: Vec<VisibleRow>,
}

struct ResidentSlots<'a> {
    window: &'a TableWindow,
    columns: &'a [VisibleColumn],
    rows: &'a [VisibleRow],
    pins: &'a [(VisibleRow, VisibleColumn)],
}

impl<'a> ResidentSlots<'a> {
    fn new(
        window: &'a TableWindow,
        columns: &'a [VisibleColumn],
        scratch: &'a mut EditingScratch,
        table: &Table,
    ) -> Self {
        let EditingScratch { pins, rows } = scratch;
        // The pins double as the extra column list, grouped by projected row.
        pins.sort_unstable_by_key(|(row, col)| (row.index, col.index));
        pins.dedup_by_key(|(row, col)| (row.index, col.index));
        rows.clear();
        for (row, _) in pins.iter() {
            let current = if rows.is_empty() {
                &window.rows
            } else {
                &*rows
            };
            if let Err(index) = current.binary_search_by_key(&row.index, |row| row.index) {
                if rows.is_empty() {
                    rows.extend_from_slice(&window.rows);
                }
                rows.insert(index, row.clone());
            }
        }
        // Keep only the missing ancestors of resident rows. They reuse the
        // same keyed row slot on re-entry without materializing offscreen cells.
        if table.hierarchical() {
            for row in window.rows.iter().chain(pins.iter().map(|(row, _)| row)) {
                let mut child = &row.row;
                while let Some(index) = table
                    .parent_key(child)
                    .and_then(|key| table.row_index(&key))
                {
                    let current = if rows.is_empty() {
                        &window.rows
                    } else {
                        &*rows
                    };
                    let Err(at) = current.binary_search_by_key(&index, |r| r.index) else {
                        break;
                    };
                    let Some(parent) = table.projected_rows.get(index) else {
                        break;
                    };
                    if parent.depth >= child.depth {
                        break;
                    }
                    if rows.is_empty() {
                        rows.extend_from_slice(&window.rows);
                    }
                    rows.insert(
                        at,
                        VisibleRow {
                            row: parent.clone(),
                            index,
                            y: -1.0,
                            height: 0.0,
                            sticky: false,
                            visible: false,
                        },
                    );
                    child = parent;
                }
            }
        }
        Self {
            window,
            columns,
            rows: if rows.is_empty() { &window.rows } else { rows },
            pins,
        }
    }

    fn columns<'b>(
        &'b self,
        row: &'b VisibleRow,
    ) -> impl Iterator<Item = (&'b RowKey, &'b VisibleColumn)> + 'b {
        let key = match &row.row.key {
            TableRowKey::Data(key) => Some(key),
            TableRowKey::Group { .. } => None,
        };
        key.into_iter().flat_map(move |key| {
            let start = self.pins.partition_point(|(pin, _)| pin.index < row.index);
            let pins = &self.pins[start..];
            let extra = &pins[..pins.partition_point(|(pin, _)| pin.index == row.index)];
            let columns = if self
                .window
                .rows
                .binary_search_by_key(&row.index, |row| row.index)
                .is_ok()
            {
                self.columns
            } else {
                &[]
            };
            columns
                .iter()
                .chain(extra.iter().map(|(_, col)| col))
                .map(move |column| (key, column))
        })
    }
}

fn slot_target<'a, K>(targets: &'a SlotTargets<K>, tree: &UiTree, node: NodeId) -> Option<&'a K> {
    let (key, occupant) = targets.get(&node)?;
    occupant.is_live_in(tree).then_some(key)
}

fn reorder_slots(tree: &mut UiTree, parent: NodeId, order: &[NodeId]) -> Result<(), TreeError> {
    let children = tree.children(parent);
    if children == order {
        return Ok(());
    }
    if children.len() == order.len() && children.iter().all(|child| order.contains(child)) {
        return tree.reorder_children(parent, order);
    }
    if children
        .iter()
        .filter(|child| order.contains(child))
        .eq(order)
    {
        return Ok(());
    }
    let mut ordered_slots = order.iter().copied();
    let children: Vec<_> = children
        .iter()
        .copied()
        .map(|child| {
            if order.contains(&child) {
                ordered_slots.next().unwrap_or(child)
            } else {
                child
            }
        })
        .collect();
    tree.reorder_children(parent, &children)
}

fn row_name(key: &TableRowKey) -> &str {
    match key {
        TableRowKey::Data(key) => key.as_str(),
        TableRowKey::Group { column, .. } => column.as_str(),
    }
}

fn attach(tree: &mut UiTree, parent: NodeId, node: NodeId) -> Result<(), TreeError> {
    if tree.parent(node) != Some(parent) {
        tree.append_child(parent, node)?;
    }
    Ok(())
}

fn clip_node(
    tree: &mut UiTree,
    parent: NodeId,
    slot: &mut Option<NodeId>,
    rect: [f64; 4],
    z_index: i32,
) -> Result<NodeId, TreeError> {
    let node = if let Some(id) = slot.filter(|&node| tree.kind(node).is_some()) {
        id
    } else {
        let node = tree.spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.clip_children = true;
                style.pointer_filter = PointerFilter::IgnoreSelf;
                style.z_index = z_index;
            }),
        )?;
        *slot = Some(node);
        node
    };
    position(tree, node, rect)?;
    Ok(node)
}

fn position(tree: &mut UiTree, node: NodeId, rect: [f64; 4]) -> Result<(), TreeError> {
    position_slot(tree, node, rect, false)
}

fn position_slot(
    tree: &mut UiTree,
    node: NodeId,
    rect: [f64; 4],
    natural_height: bool,
) -> Result<(), TreeError> {
    let [left, top, width, height] = rect.map(|value| value as f32);
    let [width, height] = [width, height].map(Length::Px);
    let height = if natural_height { Length::Auto } else { height };
    let style = tree.style(node).ok_or(TreeError::MissingNode)?;
    let inset = EdgeInsets {
        left: Some(Length::Px(0.0)),
        top: Length::Px(0.0),
        ..Default::default()
    };
    if (style.position, style.width, style.height, style.inset)
        != (Position::Absolute, width, height, inset)
    {
        tree.node_mut(node)?.set_style(style.with(|style| {
            style.position = Position::Absolute;
            style.width = width;
            style.height = height;
            style.inset = inset;
        }))?;
    }
    tree.set_virtual_offset(node, [left, top]);
    Ok(())
}

fn resolve_row_height(
    viewport: Option<ViewportMetrics>,
    value: &fret_data::UiValue,
) -> Option<f32> {
    let metrics = viewport.unwrap_or_else(|| {
        ViewportMetrics::new([0.0, 0.0]).with_root_font_size(DEFAULT_ROOT_FONT_SIZE)
    });
    if let Some(decoded) = CalcLengths::decode_program(value) {
        let mut ops = [CalcOp::Scalar(0.0); CalcLengths::MAX_OPS];
        let mut len = 0usize;
        for op in decoded {
            if matches!(op, CalcOp::Length(Length::Percent(_))) || len >= ops.len() {
                return None;
            }
            ops[len] = op;
            len += 1;
        }
        return CalcLengths::resolve_program(&ops[..len], metrics, 0.0);
    }
    let [width, height] = metrics.size();
    match value.length()? {
        Length::Px(px) => Some(px),
        Length::Rem(rem) => Some(rem * metrics.root_font_size()),
        Length::Vw(part) => Some(width * part / 100.0),
        Length::Vh(part) => Some(height * part / 100.0),
        Length::Vmin(part) => Some(width.min(height) * part / 100.0),
        Length::Vmax(part) => Some(width.max(height) * part / 100.0),
        Length::Percent(_)
        | Length::Auto
        | Length::Calc(_)
        | Length::SafeInset(_, _)
        | Length::MinContent
        | Length::MaxContent => None,
    }
}

#[cfg(test)]
mod row_height_tests {
    use super::*;
    use fret_data::UiValue;

    #[test]
    fn resolve_row_height_rejects_percent_in_calc_and_resolves_viewport_units() {
        let pct_calc = CalcLengths::compose(
            "+",
            &[
                UiValue::Length(Length::Px(12.0)),
                UiValue::Length(Length::Percent(50.0)),
            ],
        )
        .expect("valid calc expression");
        let small = ViewportMetrics::new([800.0, 400.0]);
        assert_eq!(resolve_row_height(Some(small), &pct_calc), None);

        let vh_calc = CalcLengths::compose(
            "+",
            &[
                UiValue::Length(Length::Px(10.0)),
                UiValue::Length(Length::Vh(5.0)),
            ],
        )
        .expect("valid vh calc expression");
        assert_eq!(resolve_row_height(Some(small), &vh_calc), Some(30.0));
        let large = ViewportMetrics::new([800.0, 1000.0]);
        assert_eq!(resolve_row_height(Some(large), &vh_calc), Some(60.0));
    }
}

fn within(tree: &UiTree, node: NodeId, root: NodeId) -> bool {
    successors(Some(node), |&node| tree.parent(node)).any(|node| node == root)
}
