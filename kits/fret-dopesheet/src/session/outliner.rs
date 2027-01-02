//! Outliner filtering, track reordering, sticky top-row pinning, reveal scrolling, and canvas hit-testing.

use super::{DopesheetSession, Result};
use dopesheet::{
    CommitDecision, InputOutcome, OutlinerCommand, PendingTransaction, PublishedTransaction,
    ScrollAlignment, TrackId,
    interaction::HitTarget,
    studio::{OutlinerAction, OutlinerController},
    view::{StickyRowLayout, TrackFilter},
};

impl DopesheetSession {
    /// Replace the active pane's track filter and synchronize linked peers.
    pub fn set_track_filter(&mut self, filter: TrackFilter) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.set_track_filter(self.active, filter)?)
    }

    /// Execute an outliner command on the active pane through the active approval policy.
    pub fn execute_outliner_command(&mut self, cmd: OutlinerCommand) -> Result<InputOutcome> {
        self.require_idle()?;
        Ok(self.host.execute_outliner_command(self.active, cmd)?)
    }

    /// Execute an outliner command with a synchronous host approval gate.
    pub fn execute_outliner_command_with_gate(
        &mut self,
        cmd: OutlinerCommand,
        gate: impl FnMut(&PendingTransaction) -> CommitDecision,
    ) -> Result<(InputOutcome, Option<PublishedTransaction>)> {
        self.require_idle()?;
        Ok(self
            .host
            .execute_outliner_command_with_gate(self.active, cmd, gate)?)
    }

    /// Reparent or reorder a track under `parent` at sibling position `index`.
    pub fn move_track(
        &mut self,
        track: TrackId,
        parent: Option<TrackId>,
        index: usize,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.move_track(track, parent, index)?.is_some())
    }

    /// Move a track one position earlier (`forward = false`) or later (`forward = true`)
    /// among its siblings.
    pub fn move_sibling(&mut self, track: TrackId, forward: bool) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.move_sibling(track, forward)?.is_some())
    }

    /// Scroll the active pane's vertical track list so `track` is revealed according to `alignment`.
    pub fn scroll_to_track(&mut self, track: TrackId, alignment: ScrollAlignment) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.scroll_to_track(self.active, track, alignment)?)
    }

    /// Toggle pane-local sticky top-row pinning for `track`, returning the new pinned state.
    pub fn toggle_pin_row(&mut self, track: TrackId) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.toggle_pin_row(self.active, track)?)
    }

    /// Replace the active pane's sticky top-row pin list (deduplicating in caller order).
    pub fn set_pinned_rows(&mut self, tracks: &[TrackId]) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_pinned_rows(self.active, tracks)?)
    }

    /// Clear all sticky top-row pins in the active pane.
    pub fn clear_pinned_rows(&mut self) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.clear_pinned_rows(self.active)?)
    }

    /// Return whether `track` is pinned in the active pane's sticky top-row band.
    pub fn is_row_pinned(&self, track: TrackId) -> bool {
        self.view().is_row_pinned(track)
    }

    /// Ordered slice of sticky top-row track IDs pinned in the active pane.
    pub fn pinned_rows(&self) -> &[TrackId] {
        self.view().pinned_rows.as_slice()
    }

    /// Resolved sticky top-row layout SSOT corresponding to the active pane's last snapshot.
    pub fn sticky_layout(&self) -> &StickyRowLayout {
        self.snapshot().sticky_layout()
    }

    /// Apply a declarative [`OutlinerAction`] to the active pane and reconcile scroll bounds.
    pub fn apply_outliner_action(&mut self, action: OutlinerAction) -> Result<bool> {
        self.require_idle()?;
        Ok(OutlinerController::apply_action(
            &mut self.host,
            self.active,
            action,
        )?)
    }

    /// Hit-test a canvas-local logical point in the active pane, returning `None` on empty space.
    pub fn hit_test_point(&mut self, px: (f32, f32)) -> Result<Option<HitTarget>> {
        Ok(self.host.hit_test_point(self.active, px)?)
    }
}
