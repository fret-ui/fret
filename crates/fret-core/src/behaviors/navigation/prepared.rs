use super::*;

/// Result of checking an intent before publishing its destination.
#[derive(Debug)]
#[non_exhaustive]
pub enum NavigationPreparation<'a, R> {
    /// All guards passed and storage has been reserved.
    Ready(PreparedNavigation<'a, R>),
    /// A reply from the host is required.
    AwaitingConfirmation {
        /// Credential for this request.
        token: NavigationGuardToken,
        /// Session being left.
        from: NavigationEntryId,
    },
    /// Invalid intent or reply.
    Rejected(NavigationError),
    /// Already at the requested position or boundary.
    NoOp,
}

impl<R> NavigationPreparation<'_, R> {
    /// Commits a ready transaction or returns the corresponding unchanged result.
    pub fn finish(self) -> NavigationOutcome<R> {
        match self {
            Self::Ready(tx) => tx.commit(),
            Self::AwaitingConfirmation { token, from } => {
                NavigationOutcome::AwaitingConfirmation { token, from }
            }
            Self::Rejected(error) => NavigationOutcome::Rejected(error),
            Self::NoOp => NavigationOutcome::NoOp,
        }
    }
}

#[derive(Debug)]
enum Change<R> {
    Push(NavigationEntry<R>),
    Replace(NavigationEntry<R>),
    Reset {
        prefix: Vec<R>,
        entries: Vec<NavigationEntry<R>>,
    },
    Existing(NavigationIntent<R>),
}

/// Exclusive reservation. Dropping it restores even a non-cloneable pending intent.
#[derive(Debug)]
#[must_use]
pub struct PreparedNavigation<'a, R> {
    stack: &'a mut NavigationStack<R>,
    plan: NavigationPlan,
    change: Change<R>,
    rollback: Option<Box<PendingNavigation<R>>>,
}

impl<'a, R> PreparedNavigation<'a, R> {
    pub(super) fn ready(
        stack: &'a mut NavigationStack<R>,
        intent: NavigationIntent<R>,
        plan: NavigationPlan,
        rollback: Option<PendingNavigation<R>>,
    ) -> NavigationPreparation<'a, R> {
        let change = match intent {
            NavigationIntent::Push(route) => {
                if plan.cursor == stack.entries.len() {
                    stack.entries.reserve(1);
                }
                Change::Push(NavigationEntry::new(route, stack.budget))
            }
            NavigationIntent::Replace(route) => {
                Change::Replace(NavigationEntry::new(route, stack.budget))
            }
            NavigationIntent::Reset(mut routes) => {
                // Keep the original allocation and skipped prefix for lossless rollback.
                let skip = routes.len() - (plan.cursor + 1);
                let entries = routes
                    .drain(skip..)
                    .map(|r| NavigationEntry::new(r, stack.budget))
                    .collect();
                Change::Reset {
                    prefix: routes,
                    entries,
                }
            }
            other => Change::Existing(other),
        };
        if !matches!(change, Change::Reset { .. }) {
            stack
                .retired
                .reserve(stack.entries.len() - plan.retained.len());
        }
        NavigationPreparation::Ready(Self {
            stack,
            plan,
            change,
            rollback: rollback.map(Box::new),
        })
    }

    fn target(&self) -> &NavigationEntry<R> {
        match &self.change {
            Change::Push(entry) | Change::Replace(entry) => entry,
            Change::Reset { entries, .. } => &entries[self.plan.cursor],
            Change::Existing(_) => &self.stack.entries[self.plan.cursor],
        }
    }
    /// Borrows the route to project.
    pub fn destination(&self) -> &R {
        self.target().route()
    }
    /// Stable identity to use as the projected page key.
    pub fn destination_id(&self) -> NavigationEntryId {
        self.target().id()
    }
    /// Session still active during admission.
    pub fn from_entry(&self) -> NavigationEntryId {
        self.stack.current().id()
    }

    fn take_change(&mut self) -> Change<R> {
        mem::replace(&mut self.change, Change::Existing(NavigationIntent::Pop))
    }
    /// Applies the reserved change without allocating or rechecking guards.
    pub fn commit(mut self) -> NavigationOutcome<R> {
        let previous = Some(self.from_entry());
        // Keep every user-owned value alive until the new cursor is valid.
        let _rollback = self.rollback.take();
        let _pending = self.stack.pending.take();
        let change = self.take_change();
        let entries = &mut self.stack.entries;
        if !matches!(change, Change::Reset { .. }) {
            self.stack
                .retired
                .extend(entries.drain(self.plan.retained.end..));
            self.stack
                .retired
                .extend(entries.drain(..self.plan.retained.start));
        }
        let _prefix = match change {
            Change::Push(entry) | Change::Replace(entry) => {
                entries.push(entry);
                None
            }
            Change::Reset {
                entries: new,
                prefix,
            } => {
                self.stack.retired = mem::replace(entries, new);
                Some(prefix)
            }
            Change::Existing(_) => None,
        };
        self.stack.cursor = self.plan.cursor;
        self.stack.retired.clear();
        NavigationOutcome::Committed {
            previous,
            current: self.stack.current().id(),
        }
    }
    /// Releases the reservation without changing history or consuming consent.
    pub fn abort(self) {}
}

impl<R> Drop for PreparedNavigation<'_, R> {
    fn drop(&mut self) {
        if let Some(mut pending) = self.rollback.take() {
            pending.intent = match self.take_change() {
                Change::Push(entry) => NavigationIntent::Push(entry.route),
                Change::Replace(entry) => NavigationIntent::Replace(entry.route),
                Change::Reset {
                    mut prefix,
                    entries,
                } => {
                    prefix.extend(entries.into_iter().map(|entry| entry.route));
                    NavigationIntent::Reset(prefix)
                }
                Change::Existing(intent) => intent,
            };
            self.stack.pending = Some(*pending);
        }
    }
}
