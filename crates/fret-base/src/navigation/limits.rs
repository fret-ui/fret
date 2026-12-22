use super::*;
use std::collections::BTreeMap;

/// Host admission bounds. Count limits have a minimum of one. Byte limits may be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLimits {
    max_stacks: usize,
    max_total_entries: usize,
    max_route_payload_bytes: usize,
    max_snapshot_key_bytes: usize,
    max_reset_entries: usize,
    max_requests_per_frame: usize,
}
impl Default for RouteLimits {
    fn default() -> Self {
        Self {
            max_stacks: 16,
            max_total_entries: 256,
            max_route_payload_bytes: 4096,
            max_snapshot_key_bytes: 128,
            max_reset_entries: 64,
            max_requests_per_frame: 8,
        }
    }
}
impl RouteLimits {
    /// Maximum independent stacks (default 16).
    pub const fn max_stacks(self) -> usize {
        self.max_stacks
    }
    /// Limits independent stacks.
    pub fn with_max_stacks(mut self, value: usize) -> Self {
        self.max_stacks = value.max(1);
        self
    }
    /// Maximum entries across stacks (default 256).
    pub const fn max_total_entries(self) -> usize {
        self.max_total_entries
    }
    /// Limits entries across stacks.
    pub fn with_max_total_entries(mut self, value: usize) -> Self {
        self.max_total_entries = value.max(1);
        self
    }
    /// Maximum encoded bytes per request (default 4096).
    pub const fn max_route_payload_bytes(self) -> usize {
        self.max_route_payload_bytes
    }
    /// Limits encoded bytes per request.
    pub fn with_max_route_payload_bytes(mut self, value: usize) -> Self {
        self.max_route_payload_bytes = value;
        self
    }
    /// Maximum UTF-8 bytes per snapshot name (default 128).
    pub const fn max_snapshot_key_bytes(self) -> usize {
        self.max_snapshot_key_bytes
    }
    /// Limits UTF-8 bytes per snapshot name.
    pub fn with_max_snapshot_key_bytes(mut self, value: usize) -> Self {
        self.max_snapshot_key_bytes = value;
        self
    }
    /// Maximum routes in a reset before trimming (default 64).
    pub const fn max_reset_entries(self) -> usize {
        self.max_reset_entries
    }
    /// Limits routes in a reset before trimming.
    pub fn with_max_reset_entries(mut self, value: usize) -> Self {
        self.max_reset_entries = value.max(1);
        self
    }
    /// Maximum requests per stack and frame (default 8).
    pub const fn max_requests_per_frame(self) -> usize {
        self.max_requests_per_frame
    }
    /// Limits requests per stack and frame.
    pub fn with_max_requests_per_frame(mut self, value: usize) -> Self {
        self.max_requests_per_frame = value.max(1);
        self
    }
    /// Takes the smaller of each pair of limits independently.
    pub fn tighten(self, tighter: Self) -> Self {
        Self {
            max_stacks: self.max_stacks.min(tighter.max_stacks),
            max_total_entries: self.max_total_entries.min(tighter.max_total_entries),
            max_route_payload_bytes: self
                .max_route_payload_bytes
                .min(tighter.max_route_payload_bytes),
            max_snapshot_key_bytes: self
                .max_snapshot_key_bytes
                .min(tighter.max_snapshot_key_bytes),
            max_reset_entries: self.max_reset_entries.min(tighter.max_reset_entries),
            max_requests_per_frame: self
                .max_requests_per_frame
                .min(tighter.max_requests_per_frame),
        }
    }
}

/// Reason a branch could not be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RouteLimitError {
    /// The key already identifies an existing branch.
    DuplicateBranch,
    /// No free stack slot.
    MaxStacks,
    /// No free entry for the initial route.
    MaxTotalEntries,
}

/// Independent tabs sharing a single history allowance.
#[derive(Debug)]
pub struct RouteBranches<K, R> {
    active: K,
    hosts: BTreeMap<K, RouteHost<R>>,
    limits: RouteLimits,
}
impl<K: Ord + Clone, R> RouteBranches<K, R> {
    /// Starts with a single selected branch.
    pub fn new(initial_key: K, initial_route: R) -> Self {
        Self {
            active: initial_key.clone(),
            hosts: BTreeMap::from([(initial_key, RouteHost::new(initial_route))]),
            limits: RouteLimits::default(),
        }
    }
    /// Configures the aggregate and individual limits.
    pub fn with_limits(mut self, limits: RouteLimits) -> Self {
        self.limits = limits;
        for host in self.hosts.values_mut() {
            host.configure_limits(limits);
        }
        self.enforce();
        self
    }
    /// Adds a fresh background branch if both budgets allow it.
    pub fn register_branch(&mut self, key: K, initial_route: R) -> Result<(), RouteLimitError> {
        if self.hosts.contains_key(&key) {
            return Err(RouteLimitError::DuplicateBranch);
        }
        if self.hosts.len() >= self.limits.max_stacks {
            return Err(RouteLimitError::MaxStacks);
        }
        if self.total_entries() >= self.limits.max_total_entries {
            return Err(RouteLimitError::MaxTotalEntries);
        }
        self.hosts
            .insert(key, RouteHost::new(initial_route).with_limits(self.limits));
        Ok(())
    }
    /// Selects an existing branch, cancelling deferred focus on the outgoing branch.
    pub fn select_branch(&mut self, key: &K) -> bool {
        if !self.hosts.contains_key(key) {
            return false;
        }
        if key != &self.active {
            self.active_mut().cancel_restore();
            self.active = key.clone();
        }
        true
    }
    /// Selected key.
    pub fn active_key(&self) -> &K {
        &self.active
    }
    /// Selected host.
    pub fn active(&self) -> &RouteHost<R> {
        &self.hosts[&self.active]
    }
    /// Selected host with headroom calculated against all other branches.
    pub fn active_mut(&mut self) -> RouteBranchMut<'_, R> {
        let total = self.total_entries();
        let host = self
            .hosts
            .get_mut(&self.active)
            .unwrap_or_else(|| unreachable!("active branch is registered"));
        Self::bind(host, total, self.limits)
    }
    /// Looks up a branch without selecting it.
    pub fn branch(&self, key: &K) -> Option<&RouteHost<R>> {
        self.hosts.get(key)
    }
    /// Borrows one host exclusively, reserving other branches' existing entries.
    pub fn branch_mut(&mut self, key: &K) -> Option<RouteBranchMut<'_, R>> {
        let total = self.total_entries();
        Some(Self::bind(self.hosts.get_mut(key)?, total, self.limits))
    }
    fn bind(host: &mut RouteHost<R>, total: usize, limits: RouteLimits) -> RouteBranchMut<'_, R> {
        host.branch_cap = limits
            .max_total_entries
            .saturating_sub(total - host.view().len());
        RouteBranchMut(host)
    }
    /// Sum including forward history and inactive stacks.
    pub fn total_entries(&self) -> usize {
        self.hosts.values().map(|host| host.view().len()).sum()
    }
    /// Narrows admission, removing clean inactive branches only when necessary.
    /// Active, dirty and pending sessions may temporarily exceed a tightened limit.
    /// New growth is blocked until enough space has been released.
    pub fn tighten_limits(&mut self, tighter: RouteLimits) {
        self.limits = self.limits.tighten(tighter);
        for host in self.hosts.values_mut() {
            host.tighten_limits(self.limits);
        }
        self.enforce();
    }
    fn enforce(&mut self) {
        let mut count = self.hosts.len();
        let mut total = self.total_entries();
        self.hosts.retain(|key, host| {
            if (count > self.limits.max_stacks || total > self.limits.max_total_entries)
                && key != &self.active
                && !host.view().pending()
                && host.stack.entries().iter().all(|e| !e.is_dirty())
            {
                count -= 1;
                total -= host.view().len();
                false
            } else {
                true
            }
        });
    }
}

/// Exclusive access to a branch. Shared inspection is unrestricted, but the
/// budget-bearing host cannot be replaced or swapped through this handle.
#[derive(Debug)]
pub struct RouteBranchMut<'a, R>(&'a mut RouteHost<R>);
impl<R> std::ops::Deref for RouteBranchMut<'_, R> {
    type Target = RouteHost<R>;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}
use fret_data::{BlueprintError, DataStore, patch::MountedBlueprint};
impl<R> RouteBranchMut<'_, R> {
    /// See [RouteHost::set_seat].
    pub fn set_seat(&mut self, seat: SeatId) {
        self.0.set_seat(seat)
    }
    /// See [RouteHost::set_restore].
    pub fn set_restore(&mut self, policy: RestorePolicy) {
        self.0.set_restore(policy)
    }
    /// See [RouteHost::begin_frame].
    pub fn begin_frame(&mut self) {
        self.0.begin_frame()
    }
    /// See [RouteHost::update_guard].
    pub fn update_guard(&mut self, guard: LeaveGuard, revision: DraftRevision) {
        self.0.update_guard(guard, revision)
    }
    /// See [RouteHost::update_guard_for].
    pub fn update_guard_for(
        &mut self,
        id: NavigationEntryId,
        guard: LeaveGuard,
        revision: DraftRevision,
    ) -> bool {
        self.0.update_guard_for(id, guard, revision)
    }
    /// See [RouteHost::tighten_limits].
    pub fn tighten_limits(&mut self, tighter: RouteLimits) {
        self.0.tighten_limits(tighter)
    }
    /// See [RouteHost::prepare_request].
    pub fn prepare_request(
        &mut self,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
    ) -> NavigationPreparation<'_, R> {
        self.0.prepare_request(intent, payload_bytes)
    }
    /// See [RouteHost::prepare_request_on].
    pub fn prepare_request_on(
        &mut self,
        tree: &UiTree,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
    ) -> NavigationPreparation<'_, R> {
        self.0.prepare_request_on(tree, intent, payload_bytes)
    }
    /// See [RouteHost::prepare_back].
    pub fn prepare_back(&mut self) -> NavigationPreparation<'_, R> {
        self.0.prepare_back()
    }
    /// See [RouteHost::prepare_forward].
    pub fn prepare_forward(&mut self) -> NavigationPreparation<'_, R> {
        self.0.prepare_forward()
    }
    /// See [RouteHost::try_back_disposition].
    pub fn try_back_disposition(&mut self) -> BackDisposition {
        self.0.try_back_disposition()
    }
    /// See [RouteHost::try_back_disposition_on].
    pub fn try_back_disposition_on(&mut self, tree: &UiTree) -> BackDisposition {
        self.0.try_back_disposition_on(tree)
    }
    /// See [RouteHost::cancel_pending].
    pub fn cancel_pending(&mut self) -> bool {
        self.0.cancel_pending()
    }
    /// See [RouteHost::reconcile_routes].
    pub fn reconcile_routes<F, G>(
        &mut self,
        resolve: F,
        policy: InvalidRoutePolicy,
        fallback: G,
    ) -> RouteReconcileOutcome
    where
        F: FnMut(&R) -> RouteValidity,
        G: FnOnce() -> R,
    {
        self.0.reconcile_routes(resolve, policy, fallback)
    }
    /// See [RouteHost::capture_outgoing].
    pub fn capture_outgoing(&mut self, tree: &UiTree, scope_root: NodeId) {
        self.0.capture_outgoing(tree, scope_root)
    }
    /// See [RouteHost::queue_restore].
    pub fn queue_restore(&mut self, tree: &UiTree, surface: NodeId, scope_root: NodeId) {
        self.0.queue_restore(tree, surface, scope_root)
    }
    /// See [RouteHost::cancel_restore].
    pub fn cancel_restore(&mut self) {
        self.0.cancel_restore()
    }
    /// See [RouteHost::restore_after_layout].
    pub fn restore_after_layout(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        scope_root: NodeId,
    ) -> bool {
        self.0.restore_after_layout(tree, surface, scope_root)
    }
    /// See [RouteHost::restore_after_settled_layout].
    pub fn restore_after_settled_layout(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        scope_root: NodeId,
    ) -> bool {
        self.0
            .restore_after_settled_layout(tree, surface, scope_root)
    }
    /// See [RouteHost::pending_receipt_mut].
    pub fn pending_receipt_mut(&mut self) -> Option<&mut PendingLeaveReceipt> {
        self.0.pending_receipt_mut()
    }
    /// See [RouteHost::bind_pending].
    pub fn bind_pending(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
    ) -> Option<&mut PendingLeaveReceipt> {
        self.0.bind_pending(tree, surface)
    }
    /// See [RouteHost::confirm_with_receipt].
    pub fn confirm_with_receipt(
        &mut self,
        tree: &UiTree,
        receipt: PendingLeaveReceipt,
        action_deliverable: bool,
        event_route_preserved: bool,
    ) -> NavigationPreparation<'_, R> {
        self.0
            .confirm_with_receipt(tree, receipt, action_deliverable, event_route_preserved)
    }
    /// See [RouteHost::request_and_publish].
    pub fn request_and_publish<'m, M>(
        &mut self,
        outlet: RouteOutlet<'_, M>,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
        project: impl FnOnce(&mut DataStore, NavigationEntryId, &R) -> Result<(), BlueprintError>,
    ) -> Result<NavigationOutcome<R>, BlueprintError>
    where
        M: IntoIterator<Item = &'m mut MountedBlueprint>,
    {
        self.0
            .request_and_publish(outlet, intent, payload_bytes, project)
    }
    /// See [RouteHost::confirm_pending_and_publish].
    pub fn confirm_pending_and_publish<'m, M>(
        &mut self,
        outlet: RouteOutlet<'_, M>,
        receipt: PendingLeaveReceipt,
        action_deliverable: bool,
        event_route_preserved: bool,
        project: impl FnOnce(&mut DataStore, NavigationEntryId, &R) -> Result<(), BlueprintError>,
    ) -> Result<NavigationOutcome<R>, BlueprintError>
    where
        M: IntoIterator<Item = &'m mut MountedBlueprint>,
    {
        self.0.confirm_pending_and_publish(
            outlet,
            receipt,
            action_deliverable,
            event_route_preserved,
            project,
        )
    }
}
