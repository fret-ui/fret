//! Integration coverage for typed navigation history, leave guards, and restored state.

use std::fmt::Debug;

use fret_core::{
    LeaveGuard, NavigationBudget, NavigationEntryId, NavigationError, NavigationGuardToken,
    NavigationIntent, NavigationOutcome, NavigationStack, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, Overflow, ViewportMetrics},
};

fn assert_committed<R: Debug>(
    outcome: NavigationOutcome<R>,
    from: NavigationEntryId,
    to: NavigationEntryId,
) {
    let NavigationOutcome::Committed { previous, current } = outcome else {
        panic!("expected committed navigation, got {outcome:?}");
    };
    assert_eq!(previous, Some(from));
    assert_eq!(current, to);
}

fn navigate<R: Debug>(
    stack: &mut NavigationStack<R>,
    intent: NavigationIntent<R>,
) -> NavigationEntryId {
    let from = stack.current().id();
    let outcome = stack.navigate(intent);
    let to = stack.current().id();
    assert_committed(outcome, from, to);
    to
}

fn awaiting<R: Debug>(
    outcome: NavigationOutcome<R>,
    expected_from: NavigationEntryId,
) -> NavigationGuardToken {
    let NavigationOutcome::AwaitingConfirmation { token, from } = outcome else {
        panic!("expected confirmation request, got {outcome:?}");
    };
    assert_eq!(from, expected_from);
    token
}

fn routes(stack: &NavigationStack<&'static str>) -> Vec<&'static str> {
    stack.entries().iter().map(|entry| *entry.route()).collect()
}

#[test]
fn navigation_tracks_the_cursor_and_discards_forward_history_on_a_new_branch() {
    use NavigationIntent::{GoBack, GoForward, JumpTo, Pop, Push, Replace, Reset};

    let mut stack = NavigationStack::new("root");
    let root = stack.current().id();
    assert_ne!(root.raw(), 0);
    assert_eq!(stack.cursor(), 0);
    assert!(!stack.can_pop());
    assert!(!stack.can_go_back());
    assert!(!stack.can_go_forward());
    for intent in [Pop, GoBack, GoForward, JumpTo(root)] {
        assert_eq!(stack.navigate(intent), NavigationOutcome::NoOp);
    }

    let list = navigate(&mut stack, Push("list"));
    let detail = navigate(&mut stack, Push("detail"));
    assert!(root.raw() < list.raw() && list.raw() < detail.raw());
    assert_eq!(stack.cursor(), 2);
    assert!(stack.can_pop());
    assert!(!stack.can_go_forward());

    assert_eq!(navigate(&mut stack, GoBack), list);
    assert_eq!(stack.cursor(), 1);
    assert!(stack.can_go_back());
    assert!(stack.can_go_forward());
    assert_eq!(navigate(&mut stack, GoForward), detail);
    assert_eq!(navigate(&mut stack, JumpTo(root)), root);
    assert_eq!(stack.navigate(Pop), NavigationOutcome::NoOp);
    assert_eq!(routes(&stack), ["root", "list", "detail"]);
    assert_eq!(navigate(&mut stack, JumpTo(detail)), detail);
    navigate(&mut stack, GoBack);

    let branch = navigate(&mut stack, Push("branch"));
    assert_eq!(routes(&stack), ["root", "list", "branch"]);
    assert_eq!(stack.cursor(), 2);
    assert!(!stack.can_go_forward());
    assert!(stack.entry(detail).is_none());
    assert_eq!(navigate(&mut stack, Pop), list);
    assert!(stack.entry(branch).is_none());

    let replacement = navigate(&mut stack, Replace("replacement"));
    assert_ne!(replacement, list);
    assert!(stack.entry(list).is_none());
    assert_eq!(routes(&stack), ["root", "replacement"]);
    assert_eq!(stack.cursor(), 1);
    navigate(&mut stack, Reset(vec!["home", "settings", "audio"]));
    assert_eq!(routes(&stack), ["home", "settings", "audio"]);
    assert_eq!(stack.cursor(), 2);
    assert_eq!(stack.current().route(), &"audio");
    assert!(stack.entry(root).is_none());
}

#[test]
fn leaving_a_dirty_active_entry_defers_each_intent_and_cancel_preserves_state() {
    use NavigationIntent::{GoBack, GoForward, JumpTo, Pop, Push, Replace, Reset};

    let mut stack = NavigationStack::new("root");
    let root = stack.current().id();
    let editor = navigate(&mut stack, Push("editor"));
    navigate(&mut stack, Push("preview"));
    navigate(&mut stack, GoBack);
    stack.set_current_leave_guard(LeaveGuard::dirty("Unsaved edits"));

    for intent in [
        Pop,
        Replace("replacement"),
        GoBack,
        GoForward,
        JumpTo(root),
        Reset(vec!["home"]),
    ] {
        let token = awaiting(stack.navigate(intent.clone()), editor);
        let pending = stack.pending().unwrap();
        assert_eq!(pending.token(), token);
        assert_eq!(pending.from_entry(), editor);
        assert_eq!(pending.intent(), &intent);
        assert_eq!(pending.blocked_entries(), &[editor]);
        assert_eq!(pending.reason(), Some("Unsaved edits"));
        assert_eq!(stack.current().id(), editor);
        assert_eq!(routes(&stack), ["root", "editor", "preview"]);

        stack.cancel_pending(token).unwrap();
        assert!(stack.pending().is_none());
        assert!(stack.current().is_dirty());
        assert_eq!(stack.cursor(), 1);
    }

    assert_eq!(stack.navigate(JumpTo(editor)), NavigationOutcome::NoOp);
    stack.set_current_dirty(false);
    assert_eq!(stack.current().guard(), &LeaveGuard::clean());
    assert_eq!(navigate(&mut stack, GoBack), root);
}

#[test]
fn tokens_reject_other_stacks_and_stale_replies_without_changing_pending_state() {
    use NavigationIntent::{GoBack, Pop, Push, Replace, Reset};

    let mut stack = NavigationStack::new("root");
    let editor = navigate(&mut stack, Push("editor"));
    stack.set_current_dirty(true);
    let token = awaiting(stack.navigate(Pop), editor);

    let mut other = NavigationStack::new("other");
    let other_entry = other.current().id();
    assert!(other_entry.raw() > editor.raw());
    other.set_current_dirty(true);
    let foreign = awaiting(other.navigate(Replace("other result")), other_entry);
    assert_ne!(token.raw(), 0);
    assert!(foreign.raw() > token.raw());

    assert_eq!(
        stack.navigate(GoBack),
        NavigationOutcome::Rejected(NavigationError::PendingConfirmationActive(token)),
    );
    assert_eq!(
        stack.navigate(Reset(Vec::new())),
        NavigationOutcome::Rejected(NavigationError::PendingConfirmationActive(token)),
    );
    assert_eq!(
        stack.confirm_pending(foreign),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(foreign)),
    );
    assert_eq!(
        other.cancel_pending(token),
        Err(NavigationError::InvalidToken(token))
    );
    assert_eq!(other.pending().unwrap().token(), foreign);
    assert_eq!(stack.pending().unwrap().token(), token);
    assert_eq!(stack.current().id(), editor);
    assert!(stack.current().is_dirty());

    stack.cancel_pending(token).unwrap();
    assert_eq!(
        stack.cancel_pending(token),
        Err(NavigationError::InvalidToken(token))
    );
    let next = awaiting(stack.navigate(Replace("saved destination")), editor);
    assert!(next.raw() > foreign.raw());
    assert_eq!(
        stack.confirm_pending(token),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(token)),
    );
    assert_eq!(
        stack.cancel_pending(token),
        Err(NavigationError::InvalidToken(token))
    );
    assert_eq!(stack.pending().unwrap().token(), next);

    let outcome = stack.confirm_pending(next);
    assert_committed(outcome, editor, stack.current().id());
    assert!(stack.entry(editor).is_none());
    assert_eq!(routes(&stack), ["root", "saved destination"]);
    assert!(!stack.current().is_dirty());
    assert!(stack.pending().is_none());
    assert_eq!(
        stack.confirm_pending(next),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(next)),
    );
    let outcome = other.confirm_pending(foreign);
    assert_committed(outcome, other_entry, other.current().id());
    assert_eq!(other.current().route(), &"other result");
}

#[test]
fn confirming_back_and_jump_preserves_dirty_history_and_skipped_entries() {
    use NavigationIntent::{GoBack, GoForward, JumpTo, Push};

    let mut stack = NavigationStack::new("root");
    let root = stack.current().id();
    let middle = navigate(&mut stack, Push("middle"));
    let tip = navigate(&mut stack, Push("tip"));
    stack.set_current_dirty(true);
    let token = awaiting(stack.navigate(GoBack), tip);
    assert_committed(stack.confirm_pending(token), tip, middle);
    assert!(stack.entry(tip).unwrap().is_dirty());
    assert_eq!(navigate(&mut stack, GoForward), tip);

    assert!(stack.set_dirty(middle, true));
    let token = awaiting(stack.navigate(JumpTo(root)), tip);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[tip]);
    assert_committed(stack.confirm_pending(token), tip, root);
    assert_eq!(routes(&stack), ["root", "middle", "tip"]);
    assert!(stack.entry(middle).unwrap().is_dirty());
    assert_eq!(navigate(&mut stack, JumpTo(tip)), tip);
    assert!(stack.current().is_dirty());
    awaiting(stack.navigate(GoBack), tip);
}

#[test]
fn reset_checks_every_discarded_dirty_route_and_keeps_the_deep_link_destination() {
    use NavigationIntent::{GoBack, Push, Reset};

    let mut stack =
        NavigationStack::with_budget("root", NavigationBudget::default().with_max_entries(3));
    let root = stack.current().id();
    let middle = navigate(&mut stack, Push("middle"));
    let tip = navigate(&mut stack, Push("tip"));
    navigate(&mut stack, GoBack);
    assert!(stack.set_leave_guard(root, LeaveGuard::dirty("Root edits")));
    stack.set_current_leave_guard(LeaveGuard::dirty("Middle edits"));
    assert!(stack.set_dirty(tip, true));

    let intent = Reset(vec!["oldest", "home", "settings", "advanced"]);
    let token = awaiting(stack.navigate(intent.clone()), middle);
    let pending = stack.pending().unwrap();
    assert_eq!(pending.intent(), &intent);
    assert_eq!(pending.blocked_entries(), &[root, middle, tip]);
    assert_eq!(pending.reason(), Some("Middle edits"));
    let outcome = stack.confirm_pending(token);
    assert_committed(outcome, middle, stack.current().id());
    assert_eq!(routes(&stack), ["home", "settings", "advanced"]);
    assert_eq!(stack.cursor(), 2);
    assert!(!stack.current().is_dirty());
    for removed in [root, middle, tip] {
        assert!(stack.entry(removed).is_none());
    }
}

#[test]
fn pop_and_replace_check_dirty_forward_entries_before_discarding_them() {
    use NavigationIntent::{GoBack, Pop, Push, Replace};

    for (intent, destination) in [(Pop, "root"), (Replace("new"), "new")] {
        let mut stack = NavigationStack::new("root");
        let middle = navigate(&mut stack, Push("middle"));
        let tip = navigate(&mut stack, Push("tip"));
        navigate(&mut stack, GoBack);
        assert!(stack.set_leave_guard(tip, LeaveGuard::dirty("Forward edits")));

        let token = awaiting(stack.navigate(intent), middle);
        assert_eq!(stack.pending().unwrap().blocked_entries(), &[tip]);
        assert_eq!(stack.pending().unwrap().reason(), Some("Forward edits"));
        let outcome = stack.confirm_pending(token);
        assert_committed(outcome, middle, stack.current().id());
        assert_eq!(stack.current().route(), &destination);
        assert!(stack.entry(tip).is_none());
        assert!(!stack.can_go_forward());
    }
}

#[test]
fn push_leaves_a_retained_dirty_parent_by_default_and_guards_dirty_forward_entries() {
    use NavigationIntent::{GoBack, Push};

    let mut stack = NavigationStack::new("parent");
    let parent = stack.current().id();
    stack.set_current_dirty(true);
    assert!(!stack.guard_on_push());
    let child = navigate(&mut stack, Push("child"));
    assert!(stack.entry(parent).unwrap().is_dirty());

    stack.set_current_leave_guard(LeaveGuard::dirty("Child edits"));
    let token = awaiting(stack.navigate(GoBack), child);
    assert_committed(stack.confirm_pending(token), child, parent);
    let token = awaiting(stack.navigate(Push("branch")), parent);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[child]);
    assert_eq!(stack.pending().unwrap().reason(), Some("Child edits"));
    let outcome = stack.confirm_pending(token);
    assert_committed(outcome, parent, stack.current().id());
    assert_eq!(routes(&stack), ["parent", "branch"]);
    assert!(stack.entry(parent).unwrap().is_dirty());

    let mut guarded = NavigationStack::new("parent").with_guard_on_push(true);
    let parent = guarded.current().id();
    assert!(guarded.guard_on_push());
    guarded.set_current_dirty(true);
    let token = awaiting(guarded.navigate(Push("child")), parent);
    assert_eq!(guarded.pending().unwrap().blocked_entries(), &[parent]);
    guarded.cancel_pending(token).unwrap();
    guarded.set_guard_on_push(false);
    navigate(&mut guarded, Push("child"));
}

#[test]
fn push_guards_dirty_evictions_and_works_with_a_one_entry_budget() {
    use NavigationIntent::Push;

    let mut stack =
        NavigationStack::with_budget("root", NavigationBudget::default().with_max_entries(2));
    let root = stack.current().id();
    stack.set_current_dirty(true);
    let editor = navigate(&mut stack, Push("editor"));
    let token = awaiting(stack.navigate(Push("preview")), editor);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[root]);
    let outcome = stack.confirm_pending(token);
    assert_committed(outcome, editor, stack.current().id());
    assert_eq!(routes(&stack), ["editor", "preview"]);
    assert_eq!(stack.cursor(), 1);

    stack.set_budget(stack.budget().with_max_entries(0));
    let preview = stack.current().id();
    stack.set_current_dirty(true);
    let token = awaiting(stack.navigate(Push("next")), preview);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[preview]);
    let outcome = stack.confirm_pending(token);
    assert_committed(outcome, preview, stack.current().id());
    assert_eq!(routes(&stack), ["next"]);
    assert_eq!(stack.cursor(), 0);
    navigate(&mut stack, Push("last"));
    assert_eq!(routes(&stack), ["last"]);
}

#[test]
fn force_clears_pending_and_still_validates_intents() {
    use NavigationIntent::{JumpTo, Pop, Push, Replace, Reset};

    let mut stack = NavigationStack::new("root");
    let root = stack.current().id();
    let editor = navigate(&mut stack, Push("editor"));
    let unknown = NavigationStack::new("elsewhere").current().id();
    stack.set_current_dirty(true);
    assert_eq!(
        stack.navigate(JumpTo(unknown)),
        NavigationOutcome::Rejected(NavigationError::UnknownEntry(unknown)),
    );
    assert_eq!(
        stack.navigate(Reset(Vec::new())),
        NavigationOutcome::Rejected(NavigationError::EmptyReset),
    );
    let token = awaiting(stack.navigate(Pop), editor);
    assert_eq!(
        stack.force_navigate(Reset(Vec::new())),
        NavigationOutcome::Rejected(NavigationError::EmptyReset),
    );
    assert!(stack.pending().is_none());
    assert_eq!(
        stack.cancel_pending(token),
        Err(NavigationError::InvalidToken(token))
    );
    assert_eq!(
        stack.force_navigate(JumpTo(unknown)),
        NavigationOutcome::Rejected(NavigationError::UnknownEntry(unknown)),
    );
    assert_eq!(stack.current().id(), editor);
    assert!(stack.current().is_dirty());

    let token = awaiting(stack.navigate(Replace("deferred")), editor);
    assert_committed(stack.force_navigate(Pop), editor, root);
    assert!(stack.pending().is_none());
    assert_eq!(routes(&stack), ["root"]);
    assert_eq!(
        stack.confirm_pending(token),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(token)),
    );
}

#[test]
fn tightening_a_budget_is_elementwise_monotone_and_idempotent() {
    let budget = NavigationBudget::default()
        .with_max_entries(8)
        .with_max_scroll_snapshots_per_entry(4);
    for entries in [0, 1, 4, 8, 16, usize::MAX] {
        for scroll in [0, 1, 4, 8, usize::MAX] {
            let requested = NavigationBudget::default()
                .with_max_entries(entries)
                .with_max_scroll_snapshots_per_entry(scroll);
            let narrowed = budget.tighten(requested);
            assert_eq!(
                narrowed.max_entries(),
                entries.clamp(1, budget.max_entries())
            );
            assert_eq!(narrowed.max_scroll_snapshots_per_entry(), scroll.min(4));
            assert_eq!(narrowed.tighten(requested), narrowed);
            assert_eq!(narrowed.tighten(budget), narrowed);
        }
    }
}

#[test]
fn tightening_retains_the_active_entry_and_nearest_remaining_forward_history() {
    use NavigationIntent::{GoBack, Reset};

    let mut stack = NavigationStack::new("root");
    navigate(&mut stack, Reset(vec!["a", "b", "c", "d", "e"]));
    navigate(&mut stack, GoBack);
    let current = navigate(&mut stack, GoBack);
    stack.set_current_dirty(true);
    stack
        .current_mut()
        .restorable_mut()
        .set_focused_key(Some("active"));
    let forward = stack.entries()[3].id();
    let mut entry = stack.entry_mut(forward).unwrap();
    let mut state = entry.restorable_mut();
    assert!(state.set_scroll_offset("first", [0.0, 10.0]));
    assert!(state.set_scroll_offset("second", [0.0, 20.0]));

    let budget = stack
        .budget()
        .with_max_entries(4)
        .with_max_scroll_snapshots_per_entry(1);
    stack.set_budget(stack.budget().tighten(budget));
    assert_eq!(routes(&stack), ["b", "c", "d", "e"]);
    assert_eq!(stack.current().id(), current);
    assert_eq!(stack.cursor(), 1);
    let state = stack.entry(forward).unwrap().restorable();
    assert_eq!(state.scroll_offset("first"), Some([0.0, 10.0]));
    assert_eq!(state.scroll_offset("second"), None);

    stack.set_budget(stack.budget().with_max_entries(2));
    assert_eq!(routes(&stack), ["c", "d"]);
    assert_eq!(stack.cursor(), 0);
    stack.set_budget(stack.budget().with_max_entries(0));
    assert_eq!(stack.budget().max_entries(), 1);
    assert_eq!(routes(&stack), ["c"]);
    assert_eq!(stack.cursor(), 0);
    assert_eq!(stack.current().id(), current);
    assert!(stack.current().is_dirty());
    assert_eq!(stack.current().restorable().focused_key(), Some("active"));
    assert!(!stack.can_go_forward());
}

#[test]
fn entry_budget_changes_invalidate_deferred_plans_and_scroll_budget_changes_keep_them() {
    use NavigationIntent::{GoBack, Pop, Push};

    let mut stack = NavigationStack::new("root");
    navigate(&mut stack, Push("editor"));
    let active = stack.current().id();
    stack.set_current_dirty(true);
    let token = awaiting(stack.navigate(Pop), active);
    stack.set_budget(stack.budget().with_max_scroll_snapshots_per_entry(0));
    assert_eq!(stack.pending().unwrap().token(), token);

    stack.set_budget(stack.budget().with_max_entries(1));
    assert!(stack.pending().is_none());
    assert_eq!(stack.current().id(), active);
    assert!(stack.current().is_dirty());
    assert_eq!(
        stack.confirm_pending(token),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(token)),
    );
    assert_eq!(stack.navigate(GoBack), NavigationOutcome::NoOp);
}

#[test]
fn restorable_state_round_trips_tree_scroll_and_enforces_the_snapshot_limit() {
    let mut tree = UiTree::new();
    let scroller = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(100.0);
            style.overflow_y = Overflow::Scroll;
        }),
    );
    tree.spawn_child(
        scroller,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(300.0);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    let saved = [0.0, 48.0];
    assert!(tree.set_scroll_offset(scroller, saved));

    let budget = NavigationBudget::default().with_max_scroll_snapshots_per_entry(2);
    let mut stack = NavigationStack::with_budget("list", budget);
    let parent = stack.current().id();
    {
        let mut entry = stack.current_mut();
        let mut state = entry.restorable_mut();
        state.set_focused_key(Some("item-8"));
        state.set_focused_id(Some("item-name"));
        assert!(state.capture_tree_scroll("list", &tree, scroller));
        assert!(state.set_scroll_offset("other", [f32::NAN, f32::INFINITY]));
        assert_eq!(state.scroll_offset("other"), Some([0.0, 0.0]));
        assert!(!state.set_scroll_offset("excess", [3.0, 4.0]));
        assert!(state.set_scroll_offset("other", [-f32::INFINITY, 12.0]));
        assert_eq!(state.scroll_offsets().len(), 2);
        assert_eq!(state.scroll_offset("other"), Some([0.0, 12.0]));
    }

    navigate(&mut stack, NavigationIntent::Push("detail"));
    assert!(tree.set_scroll_offset(scroller, [0.0, 12.0]));
    assert!(stack.current().restorable().scroll_offsets().is_empty());
    assert!(
        stack
            .current_mut()
            .restorable_mut()
            .capture_tree_scroll("list", &tree, scroller)
    );
    assert_eq!(navigate(&mut stack, NavigationIntent::Pop), parent);
    let state = stack.current().restorable();
    assert_eq!(state.focused_key(), Some("item-8"));
    assert_eq!(state.focused_id(), Some("item-name"));
    assert!(!state.restore_tree_scroll("missing", &mut tree, scroller));
    assert!(state.restore_tree_scroll("list", &mut tree, scroller));
    assert_eq!(tree.scroll_offset(scroller), saved);
    assert!(!state.restore_tree_scroll("list", &mut tree, scroller));

    stack.set_budget(budget.with_max_scroll_snapshots_per_entry(1));
    assert_eq!(
        stack.current().restorable().scroll_offset("list"),
        Some(saved)
    );
    assert_eq!(stack.current().restorable().scroll_offset("other"), None);
    assert!(
        !stack
            .current_mut()
            .restorable_mut()
            .capture_tree_scroll("another", &tree, scroller)
    );
    stack.set_budget(budget.with_max_scroll_snapshots_per_entry(0));
    assert!(stack.current().restorable().scroll_offsets().is_empty());
    assert!(
        !stack
            .current_mut()
            .restorable_mut()
            .capture_tree_scroll("list", &tree, scroller)
    );
}

#[test]
fn leave_guard_reason_is_bounded_at_a_utf8_boundary() {
    let prefix = "a".repeat(255);
    let reason = format!("{prefix}界");
    let guard = LeaveGuard::dirty(&reason);
    assert!(guard.is_dirty());
    assert_eq!(guard.reason(), Some(prefix.as_str()));
    assert_eq!(LeaveGuard::dirty("").reason(), None);
}

#[test]
fn a_deferred_route_payload_can_be_moved_without_clone_or_equality() {
    #[derive(Debug)]
    struct Route(String);

    let mut stack = NavigationStack::new(Route("initial".to_owned()));
    let initial = stack.current().id();
    stack.current_mut().route_mut().0.push_str(" edits");
    assert_eq!(stack.current().route().0, "initial edits");
    stack.set_current_dirty(true);
    let token = awaiting(
        stack.navigate(NavigationIntent::Replace(Route("deferred".to_owned()))),
        initial,
    );
    let outcome = stack.confirm_pending(token);
    assert_committed(outcome, initial, stack.current().id());
    assert_eq!(stack.current().route().0, "deferred");
}

#[test]
fn confirming_reissues_a_fresh_prompt_when_guards_change_while_pending() {
    use NavigationIntent::{GoBack, Pop, Push, Replace, Reset};

    // 1. Another retained entry becomes dirty while Reset confirmation is open.
    let mut stack = NavigationStack::new("a");
    let a = stack.current().id();
    let b = navigate(&mut stack, Push("b"));
    stack.set_dirty(b, true);
    let token = awaiting(stack.navigate(Reset(vec!["c"])), b);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[b]);

    assert!(stack.set_dirty(a, true));
    let refreshed = awaiting(stack.confirm_pending(token), b);
    assert_ne!(refreshed, token);
    assert_eq!(routes(&stack), ["a", "b"]);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[a, b]);
    assert_eq!(
        stack.confirm_pending(token),
        NavigationOutcome::Rejected(NavigationError::InvalidToken(token))
    );
    let committed = stack.confirm_pending(refreshed);
    assert_committed(committed, b, stack.current().id());
    assert_eq!(routes(&stack), ["c"]);

    // 2. Cleaning and re-dirtying an already-blocked entry invalidates the prior token.
    let c = stack.current().id();
    stack.set_leave_guard(c, LeaveGuard::dirty("first draft"));
    let t1 = awaiting(stack.navigate(Replace("d")), c);
    assert!(stack.set_dirty(c, false));
    assert!(stack.set_leave_guard(c, LeaveGuard::dirty("first draft")));
    let t2 = awaiting(stack.confirm_pending(t1), c);
    assert_ne!(t2, t1);
    assert_eq!(stack.pending().unwrap().reason(), Some("first draft"));

    // 3. Updating a guard reason also re-prompts with the latest reason.
    assert!(stack.set_leave_guard(c, LeaveGuard::dirty("second draft")));
    let t3 = awaiting(stack.confirm_pending(t2), c);
    assert_ne!(t3, t2);
    assert_eq!(stack.pending().unwrap().reason(), Some("second draft"));
    let committed = stack.confirm_pending(t3);
    assert_committed(committed, c, stack.current().id());
    assert_eq!(routes(&stack), ["d"]);

    // 4. Forward history becoming dirty while Pop/Replace is pending re-prompts with it.
    let d = stack.current().id();
    let e = navigate(&mut stack, Push("e"));
    let f = navigate(&mut stack, Push("f"));
    navigate(&mut stack, GoBack);
    stack.set_dirty(e, true);
    let pop_token = awaiting(stack.navigate(Pop), e);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[e]);
    assert!(stack.set_dirty(f, true));
    let pop_refreshed = awaiting(stack.confirm_pending(pop_token), e);
    assert_ne!(pop_refreshed, pop_token);
    assert_eq!(stack.pending().unwrap().blocked_entries(), &[e, f]);
    let committed = stack.confirm_pending(pop_refreshed);
    assert_committed(committed, e, d);
    assert_eq!(routes(&stack), ["d"]);

    // 5. Saving/cleaning the dirty entry while pending lets the original token commit cleanly.
    stack.set_dirty(d, true);
    let save_token = awaiting(stack.navigate(Replace("saved")), d);
    stack.set_dirty(d, false);
    let committed = stack.confirm_pending(save_token);
    assert_committed(committed, d, stack.current().id());
    assert_eq!(routes(&stack), ["saved"]);
}
