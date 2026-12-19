use std::collections::{HashMap, HashSet};
use std::ops::Range;

use fret_core::{
    ActiveInputDevice, CollectionTopology, InputDeviceId, InputEvent, InputResponse,
    ItemEligibility, KeyCode, Modifiers, NavDirection, NodeEligibility, NodeId, OccupantId,
    PointerButton, PointerId, SeatId, SeatSelectionCursor, SelectionCore, SelectionDelta, UiTree,
    UiValue,
    behaviors::{
        Interaction, SelectionMode, SelectionOp,
        selection::{GridCell, GridNavDelegate, GridTopology},
    },
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags},
};

use crate::{
    Band, Cell, Data, Geometry, Grid, GridItem, GridSelectionExpr, ItemLocation, Place, RowKey,
    interaction::Slots,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct SelectionPress {
    pub(super) occupant: OccupantId,
    pub(super) modifiers: Modifiers,
    pub(super) scope: Option<u64>,
}

#[derive(Debug)]
pub(super) struct GridSelection {
    core: SelectionCore<RowKey>,
    scope: Option<u64>,
    delta: SelectionDelta<RowKey>,
    pub(super) revision: u64,
    intent_revision: u64,
    active: HashMap<SeatId, ActiveItem>,
    cursor_seats: HashSet<SeatId>,
    // A replacement commit must replay other previews, including keys that
    // were already permanent when those previews started.
    marquees: HashMap<SeatId, Vec<RowKey>>,
    device_presses: HashMap<(InputDeviceId, PointerId), SelectionPress>,
    intended: bool,
    bound: bool,
    mounted: bool,
    toggle_on_unmodified_click: bool,
}

#[derive(Debug)]
struct ActiveItem {
    key: RowKey,
    column: usize,
}

impl Default for GridSelection {
    fn default() -> Self {
        Self {
            core: SelectionCore::new(SelectionMode::Multiple),
            scope: None,
            delta: SelectionDelta::default(),
            revision: 0,
            intent_revision: 0,
            active: HashMap::new(),
            cursor_seats: HashSet::new(),
            marquees: HashMap::new(),
            device_presses: HashMap::new(),
            intended: false,
            bound: false,
            mounted: false,
            toggle_on_unmodified_click: false,
        }
    }
}

impl GridSelection {
    fn update(
        &mut self,
        edit: impl FnOnce(&mut SelectionCore<RowKey>, &mut SelectionDelta<RowKey>),
    ) {
        let lazy = self.core.is_all_except();
        edit(&mut self.core, &mut self.delta);
        if lazy != self.core.is_all_except() || !self.delta.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(super) fn retain(&mut self, previous: &Items<'_>, current: &Items<'_>) {
        if !self.bound {
            if self.scope.is_none() {
                self.update(|core, delta| {
                    core.retain_with_topology(previous, current, delta, |_, _| true);
                });
            } else {
                self.cursor_seats.retain(|&seat| {
                    if let Some(cursor) = self.core.reanchor_with_topology(seat, previous, current)
                    {
                        self.core.set_cursor(seat, cursor);
                    }
                    self.core.cursor(seat).is_some()
                });
            }
        }
        if self.bound || self.scope.is_none() {
            self.cursor_seats
                .retain(|&seat| self.core.cursor(seat).is_some());
        }
        let seats: Vec<_> = self.marquees.keys().copied().collect();
        for seat in seats {
            let Some(keys) = self.marquees.get_mut(&seat) else {
                continue;
            };
            let before = keys.len();
            keys.retain(|key| current.eligibility(key).contains(ItemEligibility::EXISTS));
            if !self.bound && self.scope.is_some() && keys.len() != before {
                let retained = keys.clone();
                self.update(|core, delta| {
                    core.apply_range_contribution(
                        seat,
                        &retained,
                        &SelectionKeys(&retained),
                        delta,
                    );
                });
            }
        }
        self.active.retain(|_, active| {
            current
                .eligibility(&active.key)
                .contains(ItemEligibility::EXISTS)
        });
    }
}

#[derive(Clone, Copy)]
pub(super) struct Items<'a> {
    data: &'a Data,
    locations: &'a HashMap<RowKey, ItemLocation>,
    geometry: &'a Geometry,
    live: Option<LiveItems<'a>>,
    removed: Option<&'a dyn Fn(&RowKey) -> bool>,
    selectable_endpoints: bool,
    row: Option<usize>,
}

#[derive(Clone, Copy)]
struct LiveItems<'a> {
    tree: &'a UiTree,
    slots: &'a Slots,
    seat: SeatId,
    surface: Option<NodeId>,
}

impl<'a> Items<'a> {
    pub(super) fn new(
        data: &'a Data,
        locations: &'a HashMap<RowKey, ItemLocation>,
        geometry: &'a Geometry,
    ) -> Self {
        Self {
            data,
            locations,
            geometry,
            live: None,
            removed: None,
            selectable_endpoints: false,
            row: None,
        }
    }

    fn live(self, tree: Option<&'a UiTree>, slots: &'a Slots, seat: SeatId) -> Self {
        Self {
            live: tree.map(|tree| LiveItems {
                tree,
                slots,
                seat,
                surface: tree.focus_surface(seat),
            }),
            ..self
        }
    }

    fn in_row(self, row: usize) -> Self {
        Self {
            row: Some(row),
            ..self
        }
    }

    fn edge(&self, end: bool) -> Option<&RowKey> {
        let mut keys = self.presentation_order();
        let eligible = |key: &&RowKey| self.eligibility(key).is_focusable();
        if end {
            keys.rfind(eligible)
        } else {
            keys.find(eligible)
        }
    }

    fn row_neighbor(
        &self,
        row: usize,
        from: &RowKey,
        direction: NavDirection,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        GridNavDelegate::default()
            .navigate_with_column(&self.in_row(row), Some(from), direction, desired)
            .cloned()
    }

    fn occupied_row(&self, row: usize, down: bool) -> Option<usize> {
        match self.data {
            Data::Flow { .. } => (row < self.geometry.axes[1].len()).then_some(row),
            Data::Matrix(cells) if down => cells
                .range(Cell::new(row, 0)..)
                .next()
                .map(|(cell, _)| cell.row),
            Data::Matrix(cells) => cells
                .range(..Cell::new(row + 1, 0))
                .next_back()
                .map(|(cell, _)| cell.row),
        }
    }

    fn rows_from(&self, row: Option<usize>, down: bool) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(
            row.and_then(|row| self.occupied_row(row, down)),
            move |&row| {
                let next = if down {
                    row.checked_add(1)
                } else {
                    row.checked_sub(1)
                }?;
                self.occupied_row(next, down)
            },
        )
    }

    fn neighbor(
        &self,
        from: &RowKey,
        direction: NavDirection,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        let row = self.cell(from)?.row;
        match direction {
            NavDirection::Left | NavDirection::Right => {
                self.row_neighbor(row, from, direction, desired)
            }
            NavDirection::Down | NavDirection::DownLeft | NavDirection::DownRight => self
                .rows_from(row.checked_add(1), true)
                .find_map(|row| self.row_neighbor(row, from, direction, desired)),
            _ => self
                .rows_from(row.checked_sub(1), false)
                .find_map(|row| self.row_neighbor(row, from, direction, desired)),
        }
    }

    fn page(
        &self,
        from: &RowKey,
        down: bool,
        height: f64,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        let cell = self.cell(from)?;
        let rows = &self.geometry.axes[1];
        let start = rows.prefix(cell.row);
        let (target, fallback, direction) = if down {
            let target = rows.lookup(start + height).max(cell.row + 1);
            (target, target.checked_sub(1), NavDirection::Down)
        } else {
            let target = rows
                .lookup((start - height).max(0.0))
                .min(cell.row.checked_sub(1)?);
            (target, target.checked_add(1), NavDirection::Up)
        };
        self.rows_from(Some(target), down)
            .chain(
                self.rows_from(fallback, !down)
                    .take_while(|&row| if down { row > cell.row } else { row < cell.row }),
            )
            .find_map(|row| self.row_neighbor(row, from, direction, desired))
    }

    fn row_items(&self, row: usize) -> impl DoubleEndedIterator<Item = &GridItem> {
        let (items, matrix) = match self.data {
            Data::Flow { sections, .. } => {
                let items = match self.geometry.band(sections, row) {
                    Some(Band::Items(items)) => items,
                    _ => &[],
                };
                (items, None)
            }
            Data::Matrix(cells) => (
                &[][..],
                Some(cells.range(Cell::new(row, 0)..Cell::new(row + 1, 0))),
            ),
        };
        items
            .iter()
            .chain(matrix.into_iter().flat_map(|row| row.map(|(_, item)| item)))
    }

    fn marquee(&self, [columns, rows]: [Range<usize>; 2]) -> impl Iterator<Item = &RowKey> {
        let (flow, matrix) = match self.data {
            Data::Flow { sections, .. } => (Some(sections), None),
            Data::Matrix(cells) => (
                None,
                Some(cells.range(Cell::new(rows.start, 0)..Cell::new(rows.end, 0))),
            ),
        };
        let flow = flow.into_iter().flat_map(move |sections| {
            rows.clone()
                .filter_map(move |row| match self.geometry.band(sections, row) {
                    Some(Band::Items(items)) => Some(items),
                    _ => None,
                })
        });
        let flow_columns = columns.clone();
        flow.flat_map(move |items| {
            &items[flow_columns.start.min(items.len())..flow_columns.end.min(items.len())]
        })
        .chain(
            matrix
                .into_iter()
                .flatten()
                .filter_map(move |(cell, item)| columns.contains(&cell.column).then_some(item)),
        )
        .map(|item| &item.key)
    }
}

impl CollectionTopology<RowKey> for Items<'_> {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        let Some(location) = self.locations.get(key) else {
            return ItemEligibility::empty();
        };
        if self.removed.is_some_and(|removed| removed(key)) {
            return ItemEligibility::empty();
        }
        let mut flags = ItemEligibility::all();
        if let Some(LiveItems {
            tree,
            slots,
            seat,
            surface,
        }) = self.live
        {
            if let Some(occupant) = slots.item_occupant(tree, key, location.place) {
                let node = occupant.node;
                let semantics = tree.semantic_flags(node);
                flags.set(
                    ItemEligibility::VISIBLE,
                    NodeEligibility::projects_semantics(semantics),
                );
                let surface = surface.unwrap_or_else(|| tree.interaction_root(node));
                let enabled = !semantics.contains(SemanticsFlags::DISABLED)
                    && tree.can_interact_for_seat(surface, seat, node, Interaction::Activate);
                flags.set(
                    ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
                    enabled,
                );
            } else if let Some((cached, _)) = slots.cached_eligibility.get(key, location.generation)
            {
                flags = cached;
            }
        }
        if self.selectable_endpoints && !flags.is_selectable() {
            flags.remove(ItemEligibility::EXISTS);
        }
        flags
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        let row = self.row.map(|row| self.row_items(row));
        let all = self.row.is_none().then(|| self.data.ordered_items(None));
        row.into_iter()
            .flatten()
            .chain(all.into_iter().flatten())
            .map(|item| &item.key)
    }

    fn range<'a>(&'a self, anchor: &RowKey, head: &RowKey) -> impl Iterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.locations
            .get(anchor)
            .zip(self.locations.get(head))
            .into_iter()
            .flat_map(|(anchor, head)| {
                let (anchor, head) = (anchor.place, head.place);
                self.data
                    .ordered_items(Some((anchor.min(head), anchor.max(head))))
            })
            .map(|item| &item.key)
    }
}

impl GridTopology<RowKey> for Items<'_> {
    fn cell(&self, key: &RowKey) -> Option<GridCell> {
        let cell = self
            .geometry
            .cell_of(self.data, self.locations.get(key)?.place)?;
        Some(GridCell {
            row: cell.row,
            column: cell.column,
        })
    }
}

impl Data {
    fn ordered_items(
        &self,
        bounds: Option<(Place, Place)>,
    ) -> impl DoubleEndedIterator<Item = &GridItem> {
        let (sections, first, last, matrix) = match self {
            Self::Flow { sections, .. } => match bounds {
                Some((
                    Place::Flow {
                        section: start,
                        index: first,
                    },
                    Place::Flow {
                        section: end,
                        index: last,
                    },
                )) => (&sections[start..=end], first, last + 1, None),
                _ => (sections.as_slice(), 0, usize::MAX, None),
            },
            Self::Matrix(cells) => {
                let range = match bounds {
                    Some((Place::Matrix(first), Place::Matrix(last))) => cells.range(first..=last),
                    _ => cells.range(..),
                };
                (&[][..], 0, 0, Some(range))
            }
        };
        sections
            .iter()
            .enumerate()
            .flat_map(move |(index, section)| {
                let start = if index == 0 { first } else { 0 };
                let end = if index + 1 == sections.len() {
                    last.min(section.items.len())
                } else {
                    section.items.len()
                };
                &section.items[start..end]
            })
            .chain(
                matrix
                    .into_iter()
                    .flat_map(|range| range.map(|(_, item)| item)),
            )
    }
}

/// Selection projected over item identities and their cached eligibility.
#[derive(Debug, Clone, Copy)]
pub struct GridSelectionView<'a>(&'a Grid);

impl std::ops::Deref for GridSelectionView<'_> {
    type Target = SelectionCore<RowKey>;

    fn deref(&self) -> &Self::Target {
        &self.0.selection.core
    }
}

impl<'a> GridSelectionView<'a> {
    /// Borrows a seat's range endpoints for the lifetime of the grid.
    pub fn cursor(self, seat: SeatId) -> Option<&'a SeatSelectionCursor<RowKey>> {
        self.0.selection.core.cursor(seat)
    }

    /// Resolves a lazy member against the current item generation.
    pub fn contains(self, key: &RowKey) -> bool {
        let grid = self.0;
        grid.selection.core.contains(key)
            && (!self.is_all_except()
                || grid.locations.get(key).is_some_and(|location| {
                    grid.slots
                        .cached_eligibility
                        .get(key, location.generation)
                        .is_none_or(|(flags, _)| flags.is_selectable())
                }))
    }

    /// Iterates explicit keys or lazily projects selected items in presentation order.
    pub fn iter(self) -> impl Iterator<Item = &'a RowKey> {
        let projected = self
            .is_all_except()
            .then_some(self.0)
            .into_iter()
            .flat_map(|grid| grid.data.ordered_items(None))
            .map(|item| &item.key)
            .filter(move |key| self.contains(key));
        self.0.selection.core.iter().chain(projected)
    }

    /// Counts selected items, walking lazy membership without allocating.
    pub fn len(self) -> usize {
        if self.is_all_except() {
            self.iter().count()
        } else {
            self.0.selection.core.len()
        }
    }

    /// Whether the current selection contains any items.
    pub fn is_empty(self) -> bool {
        self.iter().next().is_none()
    }
}

impl Grid {
    pub(super) fn configure_selection(&mut self, multiple: bool, bound: bool) {
        let mode = if multiple {
            SelectionMode::Multiple
        } else {
            SelectionMode::Single
        };
        if self.selection.core.mode() != mode {
            let local = (!bound && !self.selection.bound && !self.selection.core.is_all_except())
                .then(|| self.selection_value());
            self.selection.core = SelectionCore::new(mode);
            self.selection.cursor_seats.clear();
            self.selection.revision = self.selection.revision.wrapping_add(1);
            self.selection.marquees.clear();
            if let Some(value) = local {
                self.read_selection(&value);
            }
        }
        if (!bound || !multiple) && self.selection.scope.take().is_some() {
            self.slots.selection_presses.clear();
            self.selection.device_presses.clear();
        }
        self.selection.bound = bound;
        self.selection.mounted = true;
    }

    pub(super) fn selection_scope(&self) -> Option<u64> {
        self.selection.scope
    }

    pub(super) fn reset_selection_scope(&mut self) {
        self.set_selection_scope(None);
    }

    pub(super) fn read_selection_expr(&mut self, expr: &GridSelectionExpr) -> bool {
        self.selected().mode() == SelectionMode::Multiple && self.apply_expression(expr)
    }

    pub(super) fn read_selection(&mut self, value: &UiValue) {
        if matches!(value, UiValue::Object(_)) {
            if let Some(expr) = GridSelectionExpr::from_value(value)
                .filter(|_| self.selected().mode() == SelectionMode::Multiple)
            {
                self.apply_expression(&expr);
            }
            return;
        }
        self.set_selection_scope(None);
        let keys: Vec<_> = selection_keys(value).collect();
        self.selection
            .update(|core, delta| core.select_all(&SelectionKeys(&keys), delta));
    }

    /// Captures only explicit keys or exceptions, including offscreen identities.
    pub fn selection_expr(&self, scope: u64) -> GridSelectionExpr {
        if let Some(excluded) = self.selected().exceptions() {
            GridSelectionExpr::all_except(scope, excluded.iter().cloned())
        } else {
            GridSelectionExpr::explicit(scope, self.selected().iter().cloned())
        }
    }

    /// Applies a host snapshot to a standalone multiple-selection grid.
    /// Mounted controlled ports receive the same snapshot through their value.
    pub fn set_selection_expr(&mut self, expr: &GridSelectionExpr) -> bool {
        if self.selection.bound || self.selected().mode() != SelectionMode::Multiple {
            return false;
        }
        self.apply_expression(expr)
    }

    fn set_selection_scope(&mut self, scope: Option<u64>) {
        if self.selection.scope != scope {
            self.selection.update(SelectionCore::clear);
            self.selection.active.clear();
            self.selection.cursor_seats.clear();
            self.selection.marquees.clear();
            self.slots.selection_presses.clear();
            self.selection.device_presses.clear();
            self.selection.scope = scope;
        }
    }

    fn matches_expression(&self, expr: &GridSelectionExpr) -> bool {
        let keys = expr.stored_keys();
        match self.selected().exceptions() {
            Some(excluded) => {
                expr.is_all_except()
                    && excluded.len() == keys.len()
                    && keys.iter().all(|key| excluded.contains(key))
            }
            None => {
                !expr.is_all_except()
                    && self.selected().len() == keys.len()
                    && keys.iter().all(|key| self.selected().contains(key))
            }
        }
    }

    fn apply_expression(&mut self, expr: &GridSelectionExpr) -> bool {
        if self
            .selection
            .scope
            .is_some_and(|scope| scope > expr.scope())
        {
            return false;
        }
        self.set_selection_scope(Some(expr.scope()));
        if self.matches_expression(expr) {
            return true;
        }
        if expr.is_all_except() {
            let selection = &mut self.selection;
            selection.core.select_all_except();
            for key in expr.stored_keys() {
                selection.core.remove(key, &mut selection.delta);
            }
            selection.revision = selection.revision.wrapping_add(1);
        } else {
            let keys: Vec<_> = expr.stored_keys().iter().cloned().collect();
            self.selection
                .update(|core, delta| core.select_all(&SelectionKeys(&keys), delta));
        }
        true
    }

    pub(super) fn current_scope(&self, value: &UiValue) -> bool {
        match self.selection.scope {
            Some(scope) => {
                GridSelectionExpr::from_value(value).is_some_and(|expr| expr.scope() == scope)
            }
            None => !matches!(value, UiValue::Object(_)),
        }
    }

    pub(super) fn settle_selection_cursor(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        cursor: SeatSelectionCursor<RowKey>,
        proposal: &UiValue,
    ) {
        if !self.current_scope(proposal) {
            return;
        }
        self.set_selection_anchor(seat, cursor);
        if self.selection_matches(proposal) {
            return;
        }

        let selected = self.selected_view();
        let removed = |key: &RowKey| !selected.contains(key);
        let previous = self.items(Some(tree), seat);
        let canonical = Items {
            removed: Some(&removed),
            selectable_endpoints: true,
            ..previous
        };
        if let Some(cursor) = selected.reanchor_with_topology(seat, &previous, &canonical) {
            self.set_selection_anchor(seat, cursor);
        }
    }

    pub(super) fn selection_matches(&self, proposal: &UiValue) -> bool {
        if let Some(scope) = self.selection.scope {
            return GridSelectionExpr::from_value(proposal)
                .is_some_and(|expr| expr.scope() == scope && self.matches_expression(&expr));
        }
        // Proposals contain each selected key once and use the presentation order.
        selection_keys(proposal).try_fold(0, |count, key| {
            self.selected_view().contains(&key).then_some(count + 1)
        }) == Some(self.selected_view().len())
    }

    pub(super) fn valid_selection_outcome(
        &self,
        outcome: &fret_base::WriteOutcome,
        proposal: &UiValue,
    ) -> bool {
        match outcome {
            fret_base::WriteOutcome::Accepted { canonical, .. } => {
                self.valid_selection_value(canonical, proposal)
            }
            fret_base::WriteOutcome::Conflict { current, .. } => {
                if let Some(proposed) = GridSelectionExpr::from_value(proposal) {
                    return GridSelectionExpr::from_value(current).is_some_and(|actual| {
                        actual.scope() >= proposed.scope()
                            && self
                                .selection
                                .scope
                                .is_some_and(|scope| actual.scope() >= scope)
                    });
                }
                self.valid_selection_value(current, proposal)
            }
            fret_base::WriteOutcome::Rejected(_) => true,
        }
    }

    pub(super) fn valid_selection_value(&self, value: &UiValue, proposal: &UiValue) -> bool {
        if !self.current_scope(proposal) {
            return false;
        }
        if matches!(proposal, UiValue::Object(_)) {
            return self.current_scope(value);
        }
        let list_port = matches!(proposal, UiValue::List(_));
        let is_key =
            |value: &UiValue| matches!(value, UiValue::I64(_) | UiValue::U64(_) | UiValue::Str(_));
        match (list_port, value) {
            (_, UiValue::Null) => true,
            (false, key) => is_key(key),
            (true, UiValue::List(keys)) => {
                (keys.len() <= 1 || self.selected().mode() == SelectionMode::Multiple)
                    && keys.iter().all(is_key)
            }
            _ => false,
        }
    }

    pub(super) fn selection_value(&self) -> UiValue {
        if self.selection.bound
            && let Some(scope) = self.selection.scope
        {
            return self.selection_expr(scope).to_value();
        }
        if self.selection.core.is_all_except() {
            return UiValue::List(self.selected_view().iter().map(RowKey::to_value).collect());
        }
        if self.selected().mode() == SelectionMode::Single {
            return self
                .selected()
                .iter()
                .next()
                .map_or(UiValue::Null, RowKey::to_value);
        }
        let mut items: Vec<_> = self
            .selected()
            .iter()
            .filter_map(|key| Some((self.locations.get(key)?.place, key)))
            .collect();
        items.sort_unstable_by_key(|(place, _)| *place);
        UiValue::List(items.into_iter().map(|(_, key)| key.to_value()).collect())
    }

    pub(super) fn set_selection_anchor(
        &mut self,
        seat: SeatId,
        cursor: SeatSelectionCursor<RowKey>,
    ) {
        self.selection.core.set_cursor(seat, cursor);
        if self.selection.core.cursor(seat).is_some() {
            self.selection.cursor_seats.insert(seat);
        } else {
            self.selection.cursor_seats.remove(&seat);
        }
    }

    pub(super) fn reset_selection_intent(&mut self) {
        self.selection.delta.clear();
        self.selection.intended = false;
        self.selection.intent_revision = self.selection.revision;
    }

    pub(super) fn selection_intended(&self) -> bool {
        self.selection.intended
    }

    pub(super) fn selection_changed(&self) -> bool {
        self.selection.revision != self.selection.intent_revision
            || self.selection.core.is_all_except()
            || !self.selection.delta.is_empty()
    }

    /// Borrows the selection model, including exceptions and per-seat cursors.
    pub fn selected(&self) -> &SelectionCore<RowKey> {
        &self.selection.core
    }

    /// Resolves lazy membership against the current grid and item eligibility.
    pub fn selected_view(&self) -> GridSelectionView<'_> {
        GridSelectionView(self)
    }

    fn select_all_items(&mut self, tree: &UiTree, seat: SeatId) {
        let items = self.items(Some(tree), seat);
        let key = self
            .selection_cursor_for_seat(seat)
            .filter(|key| items.eligibility(key).is_selectable())
            .or_else(|| items.edge(false))
            .cloned();
        let changes: Vec<_> = self
            .slot_nodes()
            .filter_map(|node| {
                let key = self.resident_item(tree, node)?;
                let generation = self.locations.get(key)?.generation;
                let (cached, read_only) = self
                    .slots
                    .cached_eligibility
                    .get(key, generation)
                    .unwrap_or((ItemEligibility::all(), false));
                let flags = items.eligibility(key);
                (flags != cached).then(|| (key.clone(), generation, flags, read_only))
            })
            .collect();
        let eligibility_changed = !changes.is_empty();
        for (key, generation, flags, read_only) in changes {
            self.slots
                .cached_eligibility
                .record(&key, generation, flags, read_only);
        }
        self.selection.delta.clear();
        if self.selection.core.select_all_except() || eligibility_changed {
            self.selection.revision = self.selection.revision.wrapping_add(1);
        }
        self.selection.intended = true;
        self.set_selection_anchor(
            seat,
            SeatSelectionCursor {
                anchor: key.clone(),
                range_head: key,
            },
        );
    }

    /// The primary seat's active item for navigation, independently of its range anchor.
    pub fn selection_cursor(&self) -> Option<&RowKey> {
        self.selection_cursor_for_seat(SeatId::PRIMARY)
    }

    pub fn selection_cursor_for_seat(&self, seat: SeatId) -> Option<&RowKey> {
        Some(&self.selection.active.get(&seat)?.key)
    }

    pub fn clear_selection(&mut self) {
        if self.selection.bound {
            return;
        }
        self.selection.update(SelectionCore::clear);
        self.selection.active.clear();
        self.selection.cursor_seats.clear();
        self.selection.marquees.clear();
    }

    pub(super) fn prepare_selection_removal(&mut self, removed: impl Fn(&RowKey) -> bool) {
        let previous = Items::new(&self.data, &self.locations, &self.geometry);
        let current = Items {
            removed: Some(&removed),
            ..previous
        };
        self.selection.retain(&previous, &current);
    }

    pub(super) fn add_selection(&mut self, key: &RowKey) -> bool {
        if self.selection.bound {
            return false;
        }
        let items = Items::new(&self.data, &self.locations, &self.geometry);
        self.selection
            .update(|core, delta| core.add(key, &items, delta));
        self.selected_view().contains(key)
    }

    fn items<'a>(&'a self, tree: Option<&'a UiTree>, seat: SeatId) -> Items<'a> {
        Items::new(&self.data, &self.locations, &self.geometry).live(tree, &self.slots, seat)
    }

    pub(super) fn item_eligible(
        &self,
        tree: &UiTree,
        seat: SeatId,
        surface: Option<NodeId>,
        key: &RowKey,
    ) -> bool {
        let mut items = self.items(Some(tree), seat);
        if let Some(live) = &mut items.live {
            live.surface = surface.or(live.surface);
        }
        items.eligibility(key).is_focusable()
    }

    /// Routes selection and navigation after core dispatch. Forward pointer presses as well as
    /// releases so selection can validate the pressed occupant. Sync to publish the active item.
    pub fn handle_selection_input(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let handled = !self.selection.bound && self.route_selection_input(tree, event, response);
        if handled && let Some(parent) = self.slot_parent_in(tree) {
            self.publish_selection(tree, parent);
        }
        handled
    }

    /// Routes an advertised action on a live local grid item. Mounted bindings use
    /// [`crate::GridMounts::handle_selection_action`] to settle host receipts.
    pub fn handle_selection_action(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if self.selection.bound || !self.route_selection_action(tree, surface, request) {
            return false;
        }
        if let Some(parent) = self.slot_parent_in(tree) {
            self.publish_selection(tree, parent);
        }
        true
    }

    pub(super) fn route_selection_action(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if request.action != SemanticsActions::ACTIVATE
            || tree.semantics_id(request.target) != request.semantics_id
            || !tree.semantic_action_allowed(surface, request.target, request.action)
        {
            return false;
        }
        let Some(key) = self.resident_item(tree, request.target).cloned() else {
            return false;
        };
        let seat = SeatId::PRIMARY;
        if !self.select_for_seat(
            Some(tree),
            seat,
            &key,
            self.activation_op(Modifiers::default()),
            None,
        ) {
            return false;
        }
        self.cancel_focus(seat);
        true
    }

    pub(super) fn route_selection_input(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let Some(parent) = self.slot_parent_in(tree) else {
            return false;
        };
        let seat = response.seat;
        let device = response.pointer_device;
        if let Some(handled) = self.route_marquee(tree, parent, event, response) {
            return handled;
        }
        if let InputEvent::PointerUp {
            id,
            button: PointerButton::Primary,
            ..
        } = event
        {
            if response.suppressed || response.ime_owned {
                return false;
            }
            let captured = self.take_selection_press(device, *id);
            let Some(node) = tree.input_activation() else {
                return false;
            };
            let Some(SelectionPress {
                occupant: pressed,
                modifiers,
                ..
            }) = captured.filter(|press| {
                press.scope == self.selection.scope
                    && press.occupant.node == node
                    && press.occupant.is_live_in(tree)
            })
            else {
                return false;
            };
            let Some(key) = self.resident_item(tree, pressed.node).cloned() else {
                return false;
            };
            let op = self.click_op(modifiers);
            if !self.select_for_seat(Some(tree), seat, &key, op, None) {
                return false;
            }
            self.cancel_focus(seat);
            response.consumed = true;
            return true;
        }
        if response.suppressed || response.ime_owned {
            return false;
        }
        match event {
            InputEvent::PointerDown {
                id,
                button: PointerButton::Primary,
                ..
            } => {
                self.refresh_drag_sources(tree, parent);
                self.take_selection_press(device, *id);
                if let Some(occupant) = response
                    .target
                    .and_then(|node| self.item_at_node(tree, parent, node))
                {
                    let modifiers = tree
                        .pointer_press_modifiers_for_device(device, *id)
                        .unwrap_or_else(|| {
                            tree.input_modifiers_for_seat(tree.interaction_root(parent), seat)
                        });
                    let press = SelectionPress {
                        occupant,
                        modifiers,
                        scope: self.selection.scope,
                    };
                    if device == InputDeviceId::DEFAULT {
                        self.slots.selection_presses.insert(*id, press);
                    } else {
                        self.selection.device_presses.insert((device, *id), press);
                    }
                }
                return false;
            }
            InputEvent::PointerCancel { id } => {
                self.take_selection_press(device, *id);
                return false;
            }
            InputEvent::WindowFocus(false) => {
                self.slots.selection_presses.clear();
                self.cancel_marquees();
                return false;
            }
            InputEvent::Cancel { .. } if self.selection.marquees.contains_key(&seat) => {
                self.cancel_marquee(seat);
            }
            InputEvent::KeyDown { stroke, .. }
                if stroke.key == KeyCode::Tab
                    && !stroke.modifiers.shortcut()
                    && response.target == Some(parent)
                    && self.selection_cursor_for_seat(seat).is_none() =>
            {
                let Some(key) = self.items(Some(tree), seat).edge(false).cloned() else {
                    return false;
                };
                if let Some(cell) = self.cell_of(&key) {
                    self.reveal_cell(cell);
                }
                self.set_cursor_for_seat(seat, key);
            }
            InputEvent::GamepadButton {
                button,
                pressed: true,
                repeat: false,
                ..
            }
            | InputEvent::KeyDown {
                stroke: fret_core::KeyStroke { key: button, .. },
                repeat: false,
            } if !response.consumed
                && matches!(button, KeyCode::GamepadL1 | KeyCode::GamepadR1)
                && tree.focused_for_seat(seat).is_some_and(|node| {
                    node == parent || self.resident_item(tree, node).is_some()
                }) =>
            {
                let direction = if *button == KeyCode::GamepadL1 {
                    NavDirection::Up
                } else {
                    NavDirection::Down
                };
                self.cancel_focus(seat);
                if !self
                    .reorder_selection_in(Some((tree, parent)), seat, direction)
                    .unwrap_or(false)
                {
                    return false;
                }
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            }
            | InputEvent::Confirm { .. }
            | InputEvent::KeyDown {
                stroke:
                    fret_core::KeyStroke {
                        key: KeyCode::GamepadSouth,
                        ..
                    },
                repeat: false,
            } if !response.consumed || !matches!(event, InputEvent::GamepadButton { .. }) => {
                let Some(target) = tree.input_activation().or(response.target) else {
                    return false;
                };
                let key = if target == parent {
                    self.selection_cursor_for_seat(seat)
                        .cloned()
                        .or_else(|| self.items(Some(tree), seat).edge(false).cloned())
                } else {
                    self.resident_item(tree, target).cloned()
                };
                let Some(key) = key else {
                    return false;
                };
                self.cancel_focus(seat);
                if !self.activate_item(tree, seat, &key, Modifiers::default()) {
                    return false;
                }
            }
            InputEvent::KeyDown { stroke, repeat }
                if tree.input_control_key() == Some(parent)
                    || (!response.consumed
                        && !stroke.modifiers.alt
                        && (stroke.modifiers.ctrl || stroke.modifiers.meta)
                        && response.target.is_some_and(|node| {
                            node == parent || self.resident_item(tree, node).is_some()
                        })) =>
            {
                self.cancel_focus(seat);
                let modifiers = stroke.modifiers;
                match stroke.key {
                    KeyCode::Arrow(direction) if modifiers.alt => {
                        if !self
                            .reorder_selection_in(Some((tree, parent)), seat, direction)
                            .unwrap_or(false)
                        {
                            return false;
                        }
                    }
                    KeyCode::Arrow(direction) => {
                        self.move_for_seat(Some(tree), seat, direction, modifiers);
                    }
                    KeyCode::Home | KeyCode::End => {
                        let end = stroke.key == KeyCode::End;
                        let items = self.items(Some(tree), seat);
                        let target = if modifiers.ctrl || modifiers.meta {
                            items.edge(end).cloned()
                        } else {
                            self.selection_cursor_for_seat(seat)
                                .or_else(|| items.edge(false))
                                .and_then(|key| items.cell(key))
                                .and_then(|cell| items.in_row(cell.row).edge(end).cloned())
                        };
                        if let Some(key) = target {
                            self.move_to_item(Some(tree), seat, key, modifiers, None);
                        }
                    }
                    KeyCode::PageUp | KeyCode::PageDown => {
                        self.move_page(tree, seat, stroke.key == KeyCode::PageDown, modifiers);
                    }
                    KeyCode::Space if !repeat => {
                        if !modifiers.shortcut()
                            && !modifiers.shift
                            && self.handle_typeahead(tree, event, response, parent)
                        {
                            return true;
                        }
                        let items = self.items(Some(tree), seat);
                        let key = self
                            .selection_cursor_for_seat(seat)
                            .or_else(|| items.edge(false))
                            .cloned();
                        if let Some(key) = key {
                            self.activate_item(tree, seat, &key, modifiers);
                        }
                    }
                    KeyCode::Space => {}
                    _ if self.selected().mode() == SelectionMode::Multiple
                        && stroke.primary_letter_for(tree.shortcut_platform(), b'a') =>
                    {
                        self.select_all_items(tree, seat);
                    }
                    _ => return self.handle_typeahead(tree, event, response, parent),
                }
            }
            InputEvent::Navigate {
                direction, device, ..
            } if tree.input_control_key() == Some(parent) => {
                self.cancel_focus(seat);
                let modifiers = if *device == ActiveInputDevice::Keyboard {
                    tree.input_modifiers_for_seat(tree.interaction_root(parent), seat)
                } else {
                    Modifiers::default()
                };
                response.consumed = self.navigate_grid(tree, parent, seat, *direction, modifiers);
                return response.consumed;
            }
            InputEvent::TextCommit(_) => {
                return self.handle_typeahead(tree, event, response, parent);
            }
            _ => return false,
        }
        response.consumed = true;
        true
    }

    /// Selects a model item by key without consulting any skin. Shift extends in row-major
    /// order; Ctrl or Command toggles. Use `handle_selection_input` for live input eligibility.
    pub fn select_item(&mut self, key: &RowKey, modifiers: Modifiers) -> bool {
        self.select_item_for_seat(SeatId::PRIMARY, key, modifiers)
    }

    /// Selects a standalone item using this seat's cursor and range anchor.
    pub fn select_item_for_seat(
        &mut self,
        seat: SeatId,
        key: &RowKey,
        modifiers: Modifiers,
    ) -> bool {
        !self.selection.bound
            && self.select_for_seat(None, seat, key, self.click_op(modifiers), None)
    }

    /// Opt into checklist behavior. Desktop clicks replace by default. Space and
    /// assistive activation retain listbox toggle semantics independently.
    pub fn set_toggle_on_unmodified_click(&mut self, enabled: bool) {
        self.selection.toggle_on_unmodified_click = enabled;
    }

    fn click_op(&self, modifiers: Modifiers) -> SelectionOp {
        if self.selection.toggle_on_unmodified_click
            && !modifiers.shift
            && !modifiers.shortcut()
            && self.selected().mode() == SelectionMode::Multiple
        {
            SelectionOp::Toggle
        } else {
            selection_op(modifiers)
        }
    }

    fn mounted_listbox(&self) -> bool {
        self.selection.mounted && self.geometry.flow().is_some()
    }

    fn activation_op(&self, modifiers: Modifiers) -> SelectionOp {
        if self.mounted_listbox() && !modifiers.shift {
            SelectionOp::Toggle
        } else {
            selection_op(modifiers)
        }
    }

    fn activate_item(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        key: &RowKey,
        modifiers: Modifiers,
    ) -> bool {
        let column = self.desired_column(seat);
        let op = self.activation_op(modifiers);
        if self.select_for_seat(Some(tree), seat, key, op, column)
            && let Some(cell) = self.cell_of(key)
        {
            self.reveal_cell(cell);
            return true;
        }
        false
    }

    fn select_for_seat(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        key: &RowKey,
        op: SelectionOp,
        column: Option<usize>,
    ) -> bool {
        let items =
            Items::new(&self.data, &self.locations, &self.geometry).live(tree, &self.slots, seat);
        if !items.eligibility(key).is_selectable() {
            return false;
        }
        let selection = &mut self.selection;
        if op == SelectionOp::Extend {
            let endpoints = Items {
                selectable_endpoints: true,
                ..items
            };
            if let Some(cursor) = selection
                .core
                .reanchor_with_topology(seat, &items, &endpoints)
            {
                selection.core.set_cursor(seat, cursor);
            }
            if selection
                .core
                .cursor(seat)
                .and_then(|cursor| cursor.anchor.as_ref())
                .is_none()
                && let Some(active) = selection.active.get(&seat)
                && items.eligibility(&active.key).is_selectable()
            {
                selection.core.set_cursor(
                    seat,
                    SeatSelectionCursor {
                        anchor: Some(active.key.clone()),
                        range_head: None,
                    },
                );
            }
        }
        selection.update(|core, delta| core.select(seat, key, op, &items, delta));
        if selection.core.cursor(seat).is_some() {
            selection.cursor_seats.insert(seat);
        } else {
            selection.cursor_seats.remove(&seat);
        }
        selection.intended = true;
        self.set_active(seat, key.clone(), column);
        true
    }

    pub(super) fn set_cursor_for_seat(&mut self, seat: SeatId, key: RowKey) {
        self.set_active(seat, key, None);
    }

    fn set_active(&mut self, seat: SeatId, key: RowKey, desired: Option<usize>) {
        if let Some(cell) = self.cell_of(&key) {
            self.selection.active.insert(
                seat,
                ActiveItem {
                    key,
                    column: desired.unwrap_or(cell.column),
                },
            );
        }
    }

    fn desired_column(&self, seat: SeatId) -> Option<usize> {
        self.selection.active.get(&seat).map(|active| active.column)
    }

    /// Moves to an occupied item in the given direction and scrolls it into view.
    /// Shift extends from the anchor; Ctrl or Command alone moves only the cursor.
    pub fn move_selection(
        &mut self,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> Option<&RowKey> {
        if self.selection.bound {
            return None;
        }
        self.move_for_seat(None, SeatId::PRIMARY, direction, modifiers)
    }

    fn move_for_seat(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> Option<&RowKey> {
        let mut desired = self.desired_column(seat);
        let items = self.items(tree, seat);
        let current = self
            .selection_cursor_for_seat(seat)
            .or_else(|| self.selected().cursor(seat)?.range_head.as_ref())
            .filter(|key| self.locations.contains_key(*key));
        let key = match current {
            Some(current) => match items.neighbor(current, direction, &mut desired) {
                Some(next) => next,
                None => {
                    if items.eligibility(current).is_focusable()
                        && let Some(cell) = self.cell_of(current)
                    {
                        self.reveal_cell(cell);
                    }
                    return None;
                }
            },
            None => items.edge(false)?.clone(),
        };
        self.move_to_item(tree, seat, key, modifiers, desired)
    }

    fn navigate_grid(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        seat: SeatId,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> bool {
        let surface = tree.interaction_root(parent);
        let focused_item = tree
            .focused_for_seat(seat)
            .and_then(|node| self.item_at_node(tree, parent, node))
            .and_then(|occupant| self.resident_item(tree, occupant.node))
            .filter(|key| self.selection_cursor_for_seat(seat) != Some(key))
            .cloned();
        if let Some(key) = focused_item {
            self.set_cursor_for_seat(seat, key);
        }
        let before = self.scroll;
        let moved = self
            .move_for_seat(Some(tree), seat, direction, modifiers)
            .is_some();
        if moved || before != self.scroll {
            // The grid owns directional focus. Its visible active descendant follows the
            // cursor once sync realizes the target, even when focus started in a cell.
            if tree.focused_for_seat(seat) != Some(parent) {
                let _ = tree.navigate_focus_for_seat(surface, seat, parent);
            }
            tree.request_anim_frame(surface);
            return true;
        }
        tree.continue_nav_at_boundary(surface, seat, parent, direction)
    }

    fn move_page(&mut self, tree: &UiTree, seat: SeatId, down: bool, modifiers: Modifiers) {
        let mut desired = self.desired_column(seat);
        let items = self.items(Some(tree), seat);
        let target = if let Some(key) = self.selection_cursor_for_seat(seat) {
            let page = self.viewport[1]
                - self
                    .cell_of(key)
                    .map_or(0.0, |cell| self.sticky_inset(cell.row));
            items.page(key, down, page, &mut desired)
        } else {
            items.edge(false).cloned()
        };
        if let Some(key) = target {
            self.move_to_item(Some(tree), seat, key, modifiers, desired);
        }
    }

    fn move_to_item(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        key: RowKey,
        modifiers: Modifiers,
        desired: Option<usize>,
    ) -> Option<&RowKey> {
        let cell = self.cell_of(&key)?;
        let focus_only = if tree.is_some() && self.mounted_listbox() {
            !modifiers.shift || self.selected().mode() == SelectionMode::Single
        } else {
            !modifiers.shift && (modifiers.ctrl || modifiers.meta)
        };
        if focus_only {
            self.set_active(seat, key, desired);
        } else if !self.select_for_seat(tree, seat, &key, selection_op(modifiers), desired) {
            return None;
        }
        self.reveal_cell(cell);
        self.selection_cursor_for_seat(seat)
    }

    pub(super) fn neighbor(&self, key: &RowKey, direction: NavDirection) -> Option<RowKey> {
        self.items(None, SeatId::PRIMARY)
            .neighbor(key, direction, &mut None)
    }

    fn handle_typeahead(
        &mut self,
        tree: &UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
        parent: NodeId,
    ) -> bool {
        if tree.input_control_key() != Some(parent)
            && (response.target != Some(parent) || response.consumed)
        {
            return false;
        }
        let Some(text) = fret_base::Typeahead::input_text(event, false) else {
            return false;
        };
        let Some(owner) = tree.occupant_id(parent) else {
            return false;
        };
        let seat = response.seat;
        let current_stamp = tree.seat_stamp(seat);
        let (stamp, matcher) = self.typeahead.entry(seat).or_default();
        if *stamp != current_stamp {
            matcher.clear();
            *stamp = current_stamp;
        }
        let now = std::time::Duration::try_from_secs_f64(tree.input_time())
            .unwrap_or(std::time::Duration::MAX);
        if !matcher.push_for(tree, owner, now, text) {
            return false;
        }
        let items = self.items(Some(tree), seat);
        let key = self.typeahead[&seat]
            .1
            .find_key(tree, &items, self.selection_cursor_for_seat(seat), |key| {
                self.item(key)
                    .and_then(|item| item.value.as_str().or_else(|| item.key.as_str()))
            })
            .cloned();
        if let Some(key) = key {
            self.cancel_focus(seat);
            self.move_to_item(Some(tree), seat, key, Modifiers::default(), None);
        }
        response.consumed = true;
        true
    }

    /// Commits a standalone content-space marquee. Mounted selection ports use
    /// [`crate::GridMounts::select_marquee`]. Returns whether the rectangle was handled.
    pub fn select_marquee(&mut self, start: [f64; 2], end: [f64; 2], additive: bool) -> bool {
        self.select_marquee_for_seat(SeatId::PRIMARY, start, end, additive)
    }

    /// Commits a standalone marquee and updates the initiating seat's range anchor.
    pub fn select_marquee_for_seat(
        &mut self,
        seat: SeatId,
        start: [f64; 2],
        end: [f64; 2],
        additive: bool,
    ) -> bool {
        !self.selection.bound && self.commit_marquee(None, seat, start, end, additive)
    }

    pub(super) fn commit_marquee(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        start: [f64; 2],
        end: [f64; 2],
        additive: bool,
    ) -> bool {
        let Some(bands) = self.marquee_bands(start, end) else {
            return false;
        };
        let items = self.items(tree, seat);
        let limit = if self.selected().mode() == SelectionMode::Single {
            1
        } else {
            usize::MAX
        };
        let keys: Vec<_> = items
            .marquee(bands)
            .filter(|key| items.eligibility(key).is_selectable())
            .take(limit)
            .cloned()
            .collect();
        let endpoint = keys.last().cloned();
        if additive {
            if limit == 1
                && !self.selected().is_empty()
                && !self.selection.marquees.contains_key(&seat)
            {
                return true;
            }
            self.selection.update(|core, delta| {
                core.apply_range_contribution(seat, &keys, &SelectionKeys(&keys), delta);
            });
            self.finish_marquee(seat);
        } else {
            self.selection.marquees.remove(&seat);
            self.selection
                .update(|core, delta| core.select_all(&SelectionKeys(&keys), delta));
            // select_all resets temporary claims. Restore them by key, even
            // if the viewport or presentation order changed during the drag.
            let previews = std::mem::take(&mut self.selection.marquees);
            for (&other, preview) in &previews {
                self.selection.update(|core, delta| {
                    core.apply_range_contribution(other, preview, &SelectionKeys(preview), delta);
                });
            }
            self.selection.marquees = previews;
        }
        self.selection.intended = true;
        self.set_selection_anchor(
            seat,
            SeatSelectionCursor {
                anchor: endpoint.clone(),
                range_head: endpoint.clone(),
            },
        );
        if let Some(key) = endpoint {
            self.set_cursor_for_seat(seat, key);
        } else if !additive {
            self.selection.active.remove(&seat);
        }
        true
    }

    /// Previews an additive marquee for `seat`. An empty rectangle retracts the preview.
    pub fn preview_marquee(&mut self, tree: &UiTree, seat: SeatId, start: [f64; 2], end: [f64; 2]) {
        if !self.selection.bound
            && let Some(bands) = self.marquee_bands(start, end)
        {
            let items = Items::new(&self.data, &self.locations, &self.geometry).live(
                Some(tree),
                &self.slots,
                seat,
            );
            let mut preview = self.selection.marquees.remove(&seat).unwrap_or_default();
            preview.clear();
            preview.extend(
                items
                    .marquee(bands)
                    .filter(|key| items.eligibility(key).is_selectable())
                    .cloned(),
            );
            self.selection.update(|core, delta| {
                core.apply_range_contribution(seat, &preview, &SelectionKeys(&preview), delta);
            });
            self.selection.marquees.insert(seat, preview);
        }
    }

    /// Commits this seat's current marquee preview.
    pub fn finish_marquee(&mut self, seat: SeatId) {
        self.selection.marquees.remove(&seat);
        self.selection.core.finish_range_contribution(seat);
    }

    /// Retracts this seat's preview without changing its selection anchor or cursor.
    pub fn cancel_marquee(&mut self, seat: SeatId) {
        if self.selection.marquees.remove(&seat).is_none() {
            return;
        }
        let items = Items::new(&self.data, &self.locations, &self.geometry);
        self.selection
            .update(|core, delta| core.apply_range_contribution(seat, [], &items, delta));
    }

    pub(super) fn single_marquee_key(
        &self,
        tree: &UiTree,
        seat: SeatId,
        bands: [Range<usize>; 2],
    ) -> Option<RowKey> {
        if self.selected().mode() != SelectionMode::Single {
            return None;
        }
        let items = self.items(Some(tree), seat);
        items
            .marquee(bands)
            .find(|key| items.eligibility(key).is_selectable())
            .cloned()
    }

    pub(super) fn marquee_bands(
        &self,
        start: [f64; 2],
        end: [f64; 2],
    ) -> Option<[Range<usize>; 2]> {
        start.into_iter().chain(end).all(f64::is_finite).then(|| {
            std::array::from_fn(|axis| {
                self.geometry.axes[axis]
                    .overlapping(start[axis].min(end[axis]), start[axis].max(end[axis]))
            })
        })
    }

    pub(super) fn cancel_marquees(&mut self) {
        self.selection.device_presses.clear();
        let items = Items::new(&self.data, &self.locations, &self.geometry);
        let mut marquees = std::mem::take(&mut self.selection.marquees);
        for (seat, _) in marquees.drain() {
            self.selection
                .update(|core, delta| core.apply_range_contribution(seat, [], &items, delta));
        }
        self.selection.marquees = marquees;
    }

    pub(super) fn take_selection_press(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<SelectionPress> {
        if device == InputDeviceId::DEFAULT {
            self.slots.selection_presses.remove(&pointer)
        } else {
            self.selection.device_presses.remove(&(device, pointer))
        }
    }
}

fn selection_op(modifiers: Modifiers) -> SelectionOp {
    if modifiers.shift {
        SelectionOp::Extend
    } else if modifiers.ctrl || modifiers.meta {
        SelectionOp::Toggle
    } else {
        SelectionOp::Replace
    }
}

fn selection_keys(value: &UiValue) -> impl Iterator<Item = RowKey> + '_ {
    let values = match value {
        UiValue::List(values) => values.as_ref(),
        value => std::slice::from_ref(value),
    };
    values.iter().filter_map(RowKey::from_value)
}

struct SelectionKeys<'a>(&'a [RowKey]);

impl CollectionTopology<RowKey> for SelectionKeys<'_> {
    fn eligibility(&self, _: &RowKey) -> ItemEligibility {
        ItemEligibility::all()
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.0.iter()
    }
}
