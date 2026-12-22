//! Host-driven navigation, publication and page restoration.

pub use fret_core::{BackDisposition, BackPolicy};
use fret_core::{
    DraftRevision, InvalidRoutePolicy, LeaveGuard, NavigationBudget, NavigationEntryId,
    NavigationError, NavigationGuardToken, NavigationIntent, NavigationOutcome,
    NavigationPreparation, NavigationStack, NodeId, OccupantId, RouteReconcileOutcome,
    RouteValidity, SeatId, SeatStamp, TreeId, UiTree,
};
mod limits;
mod publication;
mod restore;
pub use limits::{RouteBranchMut, RouteBranches, RouteLimitError, RouteLimits};
pub use publication::{PendingLeaveReceipt, RouteOutlet};
use restore::DeferredRestore;
pub use restore::{RestorePolicy, ScrollRestore};

/// Borrowed, allocation-free projection of the active page and leave prompt.
#[derive(Debug)]
pub struct RouteView<'a, R>(&'a RouteHost<R>);
impl<'a, R> RouteView<'a, R> {
    /// Stable page session key.
    pub fn entry(&self) -> NavigationEntryId {
        self.0.stack.current().id()
    }
    /// Active domain route.
    pub fn route(&self) -> &'a R {
        self.0.stack.current().route()
    }
    /// Whether back has a destination.
    pub fn can_back(&self) -> bool {
        self.0.stack.can_go_back()
    }
    /// Whether the policy exposes forward history.
    pub fn can_forward(&self) -> bool {
        self.0.back == BackPolicy::History && self.0.stack.can_go_forward()
    }
    /// Whether a request awaits consent.
    pub fn pending(&self) -> bool {
        self.0.stack.pending().is_some()
    }
    /// Optional guard text for the prompt.
    pub fn pending_reason(&self) -> Option<&'a str> {
        self.0.stack.pending()?.reason()
    }
    /// Zero-based position in history.
    pub fn cursor(&self) -> usize {
        self.0.stack.cursor()
    }
    /// Number of retained sessions.
    pub fn len(&self) -> usize {
        self.0.stack.entries().len()
    }
    /// A live host always retains at least one route.
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Headless coordinator for one route stack. Call [Self::begin_frame] once
/// per host frame. Use [Self::request_and_publish] for a mounted outlet.
#[derive(Debug)]
pub struct RouteHost<R> {
    stack: NavigationStack<R>,
    back: BackPolicy,
    policy: RestorePolicy,
    limits: RouteLimits,
    budget: NavigationBudget,
    branch_cap: usize,
    requests: usize,
    seat: SeatId,
    origin: Option<(TreeId, SeatStamp)>,
    receipt: Option<PendingLeaveReceipt>,
    restore: Option<DeferredRestore>,
}
impl<R> RouteHost<R> {
    /// Starts a single stack bound to the primary seat.
    pub fn new(initial: R) -> Self {
        Self {
            stack: NavigationStack::new(initial),
            back: BackPolicy::default(),
            policy: RestorePolicy::default(),
            limits: RouteLimits::default(),
            budget: NavigationBudget::default(),
            branch_cap: usize::MAX,
            requests: 0,
            seat: SeatId::PRIMARY,
            origin: None,
            receipt: None,
            restore: None,
        }
    }
    /// Sets destructive pop or reversible history traversal.
    pub fn with_back_policy(mut self, policy: BackPolicy) -> Self {
        self.back = policy;
        self
    }
    /// Configures per-stack history and per-entry scroll retention.
    pub fn with_budget(mut self, budget: NavigationBudget) -> Self {
        self.budget = budget;
        self.apply_budget();
        self
    }
    /// Configures initial request and storage bounds.
    pub fn with_limits(mut self, limits: RouteLimits) -> Self {
        self.configure_limits(limits);
        self
    }
    /// Enables logical focus and named scroll snapshots.
    pub fn with_restore(mut self, policy: RestorePolicy) -> Self {
        self.policy = policy;
        self
    }
    /// Also guard a retained dirty parent when pushing.
    pub fn with_guard_on_push(mut self, guard: bool) -> Self {
        self.stack.set_guard_on_push(guard);
        self
    }
    /// Binds input and restoration to a seat.
    pub fn with_seat(mut self, seat: SeatId) -> Self {
        self.set_seat(seat);
        self
    }
    /// Rebinding retires consent and restore work from the old seat.
    pub fn set_seat(&mut self, seat: SeatId) {
        if self.seat != seat {
            self.cancel_pending();
            self.restore = None;
            self.seat = seat;
        }
    }
    /// Changes restoration without replacing the stack or its limits.
    pub fn set_restore(&mut self, policy: RestorePolicy) {
        self.restore = None;
        self.policy = policy;
    }
    /// Resets the request allowance.
    pub fn begin_frame(&mut self) {
        self.requests = 0;
    }
    /// Effective host limits.
    pub fn limits(&self) -> RouteLimits {
        self.limits
    }
    /// Borrows the active projection.
    pub fn view(&self) -> RouteView<'_, R> {
        RouteView(self)
    }
    /// Inspect the underlying history.
    pub fn stack(&self) -> &NavigationStack<R> {
        &self.stack
    }
    /// Reports the latest draft of the active page.
    pub fn update_guard(&mut self, guard: LeaveGuard, revision: DraftRevision) {
        self.stack
            .set_current_leave_guard_with_revision(guard, revision);
        self.apply_budget();
    }
    /// Reports a draft for a retained session.
    pub fn update_guard_for(
        &mut self,
        id: NavigationEntryId,
        guard: LeaveGuard,
        revision: DraftRevision,
    ) -> bool {
        let found = self
            .stack
            .set_leave_guard_with_revision(id, guard, revision);
        self.apply_budget();
        found
    }
    fn configure_limits(&mut self, limits: RouteLimits) {
        self.limits = limits;
        self.apply_budget();
    }
    /// Narrows admission immediately. Any plan affected by the new bounds is
    /// cancelled. If trimming would discard a dirty entry, keep history intact
    /// and forbid growth until a guarded removal or clean update permits trimming.
    pub fn tighten_limits(&mut self, tighter: RouteLimits) {
        let next = self.limits.tighten(tighter);
        if next != self.limits {
            self.cancel_pending();
            self.restore = None;
            self.configure_limits(next);
        }
    }
    fn apply_budget(&mut self) {
        let limit = self
            .budget
            .max_entries()
            .min(self.limits.max_total_entries());
        let len = self.view().len();
        let start = len.saturating_sub(limit).min(self.stack.cursor());
        let protected = len > limit
            && self
                .stack
                .entries()
                .iter()
                .enumerate()
                .any(|(i, e)| e.is_dirty() && !(start..start + limit).contains(&i));
        let next = self
            .budget
            .with_max_entries(if protected { len } else { limit });
        if self.stack.budget() != next {
            self.stack.set_budget(next);
            if self.stack.pending().is_none() {
                self.receipt = None;
            }
        }
    }
    fn charge(&mut self) -> Result<(), NavigationError> {
        if self.requests >= self.limits.max_requests_per_frame() {
            return Err(NavigationError::LimitExceeded("requests per frame"));
        }
        self.requests += 1;
        Ok(())
    }
    fn check_capacity(&self, intent: &NavigationIntent<R>) -> Result<(), NavigationError> {
        let budget = self.stack.budget().max_entries();
        let count = match intent {
            NavigationIntent::Push(_) => (self.stack.cursor() + 2).min(budget),
            NavigationIntent::Reset(path) => path.len().min(budget),
            _ => return Ok(()),
        };
        if count > self.branch_cap.min(self.limits.max_total_entries()) {
            return Err(NavigationError::LimitExceeded("total entries"));
        }
        Ok(())
    }
    /// Reserves a destination. The host supplies the encoded payload size.
    /// Dropping a ready reservation aborts it. Low-level calls do not publish UI.
    pub fn prepare_request(
        &mut self,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
    ) -> NavigationPreparation<'_, R> {
        if let Err(error) = self.admit_request(&intent, payload_bytes) {
            return NavigationPreparation::Rejected(error);
        }
        if self.stack.pending().is_none() {
            self.origin = None;
        }
        self.stack.prepare(intent)
    }
    /// Reserves a request with authority to bind a prompt on this tree and seat generation.
    pub fn prepare_request_on(
        &mut self,
        tree: &UiTree,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
    ) -> NavigationPreparation<'_, R> {
        if let Err(error) = self.admit_request(&intent, payload_bytes) {
            return NavigationPreparation::Rejected(error);
        }
        if self.stack.pending().is_none() {
            self.origin = Some((tree.id(), tree.seat_stamp(self.seat)));
        }
        self.stack.prepare(intent)
    }
    fn admit_request(
        &mut self,
        intent: &NavigationIntent<R>,
        payload_bytes: usize,
    ) -> Result<(), NavigationError> {
        self.charge()?;
        if payload_bytes > self.limits.max_route_payload_bytes() {
            return Err(NavigationError::LimitExceeded("payload bytes"));
        }
        if matches!(intent, NavigationIntent::Reset(path) if path.len() > self.limits.max_reset_entries())
        {
            return Err(NavigationError::LimitExceeded("reset entries"));
        }
        self.apply_budget();
        self.check_capacity(intent)
    }
    /// Prepares the policy's back operation.
    pub fn prepare_back(&mut self) -> NavigationPreparation<'_, R> {
        self.prepare_request(
            if self.back == BackPolicy::History {
                NavigationIntent::GoBack
            } else {
                NavigationIntent::Pop
            },
            0,
        )
    }
    /// Only history mode permits forward movement.
    pub fn prepare_forward(&mut self) -> NavigationPreparation<'_, R> {
        if self.back == BackPolicy::History {
            self.prepare_request(NavigationIntent::GoForward, 0)
        } else {
            NavigationPreparation::NoOp
        }
    }
    /// Applies back for an unmounted stack. A pending prompt consumes repeated back requests.
    pub fn try_back_disposition(&mut self) -> BackDisposition {
        if self.view().pending() {
            return BackDisposition::AwaitingConfirmation;
        }
        Self::back_result(self.prepare_back().finish())
    }
    /// Handles Back and captures the seat generation before a prompt can be delayed.
    pub fn try_back_disposition_on(&mut self, tree: &UiTree) -> BackDisposition {
        if self.view().pending() {
            return BackDisposition::AwaitingConfirmation;
        }
        let intent = if self.back == BackPolicy::History {
            NavigationIntent::GoBack
        } else {
            NavigationIntent::Pop
        };
        Self::back_result(self.prepare_request_on(tree, intent, 0).finish())
    }
    fn back_result(result: NavigationOutcome<R>) -> BackDisposition {
        match result {
            NavigationOutcome::Committed { .. } => BackDisposition::Handled,
            NavigationOutcome::AwaitingConfirmation { .. } => BackDisposition::AwaitingConfirmation,
            NavigationOutcome::NoOp => BackDisposition::Unhandled,
            _ => BackDisposition::Blocked,
        }
    }
    /// Withdraws outstanding consent without discarding edits.
    pub fn cancel_pending(&mut self) -> bool {
        self.receipt = None;
        let Some(token) = self.stack.pending().map(|p| p.token()) else {
            return false;
        };
        self.stack.cancel_pending(token).is_ok()
    }
    /// Reconciles domain deletion and invalidates outstanding work for retired pages.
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
        let result = self.stack.reconcile_routes(resolve, policy, fallback);
        if result.cancelled_pending() {
            self.receipt = None;
        }
        if result.removed_entries() != 0 {
            self.restore = None;
        }
        result
    }
}
