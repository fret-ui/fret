use crate::tree::NodeCapabilities as Caps;
use std::iter::successors;

use fret_render::{Affine2d, Rect};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    LayerKind, rect_axes,
    scope::{ScopeId, ScopeKind, ScopePolicy},
};
use crate::tree::style::NodeFlags;
use crate::{
    ActionId, ActiveInputDevice, FocusMode, NavDirection, NodeId, OccupantId, PseudoState, SeatId,
    SeatStamp, UiTree,
    input::{ChangeSource, CueTrigger, KeyStroke},
    layout::{Display, RevealAlignment},
    semantics::SemanticsRole,
    spatial::TransformSpace,
    tree::{accessors, records},
};

mod navigation;
mod seats;
pub use navigation::{NavContinuation, NavTrap, SpatialNav};
pub use seats::ControllerGlyphFamily;
use seats::FocusSeats;

records! {
    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Activity to authorize against a surface's current interaction scope.
    pub enum Interaction {
        /// Route a pointer to a hit target.
        Pointer,
        /// Move focus to a new target.
        Focus,
        /// Recover focus after a lifecycle change.
        Restore,
        /// Invoke an available control or action.
        Activate,
        /// Inspect an available node or its semantic content.
        Read,
        /// Send input that can change a control's value.
        Edit,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Origin of the most recent focus assignment for a seat.
    pub enum FocusCause {
        /// A pointer interaction focused the target.
        Pointer,
        /// Sequential or directional navigation moved focus.
        Navigated,
        /// An explicit runtime or host request assigned focus.
        #[default]
        Programmatic,
        /// Focus was recovered after a presentation or occupant change.
        Restored,
        /// An accessibility action assigned focus.
        Accessibility,
    }
    #[derive(Default, Clone, Copy)]
    /// Preferred recovery when a focused occupant becomes unavailable.
    #[non_exhaustive]
    pub struct FocusRecovery {
        /// Explicit fallback target to try when still live and eligible.
        pub target: Option<NodeId>,
    }
    #[derive(Default, Clone, PartialEq, Eq)]
    /// An override for resolving a node's directional neighbor.
    pub enum NavTarget {
        /// Score eligible neighbors by their spatial geometry.
        #[default]
        Auto,
        /// Stop navigation in this direction at the current node.
        Block,
        /// Clear focus on the active seat when navigating in this direction.
        Clear,
        /// Prefer this node and follow its links / fall back to spatial navigation when ineligible.
        Node(NodeId),
        /// Look up an authored node key within the navigation scope.
        Key(SmolStr),
        /// Prevents spatial fallback when the explicit neighbor cannot receive focus.
        NodeOrBlock(NodeId),
        /// Fall back directly to spatial navigation without chaining when ineligible.
        NodeOrFallback(NodeId),
        /// Clear focus on the active seat when the explicit neighbor cannot receive focus.
        NodeOrClear(NodeId),
        /// Identifies a neighbor by its click action within the focus scope.
        Action(ActionId),
    }
    #[derive(Default, Clone, PartialEq, Eq)]
    /// Per-direction overrides. Unspecified directions use spatial navigation.
    #[non_exhaustive]
    pub struct NavNeighbors {
        /// Override for upward navigation.
        pub up: NavTarget,
        /// Override for downward navigation.
        pub down: NavTarget,
        /// Override for leftward navigation.
        pub left: NavTarget,
        /// Override for rightward navigation.
        pub right: NavTarget,
        /// Override for the upper-left diagonal.
        pub up_left: NavTarget,
        /// Override for the upper-right diagonal.
        pub up_right: NavTarget,
        /// Override for the lower-left diagonal.
        pub down_left: NavTarget,
        /// Override for the lower-right diagonal.
        pub down_right: NavTarget,
    }
    #[derive(Default)]
    /// Sequential navigation and focus recovery rules for a retained subtree.
    #[non_exhaustive]
    pub struct FocusScope {
        /// Confines sequential navigation to this scope while it owns focus.
        pub trap: bool,
        /// Remembers the previously focused descendant for reentry.
        pub remember_last: bool,
        /// Explicit order of candidate nodes within the scope.
        pub tab_order: Vec<NodeId>,
        /// Remembered primary-seat target, when one is available.
        pub last_focused: Option<NodeId>,
        /// Preferred focus target when leaving the scope through lifecycle recovery.
        pub return_focus: Option<NodeId>,
        /// Restricts pointer interaction outside this scope while it traps input.
        pub trap_pointer: bool,
        /// Includes only the active member of `tab_order` in sequential navigation.
        pub roving: bool,
    }
    #[derive(Default)]
    struct FocusRules {
        scope: Option<FocusScope>, roving_members: FxHashSet<NodeId>,
        recovery: Option<OccupantId>, neighbors: Option<NavNeighbors>,
        remembered: Option<OccupantId>, scope_return: Option<OccupantId>,
        forward: Option<NavTarget>, text_clear_target: Option<NodeId>,
    }
    #[derive(Default)]
    pub(crate) struct FocusState {
        continuations: std::collections::BTreeMap<(NodeId, SeatId), NavContinuation>,
        seats: FocusSeats, candidates: FxHashSet<NodeId>, autofocus: FxHashSet<NodeId>, rules: FxHashMap<NodeId, FocusRules>,
        logical_items: FxHashMap<NodeId, LogicalFocusItem>,
        logical_cursors: FxHashMap<NodeId, LogicalFocusCursors>,
        logical_targets: FxHashMap<NodeId, SmallVec<[(LogicalFocusStep, LogicalFocusTarget); 1]>>,
        logical_requests: FxHashMap<SeatId, LogicalFocusRequest>,
        restores: SmallVec<[LogicalFocusRestore; 1]>,
        space_presses: SmallVec<[SpacePress; 2]>,
    }
}

impl FocusRecovery {
    /// Selects an optional fallback focus target.
    pub const fn new(target: Option<NodeId>) -> Self {
        Self { target }
    }
}

impl FocusScope {
    /// Applies overrides while preserving all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl NavNeighbors {
    /// Applies overrides while preserving all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

#[derive(Debug)]
struct SpacePress {
    surface: NodeId,
    seat_stamp: SeatStamp,
    target: NodeId,
    occupant: OccupantId,
    stroke: KeyStroke,
    cancelled: bool,
}

#[derive(Debug, Clone)]
struct LogicalFocusItem {
    owner: OccupantId,
    occupant: OccupantId,
    row: LogicalFocusRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogicalFocusStep {
    Tab(FocusDirection),
    Spatial(NavDirection),
}

#[derive(Debug)]
struct LogicalFocusTarget {
    source: OccupantId,
    owner: OccupantId,
    key: SmolStr,
}

#[derive(Debug, PartialEq, Eq)]
struct LogicalFocusOrigin {
    surface: OccupantId,
    surface_scope: ScopeId,
    seat_generation: u64,
    focus_revision: u64,
    focus: Option<OccupantId>,
    owner: OccupantId,
    focus_opening: Option<ScopeId>,
    owner_opening: Option<ScopeId>,
    trap: Option<(NodeId, Option<ScopeId>)>,
}

#[derive(Debug)]
struct LogicalFocusRequest {
    id: u64,
    key: SmolStr,
    origin: LogicalFocusOrigin,
    parked: bool,
}

/// Stable identity and position of a row that may be recycled by a virtual collection.
#[derive(Debug, Clone)]
pub struct LogicalFocusRow {
    pub(crate) key: SmolStr,
    pub(crate) index: usize,
    pub(crate) parent: Option<SmolStr>,
}

impl LogicalFocusRow {
    /// Identifies a row at its current index in a logical collection.
    pub const fn new(key: SmolStr, index: usize, parent: Option<SmolStr>) -> Self {
        Self { key, index, parent }
    }

    /// Row key independent of the current retained node.
    pub const fn key(&self) -> &SmolStr {
        &self.key
    }

    /// Current zero-based index in the collection order.
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Logical parent row key for hierarchical collections.
    pub const fn parent(&self) -> Option<&SmolStr> {
        self.parent.as_ref()
    }

    /// Sets the parent.
    #[must_use]
    pub fn with_parent(mut self, parent: Option<SmolStr>) -> Self {
        self.parent = parent;
        self
    }
}

#[derive(Debug, Default)]
struct LogicalFocusCursors {
    occupant: Option<OccupantId>,
    fallback: Option<LogicalFocusRow>,
    seats: SmallVec<[(SeatId, LogicalFocusRow); 1]>,
}

#[derive(Debug, Clone)]
pub(super) struct FocusAddress {
    pub(super) node: NodeId,
    occupant: Option<OccupantId>,
    scopes: SmallVec<[OccupantId; 2]>,
    rect: Option<Rect>,
    logical: Option<LogicalFocusItem>,
}

/// Focus recovery request for a collection whose row became unavailable.
#[derive(Debug, Clone)]
pub struct LogicalFocusRestore {
    /// Surface on which recovery was requested.
    pub surface: NodeId,
    /// Seat whose focus was affected.
    pub seat: SeatId,
    /// Collection owner that currently holds focus.
    pub owner: NodeId,
    /// Stable key of the previously focused row.
    pub key: SmolStr,
    /// Last known row index for choosing a fallback.
    pub previous_index: usize,
    /// Last known parent row key for a hierarchical fallback.
    pub previous_parent: Option<SmolStr>,
    occupant: OccupantId,
}

impl LogicalFocusRestore {
    /// Checks that the owner is still live, focused on the same surface and seat, and
    /// eligible to restore focus. Check again after deferring a request.
    pub fn is_current(&self, tree: &UiTree) -> bool {
        self.occupant.is_live_in(tree)
            && tree.focused_for_seat(self.seat) == Some(self.owner)
            && tree.focus_surface(self.seat) == Some(self.surface)
            && tree.can_interact_for_seat(self.surface, self.seat, self.owner, Interaction::Restore)
    }
}

impl FocusAddress {
    pub(super) fn live_node(&self, tree: &UiTree) -> Option<NodeId> {
        self.occupant
            .filter(|occupant| occupant.is_live_in(tree))
            .map(|occupant| occupant.node)
    }
}

impl FocusState {
    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.candidates.contains(&id)
            && !self.autofocus.contains(&id)
            && !self.rules.contains_key(&id)
            && !self.logical_items.contains_key(&id)
            && !self.logical_cursors.contains_key(&id)
            && !self.logical_targets.contains_key(&id)
            && self.logical_requests.values().all(|request| {
                let origin = &request.origin;
                origin.owner.node != id
                    && origin.surface.node != id
                    && origin.focus.is_none_or(|focus| focus.node != id)
            })
            && self
                .restores
                .iter()
                .all(|request| request.owner != id && request.surface != id)
            && self.seats.iter().all(|(_, seat)| {
                seat.surface != Some(id)
                    && seat.target != Some(id)
                    && !seat.remembered.contains_key(&id)
                    && !seat.history.iter().any(|item| item.node == id)
            })
    }

    /// Discards retained addresses after lifecycle handling clears or recovers live focus.
    pub(crate) fn retire_occupant(&mut self, node: NodeId) {
        self.logical_items.remove(&node);
        self.logical_cursors.remove(&node);
        self.logical_targets.remove(&node);
        self.logical_requests.retain(|_, request| {
            let origin = &request.origin;
            origin.owner.node != node
                && origin.surface.node != node
                && origin.focus.is_none_or(|focus| focus.node != node)
        });
        self.restores
            .retain(|request| request.owner != node && request.surface != node);
        self.seats.retire_occupant(node);
    }
}

/// Steps through a caller-supplied ordered set of focus candidates.
#[derive(Debug)]
pub struct RovingFocus;

/// Direction of travel through a sequential focus order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDirection {
    /// Visit indices in increasing order.
    Forward,
    /// Visit indices in decreasing order.
    Backward,
}

/// Rules for a single step through an ordered set of focus candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusStep {
    pub(crate) direction: FocusDirection,
    pub(crate) wrap: bool,
}

impl FocusStep {
    /// Chooses the traversal direction and whether to wrap at the boundary.
    pub const fn new(direction: FocusDirection, wrap: bool) -> Self {
        Self { direction, wrap }
    }

    /// Direction to move through the list.
    pub const fn direction(&self) -> FocusDirection {
        self.direction
    }

    /// Continue from the opposite end when stepping past a boundary.
    pub const fn wrap(&self) -> bool {
        self.wrap
    }
}

impl RovingFocus {
    /// Steps from the first occurrence of `current`. If it is absent, starts at the
    /// leading end in the requested direction.
    pub fn step<T: Copy + PartialEq>(
        order: &[T],
        current: Option<T>,
        step: FocusStep,
    ) -> Option<T> {
        let current = current.and_then(|id| order.iter().position(|&item| item == id));
        Self::step_index(order.len(), current, step).map(|i| order[i])
    }
    /// Returns the next index, or `None` for an empty list or a non-wrapping boundary.
    /// A missing or out-of-range index starts at the leading end of the requested order.
    pub fn step_index(len: usize, index: Option<usize>, step: FocusStep) -> Option<usize> {
        let index = index.filter(|&index| index < len);
        let backwards = step.direction == FocusDirection::Backward;
        let delta = if backwards { -1 } else { 1 };
        index
            .and_then(|i| i.checked_add_signed(delta))
            .filter(|&i| i < len)
            .or_else(|| {
                (len > 0 && (step.wrap || index.is_none()))
                    .then(|| if backwards { len - 1 } else { 0 })
            })
    }
}

impl UiTree {
    /// Arms Space after a focused controller claims its key-down on [`SeatId::PRIMARY`].
    /// A matching, still-eligible key-up reports the owner through `input_control_key`.
    pub fn begin_control_space_press(
        &mut self,
        surface: NodeId,
        target: NodeId,
        stroke: &KeyStroke,
    ) -> bool {
        self.begin_control_space_press_for_seat(surface, SeatId::PRIMARY, target, stroke)
    }

    /// Arms Space after a focused controller claims its key-down on `seat`.
    /// A matching, still-eligible key-up reports the owner through `input_control_key`.
    pub fn begin_control_space_press_for_seat(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        target: NodeId,
        stroke: &KeyStroke,
    ) -> bool {
        if stroke.key != crate::KeyCode::Space
            || self.input_control_key() != Some(target)
            || self.focused_for_seat(seat) != Some(target)
            || self
                .focus
                .space_presses
                .iter()
                .any(|press| press.seat_stamp.seat == seat)
            || !self.window_has_focus(surface)
            || !self
                .input_route_policy_for_seat(surface, seat, target)
                .allows_ui()
            || !self.can_interact_for_seat(surface, seat, target, Interaction::Edit)
        {
            return false;
        }
        let Some(occupant) = self.occupant_id(target) else {
            return false;
        };
        self.focus.space_presses.push(SpacePress {
            surface,
            seat_stamp: self.seat_stamp(seat),
            target,
            occupant,
            stroke: stroke.clone(),
            cancelled: false,
        });
        self.refresh_pressed_pseudo(target);
        true
    }

    /// Disarms any Space activation owned by `target` and refreshes its pressed state.
    pub fn cancel_control_space_press(&mut self, target: NodeId) {
        self.clear_space_press_where(|_, _, _, owner| owner == target);
    }

    /// Disarms the Space activation owned by `target` on `seat` and refreshes its pressed state.
    pub fn cancel_control_space_press_for_seat(&mut self, seat: SeatId, target: NodeId) {
        self.clear_space_press_where(|_, _, press_seat, owner| {
            press_seat.seat == seat && owner == target
        });
    }

    /// Disarms a matching Space press on [`SeatId::PRIMARY`] when the host consumes its release.
    pub fn cancel_control_space_on_key_up(&mut self, surface: NodeId, stroke: &KeyStroke) -> bool {
        self.cancel_control_space_on_key_up_for_seat(surface, SeatId::PRIMARY, stroke)
    }

    /// Disarms a matching Space press on `seat` when the host consumes its release.
    pub fn cancel_control_space_on_key_up_for_seat(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        stroke: &KeyStroke,
    ) -> bool {
        self.release_control_space(surface, seat, stroke).is_some()
    }

    /// Reports whether `target` currently owns an active Space press on any seat.
    pub fn control_space_pressed(&self, target: NodeId) -> bool {
        self.has_active_space_press_on(target)
    }

    /// Reports whether `target` currently owns an active Space press on `seat`.
    pub fn control_space_pressed_for_seat(&self, seat: SeatId, target: NodeId) -> bool {
        self.focus.space_presses.iter().any(|press| {
            !press.cancelled
                && press.seat_stamp.seat == seat
                && self.is_seat_stamp_live(press.seat_stamp)
                && press.target == target
        })
    }

    pub(crate) fn clear_space_press_where(
        &mut self,
        mut matches: impl FnMut(&Self, NodeId, SeatStamp, NodeId) -> bool,
    ) {
        let mut removed = SmallVec::<[NodeId; 2]>::new();
        let mut idx = 0;
        while idx < self.focus.space_presses.len() {
            let press = &self.focus.space_presses[idx];
            if matches(self, press.surface, press.seat_stamp, press.target) {
                let target = self.focus.space_presses.remove(idx).target;
                if !removed.contains(&target) {
                    removed.push(target);
                }
            } else {
                idx += 1;
            }
        }
        for target in removed {
            self.refresh_pressed_pseudo(target);
        }
    }

    pub(crate) fn has_active_space_press_on(&self, target: NodeId) -> bool {
        self.focus
            .space_presses
            .iter()
            .any(|press| !press.cancelled && press.target == target)
    }

    pub(crate) fn cancel_engine_only_space_press(&mut self) {
        let mut affected = SmallVec::<[NodeId; 2]>::new();
        for idx in 0..self.focus.space_presses.len() {
            let press = &self.focus.space_presses[idx];
            if press.cancelled {
                continue;
            }
            let surface = press.surface;
            let seat = press.seat_stamp.seat;
            let target = press.target;
            if !self
                .input_route_policy_for_seat(surface, seat, target)
                .allows_ui()
            {
                // Keep the key credential until its matching release.
                self.focus.space_presses[idx].cancelled = true;
                if !affected.contains(&target) {
                    affected.push(target);
                }
            }
        }
        for target in affected {
            self.refresh_pressed_pseudo(target);
        }
    }

    pub(crate) fn release_control_space(
        &mut self,
        root: NodeId,
        seat: SeatId,
        stroke: &KeyStroke,
    ) -> Option<Option<NodeId>> {
        let idx = self.focus.space_presses.iter().position(|press| {
            press.surface == root
                && press.seat_stamp.seat == seat
                && match (press.stroke.physical_key, stroke.physical_key) {
                    (Some(held), Some(received)) => held == received,
                    _ => press.stroke.key == stroke.key,
                }
        })?;
        let press = self.focus.space_presses.remove(idx);
        self.refresh_pressed_pseudo(press.target);
        Some(
            (!press.cancelled
                && self.is_seat_stamp_live(press.seat_stamp)
                && self.focused_for_seat(seat) == Some(press.target)
                && press.occupant.is_live_in(self)
                && self
                    .input_route_policy_for_seat(root, seat, press.target)
                    .allows_ui()
                && self.can_interact_for_seat(root, seat, press.target, Interaction::Edit))
            .then_some(press.target),
        )
    }

    /// Records a resident logical row for focus recovery if the row is later recycled.
    pub fn set_logical_focus_item(
        &mut self,
        node: NodeId,
        owner: NodeId,
        key: SmolStr,
        index: usize,
    ) {
        self.set_logical_focus_row(
            node,
            owner,
            LogicalFocusRow {
                key,
                index,
                parent: None,
            },
        );
    }

    /// Associates a live resident node and collection owner with a logical row, including its parent key.
    pub fn set_logical_focus_row(&mut self, node: NodeId, owner: NodeId, row: LogicalFocusRow) {
        if let Some(occupant) = self.occupant_id(node)
            && let Some(owner) = self.occupant_id(owner)
        {
            self.note(node, Caps::FOCUS);
            self.focus.logical_items.insert(
                node,
                LogicalFocusItem {
                    owner,
                    occupant,
                    row,
                },
            );
        }
    }

    /// Removes a resident node's logical row address from future focus recovery.
    pub fn clear_logical_focus_item(&mut self, node: NodeId) {
        self.focus.logical_items.remove(&node);
    }

    /// Sets the logical row to reveal when Tab reaches this focused occupant and direction.
    /// The target contains the collection owner and stable row key. `None` clears the link.
    pub fn set_logical_tab_target(
        &mut self,
        from: NodeId,
        direction: FocusDirection,
        target: Option<(NodeId, SmolStr)>,
    ) {
        self.set_logical_focus_target(from, LogicalFocusStep::Tab(direction), target);
    }

    /// Sets a logical target for a keyboard arrow or gamepad direction. Explicit spatial
    /// links and radio-group navigation take priority. `None` clears the link.
    pub fn set_logical_nav_target(
        &mut self,
        from: NodeId,
        direction: NavDirection,
        target: Option<(NodeId, SmolStr)>,
    ) {
        self.set_logical_focus_target(from, LogicalFocusStep::Spatial(direction), target);
    }

    fn set_logical_focus_target(
        &mut self,
        from: NodeId,
        step: LogicalFocusStep,
        target: Option<(NodeId, SmolStr)>,
    ) {
        let target = target.and_then(|(owner, key)| {
            Some(LogicalFocusTarget {
                source: self.occupant_id(from)?,
                owner: self.occupant_id(owner)?,
                key,
            })
        });
        if let Some(target) = target {
            self.note(from, Caps::FOCUS);
            let links = self.focus.logical_targets.entry(from).or_default();
            if let Some((_, previous)) = links.iter_mut().find(|(candidate, _)| *candidate == step)
            {
                *previous = target;
            } else {
                links.push((step, target));
            }
        } else if let Some(links) = self.focus.logical_targets.get_mut(&from) {
            links.retain(|(candidate, _)| *candidate != step);
            if links.is_empty() {
                self.focus.logical_targets.remove(&from);
            }
        }
    }

    /// Requests a logical row without moving focus. Retiring a focused descendant
    /// parks focus on its owner when possible. Complete the request
    /// with the newly bound occupant via [`Self::complete_logical_focus`].
    /// A new request supersedes the previous request for this seat.
    pub fn request_logical_focus(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        owner: NodeId,
        key: SmolStr,
    ) -> Option<u64> {
        let origin = self.logical_focus_origin(surface, seat, owner)?;
        origin.focus?;
        let id = crate::tree::next_identity();
        self.cancel_nav_continuation(surface, seat);
        self.note(surface, Caps::FOCUS);
        self.note(owner, Caps::FOCUS);
        self.focus.logical_requests.insert(
            seat,
            LogicalFocusRequest {
                id,
                key,
                origin,
                parked: false,
            },
        );
        self.request_anim_frame(surface);
        Some(id)
    }

    /// Returns the live request ID and row key for the collection to reveal.
    pub fn pending_logical_focus(
        &self,
        surface: NodeId,
        seat: SeatId,
        owner: NodeId,
    ) -> Option<(u64, &str)> {
        let request = self.focus.logical_requests.get(&seat)?;
        self.logical_request_current(surface, seat, owner, request)
            .then_some((request.id, request.key.as_str()))
    }

    /// Withdraws this reveal, for example when the collection removes the requested key.
    pub fn cancel_logical_focus(&mut self, surface: NodeId, seat: SeatId, request: u64) -> bool {
        if self
            .focus
            .logical_requests
            .get(&seat)
            .is_some_and(|pending| pending.id == request && pending.origin.surface.node == surface)
        {
            self.focus.logical_requests.remove(&seat);
            true
        } else {
            false
        }
    }

    /// Completes the reveal after binding the row with [`Self::set_logical_focus_item`] or
    /// [`Self::set_logical_focus_row`] and laying out its surface. A successful completion
    /// consumes the request. A live request can be retried after the row is ready.
    pub fn complete_logical_focus(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        request: u64,
        occupant: OccupantId,
    ) -> bool {
        let Some(pending) = self
            .focus
            .logical_requests
            .get(&seat)
            .filter(|pending| pending.id == request && pending.origin.surface.node == surface)
        else {
            return false;
        };
        let owner = pending.origin.owner;
        if !self.logical_request_current(surface, seat, owner.node, pending) {
            self.focus.logical_requests.remove(&seat);
            return false;
        }
        if !self.logical_focus_item(occupant.node).is_some_and(|item| {
            item.occupant == occupant && item.owner == owner && item.row.key == pending.key
        }) || !self.is_within(occupant.node, owner.node)
            || self.bounds(occupant.node).is_none()
            || !self.has_settled_surface_layout(surface)
        {
            return false;
        }
        self.navigate_focus_for_seat(surface, seat, occupant.node)
    }

    // Check credentials while the barrier is present. Closing it must not
    // revive an earlier intent, even for seats with no physical focus.
    fn retain_logical_focus_requests(
        &mut self,
        keep: impl Fn(&Self, SeatId, &LogicalFocusRequest) -> bool,
    ) {
        if self.focus.logical_requests.is_empty() {
            return;
        }
        let mut requests = std::mem::take(&mut self.focus.logical_requests);
        requests.retain(|&seat, request| keep(self, seat, request));
        self.focus.logical_requests = requests;
    }

    pub(crate) fn cancel_inactive_window_jumps(&mut self) {
        self.retain_logical_focus_requests(|tree, _, request| {
            tree.window_has_focus(request.origin.surface.node)
        });
    }

    pub(super) fn cancel_occluded_logical_focus(&mut self, surface: NodeId, layer: super::Layer) {
        self.retain_logical_focus_requests(|tree, _, request| {
            let owner = request.origin.owner.node;
            let root = request.origin.surface.node;
            // A child surface has its own layer stack. Test the new modal on
            // the presenting surface, including its mount and portal extent.
            !tree.surface_ancestors(root).any(|node| node == surface)
                || !tree.layer_matches_mount(layer, Some(owner))
                || tree.scope_contains(layer.root, owner)
        });
    }

    pub(crate) fn parked_focus_owner(&self, surface: NodeId, seat: SeatId) -> Option<NodeId> {
        let origin = &self.focus.logical_requests.get(&seat)?.origin;
        (origin.focus.is_none() && origin.surface.node == surface).then_some(origin.owner.node)
    }

    pub(crate) fn cancel_parked_logical_focus_on_pointer_blur(
        &mut self,
        root: NodeId,
        seat: SeatId,
    ) {
        if let Some(owner) = self.parked_focus_owner(root, seat)
            && (owner == root
                || self.can_interact_for_seat(root, seat, owner, Interaction::Pointer))
        {
            self.focus.logical_requests.remove(&seat);
            let focus = self.focus.seats.get_mut(seat);
            focus.revision = focus.revision.wrapping_add(1);
            focus.intent_revision = focus.intent_revision.wrapping_add(1);
        }
    }

    fn logical_request_current(
        &self,
        surface: NodeId,
        seat: SeatId,
        owner: NodeId,
        request: &LogicalFocusRequest,
    ) -> bool {
        self.logical_focus_origin(surface, seat, owner).as_ref() == Some(&request.origin)
    }

    fn logical_focus_origin(
        &self,
        surface: NodeId,
        seat: SeatId,
        owner: NodeId,
    ) -> Option<LogicalFocusOrigin> {
        let focus = self.focused_for_seat(seat);
        if self.focus_surface(seat) != Some(surface)
            || !self.window_has_focus(surface)
            || focus.is_some_and(|node| !self.can_navigate_input_to(surface, seat, node))
            || !self.can_navigate_input_to(surface, seat, owner)
        {
            return None;
        }
        let anchor = Some(focus.unwrap_or(owner));
        let opening = |node| self.routed_layer_scope(surface, node).map(|scope| scope.id);
        Some(LogicalFocusOrigin {
            surface: self.occupant_id(surface)?,
            surface_scope: self.live_scope_at(surface, ScopeKind::Surface)?.id,
            seat_generation: self.input_seat_generation(seat),
            focus_revision: self.focus_revision_for_seat(seat),
            focus: focus.and_then(|node| self.occupant_id(node)),
            owner: self.occupant_id(owner)?,
            focus_opening: focus.and_then(opening),
            owner_opening: opening(owner),
            trap: self.focus_boundary_at(surface, anchor, anchor).map(|node| {
                let scope = self
                    .live_scope_at(node, ScopeKind::FocusScope)
                    .map(|scope| scope.id)
                    .or_else(|| opening(node));
                (node, scope)
            }),
        })
    }

    /// Resets pooled rows like [`Self::reset_interactive_subtrees`] while preserving a
    /// pending jump from a retiring descendant to another row of the same collection.
    /// Focus waits on the owner, or remains empty if the owner cannot take focus.
    /// Any subsequent focus change still cancels the request.
    pub fn reset_virtual_subtrees(
        &mut self,
        roots: impl IntoIterator<Item = NodeId, IntoIter: Clone>,
    ) {
        let roots = roots.into_iter();
        self.park_logical_focus(roots.clone(), false);
        self.reset_interactive_subtrees(roots);
    }

    pub(crate) fn park_logical_focus(
        &mut self,
        roots: impl Iterator<Item = NodeId> + Clone,
        allow_rotated_focus: bool,
    ) {
        if self.focus.logical_requests.is_empty() {
            return;
        }
        let mut after = None;
        while let Some((seat, focus)) = self.next_focused_seat(after) {
            after = Some(seat);
            let Some(request) = self.focus.logical_requests.get(&seat) else {
                continue;
            };
            let origin = &request.origin;
            let surface = origin.surface.node;
            let owner = origin.owner.node;
            if request.parked
                || focus == owner
                || origin.focus_opening != origin.owner_opening
                || !roots.clone().any(|root| self.is_within(focus, root))
                || !self.is_within(focus, owner)
                || roots.clone().any(|root| self.is_within(owner, root))
            {
                continue;
            }
            let Some(mut current) = self.logical_focus_origin(surface, seat, owner) else {
                continue;
            };
            // Direct retirement advances this slot's epoch before retiring its focus scope.
            // All other credentials, including the seat's exact revision, must still match.
            if allow_rotated_focus && origin.focus.is_some_and(|old| old.node == focus) {
                current.focus = origin.focus;
            }
            if current != *origin {
                continue;
            }
            // Isolate one recovery from the normal cancellation in apply_focus_in.
            let Some(mut request) = self.focus.logical_requests.remove(&seat) else {
                continue;
            };
            request.parked = true;
            let origin = &mut request.origin;
            origin.focus = if self.restore_focus_directly(surface, seat, owner) {
                Some(origin.owner)
            } else {
                self.focus_in(surface, seat, None, FocusCause::Restored);
                None
            };
            origin.focus_opening = origin.focus.and(origin.owner_opening);
            origin.focus_revision = origin.focus_revision.wrapping_add(1);
            if self.logical_focus_origin(surface, seat, owner).as_ref() == Some(origin) {
                self.focus.logical_requests.insert(seat, request);
            }
        }
    }

    fn request_linked_logical_focus(
        &mut self,
        root: NodeId,
        seat: SeatId,
        from: NodeId,
        step: LogicalFocusStep,
        allowed: impl FnOnce(&Self, NodeId) -> bool,
    ) -> bool {
        let Some((_, target)) = self
            .focus
            .logical_targets
            .get(&from)
            .and_then(|links| links.iter().find(|(candidate, _)| *candidate == step))
        else {
            return false;
        };
        let owner = target.owner.node;
        if self.focused_for_seat(seat) != Some(from)
            || !target.source.is_live_in(self)
            || !target.owner.is_live_in(self)
            || !allowed(self, owner)
        {
            return false;
        }
        self.pending_logical_focus(root, seat, owner)
            .is_some_and(|(_, key)| key == target.key.as_str())
            || self
                .request_logical_focus(root, seat, owner, target.key.clone())
                .is_some()
    }

    /// Replaces a collection owner's logical recovery cursors. An explicit seat cursor
    /// takes precedence over the fallback when the collection owner holds focus.
    pub fn set_logical_focus_cursors(
        &mut self,
        owner: NodeId,
        fallback: Option<LogicalFocusRow>,
        seats: impl IntoIterator<Item = (SeatId, LogicalFocusRow)>,
    ) {
        let occupant = self.occupant_id(owner);
        self.note(owner, Caps::FOCUS);
        let cursors = self.focus.logical_cursors.entry(owner).or_default();
        cursors.occupant = occupant;
        cursors.fallback = fallback;
        cursors.seats.clear();
        cursors.seats.extend(seats);
    }

    /// Clears both the fallback and per-seat recovery cursors for a collection owner.
    pub fn clear_logical_focus_cursors(&mut self, owner: NodeId) {
        self.focus.logical_cursors.remove(&owner);
    }

    /// Drains queued recovery requests for collection owners accepted by `owns`.
    /// Use [`LogicalFocusRestore::is_current`] before acting on a request.
    pub fn take_logical_focus_restores(
        &mut self,
        mut owns: impl FnMut(NodeId) -> bool,
    ) -> SmallVec<[LogicalFocusRestore; 1]> {
        let mut taken = SmallVec::new();
        self.focus.restores.retain(|request| {
            if owns(request.owner) {
                taken.push(request.clone());
                false
            } else {
                true
            }
        });
        taken
    }

    pub(super) fn focus_address(&self, node: NodeId, seat: SeatId) -> FocusAddress {
        let occupant = self.occupant_id(node);
        let logical =
            if self.focus.logical_items.is_empty() && self.focus.logical_cursors.is_empty() {
                None
            } else {
                self.ancestors(node)
                    .find_map(|id| self.logical_focus_item(id))
                    .cloned()
                    .or_else(|| {
                        let cursors = self.focus.logical_cursors.get(&node)?;
                        let owner = occupant.filter(|&id| cursors.occupant == Some(id))?;
                        let row = cursors
                            .seats
                            .iter()
                            .find_map(|(candidate, row)| (*candidate == seat).then_some(row))
                            .or(cursors.fallback.as_ref())?;
                        Some(LogicalFocusItem {
                            owner,
                            occupant: owner,
                            row: row.clone(),
                        })
                    })
                    .or_else(|| {
                        let active = self.control_semantics.get(node)?.active_descendant?;
                        self.logical_focus_item(active).cloned()
                    })
            };
        FocusAddress {
            node,
            occupant,
            scopes: self
                .route_parent(node)
                .into_iter()
                .flat_map(|parent| self.scopes(parent))
                .filter_map(|(scope, _)| self.occupant_id(scope))
                .collect(),
            rect: self.visual_bounds(node),
            logical,
        }
    }

    fn logical_focus_item(&self, node: NodeId) -> Option<&LogicalFocusItem> {
        self.focus
            .logical_items
            .get(&node)
            .filter(|item| item.occupant.is_live_in(self) && item.owner.is_live_in(self))
    }

    accessors! {
        pub(crate) fn ancestors(&self, node: NodeId) -> impl Iterator<Item = NodeId> = successors(Some(node), |&id| self.route_parent(id));
        pub(crate) fn is_within(&self, node: NodeId, root: NodeId) -> bool = self.ancestors(node).any(|id| id == root);
        pub(crate) fn route_parent(&self, node: NodeId) -> Option<NodeId> = self.parent(node).filter(|_| !self.layers.is_layer_root(node));
        pub(crate) fn routed_root(&self, id: NodeId) -> NodeId = self.ancestors(id).last().unwrap_or(id);
        /// Returns the containing input surface for a node, including routed layers.
        pub fn interaction_root(&self, id: NodeId) -> NodeId = {
            let root = self.routed_root(id);
            self.layers.surface(root).or_else(|| self.input.root.filter(|&surface| self.is_within(id, surface))).unwrap_or(root)
        };
        pub(crate) fn surface_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ =
            successors(Some(id), |&node| self.state_parent(node));
        /// Returns whether `id` and its routed ancestors are mounted, painted, non-exiting,
        /// and eligible independent of transient modal-layer occlusion.
        pub fn is_available(&self, id: NodeId) -> bool = self.surface_ancestors(id)
            .all(|node| self.available_style(node).is_some());
        /// Returns the system keyboard and accessibility focus.
        pub fn focused(&self) -> Option<NodeId> = self.focused_for_seat(SeatId::PRIMARY);
        /// Returns the current focus target for one seat, if assigned.
        pub fn focused_for_seat(&self, seat: SeatId) -> Option<NodeId> = self.focus.seats.get(seat)?.target;
        /// Iterates the seats that currently have a focus target, with the primary seat first.
        pub fn focused_seats(&self) -> impl Iterator<Item = (SeatId, NodeId)> + '_ =
            self.focus.seats.iter().filter_map(|(seat, focus)| Some((seat, focus.target?)));
        pub(crate) fn next_focused_seat(&self, after: Option<SeatId>) -> Option<(SeatId, NodeId)> =
            self.focus.seats.next_focused(after);
        pub(crate) fn focus_seats(&self) -> impl Iterator<Item = SeatId> + '_ = self.focus.seats.iter().map(|(seat, _)| seat);
        /// Returns the surface that owns the seat's focus route, even if it has no focused node.
        pub fn focus_surface(&self, seat: SeatId) -> Option<NodeId> = self.focus.seats.get(seat)?.surface;
        /// Changes when this seat's focus target changes or is explicitly reselected.
        pub fn focus_revision_for_seat(&self, seat: SeatId) -> u64 =
            self.focus.seats.get(seat).map_or(0, |focus| focus.revision);
        /// Changes when focus is explicitly moved, excluding lifecycle restoration.
        pub fn focus_intent_revision_for_seat(&self, seat: SeatId) -> u64 =
            self.focus.seats.get(seat).map_or(0, |focus| focus.intent_revision);
        /// Reports the primary seat's retained focus origin.
        pub fn focus_cause(&self) -> FocusCause = self.focus.seats.primary.cause;
        /// Reports the retained focus origin for a known seat.
        pub fn focus_cause_for_seat(&self, seat: SeatId) -> Option<FocusCause> =
            self.focus.seats.get(seat).map(|focus| focus.cause);
        /// Whether the primary focus target should display visible focus treatment.
        pub fn focus_visible(&self) -> bool = self.focus_visible_for_seat(SeatId::PRIMARY);
        /// Whether this seat currently has a target with visible focus treatment.
        pub fn focus_visible_for_seat(&self, seat: SeatId) -> bool =
            self.focus.seats.get(seat).is_some_and(|focus| focus.target.is_some() && focus.visible);
        /// Returns the primary seat's current input modality.
        pub fn active_input_device(&self) -> ActiveInputDevice = self.active_input_device_for_seat(SeatId::PRIMARY);
        /// Returns the seat's current input modality, defaulting to mouse for an unknown seat.
        pub fn active_input_device_for_seat(&self, seat: SeatId) -> ActiveInputDevice =
            self.focus.seats.get(seat).map_or(ActiveInputDevice::default(), |focus| focus.device);
        /// Attempts programmatic focus on the target's surface for the primary seat.
        /// Pass `None` to clear primary focus.
        pub fn set_focus(&mut self, id: Option<NodeId>) -> () = {
            if let Some(id) = id { let _ = self.set_focus_for_seat(self.interaction_root(id), SeatId::PRIMARY, id); }
            else { self.clear_focus_for_seat(SeatId::PRIMARY); }
        };
        pub(crate) fn focus_layer(&mut self, surface: NodeId, scope: NodeId, seat: SeatId, allowed: impl Fn(&Self, NodeId) -> bool) -> () = {
            let eligible = |id| self.is_restorable_focus(surface, seat, id, &|id| allowed(self, id));
            let remembered = self.remembered_focus(scope, seat);
            let next = remembered.filter(|&id| self.is_focusable(id, scope, surface, seat) && eligible(id))
                .or_else(|| self.tab_candidate(scope, None, false, true, seat, &eligible));
            self.focus_in(surface, seat, next, FocusCause::Restored);
        };
        /// Installs focus rules for a subtree. Removing the scope can recover focus
        /// to its live return target for seats that were focused inside it.
        pub fn set_focus_scope(&mut self, id: NodeId, mut scope: Option<FocusScope>) -> () = {
            let previous = self.focus_scope(id);
            let return_focus = scope.is_none().then(|| self.scope_return_target(id)).flatten();
            let axes = self.focus_scope_policy(id).dir_nav;
            let pointer_changed = previous.is_some_and(|scope| scope.trap_pointer)
                != scope.as_ref().is_some_and(|scope| scope.trap_pointer);
            if let Some(scope) = scope.as_mut().filter(|scope| scope.remember_last || scope.roving) {
                scope.last_focused = self.focused_in(id, SeatId::PRIMARY)
                    .filter(|child| !scope.roving || scope.tab_order.contains(child))
                    .or(scope.last_focused)
                    .or_else(|| self.remembered_focus(id, SeatId::PRIMARY));
            } else {
                self.focus.seats.forget_scope(id);
            }
            let remembered = scope.as_ref().and_then(|scope| self.occupant_id(scope.last_focused?));
            let scope_return = scope.as_ref().and_then(|scope| self.occupant_id(scope.return_focus?));
            if let Some(rules) = self.focus_rules_mut(id, scope.is_some()) {
                rules.roving_members.clear();
                if let Some(scope) = scope.as_ref().filter(|scope| scope.roving) {
                    rules.roving_members.extend(scope.tab_order.iter().copied());
                }
                rules.scope = scope;
                rules.remembered = remembered;
                rules.scope_return = scope_return;
            }
            self.sync_focus_scope(id, axes);
            self.retain_logical_focus_requests(|tree, seat, request| {
                let origin = &request.origin;
                tree.logical_request_current(origin.surface.node, seat, origin.owner.node, request)
            });
            self.prune_focus_rules(id);
            if pointer_changed { self.invalidate_pointer_geometry(); }
            if let Some(target) = return_focus {
                let seats: SmallVec<[_; 1]> = self.focused_seats()
                    .filter(|&(_, focused)| self.is_within(focused, id))
                    .map(|(seat, _)| (seat, self.focus_surface(seat).unwrap_or_else(|| self.interaction_root(id))))
                    .collect();
                for (seat, root) in seats {
                    if self.is_restorable_focus(root, seat, target, &|target| !self.is_within(target, id)) {
                        self.focus_in(root, seat, Some(target), FocusCause::Restored);
                    }
                }
            }
        };
        /// Records a generation-stamped focus recovery target for this node.
        pub fn set_focus_recovery(&mut self, id: NodeId, recovery: FocusRecovery) -> () = {
            let target = recovery.target.and_then(|target| self.occupant_id(target));
            if let Some(rules) = self.focus_rules_mut(id, target.is_some()) {
                rules.recovery = target;
                self.prune_focus_rules(id);
            }
        };
        /// Replaces a node's directional navigation overrides. `None` clears them.
        pub fn set_nav_neighbors(&mut self, id: NodeId, links: Option<NavNeighbors>) -> () = {
            if let Some(rules) = self.focus_rules_mut(id, links.is_some()) {
                rules.neighbors = links;
                self.prune_focus_rules(id);
            }
        };
        /// Contains automatic spatial navigation on the selected axes at this node's edge.
        pub fn set_nav_trap(&mut self, id: NodeId, axes: NavTrap) -> () = {
            self.sync_focus_scope(id, axes);
        };
        /// Forwards focus to an eligible descendant. `None` clears forwarding.
        pub fn set_forward_focus(&mut self, id: NodeId, target: Option<NavTarget>) -> () = {
            let target = target.filter(|target| !matches!(target, NavTarget::Auto | NavTarget::Block | NavTarget::Clear));
            if let Some(rules) = self.focus_rules_mut(id, target.is_some()) {
                rules.forward = target;
                self.prune_focus_rules(id);
            }
        };
        /// Sets the editor that `id` clears and focuses on activation.
        pub fn set_text_clear_target(&mut self, id: NodeId, target: Option<NodeId>) -> () = {
            let target = target.filter(|&target| target != id);
            if self.text_clear_target(id) != target
                && let Some(rules) = self.focus_rules_mut(id, target.is_some())
            {
                rules.text_clear_target = target;
                self.invalidate_auto_hit(id);
                self.prune_focus_rules(id);
                self.mark_semantics(id);
            }
        };
        pub(crate) fn text_clear_target(&self, id: NodeId) -> Option<NodeId> = self.focus.rules.get(&id)?.text_clear_target;
        pub(super) fn focus_scope(&self, id: NodeId) -> Option<&FocusScope> = {
            let scope = self.focus.rules.get(&id)?.scope.as_ref()?;
            self.live_scope_at(id, ScopeKind::FocusScope)?;
            Some(scope)
        };
        fn scopes(&self, id: NodeId) -> impl Iterator<Item = (NodeId, &FocusScope)> = self.ancestors(id).filter_map(|id| Some((id, self.focus_scope(id)?)));
    }

    pub(super) fn scope_return_target(&self, node: NodeId) -> Option<NodeId> {
        self.focus_scope(node)?;
        self.focus
            .rules
            .get(&node)?
            .scope_return
            .filter(|occupant| occupant.is_live_in(self))
            .map(|occupant| occupant.node)
    }

    fn remembered_focus(&self, node: NodeId, seat: SeatId) -> Option<NodeId> {
        let rule = self.focus_scope(node)?;
        let primary = self.focus.rules.get(&node)?.remembered;
        let occupant = if seat == SeatId::PRIMARY {
            primary
        } else if rule.roving || rule.remember_last {
            self.focus
                .seats
                .get(seat)
                .and_then(|focus| focus.remembered.get(&node).copied())
                .or(primary)
        } else {
            None
        }?;
        occupant.is_live_in(self).then_some(occupant.node)
    }

    pub(super) fn focus_scope_policy(&self, node: NodeId) -> ScopePolicy {
        self.live_scope_at(node, ScopeKind::FocusScope)
            .map_or_else(ScopePolicy::default, |scope| scope.policy)
    }

    fn sync_focus_scope(&mut self, node: NodeId, dir_nav: NavTrap) {
        let scope = self
            .focus
            .rules
            .get(&node)
            .and_then(|rules| rules.scope.as_ref());
        if scope.is_none() && dir_nav.is_empty() {
            self.scope_tree.unregister(node, ScopeKind::FocusScope);
            return;
        }
        let pointer = scope.is_some_and(|scope| scope.trap_pointer);
        let policy = ScopePolicy {
            dir_nav,
            traps_tab: scope.is_some_and(|scope| scope.trap),
            pointer,
            wheel: pointer,
            ..ScopePolicy::default()
        };
        self.register_retained_scope(
            node,
            ScopeKind::FocusScope,
            Some(self.interaction_root(node)),
            policy,
        );
    }

    pub(crate) fn retire_focus_scope(&mut self, node: NodeId) {
        self.park_logical_focus(std::iter::once(node), true);
        if let Some(rules) = self.focus.rules.get_mut(&node)
            && let Some(scope) = rules.scope.take()
        {
            rules.roving_members.clear();
            rules.remembered = None;
            rules.scope_return = None;
            self.focus.seats.forget_scope(node);
            self.prune_focus_rules(node);
            if scope.trap_pointer {
                self.invalidate_pointer_geometry();
            }
        }
    }

    fn focus_rules_mut(&mut self, id: NodeId, create: bool) -> Option<&mut FocusRules> {
        if create {
            self.kind(id)?;
            self.note(id, Caps::FOCUS);
            Some(self.focus.rules.entry(id).or_default())
        } else {
            self.focus.rules.get_mut(&id)
        }
    }

    fn prune_focus_rules(&mut self, id: NodeId) {
        if self.focus.rules.get(&id).is_some_and(|rules| {
            rules.scope.is_none()
                && rules.recovery.is_none()
                && rules.neighbors.is_none()
                && rules.forward.is_none()
                && rules.text_clear_target.is_none()
        }) {
            self.focus.rules.remove(&id);
        }
    }
    pub(crate) fn update_focus_candidate(&mut self, id: NodeId) {
        if self.can_focus(id) {
            self.note(id, Caps::FOCUS);
            self.focus.candidates.insert(id);
        } else {
            self.focus.candidates.remove(&id);
        }
        if self.styles.flags[id].autofocus() {
            self.note(id, Caps::FOCUS);
            self.focus.autofocus.insert(id);
        } else {
            self.focus.autofocus.remove(&id);
        }
    }

    /// Finds the first eligible authored autofocus target inside a focus scope.
    pub fn autofocus_in(&self, surface: NodeId, scope: NodeId, seat: SeatId) -> Option<NodeId> {
        if self.focus.autofocus.is_empty() {
            return None;
        }
        let mut pending: SmallVec<[NodeId; 16]> = SmallVec::new();
        pending.extend(self.inline_children(scope).rev());
        while let Some(id) = pending.pop() {
            let Some(style) = self.available_style(id) else {
                continue;
            };
            if style.autofocus()
                && self.focus_mode(id) != FocusMode::None
                && self.can_interact_for_seat(surface, seat, id, Interaction::Restore)
            {
                return Some(id);
            }
            pending.extend(self.inline_children(id).rev());
        }
        None
    }
    /// Focuses a target within the given surface and begins editing there when allowed.
    #[must_use]
    pub fn set_focus_in(&mut self, root: NodeId, id: NodeId) -> bool {
        self.set_focus_for_seat(root, SeatId::PRIMARY, id)
    }

    /// Focuses an eligible accessibility target on the primary seat.
    #[must_use]
    pub fn set_accessibility_focus(&mut self, root: NodeId, id: NodeId) -> bool {
        self.set_accessibility_focus_for_seat(root, SeatId::PRIMARY, id)
    }

    /// Applies assistive focus within one seat's keyboard scope.
    #[must_use]
    pub fn set_accessibility_focus_for_seat(
        &mut self,
        root: NodeId,
        seat: SeatId,
        id: NodeId,
    ) -> bool {
        self.accepts_accessibility_focus(id)
            && self.focus_in(root, seat, Some(id), FocusCause::Accessibility)
    }

    /// Focuses a node for one seat using the given surface's keyboard scopes.
    #[must_use]
    pub fn set_focus_for_seat(&mut self, root: NodeId, seat: SeatId, id: NodeId) -> bool {
        self.focus_in(root, seat, Some(id), FocusCause::Programmatic)
    }

    /// Moves focus for a controller's keyboard or gamepad navigation.
    #[must_use]
    pub fn navigate_focus_for_seat(&mut self, root: NodeId, seat: SeatId, id: NodeId) -> bool {
        self.focus_in(root, seat, Some(id), FocusCause::Navigated)
    }

    /// Revoke all seats focused on this node while leaving sibling focus intact.
    pub fn clear_focus_for_node(&mut self, node: NodeId) {
        let seats = self
            .focused_seats()
            .filter_map(|(s, n)| (n == node).then_some(s))
            .collect::<Vec<_>>();
        for seat in seats {
            self.clear_focus_for_seat(seat);
        }
    }
    /// Clears the target for one seat through the normal focus transition path.
    pub fn clear_focus_for_seat(&mut self, seat: SeatId) {
        let surface = self.focus_surface(seat);
        if surface.is_some() || self.focused_for_seat(seat).is_some() {
            self.focus_in(
                surface.unwrap_or_default(),
                seat,
                None,
                FocusCause::Programmatic,
            );
        }
    }

    pub(crate) fn note_seat_surface(&mut self, root: NodeId, seat: SeatId) {
        if self.is_available(root) {
            self.set_idle_seat_surface(seat, Some(root));
        }
    }

    pub(super) fn restore_idle_seat_surface(&mut self, seat: SeatId, surface: Option<NodeId>) {
        let surface = surface.filter(|&surface| self.is_available(surface));
        self.set_idle_seat_surface(seat, surface);
    }

    fn set_idle_seat_surface(&mut self, seat: SeatId, surface: Option<NodeId>) {
        if let Some(value) = surface {
            self.note(value, Caps::FOCUS);
        }
        let focus = self.focus.seats.get_mut(seat);
        if focus.target.is_none() && focus.surface != surface {
            focus.surface = surface;
            self.focus.logical_requests.remove(&seat);
        }
    }

    pub(crate) fn sync_focus_surface(&mut self, root: NodeId, seat: SeatId) {
        if let Some(id) = self.focused_for_seat(seat)
            && self.focus_surface(seat) != Some(root)
            && (self.is_within(id, root) || self.layers.surface(self.routed_root(id)) == Some(root))
        {
            self.note(root, Caps::FOCUS);
            let focus = self.focus.seats.get_mut(seat);
            focus.surface = Some(root);
            focus.manifold = None;
            self.focus.logical_requests.remove(&seat);
            self.move_text_session_surface(id, seat, root);
        }
    }

    pub(crate) fn set_seat_device(
        &mut self,
        seat: SeatId,
        device: ActiveInputDevice,
        preserve_focus_visible: bool,
    ) -> bool {
        let editor = self
            .focused_for_seat(seat)
            .is_some_and(|id| self.is_text_input(id));
        let focus = self.focus.seats.get_mut(seat);
        if !crate::value::update(&mut focus.device, device) {
            return false;
        }
        let was_visible = focus.visible;
        let visible = if preserve_focus_visible {
            was_visible
        } else {
            editor || device.focus_visible()
        };
        focus.visible = visible;
        focus.engaged = false;
        focus.manifold = None;
        if let Some(id) = focus.target {
            self.with_cue_origin((self.cue_origin().0, seat), |tree| {
                tree.move_visible_focus_within(was_visible.then_some(id), visible.then_some(id));
                tree.refresh_focus_pseudo(id);
            });
        }
        true
    }

    pub(crate) fn focus_in(
        &mut self,
        root: NodeId,
        seat: SeatId,
        id: Option<NodeId>,
        cause: FocusCause,
    ) -> bool {
        self.focus_in_with_context(root, seat, id, cause, true, None)
    }

    pub(crate) fn blur_for_pointer_hit(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer_target: Option<NodeId>,
    ) -> bool {
        self.focus_in_with_context(root, seat, None, FocusCause::Pointer, true, pointer_target)
    }

    pub(super) fn blur_if_displaced(&mut self, seat: SeatId, run: impl FnOnce(&mut Self)) {
        let previous = self
            .focus
            .seats
            .get(seat)
            .and_then(|state| state.target.map(|target| (target, state.surface)));
        run(self);
        if let Some((old, previous_surface)) = previous
            && self.focus.seats.get(seat).and_then(|state| state.target) != Some(old)
        {
            self.emit_blur_for_node(old, previous_surface, seat, ChangeSource::Programmatic);
        }
    }

    fn emit_blur_for_node(
        &mut self,
        old: NodeId,
        previous_surface: Option<NodeId>,
        seat: SeatId,
        source: ChangeSource,
    ) {
        if self.kind(old).is_some() && !self.pseudo_state(old).contains(PseudoState::FOCUSED) {
            let blur_surface = previous_surface
                .filter(|&surface| self.kind(surface).is_some())
                .unwrap_or_else(|| self.interaction_root(old));
            self.with_input_origin(blur_surface, seat, |tree| {
                let _ = tree.trigger_for_seat(old, &crate::EventKind::Blur, source, seat);
            });
        }
    }

    pub(super) fn restore_focus_directly(
        &mut self,
        root: NodeId,
        seat: SeatId,
        id: NodeId,
    ) -> bool {
        self.focus_in_with_context(root, seat, Some(id), FocusCause::Restored, false, None)
    }

    fn focus_in_with_context(
        &mut self,
        root: NodeId,
        seat: SeatId,
        id: Option<NodeId>,
        cause: FocusCause,
        forward: bool,
        pointer_target: Option<NodeId>,
    ) -> bool {
        if self.is_routing_trace_enabled(root) {
            let accepted = self.apply_focus_in(root, seat, id, cause, forward, pointer_target);
            let block = (!accepted)
                .then(|| {
                    self.focus_trap(root, seat)
                        .filter(|&scope| id.is_some_and(|id| !self.is_within(id, scope)))
                        .map(|scope| (crate::RoutingReason::ModalTrap, scope))
                        .or_else(|| id.map(|id| (crate::RoutingReason::Ineligible, id)))
                })
                .flatten();
            self.trace_focus(root, seat, id, cause, block);
            return accepted;
        }
        self.apply_focus_in(root, seat, id, cause, forward, pointer_target)
    }

    fn apply_focus_in(
        &mut self,
        root: NodeId,
        seat: SeatId,
        id: Option<NodeId>,
        cause: FocusCause,
        forward: bool,
        pointer_target: Option<NodeId>,
    ) -> bool {
        let enters_popover = cause == FocusCause::Pointer
            && self.top_popover(root, id).is_some_and(|popup| {
                self.top_popover(root, self.focused_for_seat(seat)) != Some(popup)
            });
        let intent = if cause == FocusCause::Restored || enters_popover {
            Interaction::Restore
        } else {
            Interaction::Focus
        };
        let id = if let Some(id) = id {
            let eligible = |target| {
                if cause == FocusCause::Navigated {
                    self.can_navigate_input_to(root, seat, target)
                } else {
                    self.can_interact_for_seat(root, seat, target, intent)
                }
            };
            if !eligible(id) {
                return false;
            }
            let target = if forward {
                self.forwarded_focus_for(id, cause, &eligible)
            } else {
                id
            };
            if !self.accepts_focus_cause(target, cause) {
                return false;
            }
            Some(target)
        } else {
            None
        };
        let old_surface = self.focus_surface(seat).unwrap_or(root);
        let pointer_scopes = self.focus_pointer_scopes(old_surface, seat);
        let live_root = self.kind(root).is_some();
        if id.is_some()
            && self
                .scope_tree
                .scope_for(root, ScopeKind::Surface)
                .is_none()
        {
            self.register_surface_scope(root);
        }
        let editor = id.is_some_and(|id| self.is_text_input(id));
        if let Some(value) = id {
            self.note(value, Caps::FOCUS);
        }
        self.note(root, Caps::FOCUS);
        let focus = self.focus.seats.get_mut(seat);
        let old = std::mem::replace(&mut focus.target, id);
        let previous_surface = focus.surface;
        let surface_changed = crate::value::update(&mut focus.surface, live_root.then_some(root));
        focus.cause = cause;
        let was_visible = focus.visible;
        let visible = id.is_some()
            && (editor
                || match cause {
                    FocusCause::Pointer => false,
                    _ => focus.device.focus_visible(),
                });
        focus.visible = visible;
        let source = if matches!(cause, FocusCause::Pointer | FocusCause::Navigated) {
            focus.device.source()
        } else {
            ChangeSource::Programmatic
        };
        let changed = old != id;
        if changed || id.is_none() || cause != FocusCause::Navigated {
            self.focus
                .continuations
                .retain(|&(_, owner), _| owner != seat);
        }
        self.focus.logical_requests.remove(&seat);
        if changed || matches!(cause, FocusCause::Programmatic | FocusCause::Accessibility) {
            focus.revision = focus.revision.wrapping_add(1);
            if cause != FocusCause::Restored {
                focus.intent_revision = focus.intent_revision.wrapping_add(1);
            }
        }
        if changed || cause != FocusCause::Navigated {
            focus.manifold = None;
        }
        if changed {
            focus.engaged = false;
            self.focus.restores.retain(|request| request.seat != seat);
            self.prune_key_chord();
        }
        self.with_cue_origin((source, seat), |tree| {
            if was_visible != visible {
                tree.move_visible_focus_within(old.filter(|_| was_visible), id.filter(|_| visible));
            }
            if changed {
                tree.move_layer_activity(old, id);
                tree.move_focus_within(old, id, was_visible && visible);
                if let Some(old) = old {
                    tree.refresh_focus_pseudo(old);
                    tree.blur_text_for_seat(old, seat, source);
                    if let Some(occupant) = tree.occupant_id(old) {
                        let history = &mut tree.focus.seats.get_mut(seat).history;
                        history.retain(|entry| entry.node != old);
                        if history.len() == history.inline_size() {
                            history.remove(0);
                        }
                        history.push(occupant);
                    }
                }
            }
            if let Some(id) = id {
                tree.refresh_focus_pseudo(id);
                if surface_changed && !changed {
                    tree.move_text_session_surface(id, seat, root);
                }
                if changed {
                    tree.remember_focus(seat, id);
                    let point = tree.center(id);
                    let _ = tree.emit_cue(id, CueTrigger::Focus, source, seat, point);
                    if cause == FocusCause::Navigated {
                        let _ = tree.emit_cue(id, CueTrigger::Navigate, source, seat, point);
                    }
                }
                if changed || surface_changed || cause == FocusCause::Pointer {
                    tree.focus_text_for_seat(root, seat, id);
                    if changed && tree.visible_text_seat(root, id) == Some(seat) {
                        tree.reset_caret_blink(id);
                        tree.select_text_on_focus(id);
                    }
                }
                if (changed || cause == FocusCause::Navigated)
                    && let Some(bounds) = tree.bounds(id)
                {
                    tree.reveal_in_scroll_ancestors(root, id, bounds);
                }
            }
        });
        if changed {
            self.clear_space_press_where(|_, _, press_seat, _| press_seat.seat == seat);
        }
        if changed || surface_changed {
            if cause != FocusCause::Restored {
                self.retarget_gamepad_navigation(root, seat);
            }
            if pointer_scopes != self.focus_pointer_scopes(root, seat) {
                self.invalidate_pointer_geometry();
            }
        }
        if changed
            && cause != FocusCause::Restored
            && let Some(old) = old
        {
            self.emit_blur_for_node(old, previous_surface, seat, source);
            // Pressing a non-focusable descendant inside an open layer blurs the prior control
            // without moving interaction outside that layer; preserve the containing layer.
            self.dismiss_focus_outside_layers(root, seat, old, id.or(pointer_target), source);
        }
        if cause == FocusCause::Restored
            && id.is_some_and(|id| self.ancestors(id).any(|node| self.has_tooltip(node)))
        {
            self.cancel_tooltip_for_target(root, id, None, seat);
        }
        true
    }

    fn resolve_focus_for(
        &self,
        id: NodeId,
        cause: FocusCause,
        eligible: &impl Fn(NodeId) -> bool,
    ) -> Option<NodeId> {
        if !eligible(id) {
            return None;
        }
        let target = self.forwarded_focus_for(id, cause, eligible);
        self.accepts_focus_cause(target, cause).then_some(target)
    }

    /// Returns the node that receives pointer focus when activating `id` inside `root`,
    /// following any active `forward_focus` chain.
    pub fn pointer_focus_target(&self, root: NodeId, id: NodeId) -> Option<NodeId> {
        self.pointer_focus_target_for_seat(root, SeatId::PRIMARY, id)
    }

    /// Resolves pointer focus forwarding within the given seat's trap.
    pub fn pointer_focus_target_for_seat(
        &self,
        root: NodeId,
        seat: SeatId,
        id: NodeId,
    ) -> Option<NodeId> {
        let eligible = |target| self.can_interact_for_seat(root, seat, target, Interaction::Focus);
        self.resolve_focus_for(id, FocusCause::Pointer, &eligible)
    }

    pub(crate) fn can_restore_command_focus(
        &self,
        root: NodeId,
        target: NodeId,
        closing: &[NodeId],
    ) -> bool {
        self.resolve_focus_for(target, FocusCause::Restored, &|id| {
            self.can_restore_command_target(root, id, closing)
        })
        .is_some()
    }

    fn refresh_focus_pseudo(&mut self, id: NodeId) {
        let mut state = PseudoState::empty();
        for (_, seat) in self
            .focus
            .seats
            .iter()
            .filter(|(_, seat)| seat.target == Some(id))
        {
            state.insert(PseudoState::FOCUSED);
            if seat.visible {
                state.insert(PseudoState::FOCUS_VISIBLE);
            }
            if seat.engaged {
                state.insert(PseudoState::ENGAGED);
            }
        }
        self.write_focus_pseudo(id, state);
    }

    fn remember_focus(&mut self, seat: SeatId, id: NodeId) {
        let Some(occupant) = self.occupant_id(id) else {
            return;
        };
        let mut next = Some(id);
        while let Some(root) = next {
            next = self.route_parent(root);
            if let Some(FocusRules {
                scope: Some(scope),
                roving_members,
                remembered,
                ..
            }) = self.focus.rules.get_mut(&root)
                && (scope.roving && roving_members.contains(&id)
                    || !scope.roving && scope.remember_last)
            {
                if seat == SeatId::PRIMARY {
                    scope.last_focused = Some(id);
                    *remembered = Some(occupant);
                } else {
                    self.note(root, Caps::FOCUS);
                    self.focus
                        .seats
                        .get_mut(seat)
                        .remembered
                        .insert(root, occupant);
                }
            }
        }
    }

    accessors! {
        /// Checks routed ancestry, active scopes, and edit permissions for an interaction.
        pub fn can_interact_in(&self, root: NodeId, id: NodeId, intent: Interaction) -> bool =
            self.can_interact_for_seat(root, SeatId::PRIMARY, id, intent);
        /// Checks eligibility for shared actions on a surface, including its applicable modal.
        /// Dispatch must also check the requesting seat with [`Self::can_interact_for_seat`].
        pub fn can_interact_on_surface(&self, root: NodeId, id: NodeId, intent: Interaction) -> bool =
            self.can_interact_in_scope(root, id, intent, self.active_modal_for(root, id).map(|modal| modal.root));
        /// Checks interaction using the specified seat's focus trap.
        pub fn can_interact_for_seat(&self, root: NodeId, seat: SeatId, id: NodeId, intent: Interaction) -> bool = {
            if self.containing_layer(id).is_some_and(|layer| !self.local_modal_allows_seat(layer, seat)) {
                return false;
            }
            let scope = match intent {
                Interaction::Pointer => None,
                Interaction::Restore => self.keyboard_layer_after_close(root, Some(id), &[]),
                _ => self.focus_boundary(root, seat, Some(id)),
            };
            if intent == Interaction::Pointer && !self.pointer_layer_allows(root, seat, id) { return false; }
            let opener = intent == Interaction::Activate && self.top_interactive_overlay_for(root, Some(id))
                .is_some_and(|layer| self.is_menu_activation_opener(layer.root, id));
            self.can_interact_in_scope(root, id, intent, scope.filter(|_| !opener))
        };
        fn can_interact_in_scope(&self, root: NodeId, id: NodeId, intent: Interaction, scope: Option<NodeId>) -> bool = {
            let mut reachable = false;
            (intent != Interaction::Edit || !self.eligibility(root).is_read_only())
                && (!matches!(intent, Interaction::Focus | Interaction::Restore) || self.eligibility(id).is_focus_eligible())
                && self.is_available(root) && self.interaction_mount_live(id) && self.ancestors(id).all(|node| {
                reachable |= node == root || self.layers.surface(node) == Some(root);
                self.eligibility(node).allows(intent)
                    && (!self.layers.is_layer_root(node) || self.layer_interaction_is_live(node))
            }) && reachable && scope.is_none_or(|scope| self.scope_contains(scope, id))
        };
        pub(crate) fn focus_trap(&self, root: NodeId, seat: SeatId) -> Option<NodeId> =
            self.focus_boundary(root, seat, self.seat_scope_target(root, seat));
        pub(crate) fn can_restore_command_target(&self, root: NodeId, target: NodeId, closing: &[NodeId]) -> bool = {
            if !closing.is_empty()
                && (self.surface_ancestors(target).chain(self.surface_ancestors(root)).any(|node| closing.contains(&node))
                    || self.containing_layer(target).is_some_and(|layer| self.logical_layer_ancestors(layer).any(|parent| closing.contains(&parent)))) {
                return false;
            }
            self.can_interact_in_scope(root, target, Interaction::Restore,
                self.keyboard_layer_after_close(root, Some(target), closing))
        };
        fn available_style(&self, id: NodeId) -> Option<&NodeFlags> =
            self.styles.flags.get(id).filter(|_| self.eligibility(id).is_interaction_branch());
        fn is_focusable(&self, id: NodeId, scope: NodeId, surface: NodeId, seat: SeatId) -> bool = self.can_focus(id)
            && self.is_within(id, scope) && self.can_interact_for_seat(surface, seat, id, Interaction::Focus);
        pub(super) fn focused_in(&self, root: NodeId, seat: SeatId) -> Option<NodeId> = self.focused_for_seat(seat).filter(|&id| self.is_within(id, root));
        fn navigation(&self, root: NodeId, seat: SeatId) -> (NodeId, Option<NodeId>, bool) = {
            let trap = self.focus_trap(root, seat);
            let scope = trap.unwrap_or(root);
            (scope, self.focused_in(scope, seat), trap.is_some())
        };
    }
    /// Lists the live retained tab stops in the seat's active sequential focus scope.
    /// Resolves forwarded focus and returns each target once, in forward Tab order.
    /// Reading the order leaves focus and pending logical navigation requests untouched.
    pub fn sequential_focus_order(&self, root: NodeId, seat: SeatId) -> Vec<NodeId> {
        let (scope, _, _) = self.navigation(root, seat);
        let eligible = |id| self.can_navigate_input_to(root, seat, id);
        let mut ranked = Vec::new();
        self.walk_tab(scope, seat, &eligible, &mut |_, rank, target| {
            if let Some(id) =
                target.and_then(|id| self.resolve_focus_for(id, FocusCause::Navigated, &eligible))
            {
                ranked.push((rank, id));
            }
        });
        if ranked.is_empty() && self.is_modal_container(scope) && eligible(scope) {
            return vec![scope];
        }
        ranked.sort_by_key(|&(rank, _)| rank);
        let mut seen = FxHashSet::default();
        ranked
            .into_iter()
            .filter_map(|(_, id)| seen.insert(id).then_some(id))
            .collect()
    }

    /// Advances the primary seat's sequential focus without dispatching a key event.
    pub fn tab_focus(&mut self, root: NodeId, backwards: bool) -> bool {
        self.tab_focus_for_seat(root, SeatId::PRIMARY, backwards)
    }

    /// Advances one seat's sequential focus within its live tab boundary.
    pub fn tab_focus_for_seat(&mut self, root: NodeId, seat: SeatId, backwards: bool) -> bool {
        self.reconcile_unprojectable_focus();
        let focused = self.focused_for_seat(seat);
        let step = LogicalFocusStep::Tab(if backwards {
            FocusDirection::Backward
        } else {
            FocusDirection::Forward
        });
        let anchored = focused.filter(|_| !backwards).and_then(|opener| {
            self.interactive_layers(root).rfind(|layer| {
                layer.kind == LayerKind::Popover
                    && !layer.block_shortcuts
                    && self
                        .layer_logical_opener(layer.root)
                        .is_some_and(|anchor| self.is_within(opener, anchor.node))
            })
        });
        if let Some(popup) = anchored
            && let Some(next) = self.tab_candidate(popup.root, None, false, false, seat, &|id| {
                self.can_navigate_input_to(root, seat, id)
            })
        {
            return self.navigate_focus_for_seat(root, seat, next);
        }
        let mut current = focused;
        let mut popup = self.top_popover(root, current);
        while let Some(panel) = popup {
            if let Some(from) = current
                && self.request_linked_logical_focus(root, seat, from, step, |tree, owner| {
                    tree.is_within(owner, panel)
                })
            {
                return true;
            }
            let eligible = |id| self.can_navigate_input_to(root, seat, id);
            if let Some(next) =
                self.tab_candidate(panel, current, backwards, false, seat, &eligible)
            {
                return self.navigate_focus_for_seat(root, seat, next);
            }
            let anchor = self.layer_logical_opener(panel).map(|opener| opener.node);
            current = self
                .layers
                .return_target(self, panel, seat)
                .filter(|&id| anchor.is_none_or(|anchor| self.is_within(id, anchor)))
                .or(anchor);
            if backwards
                && let Some(opener) = current
                && let Some(target) =
                    self.resolve_focus_for(opener, FocusCause::Navigated, &eligible)
            {
                return self.navigate_focus_for_seat(root, seat, target);
            }
            popup = current
                .filter(|&id| !self.is_within(id, panel))
                .and_then(|id| self.top_popover(root, Some(id)));
        }
        let trap = self.focus_boundary(root, seat, current);
        let scope = trap.unwrap_or(root);
        let current = current.filter(|&id| {
            self.is_within(id, scope)
                || self
                    .layers()
                    .layer(self.routed_root(id))
                    .is_some_and(|layer| layer.kind == LayerKind::Persistent)
                    && self.surface_ancestors(id).any(|node| node == scope)
        });
        if let Some(from) = current
            && self.request_linked_logical_focus(root, seat, from, step, |tree, owner| {
                tree.is_within(owner, scope)
            })
        {
            return true;
        }
        let eligible = |id| self.can_navigate_input_to(root, seat, id);
        let next = self.tab_candidate(scope, current, backwards, trap.is_some(), seat, &eligible);
        next.is_some_and(|id| self.navigate_focus_for_seat(root, seat, id)) || trap.is_some()
    }
    /// Advances sequential focus relative to a live position such as a roving group root.
    pub fn tab_focus_from(&mut self, root: NodeId, anchor: NodeId, backwards: bool) -> bool {
        self.tab_focus_from_for_seat(root, SeatId::PRIMARY, anchor, backwards)
    }

    /// Advances one seat's sequential focus relative to an anchor in its live tab boundary.
    pub fn tab_focus_from_for_seat(
        &mut self,
        root: NodeId,
        seat: SeatId,
        anchor: NodeId,
        backwards: bool,
    ) -> bool {
        self.reconcile_unprojectable_focus();
        let (scope, _, trap) = self.navigation(root, seat);
        if !self.is_within(anchor, scope) {
            return self.tab_focus_for_seat(root, seat, backwards);
        }
        let eligible = |id| self.can_navigate_input_to(root, seat, id);
        let next = self.tab_candidate(scope, Some(anchor), backwards, trap, seat, &eligible);
        next.is_some_and(|id| self.navigate_focus_for_seat(root, seat, id)) || trap
    }

    fn nearest_focus(
        &self,
        available: impl Fn(NodeId) -> bool,
        score: impl Fn(NodeId) -> Option<(bool, f32)>,
    ) -> Option<NodeId> {
        self.focus
            .candidates
            .iter()
            .copied()
            .filter(|&id| available(id) && self.can_focus(id))
            .filter_map(|id| Some((score(id)?, id)))
            .min_by(|(a, lhs), (b, rhs)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(lhs.cmp(rhs)))
            .map(|(_, id)| id)
    }
    pub(crate) fn recover_focus(&mut self, unavailable: NodeId) {
        self.recover_focus_where(unavailable, |tree, id| tree.is_within(id, unavailable));
    }

    pub(crate) fn recover_focus_where(
        &mut self,
        unavailable: NodeId,
        matches: impl Fn(&Self, NodeId) -> bool,
    ) {
        self.recover_focus_excluding(unavailable, matches, |tree, id| {
            tree.is_within(id, unavailable)
        });
    }

    fn recover_focus_excluding(
        &mut self,
        unavailable: NodeId,
        matches: impl Fn(&Self, NodeId) -> bool,
        excluded: impl Fn(&Self, NodeId) -> bool,
    ) {
        let focused: SmallVec<[_; 1]> = self
            .focused_seats()
            .filter(|&(_, id)| matches(self, id))
            .collect();
        for (seat, old) in focused {
            let root = self
                .focus_surface(seat)
                .unwrap_or_else(|| self.interaction_root(old));
            self.restore_focus(root, seat, old, unavailable, &excluded);
        }
    }
    /// Restores focus after a batch of interaction resets, skipping the reset targets.
    pub fn recover_reset_focus(
        &mut self,
        seat: SeatId,
        old: NodeId,
        reset: impl Fn(NodeId) -> bool,
    ) {
        if self.focused_for_seat(seat).is_none() {
            let root = self
                .focus_surface(seat)
                .unwrap_or_else(|| self.interaction_root(old));
            self.restore_focus(root, seat, old, old, |tree, id| {
                reset(id) || tree.is_within(id, old)
            });
        }
    }

    pub(super) fn is_restorable_focus(
        &self,
        root: NodeId,
        seat: SeatId,
        id: NodeId,
        allowed: &impl Fn(NodeId) -> bool,
    ) -> bool {
        let can_restore = |id| self.can_interact_for_seat(root, seat, id, Interaction::Restore);
        allowed(id)
            && self
                .resolve_focus_for(id, FocusCause::Restored, &can_restore)
                .is_some_and(|target| target == id || allowed(target))
    }

    pub(super) fn restore_focus(
        &mut self,
        root: NodeId,
        seat: SeatId,
        old: NodeId,
        unavailable: NodeId,
        excluded: impl Fn(&Self, NodeId) -> bool,
    ) {
        let allowed = |tree: &Self, id| !excluded(tree, id);
        let explicit = self
            .scope_return_targets(old, unavailable)
            .chain(
                self.focus
                    .rules
                    .get(&old)
                    .and_then(|rules| rules.recovery)
                    .filter(|occupant| occupant.is_live_in(self))
                    .map(|occupant| occupant.node),
            )
            .find(|&target| self.is_restorable_focus(root, seat, target, &|id| allowed(self, id)));
        let address = self.focus_address(old, seat);
        if self.try_restore_focus_address(root, seat, explicit, &[&address], allowed) {
            return;
        }
        self.restore_parent_focus(root, seat, &address, unavailable, excluded);
    }

    pub(super) fn try_restore_focus_address(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        explicit: Option<NodeId>,
        openers: &[&FocusAddress],
        allowed: impl Fn(&Self, NodeId) -> bool,
    ) -> bool {
        let live = openers.iter().filter_map(|address| {
            let node = address.live_node(self)?;
            address
                .logical
                .as_ref()
                .is_none_or(|item| item.owner.node != node)
                .then_some(node)
        });
        let target = explicit
            .into_iter()
            .chain(live)
            .find(|&id| self.is_restorable_focus(surface, seat, id, &|id| allowed(self, id)));
        if let Some(id) = target
            && self.focus_in(surface, seat, Some(id), FocusCause::Restored)
        {
            return true;
        }
        let logical = openers
            .iter()
            .filter_map(|address| address.logical.as_ref())
            .find(|item| {
                item.owner.is_live_in(self)
                    && allowed(self, item.owner.node)
                    && self.accepts_focus_cause(item.owner.node, FocusCause::Restored)
                    && self.can_interact_for_seat(
                        surface,
                        seat,
                        item.owner.node,
                        Interaction::Restore,
                    )
            });
        let Some(item) = logical else {
            return false;
        };
        if !self.restore_focus_directly(surface, seat, item.owner.node) {
            return false;
        }
        self.focus.restores.retain(|request| request.seat != seat);
        self.note(item.owner.node, Caps::FOCUS);
        self.note(surface, Caps::FOCUS);
        self.focus.restores.push(LogicalFocusRestore {
            surface,
            seat,
            owner: item.owner.node,
            key: item.row.key.clone(),
            previous_index: item.row.index,
            previous_parent: item.row.parent.clone(),
            occupant: item.owner,
        });
        self.request_anim_frame(surface);
        true
    }

    pub(super) fn restore_parent_focus(
        &mut self,
        root: NodeId,
        seat: SeatId,
        address: &FocusAddress,
        unavailable: NodeId,
        excluded: impl Fn(&Self, NodeId) -> bool,
    ) {
        let layer = self
            .layer_input_scope_for(root, Some(address.node))
            .filter(|&id| !excluded(self, id));
        let boundary = layer.unwrap_or(root);
        let old = address.node;
        let current_scopes = self
            .route_parent(unavailable)
            .filter(|_| unavailable != old)
            .into_iter()
            .flat_map(|parent| self.scopes(parent));
        let captured_scopes = address.scopes.iter().filter_map(|occupant| {
            let rule = self.focus_scope(occupant.node)?;
            (unavailable == old && occupant.is_live_in(self)).then_some((occupant.node, rule))
        });
        let scopes = current_scopes
            .chain(captured_scopes)
            .filter(|&(scope, _)| {
                self.is_within(scope, boundary)
                    || layer.is_none() && self.layers.surface(self.routed_root(scope)) == Some(root)
            })
            .map(|(scope, rule)| (scope, Some(rule)))
            .chain([(boundary, None)]);
        let [x, y] = address.rect.map_or_else(
            || self.center(old),
            |rect| [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5],
        );
        let distance = |id| {
            let [cx, cy] = self.center(id);
            // Prefer surviving candidates that already have committed layout geometry
            // over freshly spawned nodes sitting unlaid-out at their parent's origin.
            let unlaid_out = !self
                .links
                .get(id)
                .is_some_and(|links| links.capabilities().contains(Caps::LAID_OUT));
            Some((unlaid_out, (cx - x).powi(2) + (cy - y).powi(2)))
        };
        let mut next = None;
        let mut exhausted_scope = None;
        for (scope, rule) in scopes {
            let allowed = |id| {
                self.kind(id).is_some()
                    && !excluded(self, id)
                    && exhausted_scope.is_none_or(|old| !self.is_within(id, old))
                    && self.is_within(id, scope)
            };
            let restorable = |id| self.is_restorable_focus(root, seat, id, &allowed);
            let eligible = |id| {
                rule.is_none_or(|rule| !rule.roving || rule.tab_order.contains(&id))
                    && restorable(id)
            };
            let nearest = if let Some(rule) = rule.filter(|rule| rule.roving) {
                rule.tab_order
                    .iter()
                    .copied()
                    .filter(|&id| restorable(id))
                    .filter_map(|id| Some((distance(id)?, id)))
                    .min_by(|(lhs, _), (rhs, _)| lhs.0.cmp(&rhs.0).then(lhs.1.total_cmp(&rhs.1)))
                    .map(|(_, id)| id)
            } else {
                self.nearest_focus(eligible, distance)
            };
            next = nearest
                .or_else(|| {
                    self.focus
                        .seats
                        .get(seat)?
                        .history
                        .iter()
                        .rev()
                        .filter(|occupant| occupant.is_live_in(self))
                        .map(|occupant| occupant.node)
                        .find(|&id| eligible(id))
                })
                .or_else(|| (self.is_modal_container(scope) && eligible(scope)).then_some(scope));
            if next.is_some() || scope == boundary || !rule.is_some_and(|r| r.roving && !r.trap) {
                break;
            }
            exhausted_scope = Some(scope);
        }
        self.focus_in(root, seat, next, FocusCause::Restored);
    }

    pub(super) fn scope_return_targets(
        &self,
        from: NodeId,
        boundary: NodeId,
    ) -> impl Iterator<Item = NodeId> + '_ {
        self.scopes(from)
            .take_while(move |&(scope, _)| self.is_within(scope, boundary))
            .filter_map(|(node, _)| self.scope_return_target(node))
    }
    pub(crate) fn remove_focus_node(&mut self, id: NodeId) {
        self.layers.roots.remove(&id);
        self.forget_declarative_portal(id);
        self.layers.next_command_openers.remove(&id);
        self.layers.outside_exempt.remove(&id);
        self.scope_tree.retire_node(id);
        self.focus.retire_occupant(id);
        self.focus.candidates.remove(&id);
        self.focus.autofocus.remove(&id);
        self.focus.rules.remove(&id);
        self.focus.seats.remove_surface(id);
    }

    fn has_role(&self, id: NodeId, role: SemanticsRole) -> bool {
        self.authored_semantics(id)
            .is_some_and(|node| node.role == role)
    }

    fn radio_options(&self, group: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.inline_children(group)
            .filter(|&id| self.has_role(id, SemanticsRole::RadioButton) && self.can_focus(id))
    }

    fn walk_tab(
        &self,
        id: NodeId,
        seat: SeatId,
        eligible: &impl Fn(NodeId) -> bool,
        visit: &mut impl FnMut(NodeId, i32, Option<NodeId>),
    ) {
        let mut pending: SmallVec<[NodeId; 16]> = smallvec::smallvec![id];
        while let Some(id) = pending.pop() {
            if self.available_style(id).is_none() {
                continue;
            }
            let rank = self.tab_rank(id);
            if self.has_role(id, SemanticsRole::RadioGroup) {
                let mut options = self.radio_options(id).filter(|&id| eligible(id));
                let first = options.next();
                let active = first
                    .into_iter()
                    .chain(options)
                    .find(|&id| self.pseudo_state(id).contains(PseudoState::CHECKED));
                visit(id, rank, active.or(first));
            } else if let Some(rules) = self.focus.rules.get(&id)
                && let Some(scope) = self.focus_scope(id)
                && (scope.roving || !scope.tab_order.is_empty())
            {
                let available = |child| {
                    self.is_within(child, id)
                        && self.available_style(child).is_some()
                        && eligible(child)
                        && (self.can_focus(child) || self.forwarded_focus(child, eligible) != child)
                };
                if scope.roving {
                    let active = self.remembered_focus(id, seat);
                    let radio = self
                        .control_semantics
                        .get(id)
                        .is_some_and(|semantics| semantics.role == SemanticsRole::RadioGroup);
                    let active = if radio {
                        scope.tab_order.iter().copied().find(|&child| {
                            available(child)
                                && self.pseudo_state(child).contains(PseudoState::CHECKED)
                        })
                    } else {
                        active.filter(|child| {
                            rules.roving_members.contains(child) && available(*child)
                        })
                    };
                    let active = active.or_else(|| {
                        scope
                            .tab_order
                            .iter()
                            .copied()
                            .find(|&child| available(child))
                    });
                    // The scope keeps its place in the walk even when it has no eligible member.
                    visit(id, rank, active);
                } else {
                    for &child in scope.tab_order.iter().filter(|&&child| available(child)) {
                        visit(child, rank, Some(child));
                    }
                }
            } else {
                let tab_stop =
                    self.can_focus(id) && eligible(id) && self.forwarded_focus(id, eligible) == id;
                visit(id, rank, tab_stop.then_some(id));
                pending.extend(
                    self.children(id)
                        .iter()
                        .copied()
                        .filter(|&child| {
                            self.layers()
                                .layer(child)
                                .is_none_or(|layer| layer.kind == LayerKind::Persistent)
                        })
                        .rev(),
                );
            }
        }
    }
    fn tab_candidate(
        &self,
        scope: NodeId,
        current: Option<NodeId>,
        backwards: bool,
        wrap: bool,
        seat: SeatId,
        eligible: &impl Fn(NodeId) -> bool,
    ) -> Option<NodeId> {
        let current = current.map(|id| {
            let (position, rank_node) = self
                .ancestors(id)
                .take_while(|&node| node != scope)
                .chain([scope])
                .filter_map(|node| {
                    if self.has_role(node, SemanticsRole::RadioGroup) {
                        return Some((node, node));
                    }
                    let rules = self.focus_scope(node)?;
                    if rules.roving {
                        Some((node, node))
                    } else {
                        rules
                            .tab_order
                            .iter()
                            .copied()
                            .find(|&member| {
                                member == id
                                    || (self.is_within(id, member)
                                        && self.forwarded_focus(member, eligible) == id)
                            })
                            .map(|member| (member, node))
                    }
                })
                .last()
                .unwrap_or((id, id));
            (position, self.tab_rank(rank_node))
        });
        let mut best = None;
        let mut passed_current = false;
        self.walk_tab(scope, seat, eligible, &mut |position, rank, target| {
            let wraps = current.is_some_and(|(anchor, old_rank)| {
                let here = position == anchor;
                passed_current |= here;
                here || (rank > old_rank || rank == old_rank && passed_current) == backwards
            });
            let key = (wraps, if backwards { -rank } else { rank });
            if let Some(id) = target
                && (wrap || !wraps)
                && best.is_none_or(|(other, _)| key < other || backwards && key == other)
            {
                best = Some((key, id));
            }
        });
        best.map(|(_, id)| id)
            .or_else(|| (self.is_modal_container(scope) && eligible(scope)).then_some(scope))
    }
    fn navigate_to(&mut self, root: NodeId, seat: SeatId, next: Option<NodeId>) -> bool {
        // Spatial navigation calls this after explicit links, viewport and radio handling.
        // A combobox option step and a continuation outside input dispatch use `next` directly.
        if !self.focus.logical_targets.is_empty()
            && self.current_input_seat() == Some(seat)
            && let Some(direction) = self.input_navigation()
            && let Some(from) = self.focused_for_seat(seat)
            && self.request_linked_logical_focus(
                root,
                seat,
                from,
                LogicalFocusStep::Spatial(direction),
                |tree, owner| tree.logical_direction_allows(root, seat, from, owner, direction),
            )
        {
            return true;
        }
        next.is_some_and(|id| self.navigate_focus_for_seat(root, seat, id))
    }

    fn logical_direction_allows(
        &self,
        root: NodeId,
        seat: SeatId,
        from: NodeId,
        owner: NodeId,
        direction: NavDirection,
    ) -> bool {
        let axis = match direction {
            NavDirection::Left | NavDirection::Right => NavTrap::HORIZONTAL,
            NavDirection::Up | NavDirection::Down => NavTrap::VERTICAL,
            _ => NavTrap::all(),
        };
        let scope = self.focus_trap(root, seat).unwrap_or_else(|| {
            self.routed_layer_scope(root, from)
                .map_or(root, |layer| layer.node)
        });
        self.scope_contains(scope, owner)
            && self
                .ancestors(from)
                .take_while(|&node| node != scope)
                .all(|node| {
                    !self.focus_scope_policy(node).dir_nav.intersects(axis)
                        || self.is_within(owner, node)
                })
    }

    pub(super) fn can_navigate_input_to(&self, root: NodeId, seat: SeatId, id: NodeId) -> bool {
        self.input_route_policy_for_seat(root, seat, id).allows_ui()
            && self.can_interact_for_seat(root, seat, id, Interaction::Focus)
    }

    /// Reveals a rectangle in the same untransformed layout coordinates as [`Self::bounds`].
    pub(crate) fn reveal_in_scroll_ancestors(
        &mut self,
        root: NodeId,
        id: NodeId,
        local_rect: Rect,
    ) -> bool {
        self.reveal_rect_aligned(root, id, local_rect, [RevealAlignment::Nearest; 2])
    }

    pub(crate) fn reveal_rect_aligned(
        &mut self,
        root: NodeId,
        id: NodeId,
        local_rect: Rect,
        alignment: [RevealAlignment; 2],
    ) -> bool {
        let Some(boundary) = self
            .ancestors(id)
            .find(|&node| node == root || self.layers.surface(node) == Some(root))
        else {
            return false;
        };

        let mut changed = false;
        let mut node = id;
        let mut transform = TransformSpace::IDENTITY;
        let margin = self.styles.scroll_margins.get(id).map(|&edges| {
            let bounds = self.bounds(id).unwrap_or(local_rect);
            self.resolve_signed_insets(id, edges, bounds)
        });
        while let Some(parent) = self.route_parent(node).filter(|_| node != boundary) {
            if let Some(local) = self
                .bounds(node)
                .and_then(|bounds| self.resting_space_for_bounds(node, bounds))
            {
                transform = local.compose(transform);
            }
            if self.styles.flags[parent].scrolls()
                && let Some(projected) = transform.bounds(local_rect)
            {
                let axes = self.styles.flags[parent].scroll_axes();
                let bounds = self.bounds(parent).unwrap_or_default();
                let view = self
                    .child_clip_shape(parent, bounds)
                    .map_or(bounds, |shape| shape.resolve(None).bounds);
                let view = self
                    .styles
                    .scroll_paddings
                    .get(parent)
                    .map_or(view, |&edges| {
                        let padding = self.resolve_hit_slop(parent, edges, view);
                        Rect::new(
                            view.x + padding.left,
                            view.y + padding.top,
                            (view.width - padding.left - padding.right).max(0.0),
                            (view.height - padding.top - padding.bottom).max(0.0),
                        )
                    });
                let projected = margin.map_or(projected, |margin| {
                    Rect::new(
                        projected.x - margin.left,
                        projected.y - margin.top,
                        projected.width + margin.left + margin.right,
                        projected.height + margin.top + margin.bottom,
                    )
                });
                let rtl = self.resolved_layout_direction(parent).is_rtl();
                // Applying the clamped offset can pin a header or footer for
                // the first time. Correct once against the refreshed bands.
                for _ in 0..=usize::from(self.has_sticky_nodes()) {
                    let scroll = self.scene_scroll_offset(parent).map(|offset| -offset);
                    let item = projected.translated(scroll);
                    let view = rect_axes(self.sticky_reveal_view(parent, id, item, view));
                    let item = rect_axes(item);
                    let delta = std::array::from_fn(|axis| {
                        if !axes[axis] {
                            return 0.0;
                        }
                        let [view_start, view_extent] = view[axis];
                        let [item_start, item_extent] = item[axis];
                        let start = item_start - view_start;
                        let end = start + item_extent - view_extent;
                        match alignment[axis] {
                            RevealAlignment::Start if axis == 0 && rtl => end,
                            RevealAlignment::End if axis == 0 && rtl => start,
                            RevealAlignment::Start => start,
                            RevealAlignment::End => end,
                            // Fit the smaller interval inside the larger one.
                            RevealAlignment::Nearest if start.is_finite() && end.is_finite() => {
                                0.0_f32.clamp(start.min(end), start.max(end))
                            }
                            RevealAlignment::Nearest => 0.0,
                        }
                    });
                    if delta == [0.0; 2] || !self.reveal_scroll_by(parent, delta) {
                        break;
                    }
                    changed = true;
                }
            }
            // Project the original rectangle into the next viewport using the clamped offset.
            let offset = self.scene_scroll_offset(parent);
            if offset != [0.0; 2] {
                transform =
                    TransformSpace::Affine(Affine2d::translation(offset.map(|offset| -offset)))
                        .compose(transform);
            }
            node = parent;
        }
        changed
    }
}

impl UiTree {
    accessors! {
        fn tab_rank(&self, id: NodeId) -> i32 = self.styles.tab_indices.get(id).copied().filter(|&i| i > 0).unwrap_or(i32::MAX);
        /// Returns the retained focus policy of a node.
        pub fn focus_mode(&self, id: NodeId) -> FocusMode = self.input.control_focus_modes.get(id).copied()
            .unwrap_or_else(|| self.styles.flags.get(id).map_or(FocusMode::None, |style| style.focus_mode()));
        /// Sets a controller's focus-policy override. `None` restores the node's authored policy.
        pub fn set_control_focus_mode(&mut self, id: NodeId, mode: Option<FocusMode>) -> () = {
            if self.kind(id).is_none() || self.input.control_focus_modes.get(id).copied() == mode { return; }
            let previous = self.focus_mode(id);
            self.note(id, Caps::INPUT);
            if let Some(mode) = mode { self.input.control_focus_modes.insert(id, mode); }
            else { self.input.control_focus_modes.remove(id); }
            self.effective_focus_policy_changed(id, previous);
        };
        fn can_focus(&self, id: NodeId) -> bool = self.focus_mode(id) == FocusMode::All
            && self.styles.tab_indices.get(id).is_none_or(|&index| index >= 0);
        pub(crate) fn accepts_pointer_focus(&self, id: NodeId) -> bool = self.accepts_focus_cause(id, FocusCause::Pointer);
        pub(crate) fn accepts_accessibility_focus(&self, id: NodeId) -> bool = self.styles.flags.get(id).is_some_and(|style| style.display() != Display::Contents)
            && (matches!(self.focus_mode(id), FocusMode::All | FocusMode::Accessibility)
                || self.control_focus_when_disabled(id) || self.is_modal_container(id));
        fn accepts_focus_cause(&self, id: NodeId, cause: FocusCause) -> bool = self.is_modal_container(id) || match cause {
            FocusCause::Navigated => self.can_focus(id),
            FocusCause::Pointer => matches!(self.focus_mode(id), FocusMode::All | FocusMode::Click),
            FocusCause::Accessibility => self.accepts_accessibility_focus(id),
            FocusCause::Programmatic | FocusCause::Restored => self.focus_mode(id) != FocusMode::None,
        };
    }

    pub(crate) fn effective_focus_policy_changed(&mut self, id: NodeId, previous: FocusMode) {
        if self.focus_mode(id) == previous {
            return;
        }
        self.invalidate_auto_hit(id);
        self.update_focus_candidate(id);
        self.mark_semantics(id);
        if previous != FocusMode::None && !self.accepts_focus_cause(id, FocusCause::Restored) {
            let is_node = |_: &Self, node| node == id;
            self.recover_focus_excluding(id, is_node, is_node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle, behaviors::Layer};

    fn focusable(tree: &mut UiTree, parent: NodeId) -> NodeId {
        tree.spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap()
    }

    #[test]
    fn logical_jump_survives_only_internal_retirement() {
        use crate::{
            InputEvent, OpenPresentation,
            layout::{LayoutPass, ViewportMetrics},
        };
        #[derive(Debug, Clone, Copy)]
        enum Event {
            Rotate,
            RotateParent,
            Remove,
            Batch,
            AllChildren,
            Reselect,
            Hidden,
            Disabled,
            AriaHidden,
            Sibling,
            Outside,
            Clear,
            Modal,
            Trap,
            Blur,
            Seat,
            Owner,
            Unmount,
            Suspend,
            Surface,
        }
        use Event::*;
        for event in [
            Rotate,
            RotateParent,
            Remove,
            Batch,
            AllChildren,
            Reselect,
            Hidden,
            Disabled,
            AriaHidden,
            Sibling,
            Outside,
            Clear,
            Modal,
            Trap,
            Blur,
            Seat,
            Owner,
            Unmount,
            Suspend,
            Surface,
        ] {
            let mut tree = UiTree::new();
            let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
            let owner = focusable(&mut tree, surface);
            if matches!(event, Surface) {
                tree.set_control_focus_mode(owner, Some(FocusMode::None));
            }
            let row = focusable(&mut tree, owner);
            let child = focusable(&mut tree, row);
            let sibling = focusable(&mut tree, owner);
            let outside = focusable(&mut tree, surface);
            let seat = SeatId::PRIMARY;
            assert!(tree.set_focus_in(surface, child));
            let request = tree
                .request_logical_focus(surface, seat, owner, "far".into())
                .unwrap();
            match event {
                Rotate => {
                    tree.retire_occupant(child).unwrap();
                }
                RotateParent => {
                    tree.retire_occupant(row).unwrap();
                }
                Remove => assert!(tree.remove_subtree(row)),
                Batch => tree.remove_child_subtrees(owner, &[row, sibling]).unwrap(),
                AllChildren => assert_eq!(tree.remove_children(owner).unwrap(), 2),
                Hidden => tree
                    .node_mut(row)
                    .unwrap()
                    .edit_style(|style| style.display = Display::None)
                    .unwrap(),
                Disabled => tree.set_pseudo_state(row, PseudoState::DISABLED, true),
                AriaHidden => {
                    assert!(tree.set_aria_hidden(row, true));
                }
                Suspend => tree.suspend_input(row),
                _ => {
                    tree.reset_virtual_subtrees([row]);
                    tree.retire_reset_occupant(row).unwrap();
                    assert!(tree.pending_logical_focus(surface, seat, owner).is_some());
                }
            }
            match event {
                Reselect => assert!(tree.navigate_focus_for_seat(surface, seat, owner)),
                Sibling => assert!(tree.navigate_focus_for_seat(surface, seat, sibling)),
                Outside => assert!(tree.set_focus_in(surface, outside)),
                Clear => tree.clear_focus_for_seat(seat),
                Modal => {
                    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
                    focusable(&mut tree, modal);
                    tree.open_presentation(OpenPresentation::surface(
                        surface,
                        Layer::new(modal, LayerKind::Modal),
                    ))
                    .unwrap();
                    assert!(tree.close_layer(modal));
                }
                Trap => {
                    tree.set_focus_scope(
                        owner,
                        Some(FocusScope {
                            trap: true,
                            ..Default::default()
                        }),
                    );
                    tree.set_focus_scope(owner, None);
                }
                Blur => {
                    for active in [false, true] {
                        let _ = tree.dispatch(
                            surface,
                            InputEvent::WindowFocus(active),
                            Default::default(),
                        );
                    }
                }
                Seat => {
                    tree.retire_input_seat(seat);
                }
                Owner => {
                    tree.retire_occupant(owner).unwrap();
                }
                Unmount => assert!(tree.remove_subtree(owner)),
                Surface => {
                    assert_eq!(tree.focused(), None);
                    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
                    tree.note_seat_surface(other, seat);
                    tree.note_seat_surface(surface, seat);
                }
                Suspend | Hidden | Disabled | AriaHidden => {
                    assert_ne!(tree.focused(), Some(child), "{event:?}");
                    assert!(
                        !tree.focus.logical_requests.contains_key(&seat),
                        "{event:?}"
                    );
                    tree.remove_child_subtrees(owner, &[row]).unwrap();
                }
                Rotate | RotateParent | Remove | Batch | AllChildren => {}
            }
            let valid = matches!(event, Rotate | RotateParent | Remove | Batch | AllChildren);
            assert_eq!(
                tree.pending_logical_focus(surface, seat, owner).is_some(),
                valid,
                "{event:?}"
            );
            if valid {
                assert_eq!(tree.focused(), Some(owner));
            }
            let target = if tree.kind(owner).is_some() {
                focusable(&mut tree, owner)
            } else {
                outside
            };
            tree.set_logical_focus_item(target, owner, "far".into(), 7420);
            tree.layout(LayoutPass::new(ViewportMetrics::new([320., 240.])));
            let before = tree.focused();
            let occupant = tree.occupant_id(target).unwrap();
            assert_eq!(
                tree.complete_logical_focus(surface, seat, request, occupant),
                valid,
                "{event:?}"
            );
            assert_eq!(tree.focused(), if valid { Some(target) } else { before });
        }
    }

    #[test]
    fn parked_jump_keeps_only_the_same_enclosing_trap() {
        use crate::{
            OpenPresentation,
            layout::{LayoutPass, ViewportMetrics},
        };
        #[derive(Debug, Clone, Copy)]
        enum Barrier {
            Scope,
            LocalModal,
            ReplaceScope,
            CloseModal,
            InnerScope,
        }
        use Barrier::*;
        for barrier in [Scope, LocalModal, ReplaceScope, CloseModal, InnerScope] {
            let mut tree = UiTree::new();
            let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
            let mount = focusable(&mut tree, surface);
            let lifetime = std::sync::Arc::new(());
            tree.set_mount_interaction_limits(mount, std::sync::Arc::downgrade(&lifetime), 1, 1)
                .unwrap();
            let boundary = focusable(&mut tree, mount);
            let owner = focusable(&mut tree, boundary);
            tree.set_control_focus_mode(owner, Some(FocusMode::None));
            let row = focusable(&mut tree, owner);
            let target = focusable(&mut tree, owner);
            let trap = || {
                Some(FocusScope {
                    trap: true,
                    ..Default::default()
                })
            };
            let open = OpenPresentation::surface(surface, Layer::new(boundary, LayerKind::Modal));
            match barrier {
                InnerScope => tree.set_focus_scope(row, trap()),
                Scope | ReplaceScope => tree.set_focus_scope(boundary, trap()),
                LocalModal | CloseModal => {
                    tree.open_presentation(open).unwrap();
                }
            }
            let seat = SeatId::PRIMARY;
            assert!(tree.set_focus_in(surface, row));
            let request = tree.request_logical_focus(surface, seat, owner, "far".into());
            if matches!(barrier, InnerScope) {
                assert!(request.is_none());
                continue;
            }
            let request = request.unwrap();
            tree.reset_virtual_subtrees([row]);
            assert_eq!(tree.focused(), None);
            assert_eq!(
                tree.pending_logical_focus(surface, seat, owner),
                Some((request, "far")),
                "{barrier:?}"
            );
            match barrier {
                ReplaceScope => {
                    tree.set_focus_scope(boundary, None);
                    tree.set_focus_scope(boundary, trap());
                }
                CloseModal => {
                    assert!(tree.close_layer(boundary));
                }
                _ => {}
            }
            tree.set_logical_focus_item(target, owner, "far".into(), 742);
            tree.layout(LayoutPass::new(ViewportMetrics::new([320., 240.])));
            let valid = matches!(barrier, Scope | LocalModal);
            assert_eq!(
                tree.complete_logical_focus(
                    surface,
                    seat,
                    request,
                    tree.occupant_id(target).unwrap()
                ),
                valid,
                "{barrier:?}"
            );
            if valid {
                assert_eq!(tree.focused(), Some(target));
            }
        }
    }

    #[test]
    fn parked_jump_is_cancelled_at_window_blur_even_without_dispatch() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let owner = focusable(&mut tree, surface);
        tree.set_control_focus_mode(owner, Some(FocusMode::None));
        let row = focusable(&mut tree, owner);
        let seat = SeatId(1);
        assert!(tree.set_focus_for_seat(surface, seat, row));
        tree.request_logical_focus(surface, seat, owner, "far".into())
            .unwrap();
        tree.reset_virtual_subtrees([row]);
        assert!(tree.pending_logical_focus(surface, seat, owner).is_some());
        tree.change_window_focus(surface, false);
        assert!(!tree.focus.logical_requests.contains_key(&seat));
        tree.change_window_focus(surface, true);
        assert!(tree.pending_logical_focus(surface, seat, owner).is_none());
    }

    #[test]
    fn control_focus_mode_updates_candidate_membership() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        assert!(!tree.focus.candidates.contains(&node));

        tree.set_control_focus_mode(node, Some(FocusMode::All));
        assert!(tree.focus.candidates.contains(&node));
        tree.set_control_focus_mode(node, None);
        assert!(!tree.focus.candidates.contains(&node));
    }

    #[test]
    fn mount_and_surface_modal_boundaries_stop_blocking_as_soon_as_exit_starts() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mount = tree
            .spawn_child(surface, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let inside = focusable(&mut tree, mount);
        let outside = focusable(&mut tree, surface);
        let local = tree
            .spawn_child(mount, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let local_item = focusable(&mut tree, local);
        let global = tree.spawn(NodeKind::Box, NodeStyle::default());
        let lifetime = std::sync::Arc::new(());
        tree.set_mount_interaction_limits(mount, std::sync::Arc::downgrade(&lifetime), 1, 1)
            .unwrap();
        assert!(tree.set_focus_in(surface, inside));
        assert!(tree.set_focus_for_seat(surface, SeatId(1), outside));
        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(local, LayerKind::Modal),
        ))
        .unwrap();
        assert_eq!(tree.active_modal_for(surface, inside).unwrap().root, local);
        assert!(tree.active_modal_for(surface, outside).is_none());
        assert!(tree.has_interactive_modal(surface));
        assert_eq!(tree.focused(), Some(local_item));
        assert_eq!(tree.focused_for_seat(SeatId(1)), Some(outside));
        for intent in [Interaction::Focus, Interaction::Pointer] {
            assert!(!tree.can_interact_in(surface, inside, intent));
            assert!(tree.can_interact_in(surface, outside, intent));
        }
        assert!(!tree.can_restore_command_target(surface, inside, &[]));
        assert!(tree.can_restore_command_target(surface, inside, &[local]));

        tree.set_exit_transition(local, true);
        assert!(tree.start_exit(local));
        assert!(tree.layers().contains(local));
        assert_eq!(tree.focused(), Some(inside));
        assert!(tree.active_modal_for(surface, inside).is_none());
        assert!(!tree.has_interactive_modal(surface));
        assert!(tree.can_interact_in(surface, inside, Interaction::Pointer));

        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(global, LayerKind::Modal),
        ))
        .unwrap();
        assert_eq!(tree.active_modal_for(surface, inside).unwrap().root, global);
        assert_eq!(
            tree.active_modal_for(surface, outside).unwrap().root,
            global
        );
        assert!(tree.has_interactive_modal(surface));
        assert!(!tree.can_restore_command_target(surface, inside, &[local]));
        assert!(!tree.can_interact_in(surface, outside, Interaction::Pointer));
        tree.set_exit_transition(global, true);
        assert!(tree.start_exit(global));
        assert!(tree.layers().contains(global));
        assert!(!tree.has_interactive_modal(surface));
        assert!(tree.can_interact_in(surface, inside, Interaction::Pointer));
        assert!(tree.can_interact_in(surface, outside, Interaction::Pointer));
        assert_eq!(tree.focused(), Some(inside));
        assert_eq!(tree.focused_for_seat(SeatId(1)), Some(outside));
    }

    #[test]
    fn clearing_rules_releases_the_sparse_entry_only_after_the_last_rule() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_focus_scope(node, None);
        tree.set_focus_recovery(node, FocusRecovery::default());
        tree.set_nav_neighbors(node, None);
        assert!(tree.focus.rules.is_empty());

        tree.set_focus_scope(node, Some(FocusScope::default()));
        tree.set_focus_recovery(node, FocusRecovery { target: Some(node) });
        tree.set_nav_neighbors(node, Some(NavNeighbors::default()));
        tree.set_nav_trap(node, NavTrap::VERTICAL);
        tree.set_forward_focus(node, Some(NavTarget::Key("child".into())));
        tree.set_focus_scope(node, None);
        tree.set_focus_recovery(node, FocusRecovery::default());
        assert!(tree.focus.rules[&node].neighbors.is_some());
        tree.set_nav_neighbors(node, None);
        tree.set_nav_trap(node, NavTrap::empty());
        assert!(tree.focus.rules[&node].forward.is_some());
        tree.set_forward_focus(node, None);
        assert!(tree.focus.rules.is_empty());
    }

    #[test]
    fn blur_event_preserves_origin_surface_on_cross_surface_dispatch() {
        let mut tree = UiTree::new();
        let surface_a = tree.spawn(NodeKind::Box, NodeStyle::default());
        let surface_b = tree.spawn(NodeKind::Box, NodeStyle::default());
        let focusable = NodeStyle::default().with(|style| style.focus_mode = FocusMode::All);
        let first = tree
            .spawn_child(surface_a, NodeKind::Box, focusable.clone())
            .unwrap();
        let second = tree
            .spawn_child(surface_b, NodeKind::Box, focusable)
            .unwrap();
        tree.set_event_actions(first, &[(crate::EventKind::Blur, ActionId(1))]);
        assert!(tree.set_focus_in(surface_a, first));
        let _ = tree.drain_actions().count();

        tree.with_input_origin(surface_b, SeatId::PRIMARY, |tree| {
            assert!(tree.focus_in(
                surface_b,
                SeatId::PRIMARY,
                Some(second),
                FocusCause::Pointer
            ));
        });
        let blurs: Vec<_> = tree
            .drain_actions()
            .filter_map(|action| match action {
                crate::UiAction::Trigger {
                    source,
                    action,
                    surface,
                    ..
                } => Some((source, action, surface.root)),
                _ => None,
            })
            .collect();
        assert_eq!(blurs, vec![(first, ActionId(1), surface_a)]);
    }

    #[test]
    fn distance_focus_recovery_prefers_laid_out_survivor_over_unlaid_out_spawned_child() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let container = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let focusable = NodeStyle::default().with(|s| s.focus_mode = FocusMode::All);
        let focused = tree
            .spawn_child(container, NodeKind::Box, focusable.clone())
            .unwrap();
        let survivor = tree
            .spawn_child(container, NodeKind::Box, focusable.clone())
            .unwrap();

        tree.set_bounds(root, crate::Rect::new(0.0, 0.0, 1000.0, 600.0));
        tree.set_bounds(container, crate::Rect::new(400.0, 100.0, 400.0, 200.0));
        tree.set_bounds(focused, crate::Rect::new(400.0, 100.0, 20.0, 20.0));
        tree.set_bounds(survivor, crate::Rect::new(400.0, 120.0, 20.0, 20.0));
        assert!(tree.set_focus_in(root, focused));

        // Spawn a new focusable child directly under container without layout yet:
        // its unlaid-out center falls at parent origin (400, 100), closer to (410, 110)
        // than survivor (410, 130), yet recovery must prefer the laid-out survivor.
        let freshly_spawned = tree
            .spawn_child(container, NodeKind::Box, focusable)
            .unwrap();
        assert!(
            !tree.links[freshly_spawned]
                .capabilities()
                .contains(Caps::LAID_OUT)
        );
        assert!(tree.remove_subtree(focused));
        assert_eq!(tree.focused_for_seat(SeatId::PRIMARY), Some(survivor));
    }
}
