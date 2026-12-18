//! Hostless typed route history with deferred leave confirmation and restoration snapshots.

use std::{
    convert::Infallible,
    marker::PhantomData,
    mem,
    ops::{Deref, Range},
};

use thiserror::Error;

use crate::{NodeId, UiTree, tree::next_identity};

const DEFAULT_SCROLL_SNAPSHOTS: usize = 16;
const MAX_GUARD_REASON_BYTES: usize = 256;

/// Process-unique, increasing identity of a navigation history entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NavigationEntryId(u64);

impl NavigationEntryId {
    /// Returns the nonzero process-local identifier.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Process-unique, increasing credential for one pending navigation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NavigationGuardToken(u64);

impl NavigationGuardToken {
    /// Returns the nonzero process-local identifier.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Retention limits for a navigation stack and its per-entry scroll snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavigationBudget {
    max_entries: usize,
    max_scroll_snapshots_per_entry: usize,
}

impl Default for NavigationBudget {
    fn default() -> Self {
        Self {
            max_entries: 64,
            max_scroll_snapshots_per_entry: DEFAULT_SCROLL_SNAPSHOTS,
        }
    }
}

impl NavigationBudget {
    /// Returns the maximum number of retained entries, including the active entry.
    pub const fn max_entries(self) -> usize {
        self.max_entries
    }

    /// Sets the entry limit, with a minimum of one to retain the active entry.
    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Returns the maximum number of named scroll offsets stored per entry.
    pub const fn max_scroll_snapshots_per_entry(self) -> usize {
        self.max_scroll_snapshots_per_entry
    }

    /// Sets the per-entry scroll limit. Zero disables scroll snapshot storage.
    pub const fn with_max_scroll_snapshots_per_entry(mut self, max: usize) -> Self {
        self.max_scroll_snapshots_per_entry = max;
        self
    }

    /// Takes the smaller value of each limit independently.
    pub fn tighten(self, tighter: Self) -> Self {
        Self {
            max_entries: self.max_entries.min(tighter.max_entries),
            max_scroll_snapshots_per_entry: self
                .max_scroll_snapshots_per_entry
                .min(tighter.max_scroll_snapshots_per_entry),
        }
    }
}

/// Dirty state and optional confirmation text for a route.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeaveGuard {
    dirty: bool,
    reason: Option<String>,
}

impl LeaveGuard {
    /// Creates a guard that permits leaving without a prompt.
    pub const fn clean() -> Self {
        Self {
            dirty: false,
            reason: None,
        }
    }

    /// Creates a dirty guard. The optional text is limited to 256 UTF-8 bytes.
    pub fn dirty(reason: impl AsRef<str>) -> Self {
        let reason = reason.as_ref();
        let end = reason.floor_char_boundary(MAX_GUARD_REASON_BYTES);
        Self {
            dirty: true,
            reason: (end > 0).then(|| reason[..end].to_owned()),
        }
    }

    /// Returns whether the route has unsaved changes.
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the optional text to show in a confirmation prompt.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
        if !dirty {
            self.reason = None;
        }
    }
}

/// Focus addresses and named scroll offsets to restore when revisiting a route.
///
/// The host resolves saved keys and IDs against the newly mounted page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NavigationRestorableState {
    focused_key: Option<String>,
    focused_id: Option<String>,
    scroll_offsets: Vec<(String, [f32; 2])>,
    scroll_limit: Option<usize>,
}

impl NavigationRestorableState {
    /// Returns the logical focus key, if captured.
    pub fn focused_key(&self) -> Option<&str> {
        self.focused_key.as_deref()
    }

    /// Stores or clears the logical focus key.
    pub fn set_focused_key(&mut self, key: Option<&str>) {
        self.focused_key = key.map(str::to_owned);
    }

    /// Returns the saved focus target ID, if captured.
    pub fn focused_id(&self) -> Option<&str> {
        self.focused_id.as_deref()
    }

    /// Stores or clears the explicit focus target ID.
    pub fn set_focused_id(&mut self, id: Option<&str>) {
        self.focused_id = id.map(str::to_owned);
    }

    /// Returns the scroll snapshots in insertion order.
    pub fn scroll_offsets(&self) -> &[(String, [f32; 2])] {
        &self.scroll_offsets
    }

    /// Returns a saved scroll offset in layout pixels.
    pub fn scroll_offset(&self, key: &str) -> Option<[f32; 2]> {
        self.scroll_offsets
            .iter()
            .find_map(|(name, offset)| (name == key).then_some(*offset))
    }

    /// Saves an offset, replacing non-finite components with zero.
    /// An existing key is updated in place. Returns false if a new key would exceed the limit.
    pub fn set_scroll_offset(&mut self, key: impl Into<String>, offset: [f32; 2]) -> bool {
        let key = key.into();
        let offset = offset.map(super::finite);
        if let Some((_, saved)) = self
            .scroll_offsets
            .iter_mut()
            .find(|(name, _)| name == &key)
        {
            *saved = offset;
            return true;
        }
        if self.scroll_offsets.len() >= self.scroll_limit.unwrap_or(DEFAULT_SCROLL_SNAPSHOTS) {
            return false;
        }
        self.scroll_offsets.push((key, offset));
        true
    }

    /// Saves the offset of a live tree node. Returns whether the snapshot was stored.
    pub fn capture_tree_scroll(
        &mut self,
        key: impl Into<String>,
        tree: &UiTree,
        node: NodeId,
    ) -> bool {
        tree.kind(node).is_some() && self.set_scroll_offset(key, tree.scroll_offset(node))
    }

    /// Applies a saved offset within the node's current scroll range.
    /// Returns whether the tree changed.
    pub fn restore_tree_scroll(&self, key: &str, tree: &mut UiTree, node: NodeId) -> bool {
        self.scroll_offset(key)
            .is_some_and(|offset| tree.set_scroll_offset(node, offset))
    }

    fn apply_scroll_limit(&mut self, max: usize) {
        self.scroll_limit = (max != DEFAULT_SCROLL_SNAPSHOTS).then_some(max);
        self.scroll_offsets.truncate(max);
    }
}

/// A mutable view of an entry's saved state that preserves its snapshot limit.
#[derive(Debug)]
pub struct NavigationRestorableStateMut<'a>(&'a mut NavigationRestorableState);

impl Deref for NavigationRestorableStateMut<'_> {
    type Target = NavigationRestorableState;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl NavigationRestorableStateMut<'_> {
    /// Stores or clears the logical focus key.
    pub fn set_focused_key(&mut self, key: Option<&str>) {
        self.0.set_focused_key(key);
    }

    /// Stores or clears the explicit focus target ID.
    pub fn set_focused_id(&mut self, id: Option<&str>) {
        self.0.set_focused_id(id);
    }

    /// Saves or updates an offset within the entry's snapshot limit.
    pub fn set_scroll_offset(&mut self, key: impl Into<String>, offset: [f32; 2]) -> bool {
        self.0.set_scroll_offset(key, offset)
    }

    /// Saves the offset of a live tree node. Returns whether the snapshot was stored.
    pub fn capture_tree_scroll(
        &mut self,
        key: impl Into<String>,
        tree: &UiTree,
        node: NodeId,
    ) -> bool {
        self.0.capture_tree_scroll(key, tree, node)
    }
}

/// A route and its retained session state at one position in navigation history.
#[derive(Debug)]
pub struct NavigationEntry<R> {
    id: NavigationEntryId,
    route: R,
    guard: LeaveGuard,
    guard_revision: u64,
    restorable: NavigationRestorableState,
}

impl<R> NavigationEntry<R> {
    fn new(route: R, budget: NavigationBudget) -> Self {
        let mut restorable = NavigationRestorableState::default();
        restorable.apply_scroll_limit(budget.max_scroll_snapshots_per_entry());
        Self {
            id: NavigationEntryId(next_identity()),
            route,
            guard: LeaveGuard::clean(),
            guard_revision: 0,
            restorable,
        }
    }

    fn set_dirty(&mut self, dirty: bool) {
        let prev = self.guard.clone();
        self.guard.set_dirty(dirty);
        if self.guard != prev {
            self.guard_revision = self.guard_revision.wrapping_add(1);
        }
    }

    fn set_guard(&mut self, guard: LeaveGuard) {
        if self.guard != guard {
            self.guard = guard;
            self.guard_revision = self.guard_revision.wrapping_add(1);
        }
    }

    /// Returns this entry's stable identity.
    pub const fn id(&self) -> NavigationEntryId {
        self.id
    }

    /// Borrows the typed route.
    pub const fn route(&self) -> &R {
        &self.route
    }

    /// Mutably borrows the typed route.
    pub fn route_mut(&mut self) -> &mut R {
        &mut self.route
    }

    /// Returns the leave guard for this entry.
    pub const fn guard(&self) -> &LeaveGuard {
        &self.guard
    }

    /// Returns whether the entry is marked dirty.
    pub const fn is_dirty(&self) -> bool {
        self.guard.is_dirty()
    }

    /// Returns the entry's focus and scroll snapshots.
    pub const fn restorable(&self) -> &NavigationRestorableState {
        &self.restorable
    }

    /// Mutably borrows the restorable state of an owned entry.
    pub fn restorable_mut(&mut self) -> &mut NavigationRestorableState {
        &mut self.restorable
    }
}

/// A mutable view of a retained entry that preserves its identity and snapshot limit.
#[derive(Debug)]
pub struct NavigationEntryMut<'a, R>(&'a mut NavigationEntry<R>);

impl<R> Deref for NavigationEntryMut<'_, R> {
    type Target = NavigationEntry<R>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<R> NavigationEntryMut<'_, R> {
    /// Mutably borrows the typed route.
    pub fn route_mut(&mut self) -> &mut R {
        self.0.route_mut()
    }

    /// Edits the entry's focus and scroll snapshots with its current budget.
    pub fn restorable_mut(&mut self) -> NavigationRestorableStateMut<'_> {
        NavigationRestorableStateMut(self.0.restorable_mut())
    }
}

/// A request to change the active route or the retained history.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NavigationIntent<R> {
    /// Appends a new route and discards forward history. Dirty discarded entries
    /// always guard. A retained active entry guards only when push guarding is enabled.
    Push(R),
    /// Discards the active entry and its forward history, then activates its predecessor.
    Pop,
    /// Replaces the active entry with a new route and discards its forward history.
    Replace(R),
    /// Replaces history with a nonempty path and activates the last route.
    Reset(Vec<R>),
    /// Activates the preceding entry and preserves forward history.
    GoBack,
    /// Activates the next entry and preserves history.
    GoForward,
    /// Activates an existing entry and preserves history on both sides of the cursor.
    JumpTo(NavigationEntryId),
}

/// A deferred intent and the dirty entries that required confirmation when it was requested.
#[derive(Debug)]
pub struct PendingNavigation<R> {
    token: NavigationGuardToken,
    from_entry: NavigationEntryId,
    intent: NavigationIntent<R>,
    blocked_entries: Vec<NavigationEntryId>,
    blocked_revisions: Vec<(NavigationEntryId, u64)>,
    reason: Option<String>,
    plan: NavigationPlan,
}

impl<R> PendingNavigation<R> {
    /// Returns the credential required to confirm or cancel this request.
    pub const fn token(&self) -> NavigationGuardToken {
        self.token
    }

    /// Returns the entry that was active when the intent was requested.
    pub const fn from_entry(&self) -> NavigationEntryId {
        self.from_entry
    }

    /// Returns the original intent, including any routes supplied with it.
    pub const fn intent(&self) -> &NavigationIntent<R> {
        &self.intent
    }

    /// Returns the dirty entries that required this confirmation, in history order.
    pub fn blocked_entries(&self) -> &[NavigationEntryId] {
        &self.blocked_entries
    }

    /// Returns the active entry's reason if it blocked the intent and provided one,
    /// or the first available reason among the blocked entries in history order.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

/// The result of requesting, forcing, or confirming navigation for routes of type `R`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NavigationOutcome<R> {
    /// The requested change was applied.
    Committed {
        /// Entry active before applying the change.
        previous: Option<NavigationEntryId>,
        /// Entry active after applying the change.
        current: NavigationEntryId,
    },
    /// The requested movement was already at its destination or history boundary.
    #[default]
    NoOp,
    /// The requested change awaits a reply from the host.
    AwaitingConfirmation {
        /// Credential for replying to this request.
        token: NavigationGuardToken,
        /// Entry active when the request was made.
        from: NavigationEntryId,
    },
    /// The intent or confirmation credential was invalid.
    Rejected(NavigationError),
    /// Uninhabited marker for the route type.
    #[doc(hidden)]
    RouteType(Infallible, PhantomData<fn() -> R>),
}

/// A navigation request or reply that could not be accepted.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum NavigationError {
    /// A reset needs at least one route.
    #[error("navigation reset requires at least one route")]
    EmptyReset,
    /// The jump destination is absent from this stack.
    #[error("unknown navigation entry {}", .0.raw())]
    UnknownEntry(NavigationEntryId),
    /// The credential does not match the stack's active pending request.
    #[error("invalid navigation guard token {}", .0.raw())]
    InvalidToken(NavigationGuardToken),
    /// An outstanding request must be resolved before accepting normal navigation.
    #[error("navigation confirmation {} is already pending", .0.raw())]
    PendingConfirmationActive(NavigationGuardToken),
}

#[derive(Debug)]
struct NavigationPlan {
    retained: Range<usize>,
    cursor: usize,
}

/// Host-owned typed navigation history with one active entry and at most one pending request.
///
/// Pushes can drill into child routes while retaining a dirty parent. A host can
/// enable push guarding with [`Self::set_guard_on_push`]. Dirty entries that would
/// be discarded always require confirmation during normal navigation.
#[derive(Debug)]
pub struct NavigationStack<R> {
    entries: Vec<NavigationEntry<R>>,
    cursor: usize,
    budget: NavigationBudget,
    guard_on_push: bool,
    pending: Option<PendingNavigation<R>>,
}

impl<R> NavigationStack<R> {
    /// Creates a stack containing the initial route and using the default budget.
    pub fn new(initial: R) -> Self {
        Self::with_budget(initial, NavigationBudget::default())
    }

    /// Creates a stack containing the initial route under the supplied budget.
    pub fn with_budget(initial: R, budget: NavigationBudget) -> Self {
        Self {
            entries: vec![NavigationEntry::new(initial, budget)],
            cursor: 0,
            budget,
            guard_on_push: false,
            pending: None,
        }
    }

    /// Returns the current retention limits.
    pub const fn budget(&self) -> NavigationBudget {
        self.budget
    }

    /// Applies new retention limits, preserving the active entry.
    ///
    /// Trims the oldest backward entries first, then the farthest forward entries.
    /// Retained entries keep their earliest scroll snapshots up to the new limit.
    /// Changing the entry limit cancels pending confirmation because it can change
    /// which routes the deferred intent would discard. Trimming applies immediately.
    pub fn set_budget(&mut self, budget: NavigationBudget) {
        if self.budget.max_entries != budget.max_entries {
            self.pending = None;
        }
        self.budget = budget;

        let excess = self.entries.len().saturating_sub(budget.max_entries);
        let oldest = excess.min(self.cursor);
        self.entries.rotate_left(oldest);
        self.cursor -= oldest;
        for entry in self.entries.iter_mut().take(budget.max_entries) {
            entry
                .restorable
                .apply_scroll_limit(budget.max_scroll_snapshots_per_entry);
        }
        self.entries.truncate(budget.max_entries);
    }

    /// Returns whether a push also guards a dirty active entry that would be retained.
    pub const fn guard_on_push(&self) -> bool {
        self.guard_on_push
    }

    /// Sets whether future pushes guard a dirty active entry that would be retained.
    pub fn set_guard_on_push(&mut self, enabled: bool) {
        self.guard_on_push = enabled;
    }

    /// Configures push guarding and returns the stack.
    pub fn with_guard_on_push(mut self, enabled: bool) -> Self {
        self.set_guard_on_push(enabled);
        self
    }

    /// Returns the active entry.
    pub fn current(&self) -> &NavigationEntry<R> {
        &self.entries[self.cursor]
    }

    /// Returns an editable view of the active entry.
    pub fn current_mut(&mut self) -> NavigationEntryMut<'_, R> {
        NavigationEntryMut(&mut self.entries[self.cursor])
    }

    /// Looks up a retained entry by identity.
    pub fn entry(&self, id: NavigationEntryId) -> Option<&NavigationEntry<R>> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Looks up a retained entry for editing by identity.
    pub fn entry_mut(&mut self, id: NavigationEntryId) -> Option<NavigationEntryMut<'_, R>> {
        self.entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .map(NavigationEntryMut)
    }

    /// Returns all retained entries from oldest to newest, including forward history.
    pub fn entries(&self) -> &[NavigationEntry<R>] {
        &self.entries
    }

    /// Returns the index of the active entry in history.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns whether there is an entry behind the cursor.
    pub const fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    /// Returns whether there is an entry ahead of the cursor.
    pub fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// Returns whether the active entry has a predecessor to pop back to.
    pub const fn can_pop(&self) -> bool {
        self.can_go_back()
    }

    /// Returns the current confirmation request, if any.
    pub const fn pending(&self) -> Option<&PendingNavigation<R>> {
        self.pending.as_ref()
    }

    /// Sets an entry's dirty flag and clears its reason when marking it clean.
    /// Returns whether the entry was found.
    pub fn set_dirty(&mut self, id: NavigationEntryId, dirty: bool) -> bool {
        let Some(entry) = self.entry_mut(id) else {
            return false;
        };
        entry.0.set_dirty(dirty);
        true
    }

    /// Sets the active entry's dirty flag and clears its reason when marking it clean.
    pub fn set_current_dirty(&mut self, dirty: bool) {
        self.entries[self.cursor].set_dirty(dirty);
    }

    /// Sets an entry's leave guard. Returns whether the entry was found.
    pub fn set_leave_guard(&mut self, id: NavigationEntryId, guard: LeaveGuard) -> bool {
        let Some(entry) = self.entry_mut(id) else {
            return false;
        };
        entry.0.set_guard(guard);
        true
    }

    /// Sets the active entry's leave guard.
    pub fn set_current_leave_guard(&mut self, guard: LeaveGuard) {
        self.entries[self.cursor].set_guard(guard);
    }

    /// Requests navigation, deferring any change that requires confirmation.
    /// Requests made while confirmation is pending are rejected with its active token.
    pub fn navigate(&mut self, intent: NavigationIntent<R>) -> NavigationOutcome<R> {
        if let Some(pending) = &self.pending {
            return NavigationOutcome::Rejected(NavigationError::PendingConfirmationActive(
                pending.token,
            ));
        }
        self.execute(intent, true)
    }

    /// Clears any pending request and immediately applies a valid intent without leave guards.
    pub fn force_navigate(&mut self, intent: NavigationIntent<R>) -> NavigationOutcome<R> {
        self.pending = None;
        self.execute(intent, false)
    }

    /// Confirms and applies the exact deferred intent. Surviving entries retain their dirty state.
    /// A mismatched token leaves the pending request and history intact.
    ///
    /// If any newly dirtied entry or modified leave guard would now be exited or discarded by
    /// this intent, the old token is invalidated and a fresh confirmation request is issued
    /// instead of silently dropping unconfirmed edits.
    pub fn confirm_pending(&mut self, token: NavigationGuardToken) -> NavigationOutcome<R> {
        let pending = match self.take_pending(token) {
            Ok(pending) => pending,
            Err(error) => return NavigationOutcome::Rejected(error),
        };
        let (blocked_entries, blocked_revisions, reason) =
            self.collect_blocked(&pending.intent, &pending.plan);
        let all_confirmed = blocked_revisions
            .iter()
            .all(|live| pending.blocked_revisions.contains(live));
        if !all_confirmed {
            let new_token = NavigationGuardToken(next_identity());
            let from = pending.from_entry;
            self.pending = Some(PendingNavigation {
                token: new_token,
                from_entry: from,
                intent: pending.intent,
                blocked_entries,
                blocked_revisions,
                reason,
                plan: pending.plan,
            });
            return NavigationOutcome::AwaitingConfirmation {
                token: new_token,
                from,
            };
        }
        self.commit(pending.intent, pending.plan)
    }

    /// Cancels the matching request while preserving history and every entry's dirty state.
    pub fn cancel_pending(&mut self, token: NavigationGuardToken) -> Result<(), NavigationError> {
        self.take_pending(token).map(drop)
    }

    fn take_pending(
        &mut self,
        token: NavigationGuardToken,
    ) -> Result<PendingNavigation<R>, NavigationError> {
        // Process-wide allocation makes equality specific to this stack and request.
        self.pending
            .take_if(|pending| pending.token == token)
            .ok_or(NavigationError::InvalidToken(token))
    }

    fn collect_blocked(
        &self,
        intent: &NavigationIntent<R>,
        plan: &NavigationPlan,
    ) -> (
        Vec<NavigationEntryId>,
        Vec<(NavigationEntryId, u64)>,
        Option<String>,
    ) {
        let guard_active = self.guard_on_push || !matches!(intent, NavigationIntent::Push(_));
        let active = self.current();
        let active_retained = plan.retained.contains(&self.cursor);
        let mut blocked = self.entries[..plan.retained.start]
            .iter()
            .chain((guard_active && active_retained).then_some(active))
            .chain(&self.entries[plan.retained.end..])
            .filter(|entry| entry.is_dirty());
        let blocked_entries: Vec<_> = blocked.clone().map(NavigationEntry::id).collect();
        let blocked_revisions: Vec<_> = blocked
            .clone()
            .map(|entry| (entry.id, entry.guard_revision))
            .collect();
        let reason = if blocked_entries.is_empty() {
            None
        } else {
            let active_reason = if guard_active || !active_retained {
                active.guard.reason()
            } else {
                None
            };
            active_reason
                .or_else(|| blocked.find_map(|entry| entry.guard.reason()))
                .map(str::to_owned)
        };
        (blocked_entries, blocked_revisions, reason)
    }

    fn execute(&mut self, intent: NavigationIntent<R>, guarded: bool) -> NavigationOutcome<R> {
        let plan = match self.plan(&intent) {
            Ok(Some(plan)) => plan,
            Ok(None) => return NavigationOutcome::NoOp,
            Err(error) => return NavigationOutcome::Rejected(error),
        };
        if guarded {
            let (blocked_entries, blocked_revisions, reason) = self.collect_blocked(&intent, &plan);
            if !blocked_entries.is_empty() {
                let token = NavigationGuardToken(next_identity());
                let from = self.current().id;
                self.pending = Some(PendingNavigation {
                    token,
                    from_entry: from,
                    intent,
                    blocked_entries,
                    blocked_revisions,
                    reason,
                    plan,
                });
                return NavigationOutcome::AwaitingConfirmation { token, from };
            }
        }
        self.commit(intent, plan)
    }

    fn plan(
        &self,
        intent: &NavigationIntent<R>,
    ) -> Result<Option<NavigationPlan>, NavigationError> {
        let tip = self.entries.len();
        let current = self.cursor;
        let max = self.budget.max_entries;
        let (retained, cursor) = match intent {
            NavigationIntent::Push(_) => {
                let end = current + 1;
                let oldest = usize::from(end == max);
                (oldest..end, end - oldest)
            }
            NavigationIntent::Pop if self.can_pop() => (0..current, current - 1),
            NavigationIntent::Replace(_) => (0..current, current),
            NavigationIntent::Reset(routes) if routes.is_empty() => {
                return Err(NavigationError::EmptyReset);
            }
            NavigationIntent::Reset(routes) => (0..0, routes.len().min(max) - 1),
            NavigationIntent::GoBack if self.can_go_back() => (0..tip, current - 1),
            NavigationIntent::GoForward if self.can_go_forward() => (0..tip, current + 1),
            NavigationIntent::JumpTo(id) => {
                let target = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == *id)
                    .ok_or(NavigationError::UnknownEntry(*id))?;
                if target == current {
                    return Ok(None);
                }
                (0..tip, target)
            }
            NavigationIntent::Pop | NavigationIntent::GoBack | NavigationIntent::GoForward => {
                return Ok(None);
            }
        };
        Ok(Some(NavigationPlan { retained, cursor }))
    }

    fn commit(
        &mut self,
        intent: NavigationIntent<R>,
        plan: NavigationPlan,
    ) -> NavigationOutcome<R> {
        let previous = Some(self.current().id);
        let NavigationPlan { retained, cursor } = plan;
        match intent {
            NavigationIntent::Push(route) => {
                let entry = NavigationEntry::new(route, self.budget);
                self.entries.truncate(retained.end);
                let oldest = (retained.start != 0).then(|| self.entries.remove(0));
                self.entries.push(entry);
                self.cursor = cursor;
                drop(oldest);
            }
            NavigationIntent::Pop => {
                self.cursor = cursor;
                self.entries.truncate(retained.end);
            }
            NavigationIntent::Replace(route) => {
                let entry = NavigationEntry::new(route, self.budget);
                let previous = mem::replace(&mut self.entries[cursor], entry);
                self.entries.truncate(cursor + 1);
                drop(previous);
            }
            NavigationIntent::Reset(routes) => {
                let skip = routes.len() - (cursor + 1);
                let entries = routes
                    .into_iter()
                    .skip(skip)
                    .map(|route| NavigationEntry::new(route, self.budget))
                    .collect();
                let previous = mem::replace(&mut self.entries, entries);
                self.cursor = cursor;
                drop(previous);
            }
            NavigationIntent::GoBack
            | NavigationIntent::GoForward
            | NavigationIntent::JumpTo(_) => {
                self.cursor = cursor;
            }
        }
        NavigationOutcome::Committed {
            previous,
            current: self.current().id,
        }
    }
}
