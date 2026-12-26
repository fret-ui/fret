//! Grouped, selection-restoring Undo/Redo history with host-injected monotonic timestamps.
//!
//! Records `(inverse_changes, before_selection, after_selection, timestamp_ms, group_kind)`
//! without ambient clocks (`Instant::now()` is forbidden in hostless crates). Adjacent typing
//! or deletion edits within [`HistoryConfig::merge_window_ms`] coalesce via [`ChangeSet::compose`]
//! unless broken by cursor jumps, line breaks, paste/isolated edits, or
//! [`UndoHistory::break_history_group`]. Enforces [`HistoryConfig::max_depth`] and
//! [`HistoryConfig::max_bytes`] across BOTH undo and redo stacks on every transition.

use std::collections::VecDeque;

use crate::{
    change::{ChangeError, ChangeSet},
    decoration::Decoration,
    range_set::RangeSet,
    rope::Rope,
    selection::SelectionSet,
};

/// Default coalescing window in milliseconds.
pub const DEFAULT_MERGE_WINDOW_MS: u64 = 750;
/// Default maximum number of retained history entries across undo and redo stacks.
pub const DEFAULT_MAX_DEPTH: usize = 512;
/// Default approximate retained text byte budget across undo and redo stacks.
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Coalescing category for a recorded history transaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HistoryGroupKind {
    /// Incremental character typing (coalesces consecutive edits when contiguous in time & cursor).
    Typing,
    /// Incremental backward deletion (coalesces consecutive backspaces).
    DeleteBackward,
    /// Incremental forward deletion (coalesces consecutive forward deletes).
    DeleteForward,
    /// Non-coalescing atomic transaction (paste, newline, indent, multi-cursor replace, etc.).
    #[default]
    Isolated,
}

impl HistoryGroupKind {
    #[inline]
    const fn is_coalesceable(self) -> bool {
        !matches!(self, Self::Isolated)
    }
}

/// Configuration knobs for [`UndoHistory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoryConfig {
    /// Maximum elapsed monotonic milliseconds between consecutive edits eligible to coalesce.
    pub merge_window_ms: u64,
    /// Maximum combined number of retained history entries across undo and redo stacks.
    pub max_depth: usize,
    /// Soft byte budget across stored undo and redo change payloads (retains at least 1 entry).
    pub max_bytes: usize,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            merge_window_ms: DEFAULT_MERGE_WINDOW_MS,
            max_depth: DEFAULT_MAX_DEPTH,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl HistoryConfig {
    /// Configures history parameters via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

/// Result produced by [`UndoHistory::undo`] or [`UndoHistory::redo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryStep {
    changes: ChangeSet,
    selection: SelectionSet,
}

impl HistoryStep {
    /// The [`ChangeSet`] that was just applied to the [`Rope`] during undo or redo.
    ///
    /// Pass `step.changes().desc()` to [`RangeSet::map`] to keep external decoration layers aligned.
    #[inline]
    #[must_use]
    pub fn changes(&self) -> &ChangeSet {
        &self.changes
    }

    /// Exact restored multi-cursor [`SelectionSet`] (including anchor/head direction and `goal_x`).
    #[inline]
    #[must_use]
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }

    /// Consumes the step, returning `(applied_changes, restored_selection)`.
    #[inline]
    #[must_use]
    pub fn into_parts(self) -> (ChangeSet, SelectionSet) {
        (self.changes, self.selection)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DecorationSnapshot {
    pub(crate) before: Vec<RangeSet<Decoration>>,
    pub(crate) after: Vec<RangeSet<Decoration>>,
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    /// Inverse change set:
    /// - On `undo_stack`: maps current document -> previous document.
    /// - On `redo_stack`: maps previous document -> next document.
    changes: ChangeSet,
    before_selection: SelectionSet,
    after_selection: SelectionSet,
    decorations: Option<DecorationSnapshot>,
    timestamp_ms: u64,
    group_kind: HistoryGroupKind,
    approx_bytes: usize,
}

impl HistoryEntry {
    fn new(
        changes: ChangeSet,
        before_selection: SelectionSet,
        after_selection: SelectionSet,
        decorations: Option<DecorationSnapshot>,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) -> Self {
        let approx_bytes = estimate_entry_bytes(
            &changes,
            &before_selection,
            &after_selection,
            decorations.as_ref(),
        );
        Self {
            changes,
            before_selection,
            after_selection,
            decorations,
            timestamp_ms,
            group_kind,
            approx_bytes,
        }
    }
}

fn estimate_entry_bytes(
    changes: &ChangeSet,
    before_selection: &SelectionSet,
    after_selection: &SelectionSet,
    decorations: Option<&DecorationSnapshot>,
) -> usize {
    let change_bytes = changes.estimated_heap_bytes();
    let sel_bytes = (before_selection.len() + after_selection.len())
        * std::mem::size_of::<crate::selection::SelectionRange>();
    let dec_bytes = decorations.map_or(0, |snap| {
        (snap.before.len() + snap.after.len()) * std::mem::size_of::<RangeSet<Decoration>>()
    });
    change_bytes + sel_bytes + dec_bytes
}

#[inline]
fn contains_line_break(text: &str) -> bool {
    text.as_bytes().iter().any(|&b| b == b'\n' || b == b'\r')
}

/// Hostless, transaction-based undo/redo history restoring both [`Rope`] text and full
/// multi-cursor [`SelectionSet`] state.
#[derive(Debug, Clone)]
pub struct UndoHistory {
    config: HistoryConfig,
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: VecDeque<HistoryEntry>,
    total_bytes: usize,
    group_broken: bool,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoHistory {
    /// Creates an empty history stack with default [`HistoryConfig`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(HistoryConfig::default())
    }

    /// Creates an empty history stack using `config`.
    #[must_use]
    pub fn with_config(config: HistoryConfig) -> Self {
        Self {
            config,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            total_bytes: 0,
            group_broken: true,
        }
    }

    /// Returns the active [`HistoryConfig`].
    #[inline]
    #[must_use]
    pub const fn config(&self) -> HistoryConfig {
        self.config
    }

    /// Updates [`HistoryConfig`] and trims any entries across both undo and redo stacks exceeding
    /// the new depth or byte limits.
    pub fn set_config(&mut self, config: HistoryConfig) {
        self.config = config;
        self.enforce_budget(false);
    }

    /// Approximate total heap bytes retained across both undo and redo stacks.
    #[inline]
    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Returns whether at least one undo step is available.
    #[inline]
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns whether at least one redo step is available.
    #[inline]
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of grouped steps on the undo stack.
    #[inline]
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of grouped steps on the redo stack.
    #[inline]
    #[must_use]
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Explicitly closes the current coalescing group so the next recorded edit starts a fresh
    /// undo step (call on explicit cursor movement, focus blur, save, or command boundaries).
    #[inline]
    pub fn break_history_group(&mut self) {
        self.group_broken = true;
    }

    /// Clears both undo and redo stacks.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.total_bytes = 0;
        self.group_broken = true;
    }

    /// Records a completed document edit using host-injected monotonic `timestamp_ms`.
    ///
    /// - `forward_changes`: the [`ChangeSet`] that was applied to transition `D_before -> D_after`.
    /// - `inverse_changes`: the exact inverse returned by [`Rope::apply_change_set`] (`D_after -> D_before`).
    /// - `before_selection` / `after_selection`: full multi-cursor selections before and after.
    ///
    /// No-op changes (`inverse_changes.is_empty()`) break coalescing without pushing a dead step.
    pub fn record(
        &mut self,
        forward_changes: &ChangeSet,
        inverse_changes: ChangeSet,
        before_selection: SelectionSet,
        after_selection: SelectionSet,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) {
        self.record_internal(
            forward_changes,
            inverse_changes,
            before_selection,
            after_selection,
            None,
            timestamp_ms,
            group_kind,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_with_decorations(
        &mut self,
        forward_changes: &ChangeSet,
        inverse_changes: ChangeSet,
        before_selection: SelectionSet,
        after_selection: SelectionSet,
        before_decorations: Vec<RangeSet<Decoration>>,
        after_decorations: Vec<RangeSet<Decoration>>,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) {
        let snapshot = (!before_decorations.is_empty() || !after_decorations.is_empty()).then_some(
            DecorationSnapshot {
                before: before_decorations,
                after: after_decorations,
            },
        );
        self.record_internal(
            forward_changes,
            inverse_changes,
            before_selection,
            after_selection,
            snapshot,
            timestamp_ms,
            group_kind,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_internal(
        &mut self,
        forward_changes: &ChangeSet,
        mut inverse_changes: ChangeSet,
        before_selection: SelectionSet,
        after_selection: SelectionSet,
        decorations: Option<DecorationSnapshot>,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) {
        if inverse_changes.is_empty() {
            self.break_history_group();
            return;
        }
        // Inverse came from a verified live UTF-8 Rope edit; collapse redundant split metadata.
        inverse_changes.clear_verified_split_boundaries();

        // Any new edit invalidates the redo branch.
        for dropped in self.redo_stack.drain(..) {
            self.total_bytes = self.total_bytes.saturating_sub(dropped.approx_bytes);
        }

        let touches_newline = contains_line_break(forward_changes.inserted_text())
            || contains_line_break(inverse_changes.inserted_text());

        let can_coalesce = !self.group_broken
            && group_kind.is_coalesceable()
            && !touches_newline
            && self.undo_stack.back().is_some_and(|prev| {
                prev.group_kind == group_kind
                    && prev.after_selection == before_selection
                    && timestamp_ms
                        .checked_sub(prev.timestamp_ms)
                        .is_some_and(|delta| delta <= self.config.merge_window_ms)
            });

        if can_coalesce && let Some(prev) = self.undo_stack.back_mut() {
            // Combined inverse maps `D_after -> D_mid -> D_before` via `curr_inv ∘ prev_inv`.
            if let Ok(mut composed_inv) = inverse_changes.compose(&prev.changes) {
                composed_inv.clear_verified_split_boundaries();
                let next_decorations = match (prev.decorations.as_ref(), decorations.as_ref()) {
                    (Some(prev_dec), Some(curr_dec)) => Some(DecorationSnapshot {
                        before: prev_dec.before.clone(),
                        after: curr_dec.after.clone(),
                    }),
                    (Some(prev_dec), None) => Some(prev_dec.clone()),
                    (None, Some(curr_dec)) => Some(curr_dec.clone()),
                    (None, None) => None,
                };
                let new_bytes = estimate_entry_bytes(
                    &composed_inv,
                    &prev.before_selection,
                    &after_selection,
                    next_decorations.as_ref(),
                );
                if new_bytes <= self.config.max_bytes {
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(prev.approx_bytes)
                        .saturating_add(new_bytes);
                    prev.changes = composed_inv;
                    prev.after_selection = after_selection;
                    prev.decorations = next_decorations;
                    prev.timestamp_ms = timestamp_ms;
                    prev.approx_bytes = new_bytes;
                    self.group_broken = false;
                    self.enforce_budget(false);
                    return;
                }
            }
        }

        let entry = HistoryEntry::new(
            inverse_changes,
            before_selection,
            after_selection,
            decorations,
            timestamp_ms,
            group_kind,
        );
        self.total_bytes = self.total_bytes.saturating_add(entry.approx_bytes);
        self.undo_stack.push_back(entry);
        self.group_broken = !group_kind.is_coalesceable() || touches_newline;
        self.enforce_budget(false);
    }

    /// Undoes the most recent grouped transaction on `rope`, returning the applied [`ChangeSet`]
    /// and the exact restored [`SelectionSet`].
    ///
    /// Exception-safe: if applying the inverse fails, the history stacks are left unchanged.
    pub fn undo(&mut self, rope: &mut Rope) -> Result<Option<HistoryStep>, ChangeError> {
        Ok(self.undo_internal(rope)?.map(|(step, _)| step))
    }

    /// Undoes the most recent grouped transaction on `rope` and restores/maps all attached
    /// [`RangeSet<Decoration>`] layers (resurrecting decorations deleted by the undone edit
    /// whenever snapshots were recorded, and mapping externally modified layers cleanly).
    pub fn undo_with_decorations(
        &mut self,
        rope: &mut Rope,
        decorations: &mut [RangeSet<Decoration>],
    ) -> Result<Option<HistoryStep>, ChangeError> {
        let Some((step, snapshot)) = self.undo_internal(rope)? else {
            return Ok(None);
        };
        let desc = step.changes().desc();
        for (idx, layer) in decorations.iter_mut().enumerate() {
            if let Some(snap) = snapshot.as_ref()
                && let (Some(before), Some(after)) = (snap.before.get(idx), snap.after.get(idx))
                && *layer == *after
            {
                *layer = before.clone();
            } else {
                *layer = layer.map(desc);
            }
        }
        Ok(Some(step))
    }

    fn undo_internal(
        &mut self,
        rope: &mut Rope,
    ) -> Result<Option<(HistoryStep, Option<DecorationSnapshot>)>, ChangeError> {
        let Some(entry) = self.undo_stack.back() else {
            return Ok(None);
        };
        let mut redo_changes = rope.apply_change_set(&entry.changes)?;
        redo_changes.clear_verified_split_boundaries();
        let Some(popped) = self.undo_stack.pop_back() else {
            return Ok(None);
        };
        let restored_selection = popped.before_selection.clone();
        let snapshot_for_caller = popped.decorations.clone();
        let applied_changes = popped.changes;

        let redo_entry = HistoryEntry::new(
            redo_changes,
            popped.before_selection,
            popped.after_selection,
            popped.decorations,
            popped.timestamp_ms,
            HistoryGroupKind::Isolated,
        );
        self.total_bytes = self
            .total_bytes
            .saturating_sub(popped.approx_bytes)
            .saturating_add(redo_entry.approx_bytes);
        self.redo_stack.push_back(redo_entry);
        self.group_broken = true;
        self.enforce_budget(true);

        Ok(Some((
            HistoryStep {
                changes: applied_changes,
                selection: restored_selection,
            },
            snapshot_for_caller,
        )))
    }

    /// Redoes the most recently undone grouped transaction on `rope`, returning the applied
    /// [`ChangeSet`] and the exact restored [`SelectionSet`].
    pub fn redo(&mut self, rope: &mut Rope) -> Result<Option<HistoryStep>, ChangeError> {
        Ok(self.redo_internal(rope)?.map(|(step, _)| step))
    }

    /// Redoes the most recently undone grouped transaction on `rope` and restores/maps all
    /// attached [`RangeSet<Decoration>`] layers.
    pub fn redo_with_decorations(
        &mut self,
        rope: &mut Rope,
        decorations: &mut [RangeSet<Decoration>],
    ) -> Result<Option<HistoryStep>, ChangeError> {
        let Some((step, snapshot)) = self.redo_internal(rope)? else {
            return Ok(None);
        };
        let desc = step.changes().desc();
        for (idx, layer) in decorations.iter_mut().enumerate() {
            if let Some(snap) = snapshot.as_ref()
                && let (Some(before), Some(after)) = (snap.before.get(idx), snap.after.get(idx))
                && *layer == *before
            {
                *layer = after.clone();
            } else {
                *layer = layer.map(desc);
            }
        }
        Ok(Some(step))
    }

    fn redo_internal(
        &mut self,
        rope: &mut Rope,
    ) -> Result<Option<(HistoryStep, Option<DecorationSnapshot>)>, ChangeError> {
        let Some(entry) = self.redo_stack.back() else {
            return Ok(None);
        };
        let mut undo_changes = rope.apply_change_set(&entry.changes)?;
        undo_changes.clear_verified_split_boundaries();
        let Some(popped) = self.redo_stack.pop_back() else {
            return Ok(None);
        };
        let restored_selection = popped.after_selection.clone();
        let snapshot_for_caller = popped.decorations.clone();
        let applied_changes = popped.changes;

        let undo_entry = HistoryEntry::new(
            undo_changes,
            popped.before_selection,
            popped.after_selection,
            popped.decorations,
            popped.timestamp_ms,
            HistoryGroupKind::Isolated,
        );
        self.total_bytes = self
            .total_bytes
            .saturating_sub(popped.approx_bytes)
            .saturating_add(undo_entry.approx_bytes);
        self.undo_stack.push_back(undo_entry);
        self.group_broken = true;
        self.enforce_budget(false);

        Ok(Some((
            HistoryStep {
                changes: applied_changes,
                selection: restored_selection,
            },
            snapshot_for_caller,
        )))
    }

    /// Enforces `max_depth` and `max_bytes` across BOTH `undo_stack` and `redo_stack`, evicting
    /// strictly from the oldest/farthest ends (`pop_front`) so stack chain continuity is never
    /// broken. Always preserves at least the single most recently pushed entry (`protect_redo_top`
    /// protects the top of `redo_stack` after `undo`, otherwise protects the top of `undo_stack`).
    fn enforce_budget(&mut self, protect_redo_top: bool) {
        let max_depth = self.config.max_depth.max(1);
        let max_bytes = self.config.max_bytes;

        while self.undo_stack.len() + self.redo_stack.len() > max_depth
            || (self.undo_stack.len() + self.redo_stack.len() > 1 && self.total_bytes > max_bytes)
        {
            let evicted = if protect_redo_top {
                if let Some(oldest_undo) = self.undo_stack.pop_front() {
                    Some(oldest_undo)
                } else if self.redo_stack.len() > 1 {
                    self.redo_stack.pop_front()
                } else {
                    None
                }
            } else if let Some(farthest_redo) = self.redo_stack.pop_front() {
                Some(farthest_redo)
            } else if self.undo_stack.len() > 1 {
                self.undo_stack.pop_front()
            } else {
                None
            };
            if let Some(dropped) = evicted {
                self.total_bytes = self.total_bytes.saturating_sub(dropped.approx_bytes);
            } else {
                break;
            }
        }
    }
}
