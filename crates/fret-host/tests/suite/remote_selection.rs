use fret_host::{RemoteSelectionGate, RemoteSelectionTicket};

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
