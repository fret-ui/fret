mod input;
mod nav;
mod topology;

pub(super) use topology::Items;
use topology::SelectionKeys;

use crate::{Grid, GridSelectionExpr, RowKey};
use fret_core::behaviors::{SelectionMode, SelectionOp};
use fret_core::{
    CollectionTopology, InputDeviceId, ItemEligibility, Modifiers, OccupantId, PointerId, SeatId,
    SeatSelectionCursor, SelectionCore, SelectionDelta, UiTree, UiValue,
};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy)]
pub(super) struct SelectionPress {
    pub(super) occupant: OccupantId,
    pub(super) modifiers: Modifiers,
    pub(super) scope: Option<u64>,
}

#[derive(Debug)]
pub(super) struct GridSelection {
    core: SelectionCore<RowKey>,
    preview_exclusions: Option<Vec<RowKey>>,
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
            preview_exclusions: None,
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
        self.compact_exceptions();
        if lazy != self.core.is_all_except() || !self.delta.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    // HashSet iteration visits empty buckets. Rebuild only after substantial
    // shrinkage, keeping ordinary toggles amortized constant time.
    fn compact_exceptions(&mut self) {
        let Some(excluded) = self
            .core
            .exceptions()
            .filter(|keys| keys.capacity() > keys.len().saturating_mul(4).max(64))
        else {
            self.preview_exclusions = None;
            return;
        };
        if !self.marquees.is_empty() {
            // Temporary claims belong to the core. Leave it intact until the last
            // preview settles and give count queries a dense list in the meantime.
            let keys = self.preview_exclusions.get_or_insert_default();
            keys.clear();
            keys.extend(excluded.iter().cloned());
            return;
        }
        let mut compact = SelectionCore::new(self.core.mode());
        compact.select_all_except();
        let mut scratch = SelectionDelta::default();
        for key in excluded {
            compact.remove(key, &mut scratch);
        }
        for &seat in &self.cursor_seats {
            if let Some(cursor) = self.core.cursor(seat) {
                compact.set_cursor(seat, cursor.clone());
            }
        }
        self.core = compact;
        self.preview_exclusions = None;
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
        grid.selection.core.contains(key) && (!self.is_all_except() || self.selectable(key))
    }

    fn selectable(self, key: &RowKey) -> bool {
        self.0.locations.get(key).is_some_and(|location| {
            self.0
                .slots
                .cached_eligibility
                .get(key, location.generation)
                .is_none_or(|(flags, _)| flags.is_selectable())
        })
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

    /// Counts explicit members in constant time. Lazy selection visits only
    /// exclusions, ignoring absent keys and items already counted as ineligible.
    pub fn len(self) -> usize {
        let Some(excluded) = self.0.selected().exceptions() else {
            return self.0.selected().len();
        };
        let eligible = self.0.locations.len() - self.0.slots.cached_eligibility.unselectable();
        let exceptions = match &self.0.selection.preview_exclusions {
            Some(keys) => keys.iter().filter(|key| self.selectable(key)).count(),
            None => excluded.iter().filter(|key| self.selectable(key)).count(),
        };
        eligible - exceptions
    }

    /// Whether the current selection contains any items.
    pub fn is_empty(self) -> bool {
        self.len() == 0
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
            self.selection.preview_exclusions = None;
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
            selection.compact_exceptions();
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
        let canonical = previous.without(&removed).selectable_endpoints();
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

    /// The primary seat's active item for navigation, independently of its range anchor.
    pub fn selection_cursor(&self) -> Option<&RowKey> {
        self.selection_cursor_for_seat(SeatId::PRIMARY)
    }

    /// Returns the active navigation item for the specified seat.
    pub fn selection_cursor_for_seat(&self, seat: SeatId) -> Option<&RowKey> {
        Some(&self.selection.active.get(&seat)?.key)
    }

    /// Clears local selection, active items and marquee previews. Bound grids ignore this call.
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
        let current = previous.without(&removed);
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
