use std::sync::atomic::{AtomicU64, Ordering};

/// Identifies one request on its issuing gate, including retries of the same query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RemoteSelectionTicket {
    owner: u64,
    generation: u64,
}

impl RemoteSelectionTicket {
    /// Request sequence within the issuing gate.
    pub fn generation(self) -> u64 {
        self.generation
    }
}

/// Latest-wins filter for one independently published search or selection stream.
/// Invalidate on local edits, control retirement and document switches.
#[derive(Debug)]
pub struct RemoteSelectionGate {
    current: RemoteSelectionTicket,
    pending: bool,
    stale_dropped: u64,
}

impl Default for RemoteSelectionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteSelectionGate {
    /// Creates an idle gate with a unique identity, even when replacing another gate.
    pub fn new() -> Self {
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        let owner = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("remote selection gate identities exhausted");
        Self {
            current: RemoteSelectionTicket {
                owner,
                generation: 0,
            },
            pending: false,
            stale_dropped: 0,
        }
    }

    /// Supersedes any pending request. Carry the returned ticket with the response.
    pub fn begin_request(&mut self) -> RemoteSelectionTicket {
        self.current.generation = self
            .current
            .generation
            .checked_add(1)
            .expect("remote selection generations exhausted");
        self.pending = true;
        self.current
    }

    /// Cancels outstanding work without issuing a replacement or reusing its generation.
    pub fn invalidate(&mut self) {
        self.pending = false;
    }

    /// Whether this ticket can still complete, without consuming it.
    pub fn is_current(&self, ticket: RemoteSelectionTicket) -> bool {
        self.pending && self.current == ticket
    }

    /// Consumes a current terminal response exactly once, counting rejected deliveries.
    #[must_use]
    pub fn accept(&mut self, ticket: RemoteSelectionTicket) -> bool {
        if !self.is_current(ticket) {
            self.stale_dropped = self.stale_dropped.saturating_add(1);
            return false;
        }
        self.pending = false;
        true
    }

    /// Returns the accepted value for publication. Stale values are discarded.
    pub fn commit_if_current<T>(&mut self, ticket: RemoteSelectionTicket, value: T) -> Option<T> {
        self.accept(ticket).then_some(value)
    }

    /// Most recently issued sequence, or zero before the first request.
    pub fn current_generation(&self) -> u64 {
        self.current.generation
    }

    /// Whether a terminal response is outstanding.
    pub fn has_pending(&self) -> bool {
        self.pending
    }

    /// Rejected terminal deliveries over the lifetime of this gate.
    pub fn stale_dropped_count(&self) -> u64 {
        self.stale_dropped
    }
}
