use super::*;
use fret_core::NavigationRestorableState;
use smallvec::SmallVec;

/// A named scroll container identified by its unique outlet key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrollRestore {
    key: String,
}
impl ScrollRestore {
    /// Names a scroll container.
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
    /// The scoped key used during capture and restore.
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// Opt-in logical snapshots. A saved key takes precedence over an explicit ID.
#[derive(Debug, Default, Clone)]
pub struct RestorePolicy {
    key: bool,
    id: bool,
    scroll: Vec<ScrollRestore>,
}
impl RestorePolicy {
    /// Save a unique logical node key.
    pub fn focus_by_key(mut self) -> Self {
        self.key = true;
        self
    }
    /// Save a unique authored semantic ID (test_id) or host-provided 'id' attribute.
    pub fn focus_by_id(mut self) -> Self {
        self.id = true;
        self
    }
    /// Save one named scroll container, in priority order.
    pub fn scroll(mut self, key: impl Into<String>) -> Self {
        let target = ScrollRestore::new(key);
        if !self.scroll.contains(&target) {
            self.scroll.push(target);
        }
        self
    }
    /// Configured scroll containers in capture order.
    pub fn scroll_targets(&self) -> &[ScrollRestore] {
        &self.scroll
    }
}

fn logical_id(tree: &UiTree, node: NodeId) -> Option<&str> {
    tree.authored_semantics(node)
        .and_then(|sem| sem.test_id.as_deref())
        .or_else(|| tree.state_attr(node, "id"))
}

fn unique_id(tree: &UiTree, root: NodeId, id: &str) -> Option<NodeId> {
    let mut pending: SmallVec<[NodeId; 16]> = smallvec::smallvec![root];
    let mut found = None;
    while let Some(node) = pending.pop() {
        if tree.is_exiting_subtree(node) {
            continue;
        }
        if logical_id(tree, node) == Some(id) && found.replace(node).is_some() {
            return None;
        }
        pending.extend_from_slice(tree.children(node));
    }
    found
}

#[derive(Debug)]
struct ScrollTarget {
    snapshot_index: usize,
    occupant: OccupantId,
    revision: u64,
    initial: [f32; 2],
    saved: [f32; 2],
}

#[derive(Debug)]
pub(super) struct DeferredRestore {
    surface: OccupantId,
    scope: OccupantId,
    seat: SeatStamp,
    entry: NavigationEntryId,
    focus: Option<OccupantId>,
    focus_revision: u64,
    primary_activity: u64,
    targets: SmallVec<[ScrollTarget; 2]>,
}

impl<R> RouteHost<R> {
    pub(super) fn snapshot(
        &self,
        tree: &UiTree,
        scope_root: NodeId,
    ) -> Option<NavigationRestorableState> {
        if self.view().pending() || tree.kind(scope_root).is_none() {
            return None;
        }
        let mut state = NavigationRestorableState::for_seat(tree, self.seat, self.stack.budget());
        let limit = self.limits.max_snapshot_key_bytes();
        if let Some(node) = tree.focused_for_seat(self.seat) {
            if self.policy.key
                && let Some(key) = tree.key(node)
                && key.len() <= limit
                && tree.find_unique_by_key(scope_root, key) == Some(node)
            {
                state.set_focused_key(Some(key));
            }
            if self.policy.id
                && let Some(id) = logical_id(tree, node)
                && id.len() <= limit
                && unique_id(tree, scope_root, id) == Some(node)
            {
                state.set_focused_id(Some(id));
            }
        }
        for target in &self.policy.scroll {
            if state.scroll_offsets().len() >= self.stack.budget().max_scroll_snapshots_per_entry()
            {
                break;
            }
            if target.key.len() <= limit
                && let Some(node) = tree.find_unique_by_key(scope_root, target.key())
            {
                state.capture_tree_scroll(target.key(), tree, node);
            }
        }
        Some(state)
    }
    /// Snapshots the active page before requesting navigation. An open leave
    /// prompt freezes this snapshot so dialog focus cannot overwrite it.
    pub fn capture_outgoing(&mut self, tree: &UiTree, scope_root: NodeId) {
        if let Some(snapshot) = self.snapshot(tree, scope_root) {
            self.stack.current_mut().replace_restorable(snapshot);
        }
    }
    fn resolve_focus(
        &self,
        tree: &UiTree,
        scope_root: NodeId,
        state: &NavigationRestorableState,
    ) -> Option<NodeId> {
        let limit = self.limits.max_snapshot_key_bytes();
        match state.focused_key() {
            Some(key) if key.len() <= limit => tree.find_unique_by_key(scope_root, key),
            Some(_) => None,
            None => state
                .focused_id()
                .filter(|id| id.len() <= limit)
                .and_then(|id| unique_id(tree, scope_root, id)),
        }
    }
    /// Schedules restoration immediately after mounting a previously visited page.
    /// The atomic publication helpers already call this method.
    pub fn queue_restore(&mut self, tree: &UiTree, surface: NodeId, scope_root: NodeId) {
        self.restore = None;
        let state = self.stack.current().restorable();
        if self.view().pending()
            || !state.belongs_to(tree, self.seat)
            || tree.interaction_root(scope_root) != surface
        {
            return;
        }
        let (Some(surface), Some(scope)) =
            (tree.occupant_id(surface), tree.occupant_id(scope_root))
        else {
            return;
        };
        let mut targets = SmallVec::new();
        for (snapshot_index, (key, offset)) in state.scroll_offsets().iter().enumerate() {
            if key.len() <= self.limits.max_snapshot_key_bytes()
                && let Some(node) = tree.find_unique_by_key(scope_root, key)
                && let Some(id) = tree.occupant_id(node)
            {
                targets.push(ScrollTarget {
                    snapshot_index,
                    occupant: id,
                    revision: tree.user_scroll_revision(node),
                    initial: tree.scroll_offset(node),
                    saved: *offset,
                });
            }
        }
        // A target absent at queue time cannot acquire deferred focus later.
        let focus = self
            .resolve_focus(tree, scope_root, state)
            .and_then(|node| tree.occupant_id(node));
        if targets.is_empty() && focus.is_none() {
            return;
        }
        self.restore = Some(DeferredRestore {
            surface,
            scope,
            seat: tree.seat_stamp(self.seat),
            entry: self.view().entry(),
            primary_activity: tree.input_activity(),
            focus,
            focus_revision: tree.focus_intent_revision_for_seat(self.seat),
            targets,
        });
    }
    /// Cancels queued work on host input, including secondary-seat gestures
    /// that do not change focus or scroll. Primary activity is tracked by the tree.
    pub fn cancel_restore(&mut self) {
        self.restore = None;
    }
    /// Applies a pending snapshot when all needed axes have measurable range.
    /// Returns whether focus or scroll changed. A new user intent, occupant,
    /// surface, seat generation or page invalidates the entire task.
    pub fn restore_after_layout(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        scope_root: NodeId,
    ) -> bool {
        self.apply_restore(tree, surface, scope_root, false)
    }
    /// Completes restoration when the host knows the layout is final, clamping
    /// offsets even if a formerly scrollable container now fits its content.
    pub fn restore_after_settled_layout(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        scope_root: NodeId,
    ) -> bool {
        self.apply_restore(tree, surface, scope_root, true)
    }
    fn apply_restore(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        scope_root: NodeId,
        settled: bool,
    ) -> bool {
        let Some(task) = self.restore.take() else {
            return false;
        };
        if task.surface.node() != surface
            || task.scope.node() != scope_root
            || !task.surface.is_live_in(tree)
            || !task.scope.is_live_in(tree)
            || tree.interaction_root(scope_root) != surface
            || !tree.is_seat_stamp_live(task.seat)
            || self.seat != task.seat.seat
            || self.view().entry() != task.entry
            || self.view().pending()
            || (self.seat == SeatId::PRIMARY && task.primary_activity != tree.input_activity())
            || tree.focus_intent_revision_for_seat(self.seat) != task.focus_revision
        {
            return false;
        }
        let state = self.stack.current().restorable();
        if task.focus.is_some_and(|id| {
            !id.is_live_in(tree) || self.resolve_focus(tree, scope_root, state) != Some(id.node())
        }) {
            return false;
        }
        let mut waiting = false;
        for &ScrollTarget {
            snapshot_index,
            occupant: id,
            revision,
            initial,
            saved: offset,
        } in &task.targets
        {
            if !id.is_live_in(tree)
                || tree.user_scroll_revision(id.node()) != revision
                || tree.scroll_offset(id.node()) != initial
                || state
                    .scroll_offsets()
                    .get(snapshot_index)
                    .and_then(|(key, _)| tree.find_unique_by_key(scope_root, key))
                    != Some(id.node())
            {
                return false;
            }
            let range = tree.scroll_limit(id.node());
            waiting |= (0..2).any(|axis| offset[axis] > 0. && range[axis] <= 0.);
        }
        if waiting && !settled {
            self.restore = Some(task);
            return false;
        }
        let mut changed = false;
        for target in task.targets {
            changed |= tree.set_scroll_offset(target.occupant.node(), target.saved);
        }
        if let Some(target) = task.focus {
            changed |= tree.set_focus_for_seat(surface, self.seat, target.node());
        }
        changed
    }
}
