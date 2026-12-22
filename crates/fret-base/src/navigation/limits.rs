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
            self.active_mut().restore = None;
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
    pub fn active_mut(&mut self) -> &mut RouteHost<R> {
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
    pub fn branch_mut(&mut self, key: &K) -> Option<&mut RouteHost<R>> {
        let total = self.total_entries();
        Some(Self::bind(self.hosts.get_mut(key)?, total, self.limits))
    }
    fn bind(host: &mut RouteHost<R>, total: usize, limits: RouteLimits) -> &mut RouteHost<R> {
        host.branch_cap = limits
            .max_total_entries
            .saturating_sub(total - host.view().len());
        host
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
