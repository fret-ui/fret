#![cfg_attr(not(test), no_main)]
#![forbid(unsafe_code)]

use fret_core::{
    DraftRevision, InvalidRoutePolicy, LeaveGuard, NavigationBudget, NavigationEntryId,
    NavigationError, NavigationGuardToken,
    NavigationIntent::{self, *},
    NavigationOutcome, NavigationPreparation, NavigationStack, RouteValidity,
};
use std::collections::BTreeSet;

#[cfg(not(test))]
libfuzzer_sys::fuzz_target!(|bytes: &[u8]| replay(bytes));

// None marks a new visit, including a second visit with an identical payload.
#[derive(Clone, Default)]
struct Visit {
    id: Option<NavigationEntryId>,
    route: u8,
    dirty: bool,
    revision: u64,
}
impl Visit {
    fn new(route: u8) -> Self {
        Self {
            route,
            ..Self::default()
        }
    }
}

struct Prompt {
    token: NavigationGuardToken,
    intent: NavigationIntent<u8>,
    blocked: Vec<(NavigationEntryId, u64)>,
}

struct Model {
    history: Vec<Visit>,
    at: usize,
    limit: usize,
    scroll_limit: usize,
    prompt: Option<Prompt>,
    stale: Option<NavigationGuardToken>,
    entries: BTreeSet<NavigationEntryId>,
    tokens: BTreeSet<NavigationGuardToken>,
}

impl Model {
    fn retire(&mut self) {
        if let Some(prompt) = self.prompt.take() {
            self.stale = Some(prompt.token);
        }
    }

    // Construct a candidate history by value, independently of the stack's retained ranges.
    fn candidate(&self, intent: &NavigationIntent<u8>) -> (Vec<Visit>, usize) {
        let mut next = self.history.clone();
        let mut at = self.at;
        match intent {
            Push(route) | Replace(route) => {
                next.truncate(at + usize::from(matches!(intent, Push(_))));
                next.push(Visit::new(*route));
                if next.len() > self.limit {
                    next.remove(0);
                }
                at = next.len() - 1;
            }
            Pop if at > 0 => {
                next.truncate(at);
                at -= 1;
            }
            Pop | GoBack => at = at.saturating_sub(1),
            GoForward => at = (at + 1).min(next.len() - 1),
            JumpTo(id) => at = next.iter().position(|v| v.id == Some(*id)).unwrap(),
            Reset(routes) => {
                next = routes
                    .iter()
                    .rev()
                    .take(self.limit)
                    .rev()
                    .copied()
                    .map(Visit::new)
                    .collect();
                at = next.len() - 1;
            }
            _ => unreachable!(),
        }
        (next, at)
    }

    fn request(
        &mut self,
        stack: &mut NavigationStack<u8>,
        intent: NavigationIntent<u8>,
        reply: bool,
        abort: bool,
    ) {
        let prepared = if reply {
            stack.prepare_confirm(self.prompt.as_ref().unwrap().token)
        } else {
            stack.prepare(intent.clone())
        };
        if !reply && let Some(p) = &self.prompt {
            assert_eq!(
                prepared.finish(),
                NavigationOutcome::Rejected(NavigationError::PendingConfirmationActive(p.token))
            );
            return;
        }
        let (next, at) = self.candidate(&intent);
        let from = self.history[self.at].id.unwrap();
        if next[at].id == Some(from) {
            assert_eq!(prepared.finish(), NavigationOutcome::NoOp);
            return;
        }
        // Every edit advances the draft. Consent covers only the exact revisions
        // of dirty visits being left or removed, including forward history.
        let blocked: Vec<_> = self
            .history
            .iter()
            .filter(|v| v.dirty && (v.id == Some(from) || !next.iter().any(|n| n.id == v.id)))
            .map(|v| (v.id.unwrap(), v.revision))
            .collect();
        if blocked.iter().any(|pair| {
            !self
                .prompt
                .as_ref()
                .is_some_and(|p| p.blocked.contains(pair))
        }) {
            let NavigationPreparation::AwaitingConfirmation {
                token,
                from: source,
            } = prepared
            else {
                panic!("unguarded departure")
            };
            assert_eq!(source, from);
            assert!(self.tokens.insert(token));
            self.retire();
            self.prompt = Some(Prompt {
                token,
                intent,
                blocked,
            });
            return;
        }
        let NavigationPreparation::Ready(tx) = prepared else {
            panic!("expected reservation")
        };
        assert_eq!(tx.from_entry(), from);
        assert_eq!(*tx.destination(), next[at].route);
        let current = tx.destination_id();
        if let Some(id) = next[at].id {
            assert_eq!(current, id);
        }
        if abort {
            tx.abort();
        } else {
            assert_eq!(
                tx.commit(),
                NavigationOutcome::Committed {
                    previous: Some(from),
                    current
                }
            );
            self.retire();
            self.history = next;
            self.at = at;
        }
    }

    fn tighten(&mut self, stack: &mut NavigationStack<u8>, n: usize) {
        let cap = NavigationBudget::default()
            .with_max_entries(n)
            .with_max_scroll_snapshots_per_entry(n / 2);
        let tight = stack.budget().tighten(cap);
        assert_eq!(tight.tighten(cap), tight);
        assert_eq!(cap.tighten(stack.budget()), tight);
        stack.set_budget(tight);
        if n.max(1) < self.limit {
            self.retire();
        }
        self.limit = self.limit.min(n.max(1));
        self.scroll_limit = self.scroll_limit.min(n / 2);
        while self.history.len() > self.limit {
            if self.at == 0 {
                self.history.pop();
            } else {
                self.history.remove(0);
                self.at -= 1;
            }
        }
    }

    fn reconcile(&mut self, stack: &mut NavigationStack<u8>, deleted: u8) {
        let result = stack.reconcile_routes(
            |route| {
                if *route == deleted {
                    RouteValidity::Invalid
                } else if route % 2 == 0 {
                    RouteValidity::TemporarilyUnavailable
                } else {
                    RouteValidity::Valid
                }
            },
            InvalidRoutePolicy::default(),
            || 255,
        );
        let count = self.history.len();
        for i in (0..count).rev() {
            if self.history[i].route == deleted {
                self.history.remove(i);
                if i <= self.at {
                    self.at = self.at.saturating_sub(1);
                }
            }
        }
        assert_eq!(result.removed_entries(), count - self.history.len());
        let cancel = self.prompt.as_ref().is_some_and(|p| {
            count != self.history.len()
                || match &p.intent {
                    Push(r) | Replace(r) => *r == deleted,
                    Reset(path) => path.contains(&deleted),
                    _ => false,
                }
        });
        assert_eq!(result.cancelled_pending(), cancel);
        if cancel {
            self.retire();
        }
        assert_eq!(result.used_fallback(), self.history.is_empty());
        if self.history.is_empty() {
            self.history.push(Visit::new(255));
        }
    }

    fn check(&mut self, stack: &NavigationStack<u8>) {
        // 1. Nonempty bounded history. 2. Cursor. 3. Fresh, stable IDs.
        assert_eq!(stack.budget().max_entries(), self.limit);
        assert_eq!(
            stack.budget().max_scroll_snapshots_per_entry(),
            self.scroll_limit
        );
        assert!((1..=self.limit).contains(&stack.entries().len()));
        assert_eq!(stack.entries().len(), self.history.len());
        assert_eq!(stack.cursor(), self.at);
        for (actual, expected) in stack.entries().iter().zip(&mut self.history) {
            if expected.id.is_none() {
                assert!(self.entries.insert(actual.id()));
                expected.id = Some(actual.id());
            }
            assert_eq!(Some(actual.id()), expected.id);
            // 4. Route order. 5. Guards. 6. Draft revisions.
            assert_eq!(*actual.route(), expected.route);
            assert_eq!(actual.is_dirty(), expected.dirty);
            assert_eq!(actual.guard().reason(), expected.dirty.then_some("draft"));
            assert_eq!(actual.draft_revision().raw(), expected.revision);
        }
        // 7. Directional reachability. 8. Exact pending authority.
        assert_eq!(stack.can_go_back(), self.at > 0);
        assert_eq!(stack.can_go_forward(), self.at + 1 < self.history.len());
        assert_eq!(
            stack.pending().map(|p| p.token()),
            self.prompt.as_ref().map(|p| p.token)
        );
        if let Some(p) = &self.prompt {
            let actual = stack.pending().unwrap();
            assert_eq!(actual.from_entry(), self.history[self.at].id.unwrap());
            assert_eq!(actual.intent(), &p.intent);
            assert!(
                actual
                    .blocked_entries()
                    .iter()
                    .copied()
                    .eq(p.blocked.iter().map(|b| b.0))
            );
        }
    }
}

pub fn replay(bytes: &[u8]) {
    let budget = NavigationBudget::default()
        .with_max_entries(9)
        .with_max_scroll_snapshots_per_entry(4);
    let mut stack = NavigationStack::with_budget(0, budget).with_guard_on_push(true);
    let mut model = Model {
        history: vec![Visit::new(0)],
        at: 0,
        limit: 9,
        scroll_limit: 4,
        prompt: None,
        stale: None,
        entries: BTreeSet::new(),
        tokens: BTreeSet::new(),
    };
    model.check(&stack);
    // Low nibble selects an operation. High nibble chooses a route or visit (0 = current).
    for &byte in bytes.iter().take(4096) {
        let op = byte & 15;
        let arg = byte >> 4;
        let index = (model.at + usize::from(arg)) % model.history.len();
        let intent = match op {
            0 => Push(arg),
            1 => Pop,
            2 => Replace(arg),
            3 => Reset(vec![0, arg, arg]),
            4 => GoBack,
            5 => GoForward,
            6 => JumpTo(model.history[index].id.unwrap()),
            7 | 8 => {
                let visit = &mut model.history[index];
                visit.dirty = op == 7;
                visit.revision += 1;
                let guard = if visit.dirty {
                    LeaveGuard::dirty("draft")
                } else {
                    LeaveGuard::clean()
                };
                assert!(stack.set_leave_guard_with_revision(
                    visit.id.unwrap(),
                    guard,
                    DraftRevision::new(visit.revision)
                ));
                model.check(&stack);
                continue;
            }
            9 | 10 => model
                .prompt
                .as_ref()
                .map_or(Push(arg), |p| p.intent.clone()),
            11..=15 => {
                match op {
                    11 => {
                        if let Some(p) = &model.prompt {
                            stack.cancel_pending(p.token).unwrap();
                            model.retire();
                        }
                    }
                    12 => {
                        if let Some(token) = model.stale {
                            assert_eq!(
                                stack.confirm_pending(token),
                                NavigationOutcome::Rejected(NavigationError::InvalidToken(token))
                            );
                        }
                    }
                    13 => model.reconcile(&mut stack, arg),
                    14 => model.tighten(&mut stack, usize::from(arg)),
                    _ => model.reconcile(&mut stack, model.history[index].route),
                }
                model.check(&stack);
                continue;
            }
            _ => unreachable!(),
        };
        let reply = matches!(op, 9 | 10) && model.prompt.is_some();
        model.request(&mut stack, intent, reply, op == 10);
        model.check(&stack);
    }
}
