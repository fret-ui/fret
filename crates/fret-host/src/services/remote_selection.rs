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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_order_search_and_same_query_retry_publish_once() {
        let mut gate = RemoteSelectionGate::default();
        assert_eq!(gate.current_generation(), 0);
        assert!(!gate.has_pending());
        let first = gate.begin_request();
        let second = gate.begin_request();
        let retry = gate.begin_request();
        assert_eq!(
            [first, second, retry].map(RemoteSelectionTicket::generation),
            [1, 2, 3]
        );
        assert!(!gate.is_current(second));
        assert!(!gate.accept(second));
        assert!(gate.is_current(retry));
        assert_eq!(gate.commit_if_current(retry, "new"), Some("new"));
        assert!(!gate.has_pending());
        assert_eq!(gate.commit_if_current(first, "old"), None);
        assert!(!gate.accept(retry));
        assert_eq!(gate.stale_dropped_count(), 3);
    }

    #[test]
    fn document_round_trip_and_local_selection_retire_validation() {
        let mut gate = RemoteSelectionGate::new();
        let document_a = gate.begin_request();
        gate.invalidate();
        assert!(!gate.has_pending());
        let document_b = gate.begin_request();
        gate.invalidate();
        let reopened = gate.begin_request();
        assert!(!gate.accept(document_a));
        assert!(!gate.accept(document_b));
        assert!(gate.is_current(reopened));
        gate.invalidate();
        assert_eq!(gate.commit_if_current(reopened, 42), None);
        assert_eq!(gate.stale_dropped_count(), 3);
    }

    #[test]
    fn foreign_or_replaced_gate_cannot_consume_a_matching_generation() {
        let old = RemoteSelectionGate::new().begin_request();
        let mut gate = RemoteSelectionGate::new();
        let current = gate.begin_request();
        assert_eq!(current.generation(), old.generation());
        assert!(!gate.accept(old));
        assert!(gate.accept(current));
        assert_eq!(gate.stale_dropped_count(), 1);
    }
}
