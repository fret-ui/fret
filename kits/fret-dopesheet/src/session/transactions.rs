//! Approval and history ownership are independent host decisions.
use super::{DopesheetError, DopesheetSession, Result};
use dopesheet::{
    ApplyReceipt, CaptureEffect, CommitDecision, CommitKind, CommitPolicy, EditDelta,
    GestureCancellation, HistoryPolicy, InputOutcome, PendingTransaction, PublishedTransaction,
    TimelineCommand, TimelineInput, TimelineUndoRecord,
};

impl DopesheetSession {
    /// Route raw pane input through the active approval policy. For Fret events use
    /// [`crate::DopesheetInput`] to also manage pointer ownership and accessibility.
    pub fn dispatch_input(&mut self, input: TimelineInput) -> Result<InputOutcome> {
        Ok(self.host.dispatch_input(self.active, input)?)
    }

    /// Process raw input without publishing. Route the outcome on the same pane with
    /// [`Self::apply_input_outcome`] before switching focus.
    pub fn handle_input(&mut self, input: TimelineInput) -> Result<InputOutcome> {
        Ok(self.host.handle_input(self.active, input)?)
    }

    /// Route a controlled proposal through the current policy exactly once.
    pub fn apply_input_outcome(
        &mut self,
        outcome: &mut InputOutcome,
    ) -> Result<Option<ApplyReceipt>> {
        Ok(self.host.apply_input_outcome(self.active, outcome)?)
    }

    /// Override approval for this event. A publication returns its inverse directly.
    pub fn dispatch_input_with_gate(
        &mut self,
        input: TimelineInput,
        gate: impl FnMut(&PendingTransaction) -> CommitDecision,
    ) -> Result<(InputOutcome, Option<PublishedTransaction>)> {
        Ok(self
            .host
            .dispatch_input_with_gate(self.active, input, gate)?)
    }

    /// Run a toolbar command with a synchronous host decision.
    pub fn execute_command_with_gate(
        &mut self,
        command: TimelineCommand,
        gate: impl FnMut(&PendingTransaction) -> CommitDecision,
    ) -> Result<(InputOutcome, Option<PublishedTransaction>)> {
        self.require_idle()?;
        Ok(self
            .host
            .execute_command_with_gate(self.active, command, gate)?)
    }

    /// Approval policy shared by all panes.
    pub fn commit_policy(&self) -> CommitPolicy {
        self.host.commit_policy()
    }

    /// Choose immediate publication or explicit host approval for subsequent edits.
    pub fn set_commit_policy(&mut self, policy: CommitPolicy) {
        self.host.set_commit_policy(policy);
    }

    /// Inspect the proposal awaiting approval, including its origin and base stamp.
    pub fn pending_transaction(&self) -> Option<&PendingTransaction> {
        self.host.pending_transaction()
    }

    /// Validate and publish the proposal. Validation failure leaves it pending.
    pub fn accept_pending(&mut self) -> Result<Option<PublishedTransaction>> {
        let publication = self.host.accept_pending()?;
        if self.view().captured_button().is_none() {
            self.capture = None;
        }
        Ok(publication)
    }

    /// Drain the active pane's release after accepting a deferred live gesture.
    pub fn take_pending_capture_release(&mut self) -> CaptureEffect {
        self.host.take_pending_capture_release(self.active)
    }

    /// Discard the proposal and release its preview. Forward any capture release to the host.
    pub fn reject_pending(&mut self) -> Result<GestureCancellation> {
        let cancelled = self.host.reject_pending()?;
        if matches!(cancelled.capture, CaptureEffect::Release(_)) {
            self.capture = None;
        }
        Ok(cancelled)
    }

    /// Current owner of the history chain.
    pub fn history_policy(&self) -> HistoryPolicy {
        self.host.history_policy()
    }

    /// Start a fresh history chain at this head. Drain queued inverses first.
    pub fn set_history_policy(&mut self, policy: HistoryPolicy) {
        self.host.set_history_policy(policy);
    }

    /// Number of inverses queued for the external owner.
    pub fn pending_undo_count(&self) -> usize {
        self.host.pending_undo_count()
    }

    /// Pop the oldest inverse from immediate receipt-only publications.
    pub fn take_undo_record(&mut self) -> Option<TimelineUndoRecord> {
        self.host.take_undo_record()
    }

    /// Transfer queued inverses to the host stack in publication order, retaining capacity.
    pub fn drain_undo_records(&mut self) -> impl ExactSizeIterator<Item = TimelineUndoRecord> + '_ {
        self.host.drain_undo_records()
    }

    /// Apply an already approved engine edit from the active pane. The returned publication
    /// owns its inverse under external history, bypassing the FIFO and approval gate.
    pub fn apply_external_delta(
        &mut self,
        delta: &EditDelta,
        kind: CommitKind,
        label: &str,
    ) -> Result<Option<PublishedTransaction>> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_external_delta(Some(self.active), delta, kind, label)?)
    }

    /// Apply a host undo or redo and return the opposite operation in the publication.
    pub fn replay_undo(&mut self, record: TimelineUndoRecord) -> Result<PublishedTransaction> {
        self.require_idle()?;
        Ok(self.host.replay_undo(record)?)
    }

    /// Replay without losing the host's record on failure. Only the error path boxes the record.
    pub fn try_replay_undo(
        &mut self,
        record: TimelineUndoRecord,
    ) -> std::result::Result<PublishedTransaction, (DopesheetError, Box<TimelineUndoRecord>)> {
        if let Err(error) = self.require_idle() {
            return Err((error, Box::new(record)));
        }
        self.host
            .try_replay_undo(record)
            .map_err(|(error, record)| (error.into(), Box::new(record)))
    }
}
