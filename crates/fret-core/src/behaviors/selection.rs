//! Shared selection and navigation contracts for keyed collections.

use std::{borrow::Borrow, cmp::Ordering, hash::Hash, marker::PhantomData};

use bitflags::bitflags;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{SelectionMode, SelectionOp};
use crate::{KeyCode, Modifiers, NavDirection, SeatId, semantics::Orientation};

bitflags! {
    /// Live eligibility shared by pointer, keyboard, range, and accessibility selection.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct ItemEligibility: u8 {
        /// Key identifies an item in the current collection.
        const EXISTS     = 1 << 0;
        /// Item participates in the collection's current visible order.
        const VISIBLE    = 1 << 1;
        /// Item accepts navigation focus when it exists and is visible.
        const FOCUSABLE  = 1 << 2;
        /// Item accepts selection when it exists and is visible.
        const SELECTABLE = 1 << 3;
    }
}

impl ItemEligibility {
    /// Requires an existing, visible key with selection permission.
    pub fn is_selectable(self) -> bool {
        self.contains(Self::EXISTS | Self::VISIBLE | Self::SELECTABLE)
    }

    /// Requires an existing, visible key with navigation focus permission.
    pub fn is_focusable(self) -> bool {
        self.contains(Self::EXISTS | Self::VISIBLE | Self::FOCUSABLE)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Seat-local endpoints for extending selection across a keyed collection.
pub struct SeatSelectionCursor<K> {
    /// Starting key retained across successive range operations.
    pub anchor: Option<K>,
    /// Current end of the most recent range operation.
    pub range_head: Option<K>,
}

impl<K> Default for SeatSelectionCursor<K> {
    fn default() -> Self {
        Self {
            anchor: None,
            range_head: None,
        }
    }
}

/// Individual membership changes in one operation.
///
/// Switching to or from lazy selection is a bulk reset. Observe
/// [`SelectionCore::is_all_except`] separately, since a reset never lists
/// implicit members. Within either model edits report individual changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionDelta<K> {
    /// Keys that joined the selection in this update.
    pub added: Vec<K>,
    /// Keys that left the selection in this update.
    pub removed: Vec<K>,
}

impl<K> Default for SelectionDelta<K> {
    fn default() -> Self {
        Self {
            added: Vec::new(),
            removed: Vec::new(),
        }
    }
}

impl<K> SelectionDelta<K> {
    /// Reports whether both key lists are empty.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// Resets the delta while retaining both output buffers.
    pub fn clear(&mut self) {
        self.added.clear();
        self.removed.clear();
    }
}

/// A borrowed view of the current collection, including keys without realized nodes.
pub trait CollectionTopology<K> {
    /// Reports the current presence, exposure, and selection or focus permissions for a key.
    fn eligibility(&self, key: &K) -> ItemEligibility;

    /// Yields unique keys in presentation order, including every selectable or focusable key.
    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a K>
    where
        K: 'a;

    /// Finds the key's zero-based presentation index, if present.
    fn presentation_index(&self, key: &K) -> Option<usize>
    where
        K: Eq,
    {
        self.presentation_order()
            .position(|candidate| candidate == key)
    }

    /// Yields the inclusive range between endpoints. A cell topology can override this
    /// with a rectangle. Selection applies live eligibility to every returned key.
    fn range<'a>(&'a self, anchor: &K, head: &K) -> impl Iterator<Item = &'a K>
    where
        K: Eq + 'a,
    {
        let (start, len) = self
            .presentation_index(anchor)
            .zip(self.presentation_index(head))
            .map_or((0, 0), |(a, b)| (a.min(b), a.abs_diff(b) + 1));
        self.presentation_order().skip(start).take(len)
    }
}

/// Chooses a key with the statically dispatched navigation policy of a collection.
pub trait NavDelegate<K> {
    /// Topology that supplies candidate keys and eligibility for this delegate.
    type Topology: CollectionTopology<K> + ?Sized;

    /// Resolves a directional step from the given key, or enters the collection when absent.
    fn navigate<'a>(
        &self,
        topology: &'a Self::Topology,
        from: Option<&K>,
        direction: NavDirection,
    ) -> Option<&'a K>;
}

/// Selection membership and per-seat cursors for one keyed collection.
#[derive(Debug)]
pub struct SelectionCore<K> {
    mode: SelectionMode,
    selected: FxHashSet<K>,
    exceptions: FxHashSet<K>,
    all_except: bool,
    cursors: FxHashMap<SeatId, SeatSelectionCursor<K>>,
    scratch: FxHashSet<K>,
    // A selected key with claims here is temporary. Entries exist only for keys
    // supplied by a range gesture, so baseline selection needs no snapshot.
    contributions: RangeContributions<K>,
}

type RangeClaims = SmallVec<[RangeClaim; 2]>;

#[derive(Debug)]
struct RangeClaim {
    seat: SeatId,
    seen: bool,
}

/// Reuses overflow buffers when overlapping gestures repeatedly enter and leave a key.
#[derive(Debug)]
struct RangeContributions<K> {
    by_key: FxHashMap<K, RangeClaims>,
    spare: Vec<RangeClaims>,
}

impl<K: Eq + Hash + Clone> RangeContributions<K> {
    fn mark(&mut self, key: &K, seat: SeatId) -> bool {
        let Some(claims) = self.by_key.get_mut(key) else {
            return false;
        };
        if let Some(claim) = claims.iter_mut().find(|claim| claim.seat == seat) {
            claim.seen = true;
        } else {
            claims.push(RangeClaim { seat, seen: true });
        }
        true
    }

    fn insert(&mut self, key: &K, seat: SeatId, seen: bool) {
        let mut claims = self.spare.pop().unwrap_or_default();
        claims.push(RangeClaim { seat, seen });
        self.by_key.insert(key.clone(), claims);
    }

    fn remove(&mut self, key: &K) {
        if let Some(claims) = self.by_key.remove(key) {
            recycle_claims(&mut self.spare, claims);
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&K, &mut RangeClaims) -> bool) {
        self.by_key.retain(|key, claims| {
            if keep(key, claims) {
                true
            } else {
                recycle_claims(&mut self.spare, std::mem::take(claims));
                false
            }
        });
    }

    fn clear(&mut self) {
        self.retain(|_, _| false);
    }
}

fn recycle_claims(spare: &mut Vec<RangeClaims>, mut claims: RangeClaims) {
    if claims.spilled() {
        claims.clear();
        spare.push(claims);
    }
}

impl<K> Default for SelectionCore<K> {
    fn default() -> Self {
        Self::new(SelectionMode::default())
    }
}

impl<K> SelectionCore<K> {
    /// Starts an empty selection with the specified cardinality policy.
    pub fn new(mode: SelectionMode) -> Self {
        Self {
            mode,
            selected: FxHashSet::default(),
            exceptions: FxHashSet::default(),
            all_except: false,
            cursors: FxHashMap::default(),
            scratch: FxHashSet::default(),
            contributions: RangeContributions {
                by_key: FxHashMap::default(),
                spare: Vec::new(),
            },
        }
    }

    /// Returns the configured cardinality policy.
    pub fn mode(&self) -> SelectionMode {
        self.mode
    }

    /// Whether membership defaults to selected for every selectable key.
    pub fn is_all_except(&self) -> bool {
        self.all_except
    }

    /// Borrows excluded keys in lazy mode. Explicit selection returns `None`.
    pub fn exceptions(&self) -> Option<&FxHashSet<K>> {
        self.all_except.then_some(&self.exceptions)
    }

    /// Iterates explicit members in unspecified order. For both models use
    /// [`SelectionCore::selected_in_order`] with a live topology.
    pub fn iter(&self) -> impl Iterator<Item = &K> {
        self.selected.iter()
    }

    /// Counts explicit members. Use [`SelectionCore::selected_count`] for lazy selection.
    pub fn len(&self) -> usize {
        self.selected.len()
    }

    /// Reports whether the model is explicitly empty. A lazy model needs a
    /// topology to determine whether it covers any selectable items.
    pub fn is_empty(&self) -> bool {
        !self.is_all_except() && self.selected.is_empty()
    }

    /// Borrows the range endpoints of all seats without enumerating selected keys.
    pub fn cursors(&self) -> impl Iterator<Item = &SeatSelectionCursor<K>> {
        self.cursors.values()
    }

    /// Borrows the seat's current endpoints, when present.
    pub fn cursor(&self, seat: SeatId) -> Option<&SeatSelectionCursor<K>> {
        self.cursors.get(&seat)
    }

    /// Installs a controller- or host-accepted cursor. An empty cursor releases the seat.
    pub fn set_cursor(&mut self, seat: SeatId, cursor: SeatSelectionCursor<K>) {
        if cursor.anchor.is_none() && cursor.range_head.is_none() {
            self.cursors.remove(&seat);
        } else {
            self.cursors.insert(seat, cursor);
        }
    }
}

impl<K: Eq + Hash + Clone> SelectionCore<K> {
    /// Tests membership assuming a selectable key. Use [`Self::is_selected`] to
    /// also check visibility, existence and permissions.
    pub fn contains<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        if self.all_except {
            !self.exceptions.contains(key)
        } else {
            self.selected.contains(key)
        }
    }

    /// Tests membership against the current collection, including virtual items.
    pub fn is_selected(&self, key: &K, topology: &(impl CollectionTopology<K> + ?Sized)) -> bool {
        topology.eligibility(key).is_selectable() && self.contains(key)
    }

    /// Projects eligible members in presentation order without collecting them.
    pub fn selected_in_order<'a>(
        &'a self,
        topology: &'a (impl CollectionTopology<K> + ?Sized),
    ) -> impl DoubleEndedIterator<Item = &'a K> {
        topology
            .presentation_order()
            .filter(move |key| self.is_selected(key, topology))
    }

    /// Counts live members without allocating. Lazy selection walks presentation order.
    pub fn selected_count(&self, topology: &(impl CollectionTopology<K> + ?Sized)) -> usize {
        if self.is_all_except() {
            self.selected_in_order(topology).count()
        } else {
            self.iter()
                .filter(|key| topology.eligibility(key).is_selectable())
                .count()
        }
    }

    /// Selects the live collection, including future selectable keys, in multiple mode.
    /// Preserves seat cursors and returns whether the model changed. Single mode
    /// ignores this operation. No topology walk or per-key delta is required.
    pub fn select_all_except(&mut self) -> bool {
        if self.mode == SelectionMode::Single {
            return false;
        }
        self.contributions.clear();
        let changed = !self.all_except || !self.exceptions.is_empty();
        self.selected.clear();
        self.exceptions.clear();
        self.all_except = true;
        changed
    }

    fn reset_exceptions(&mut self) {
        self.exceptions.clear();
        self.all_except = false;
    }

    /// Applies pointer selection modifiers. Shift takes precedence over Ctrl or Meta.
    pub fn select_with_modifiers(
        &mut self,
        seat: SeatId,
        key: &K,
        modifiers: Modifiers,
        topology: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
    ) {
        let op = if modifiers.shift {
            SelectionOp::Extend
        } else if modifiers.ctrl || modifiers.meta {
            SelectionOp::Toggle
        } else {
            SelectionOp::Replace
        };
        self.select(seat, key, op, topology, delta);
    }

    /// Applies a selection operation and overwrites `delta` with membership changes.
    /// Shift replaces explicit membership with the range from this seat's anchor.
    /// In lazy mode it restores exceptions in the range, preserving other members.
    /// In single-selection mode all three operations select just the addressed item.
    pub fn select(
        &mut self,
        seat: SeatId,
        key: &K,
        op: SelectionOp,
        topology: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
    ) {
        delta.clear();
        if !topology.eligibility(key).is_selectable() {
            return;
        }
        let cursor = self.cursors.entry(seat).or_default();
        if self.mode == SelectionMode::Multiple {
            match op {
                SelectionOp::Toggle => {
                    self.contributions.remove(key);
                    if self.all_except {
                        if let Some(restored) = self.exceptions.take(key) {
                            delta.added.push(restored);
                        } else {
                            self.exceptions.insert(key.clone());
                            delta.removed.push(key.clone());
                        }
                    } else if let Some(removed) = self.selected.take(key) {
                        delta.removed.push(removed);
                    } else {
                        insert_member(&mut self.selected, key, delta);
                    }
                    set_endpoint(&mut cursor.anchor, Some(key));
                    set_endpoint(&mut cursor.range_head, Some(key));
                    return;
                }
                SelectionOp::Extend => {
                    if self.all_except {
                        self.contributions.clear();
                        let anchor = cursor.anchor.get_or_insert_with(|| key.clone());
                        for candidate in topology.range(anchor, key) {
                            if topology.eligibility(candidate).is_selectable() {
                                delta.added.extend(self.exceptions.take(candidate));
                            }
                        }
                        set_endpoint(&mut cursor.range_head, Some(key));
                        return;
                    }
                    if let Some(anchor) = cursor.anchor.as_ref() {
                        let mut range = topology
                            .range(anchor, key)
                            .filter(|key| topology.eligibility(key).is_selectable())
                            .peekable();
                        if range.peek().is_some() {
                            self.contributions.clear();
                            replace_membership(&mut self.selected, &mut self.scratch, range, delta);
                            set_endpoint(&mut cursor.range_head, Some(key));
                            return;
                        }
                    }
                }
                SelectionOp::Replace => {}
            }
        }
        self.contributions.clear();
        self.exceptions.clear();
        self.all_except = false;
        replace_membership(&mut self.selected, &mut self.scratch, [key], delta);
        set_endpoint(&mut cursor.anchor, Some(key));
        set_endpoint(&mut cursor.range_head, Some(key));
    }

    /// Adds a live key, or replaces membership in single-selection mode.
    pub fn add(
        &mut self,
        key: &K,
        topology: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
    ) {
        delta.clear();
        if !topology.eligibility(key).is_selectable() {
            return;
        }
        if self.mode == SelectionMode::Single {
            self.contributions.clear();
            replace_membership(&mut self.selected, &mut self.scratch, [key], delta);
        } else {
            self.contributions.remove(key);
            self.add_member(key, delta);
        }
    }

    fn add_member(&mut self, key: &K, delta: &mut SelectionDelta<K>) -> bool {
        if self.all_except {
            let Some(restored) = self.exceptions.take(key) else {
                return false;
            };
            delta.added.push(restored);
            true
        } else {
            insert_member(&mut self.selected, key, delta)
        }
    }

    /// Removes a key and appends its membership change to `delta` if selected.
    pub fn remove(&mut self, key: &K, delta: &mut SelectionDelta<K>) {
        delta.clear();
        self.contributions.remove(key);
        remove_member(
            &mut self.selected,
            self.all_except.then_some(&mut self.exceptions),
            key,
            delta,
        );
    }

    /// Returns to explicit empty selection, reporting only explicit removals.
    pub fn clear(&mut self, delta: &mut SelectionDelta<K>) {
        delta.clear();
        self.cursors.clear();
        self.contributions.clear();
        self.reset_exceptions();
        delta.removed.extend(self.selected.drain());
    }

    /// Explicitly selects every currently selectable key, recording individual changes.
    /// Single mode selects the first in presentation order. For virtual collections
    /// use [`Self::select_all_except`] to avoid enumerating the keys.
    pub fn select_all(
        &mut self,
        topology: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
    ) {
        delta.clear();
        self.contributions.clear();
        let limit = if self.mode == SelectionMode::Single {
            1
        } else {
            usize::MAX
        };
        let keys = topology
            .presentation_order()
            .filter(|key| topology.eligibility(key).is_selectable())
            .take(limit);
        if self.all_except {
            for key in keys {
                if self.selected.insert(key.clone()) && self.exceptions.contains(key) {
                    delta.added.push(key.clone());
                }
            }
            self.reset_exceptions();
        } else {
            replace_membership(&mut self.selected, &mut self.scratch, keys, delta);
        }
    }

    /// Replaces this seat's additive marquee or range. Pre-gesture membership stays
    /// selected, as do temporary keys still covered by another seat. An empty range
    /// retracts this seat's contribution. In single mode an empty selection can preview
    /// the first eligible key while an existing permanent selection takes precedence.
    pub fn apply_range_contribution<'a>(
        &mut self,
        seat: SeatId,
        keys: impl IntoIterator<Item = &'a K>,
        topology: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
    ) where
        K: 'a,
    {
        delta.clear();
        let mut keys = keys
            .into_iter()
            .filter(|key| topology.eligibility(key).is_selectable());
        if self.mode == SelectionMode::Single {
            let next = keys.next();
            if let Some(key) = next {
                self.contributions.mark(key, seat);
            }
            self.retract_unseen(seat, delta);
            if let Some(key) = next
                && self.selected.is_empty()
            {
                insert_member(&mut self.selected, key, delta);
                self.contributions.insert(key, seat, false);
            }
            return;
        }
        for key in keys {
            if !self.contributions.mark(key, seat) && self.add_member(key, delta) {
                self.contributions.insert(key, seat, true);
            }
        }
        self.retract_unseen(seat, delta);
    }

    /// Makes this seat's current contribution permanent, without changing membership.
    pub fn finish_range_contribution(&mut self, seat: SeatId) {
        self.contributions
            .retain(|_, claims| !claims.iter().any(|claim| claim.seat == seat));
    }

    fn retract_unseen(&mut self, seat: SeatId, delta: &mut SelectionDelta<K>) {
        self.contributions.retain(|key, claims| {
            claims.retain_mut(|claim| claim.seat != seat || std::mem::take(&mut claim.seen));
            if claims.is_empty() {
                remove_member(
                    &mut self.selected,
                    self.all_except.then_some(&mut self.exceptions),
                    key,
                    delta,
                );
                false
            } else {
                true
            }
        });
    }

    /// Proposes a new cursor without publishing it. Keep the proposal until the host
    /// approves it, then install it with [`Self::set_cursor`]. The old order locates
    /// a deleted endpoint. Ties favor the following neighbor.
    pub fn reanchor_with_topology(
        &self,
        seat: SeatId,
        previous: &(impl CollectionTopology<K> + ?Sized),
        current: &(impl CollectionTopology<K> + ?Sized),
    ) -> Option<SeatSelectionCursor<K>> {
        let cursor = self.cursors.get(&seat)?;
        let proposed = reanchor(cursor, previous, current)?;
        Some(SeatSelectionCursor {
            anchor: proposed.anchor.cloned(),
            range_head: proposed.range_head.cloned(),
        })
    }

    /// Removes missing keys and proposes new cursors for seats whose endpoints disappeared.
    /// Return true from `accept` to apply a proposed cursor. Hidden or disabled keys
    /// that still exist retain explicit membership. Lazy exclusions and temporary
    /// claims survive only while their keys remain selectable.
    pub fn retain_with_topology(
        &mut self,
        previous: &(impl CollectionTopology<K> + ?Sized),
        current: &(impl CollectionTopology<K> + ?Sized),
        delta: &mut SelectionDelta<K>,
        mut accept: impl FnMut(SeatId, SeatSelectionCursor<&K>) -> bool,
    ) {
        delta.clear();
        let exists = |key: &K| current.eligibility(key).contains(ItemEligibility::EXISTS);
        self.selected.retain(|key| {
            if exists(key) {
                true
            } else {
                delta.removed.push(key.clone());
                false
            }
        });
        if self.all_except {
            let selectable = |key: &K| current.eligibility(key).is_selectable();
            self.exceptions.retain(selectable);
            self.contributions.retain(|key, _| selectable(key));
        } else {
            self.contributions.retain(|key, _| exists(key));
        }
        self.cursors.retain(|&seat, cursor| {
            if let Some(proposed) = reanchor(cursor, previous, current) {
                let SeatSelectionCursor { anchor, range_head } = proposed;
                if accept(seat, proposed) {
                    let anchor = (cursor.anchor.as_ref() != anchor).then(|| anchor.cloned());
                    let range_head =
                        (cursor.range_head.as_ref() != range_head).then(|| range_head.cloned());
                    if let Some(anchor) = anchor {
                        cursor.anchor = anchor;
                    }
                    if let Some(range_head) = range_head {
                        cursor.range_head = range_head;
                    }
                }
            }
            cursor.anchor.is_some() || cursor.range_head.is_some()
        });
    }
}

fn set_endpoint<K: Eq + Clone>(slot: &mut Option<K>, key: Option<&K>) {
    if slot.as_ref() != key {
        *slot = key.cloned();
    }
}

fn remove_member<K: Eq + Hash + Clone>(
    selected: &mut FxHashSet<K>,
    exceptions: Option<&mut FxHashSet<K>>,
    key: &K,
    delta: &mut SelectionDelta<K>,
) {
    if let Some(exceptions) = exceptions {
        if exceptions.insert(key.clone()) {
            delta.removed.push(key.clone());
        }
    } else {
        delta.removed.extend(selected.take(key));
    }
}

fn insert_member<K: Eq + Hash + Clone>(
    selected: &mut FxHashSet<K>,
    key: &K,
    delta: &mut SelectionDelta<K>,
) -> bool {
    if selected.contains(key) {
        return false;
    }
    selected.insert(key.clone());
    delta.added.push(key.clone());
    true
}

fn replace_membership<'a, K: Eq + Hash + Clone + 'a>(
    selected: &mut FxHashSet<K>,
    scratch: &mut FxHashSet<K>,
    keys: impl IntoIterator<Item = &'a K>,
    delta: &mut SelectionDelta<K>,
) {
    std::mem::swap(selected, scratch);
    for key in keys {
        if let Some(existing) = scratch.take(key) {
            selected.insert(existing);
        } else {
            insert_member(selected, key, delta);
        }
    }
    delta.removed.extend(scratch.drain());
}

fn reanchor<'a, K: Eq>(
    cursor: &'a SeatSelectionCursor<K>,
    previous: &'a (impl CollectionTopology<K> + ?Sized),
    current: &'a (impl CollectionTopology<K> + ?Sized),
) -> Option<SeatSelectionCursor<&'a K>> {
    let resolve = |key: &'a K| {
        if current.eligibility(key).contains(ItemEligibility::EXISTS) {
            return Some(key);
        }
        let selectable = |key: &K| current.eligibility(key).is_selectable();
        previous
            .presentation_index(key)
            .and_then(|index| {
                previous
                    .presentation_order()
                    .enumerate()
                    .filter(|(_, key)| selectable(key))
                    .min_by_key(|(candidate, _)| (candidate.abs_diff(index), *candidate < index))
                    .map(|(_, key)| key)
            })
            .or_else(|| current.presentation_order().find(|key| selectable(key)))
    };
    let anchor = cursor.anchor.as_ref().and_then(resolve);
    let head = cursor.range_head.as_ref().and_then(resolve);
    (anchor != cursor.anchor.as_ref() || head != cursor.range_head.as_ref()).then_some(
        SeatSelectionCursor {
            anchor,
            range_head: head,
        },
    )
}

/// Presentation-order navigation for one axis.
#[derive(Debug)]
pub struct LinearNavDelegate<T: ?Sized> {
    orientation: Orientation,
    wrap: bool,
    page_size: usize,
    topology: PhantomData<fn(&T)>,
}

impl<T: ?Sized> LinearNavDelegate<T> {
    /// Configures the axis, edge wrapping, and page distance in presentation slots.
    /// Page distance is at least one.
    pub fn new(orientation: Orientation, wrap: bool, page_size: usize) -> Self {
        Self {
            orientation,
            wrap,
            page_size: page_size.max(1),
            topology: PhantomData,
        }
    }

    /// Resolves arrows, Home/End and PageUp/PageDown. Pages count presentation slots,
    /// continue past an ineligible landing slot and clamp at the boundary.
    pub fn navigate_key<'a, K: Eq>(
        &self,
        topology: &'a T,
        from: Option<&K>,
        key: &KeyCode,
    ) -> Option<&'a K>
    where
        T: CollectionTopology<K>,
    {
        let mut order = topology.presentation_order();
        let focusable = |key: &&K| topology.eligibility(key).is_focusable();
        match key {
            KeyCode::Arrow(direction) => self.navigate(topology, from, *direction),
            KeyCode::Home => order.find(focusable),
            KeyCode::End => order.rfind(focusable),
            KeyCode::PageUp => linear_step(topology, order.rev(), from, self.page_size, false),
            KeyCode::PageDown => linear_step(topology, order, from, self.page_size, false),
            _ => None,
        }
    }
}

impl<K: Eq, T: CollectionTopology<K> + ?Sized> NavDelegate<K> for LinearNavDelegate<T> {
    type Topology = T;

    fn navigate<'a>(
        &self,
        topology: &'a T,
        from: Option<&K>,
        direction: NavDirection,
    ) -> Option<&'a K> {
        let order = topology.presentation_order();
        match (self.orientation, direction) {
            (Orientation::Horizontal, NavDirection::Right)
            | (Orientation::Vertical, NavDirection::Down) => {
                linear_step(topology, order, from, 1, self.wrap)
            }
            (Orientation::Horizontal, NavDirection::Left)
            | (Orientation::Vertical, NavDirection::Up) => {
                linear_step(topology, order.rev(), from, 1, self.wrap)
            }
            _ => None,
        }
    }
}

fn linear_step<'a, K: Eq + 'a>(
    topology: &(impl CollectionTopology<K> + ?Sized),
    mut order: impl Iterator<Item = &'a K>,
    from: Option<&K>,
    distance: usize,
    wrap: bool,
) -> Option<&'a K> {
    let focusable = |key: &K| topology.eligibility(key).is_focusable();
    let Some(from) = from else {
        return order.find(|key| focusable(key));
    };
    let mut edge = None;
    let found = order.any(|key| {
        if key == from {
            return true;
        }
        if edge.is_none() && focusable(key) {
            edge = Some(key);
        }
        false
    });
    if !found {
        return edge;
    }
    let mut last = None;
    for (index, key) in order.enumerate() {
        if focusable(key) {
            if index >= distance - 1 {
                return Some(key);
            }
            last = Some(key);
        }
    }
    last.or(edge.filter(|_| wrap))
}

/// Zero-based coordinates of an occupied grid slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridCell {
    /// Zero-based row coordinate.
    pub row: usize,
    /// Zero-based column coordinate.
    pub column: usize,
}

/// Adds grid position lookup to the logical collection topology.
pub trait GridTopology<K>: CollectionTopology<K> {
    /// Returns the occupied grid slot for a key, when present.
    fn cell(&self, key: &K) -> Option<GridCell>;
}

/// Directional navigation over a sparse grid. Keep a desired column per seat
/// when navigating several rows through [`Self::navigate_with_column`].
#[derive(Debug)]
pub struct GridNavDelegate<T: ?Sized>(PhantomData<fn(&T)>);

impl<T: ?Sized> Default for GridNavDelegate<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

/// A logical grid step distinguishes a true edge from blocked cells in that direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridNavStep<'a, K> {
    /// An eligible key was found in the requested direction.
    Target(&'a K),
    /// The grid contains no cell in the requested direction.
    Boundary,
    /// No eligible destination was found among the available cells.
    Blocked,
}

impl<T: ?Sized> GridNavDelegate<T> {
    /// Resolves a grid step to an eligible key and updates the desired column.
    pub fn navigate_with_column<'a, K>(
        &self,
        topology: &'a T,
        from: Option<&K>,
        direction: NavDirection,
        desired_column: &mut Option<usize>,
    ) -> Option<&'a K>
    where
        T: GridTopology<K>,
    {
        match self.step_with_column(topology, from, direction, desired_column) {
            GridNavStep::Target(key) => Some(key),
            GridNavStep::Boundary | GridNavStep::Blocked => None,
        }
    }

    /// Resolves a grid step while preserving the preferred column during vertical navigation.
    /// Distinguishes an empty direction from one whose cells are all ineligible.
    pub fn step_with_column<'a, K>(
        &self,
        topology: &'a T,
        from: Option<&K>,
        direction: NavDirection,
        desired_column: &mut Option<usize>,
    ) -> GridNavStep<'a, K>
    where
        T: GridTopology<K>,
    {
        use Ordering::{Equal, Greater, Less};

        let mut cells = topology
            .presentation_order()
            .filter_map(|key| Some((key, topology.cell(key)?)));
        let focusable = |key: &K| topology.eligibility(key).is_focusable();
        let Some(origin) = from.and_then(|key| topology.cell(key)) else {
            let Some((key, cell)) = cells.find(|(key, _)| focusable(key)) else {
                return GridNavStep::Blocked;
            };
            *desired_column = Some(cell.column);
            return GridNavStep::Target(key);
        };
        let (row, column) = match direction {
            NavDirection::Up => (Less, Equal),
            NavDirection::Down => (Greater, Equal),
            NavDirection::Left => (Equal, Less),
            NavDirection::Right => (Equal, Greater),
            NavDirection::UpLeft => (Less, Less),
            NavDirection::UpRight => (Less, Greater),
            NavDirection::DownLeft => (Greater, Less),
            NavDirection::DownRight => (Greater, Greater),
        };
        let desired = if column == Equal {
            desired_column.unwrap_or(origin.column)
        } else {
            origin.column
        };
        let mut direction_has_cells = false;
        let next = cells
            .filter(|(_, cell)| {
                let in_direction = cell.row.cmp(&origin.row) == row
                    && (column == Equal || cell.column.cmp(&origin.column) == column);
                direction_has_cells |= in_direction;
                in_direction
            })
            .filter(|(key, _)| focusable(key))
            .min_by_key(|(_, cell)| {
                (
                    cell.row.abs_diff(origin.row),
                    cell.column.abs_diff(desired),
                    cell.column,
                )
            });
        let Some((key, cell)) = next else {
            return if direction_has_cells {
                GridNavStep::Blocked
            } else {
                GridNavStep::Boundary
            };
        };
        *desired_column = Some(if column == Equal {
            desired
        } else {
            cell.column
        });
        GridNavStep::Target(key)
    }
}

impl<K, T: GridTopology<K> + ?Sized> NavDelegate<K> for GridNavDelegate<T> {
    type Topology = T;

    fn navigate<'a>(
        &self,
        topology: &'a T,
        from: Option<&K>,
        direction: NavDirection,
    ) -> Option<&'a K> {
        self.navigate_with_column(topology, from, direction, &mut None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rows<'a> {
        keys: &'a [usize],
        disabled: usize,
    }

    impl CollectionTopology<usize> for Rows<'_> {
        fn eligibility(&self, key: &usize) -> ItemEligibility {
            if *key >= self.keys.len() {
                return ItemEligibility::empty();
            }
            let mut flags = ItemEligibility::all();
            flags.set(ItemEligibility::SELECTABLE, *key != self.disabled);
            flags.set(ItemEligibility::VISIBLE, *key != 3);
            flags
        }

        fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a usize>
        where
            usize: 'a,
        {
            self.keys.iter()
        }
    }

    #[test]
    fn selecting_all_without_an_anchor_includes_future_keys() {
        let mut selection = SelectionCore::new(SelectionMode::Multiple);
        let empty = Rows {
            keys: &[],
            disabled: 2,
        };
        assert!(selection.select_all_except());
        assert!(selection.is_all_except());
        assert_eq!(selection.selected_count(&empty), 0);
        assert!(selection.cursor(SeatId::PRIMARY).is_none());
        let populated = Rows {
            keys: &[0, 1, 2],
            disabled: 2,
        };
        assert_eq!(selection.selected_count(&populated), 2);
    }

    #[test]
    fn lazy_selection_stores_only_exceptions_and_projects_live_keys() {
        let keys: Vec<_> = (0..100_000).collect();
        let rows = Rows {
            keys: &keys,
            disabled: 2,
        };
        let mut selection = SelectionCore::new(SelectionMode::Multiple);
        let mut delta = SelectionDelta::default();
        let seat = SeatId::PRIMARY;
        let stats = allocation_counter::measure(|| {
            assert!(selection.select_all_except());
        });
        assert_eq!(stats.count_total, 0);
        assert_eq!(selection.exceptions().unwrap().capacity(), 0);
        assert_eq!(selection.selected_count(&rows), 99_998);
        for key in [2, 3, 100_000] {
            assert!(!selection.is_selected(&key, &rows));
            selection.select(seat, &key, SelectionOp::Toggle, &rows, &mut delta);
            assert!(delta.is_empty());
        }
        selection.select(seat, &4, SelectionOp::Toggle, &rows, &mut delta);
        assert_eq!(delta.removed, [4]);
        assert!(!selection.contains(&4));
        assert_eq!(
            selection
                .selected_in_order(&rows)
                .take(3)
                .copied()
                .collect::<Vec<_>>(),
            [0, 1, 5]
        );
        selection.select(seat, &4, SelectionOp::Toggle, &rows, &mut delta);
        assert_eq!(delta.added, [4]);
        for key in [8, 4, 1] {
            selection.select(seat, &key, SelectionOp::Toggle, &rows, &mut delta);
        }
        selection.select(seat, &5, SelectionOp::Extend, &rows, &mut delta);
        assert_eq!(delta.added, [1, 4]);
        assert_eq!(selection.exceptions().unwrap().len(), 1);
        assert!(!selection.contains(&8));
        assert_eq!(selection.selected_count(&rows), 99_997);
        selection.select(seat, &0, SelectionOp::Replace, &rows, &mut delta);
        assert!(!selection.is_all_except());
        assert_eq!(selection.iter().copied().collect::<Vec<_>>(), [0]);
        assert!(selection.select_all_except());
        selection.clear(&mut delta);
        assert!(selection.is_empty());
        assert!(selection.cursor(seat).is_none());
        assert!(delta.is_empty());
        assert!(!SelectionCore::<usize>::default().select_all_except());
    }

    #[test]
    fn lazy_retention_prunes_exclusions_and_reanchors_each_seat() {
        let keys = [0, 1, 2, 3, 4, 5, 6];
        let before = Rows {
            keys: &keys,
            disabled: 2,
        };
        let after = Rows {
            keys: &keys[..6],
            disabled: 4,
        };
        let mut selection = SelectionCore::new(SelectionMode::Multiple);
        let mut delta = SelectionDelta::default();
        let primary = SeatId::PRIMARY;
        let other = SeatId(1);
        selection.select_all_except();
        for (seat, key) in [(primary, 4), (primary, 6), (other, 1)] {
            selection.select(seat, &key, SelectionOp::Toggle, &before, &mut delta);
        }
        selection.retain_with_topology(&before, &after, &mut delta, |_, _| true);
        assert_eq!(selection.cursor(primary).unwrap().anchor, Some(5));
        assert_eq!(selection.cursor(other).unwrap().anchor, Some(1));
        assert_eq!(selection.exceptions().unwrap().len(), 1);
        assert_eq!(
            selection
                .selected_in_order(&after)
                .copied()
                .collect::<Vec<_>>(),
            [0, 2, 5]
        );
        for seat in [primary, other] {
            selection.apply_range_contribution(seat, [&1], &after, &mut delta);
        }
        selection.apply_range_contribution(primary, [], &after, &mut delta);
        assert!(selection.contains(&1));
        selection.apply_range_contribution(other, [], &after, &mut delta);
        assert_eq!(delta.removed, [1]);
        selection.add(&1, &after, &mut delta);
        assert_eq!(delta.added, [1]);
        selection.remove(&1, &mut delta);
        selection.select_all(&after, &mut delta);
        assert_eq!(delta.added, [1]);
        assert_eq!(selection.len(), 4);
        assert!(!selection.is_all_except());
    }
}
