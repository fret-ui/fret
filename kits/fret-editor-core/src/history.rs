//! Grouped, selection-restoring Undo/Redo history with host-injected monotonic timestamps.
//!
//! Records `(inverse_changes, before_selection, after_selection, timestamp_ms, group_kind)`
//! without ambient clocks. Adjacent typing
//! or deletion edits within [`HistoryConfig::merge_window_ms`] coalesce via [`ChangeSet::compose`]
//! unless broken by cursor jumps, line breaks, paste/isolated edits, or
//! [`UndoHistory::break_history_group`]. Enforces [`HistoryConfig::max_depth`] and
//! [`HistoryConfig::max_bytes`] across BOTH undo and redo stacks on every transition.

use std::{collections::VecDeque, ops::Range};

use crate::{
    BatchGroup, BatchGroupId, ChangeDesc, ChangeSpec, TrackedChannels,
    change::{ChangeError, ChangeSet},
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
    /// Pass `step.changes().desc()` to [`crate::RangeSet::map`] to keep external decoration layers aligned.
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
struct HistoryEntry {
    batch: Option<BatchGroup>,
    channels: TrackedChannels,
    /// Inverse change set:
    /// - On `undo_stack`: maps current document -> previous document.
    /// - On `redo_stack`: maps previous document -> next document.
    changes: ChangeSet,
    before_selection: SelectionSet,
    after_selection: SelectionSet,
    timestamp_ms: u64,
    group_kind: HistoryGroupKind,
    approx_bytes: usize,
}

impl HistoryEntry {
    fn new(
        changes: ChangeSet,
        before_selection: SelectionSet,
        after_selection: SelectionSet,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
        channels: TrackedChannels,
    ) -> Self {
        let approx_bytes = estimate_entry_bytes(&changes, &before_selection, &after_selection)
            .saturating_add(channels.bytes);
        Self {
            batch: None,
            channels,
            changes,
            before_selection,
            after_selection,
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
) -> usize {
    let change_bytes = changes.estimated_heap_bytes();
    let sel_bytes = (before_selection.len() + after_selection.len())
        * std::mem::size_of::<crate::selection::SelectionRange>();
    change_bytes + sel_bytes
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
        self.record_channels(
            forward_changes,
            inverse_changes,
            (before_selection, after_selection),
            timestamp_ms,
            group_kind,
            TrackedChannels::default(),
        );
    }
    pub(crate) fn record_channels(
        &mut self,
        forward_changes: &ChangeSet,
        mut inverse_changes: ChangeSet,
        selections: (SelectionSet, SelectionSet),
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
        channels: TrackedChannels,
    ) {
        let (before_selection, after_selection) = selections;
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
                prev.channels.same_generations(&channels)
                    && prev.group_kind == group_kind
                    && prev.after_selection == before_selection
                    && timestamp_ms
                        .checked_sub(prev.timestamp_ms)
                        .is_some_and(|delta| delta <= self.config.merge_window_ms)
            });

        if can_coalesce && let Some(prev) = self.undo_stack.back_mut() {
            // Combined inverse maps `D_after -> D_mid -> D_before` via `curr_inv ∘ prev_inv`.
            if let Ok(mut composed_inv) = inverse_changes.compose(&prev.changes) {
                composed_inv.clear_verified_split_boundaries();
                let new_bytes =
                    estimate_entry_bytes(&composed_inv, &prev.before_selection, &after_selection)
                        .saturating_add(prev.channels.bytes);
                if new_bytes <= self.config.max_bytes {
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(prev.approx_bytes)
                        .saturating_add(new_bytes);
                    prev.changes = composed_inv;
                    prev.after_selection = after_selection;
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
            timestamp_ms,
            group_kind,
            channels,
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
        self.step(rope, false)
    }
    /// Redoes the nearest available entry.
    pub fn redo(&mut self, rope: &mut Rope) -> Result<Option<HistoryStep>, ChangeError> {
        self.step(rope, true)
    }
    pub(crate) fn tag_batch(&mut self, group: BatchGroup) {
        self.undo_stack
            .back_mut()
            .expect("isolated recording")
            .batch = Some(group);
    }
    pub(crate) fn find_batch(&self, id: BatchGroupId) -> Option<&BatchGroup> {
        self.undo_stack
            .iter()
            .chain(&self.redo_stack)
            .filter_map(|e| e.batch.as_ref())
            .find(|g| g.id == id)
    }
    /// Batch at the top of the undo (`false`) or redo (`true`) stack.
    pub fn top_batch(&self, redo: bool) -> Option<BatchGroupId> {
        let stack = if redo {
            &self.redo_stack
        } else {
            &self.undo_stack
        };
        Some(stack.back()?.batch.as_ref()?.id)
    }
    pub(crate) fn contains_batch(&self, id: BatchGroupId, redo: bool) -> bool {
        let branch = if redo {
            &self.redo_stack
        } else {
            &self.undo_stack
        };
        branch
            .iter()
            .any(|e| e.batch.as_ref().is_some_and(|b| b.id == id))
    }
    pub(crate) fn unlink_batch(&mut self, id: BatchGroupId) -> bool {
        for entry in self.undo_stack.iter_mut().chain(&mut self.redo_stack) {
            if entry.batch.as_ref().is_some_and(|b| b.id == id) {
                entry.batch = None;
                return true;
            }
        }
        false
    }
    pub(crate) fn retire_batch(&mut self, id: BatchGroupId, redo: bool) -> usize {
        let branch = if redo {
            &mut self.redo_stack
        } else {
            &mut self.undo_stack
        };
        let Some(i) = branch
            .iter()
            .position(|e| e.batch.as_ref().is_some_and(|b| b.id == id))
        else {
            return 0;
        };
        // The next step is at the back on both branches. Everything farther
        // than the missing link depends on its coordinate space.
        for entry in branch.drain(..=i) {
            self.total_bytes -= entry.approx_bytes;
        }
        self.break_history_group();
        i + 1
    }
    pub(crate) fn peek(&self, redo: bool) -> Option<(&ChangeSet, &SelectionSet)> {
        if redo {
            self.redo_stack
                .back()
                .map(|e| (&e.changes, &e.after_selection))
        } else {
            self.undo_stack
                .back()
                .map(|e| (&e.changes, &e.before_selection))
        }
    }
    fn step(&mut self, rope: &mut Rope, redo: bool) -> Result<Option<HistoryStep>, ChangeError> {
        let Some((changes, selection)) = self.peek(redo) else {
            return Ok(None);
        };
        let inverse = rope.apply_change_set(changes)?;
        let step = HistoryStep {
            changes: changes.clone(),
            selection: selection.normalize(rope),
        };
        self.advance(redo, inverse, TrackedChannels::default());
        Ok(Some(step))
    }
    pub(crate) fn advance(
        &mut self,
        redo: bool,
        mut inverse: ChangeSet,
        channels: TrackedChannels,
    ) -> TrackedChannels {
        let (src, dst) = if redo {
            (&mut self.redo_stack, &mut self.undo_stack)
        } else {
            (&mut self.undo_stack, &mut self.redo_stack)
        };
        let mut entry = src.pop_back().expect("validated history step");
        self.total_bytes -= entry.approx_bytes;
        inverse.clear_verified_split_boundaries();
        let restore = std::mem::replace(&mut entry.channels, channels);
        entry.changes = inverse;
        entry.group_kind = HistoryGroupKind::Isolated;
        entry.approx_bytes = estimate_entry_bytes(
            &entry.changes,
            &entry.before_selection,
            &entry.after_selection,
        )
        .saturating_add(entry.channels.bytes);
        self.total_bytes += entry.approx_bytes;
        dst.push_back(entry);
        self.group_broken = true;
        self.enforce_budget(!redo);
        restore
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
        // The single-entry exception applies only to the text inverse. A layer
        // larger than the remaining budget falls back to ordinary remapping.
        if self.total_bytes > max_bytes
            && let Some(entry) = self
                .undo_stack
                .back_mut()
                .or_else(|| self.redo_stack.back_mut())
        {
            self.total_bytes -= entry.channels.bytes;
            entry.approx_bytes -= entry.channels.bytes;
            entry.channels = TrackedChannels::default();
        }
    }
}

/// Number of unreachable entries removed at the first conflict on each branch.
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConflictBarrier {
    /// Discarded undo steps.
    pub undo: usize,
    /// Discarded redo steps.
    pub redo: usize,
}
impl UndoHistory {
    /// Commutes a remote edit down each branch. An overlap cuts off that entry and its ancestors.
    pub fn rebase_remote(&mut self, remote: &ChangeDesc) -> ConflictBarrier {
        let barrier = ConflictBarrier {
            undo: rebase_branch(&mut self.undo_stack, remote, false),
            redo: rebase_branch(&mut self.redo_stack, remote, true),
        };
        self.total_bytes = self
            .undo_stack
            .iter()
            .chain(&self.redo_stack)
            .map(|e| e.approx_bytes)
            .sum();
        self.group_broken = true;
        self.enforce_budget(false);
        barrier
    }
}
fn rebase_branch(stack: &mut VecDeque<HistoryEntry>, remote: &ChangeDesc, redo: bool) -> usize {
    let mut through = remote.clone();
    for i in (0..stack.len()).rev() {
        let entry = &mut stack[i];
        let local = entry.changes.desc();
        let Some((mapped, next)) = commute(local, &through) else {
            stack.drain(..=i);
            return i + 1;
        };
        let (here, there) = if redo {
            (&mut entry.before_selection, &mut entry.after_selection)
        } else {
            (&mut entry.after_selection, &mut entry.before_selection)
        };
        here.map_owned_in_place(&through);
        there.map_owned_in_place(&next);
        entry.channels.remap(&next);
        entry.changes.replace_desc(mapped);
        entry.approx_bytes = estimate_entry_bytes(
            &entry.changes,
            &entry.before_selection,
            &entry.after_selection,
        )
        .saturating_add(entry.channels.bytes);
        through = next;
    }
    0
}
// Two edits in the same coordinate space. Walk them together, shifting only by
// preceding edits from the opposite side. A simultaneous remote insert sorts first.
fn commute(local: &ChangeDesc, remote: &ChangeDesc) -> Option<(ChangeDesc, ChangeDesc)> {
    if local.length() != remote.length() {
        return None;
    }
    let mut a = local.iter_changed_ranges().peekable();
    let mut b = remote.iter_changed_ranges().peekable();
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut a_shift, mut b_shift) = (0i128, 0i128);
    while a.peek().is_some() || b.peek().is_some() {
        let take_remote = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => {
                if x.old_from < y.old_to && y.old_from < x.old_to {
                    return None;
                }
                y.old_to <= x.old_from
            }
            (None, _) => true,
            _ => false,
        };
        let (r, output, shift, advance) = if take_remote {
            (b.next()?, &mut right, a_shift, &mut b_shift)
        } else {
            (a.next()?, &mut left, b_shift, &mut a_shift)
        };
        let n = r.new_to - r.new_from;
        output.push(ChangeSpec::replace(
            (r.old_from as i128 + shift).try_into().ok()?,
            (r.old_to as i128 + shift).try_into().ok()?,
            n,
        ));
        *advance += n as i128 - (r.old_to - r.old_from) as i128;
    }
    Some((
        ChangeDesc::from_edits(remote.new_length(), left).ok()?,
        ChangeDesc::from_edits(local.new_length(), right).ok()?,
    ))
}

/// Mapping available to a background job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebaseResult {
    /// No changes since this revision.
    Current,
    /// Combined mapping through all subsequent commits.
    Composed(ChangeDesc),
    /// Revision is no longer retained.
    Evicted {
        /// Earliest known base.
        oldest_available_rev: u64,
        /// Current revision.
        latest_rev: u64,
    },
    /// Unknown future base.
    FutureRevision,
}
#[derive(Debug)]
struct EditLineMap {
    /// Post-edit range of the preceding CR-terminated line when its trailing CR merged
    /// with an LF at `edit.new_from` to form a CRLF terminator.
    prev_crlf: Option<Range<usize>>,
    /// Post-edit range of the logical line containing `edit.old_from`.
    start: Range<usize>,
    /// Post-edit range of the logical line starting at `edit.new_to`.
    end: Range<usize>,
}

#[derive(Debug)]
struct RevisionEntry {
    base: u64,
    desc: ChangeDesc,
    source: Option<crate::RopeId>,
    equivalent: bool,
    unterminated_eof: bool,
    // Only the lines touching an edit boundary can acquire a different
    // start or end.
    lines: Box<[EditLineMap]>,
}
impl RevisionEntry {
    fn retained_bytes(&self) -> usize {
        self.desc.retained_bytes() + std::mem::size_of_val(&*self.lines)
    }
    fn map_line(&self, line: Range<usize>) -> Option<Range<usize>> {
        if line.start > line.end || line.end > self.desc.length() {
            return None;
        }
        let mut mapped = line.clone();
        for (i, edit) in self.desc.iter_changed_ranges().enumerate() {
            if edit.old_to <= line.start {
                // A prefix inserted at the anchor belongs before the original text.
                mapped = if edit.old_to == line.start {
                    self.lines.get(i)?.end.clone()
                } else {
                    let start = edit.new_to + (line.start - edit.old_to);
                    start..start + line.len()
                };
                continue;
            }
            if edit.old_from <= line.start
                && !line.is_empty()
                && edit.old_to >= line.end
                && edit.new_from == edit.new_to
            {
                return None;
            }
            let bounds = self.lines.get(i)?;
            // An edit touching the interior of `line` updates it to `bounds.start`,
            // except when replacing a strict prefix starting at `line.start` while
            // preserving a surviving suffix (`edit.old_to < line.end`), which follows
            // the surviving suffix at `bounds.end` (matching delete + line-start insert).
            // At `edit.old_from == line.end`, only a CR/LF join (`prev_crlf`) or an
            // insertion at an unterminated EOF extends `line`.
            if edit.old_from < line.end {
                mapped = if edit.old_from == line.start && edit.old_to < line.end {
                    bounds.end.clone()
                } else {
                    bounds.start.clone()
                };
            } else if edit.old_from == line.end {
                if let Some(prev) = &bounds.prev_crlf {
                    mapped = prev.clone();
                } else if self.unterminated_eof && line.end == self.desc.length() {
                    mapped = bounds.start.clone();
                }
            }
            break;
        }
        Some(mapped)
    }
}
/// Bounded chain of revisions. Host revisions may jump.
#[derive(Debug)]
pub struct RevisionLog {
    latest: u64,
    latest_doc_len: Option<usize>,
    max_entries: usize,
    max_retained_bytes: usize,
    bytes: usize,
    entries: VecDeque<RevisionEntry>,
}
impl RevisionLog {
    /// Starts at an explicit revision with independent entry and heap limits.
    pub fn new(latest: u64, max_entries: usize, max_retained_bytes: usize) -> Self {
        Self {
            latest,
            latest_doc_len: None,
            max_entries,
            max_retained_bytes,
            bytes: 0,
            entries: VecDeque::new(),
        }
    }
    /// Current section storage.
    pub fn retained_bytes(&self) -> usize {
        self.bytes
    }
    /// Most recent revision.
    pub fn latest_rev(&self) -> u64 {
        self.latest
    }
    /// Changes both limits immediately.
    pub fn set_limits(&mut self, count: usize, bytes: usize) {
        self.max_entries = count;
        self.max_retained_bytes = bytes;
        self.trim();
    }
    fn trim(&mut self) {
        while self.entries.len() > self.max_entries || self.bytes > self.max_retained_bytes {
            self.bytes -= self.entries.pop_front().unwrap().retained_bytes();
        }
    }
    /// Appends one contiguous transition, rejecting stale revisions and inconsistent lengths.
    pub fn push(&mut self, revision: u64, desc: ChangeDesc) -> bool {
        self.push_from(revision, desc, None)
    }
    /// Check the identity of a historical base. Compare current snapshots directly.
    pub fn matches_snapshot(&self, rev: u64, id: crate::RopeId) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.base == rev && entry.source == Some(id))
    }
    pub(crate) fn push_from(
        &mut self,
        revision: u64,
        desc: ChangeDesc,
        snapshots: Option<(&Rope, &Rope)>,
    ) -> bool {
        if revision <= self.latest || self.latest_doc_len.is_some_and(|len| len != desc.length()) {
            return false;
        }
        self.latest_doc_len = Some(desc.new_length());
        let lines = snapshots
            .map(|(before, after)| {
                desc.iter_changed_ranges()
                    .map(|r| {
                        let crlf_join = !after.is_valid_cursor_boundary(r.new_from);
                        let crlf_split = !before.is_valid_cursor_boundary(r.old_from);
                        let prev_crlf = crlf_join.then(|| {
                            after
                                .line_range(after.byte_to_line(r.new_from.saturating_sub(1)))
                                .unwrap()
                        });
                        let start_at = if crlf_split || (crlf_join && r.new_from == r.new_to) {
                            r.new_from.saturating_sub(1)
                        } else if crlf_join {
                            (r.new_from + 1).min(after.len_bytes())
                        } else {
                            r.new_from
                        };
                        EditLineMap {
                            prev_crlf,
                            start: after.line_range(after.byte_to_line(start_at)).unwrap(),
                            end: after.line_range(after.byte_to_line(r.new_to)).unwrap(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let entry = RevisionEntry {
            base: self.latest,
            desc,
            source: snapshots.map(|(before, _)| before.id()),
            equivalent: snapshots.is_some_and(|(before, after)| before == after),
            unterminated_eof: snapshots
                .is_some_and(|(before, _)| before.summary().suffix_line_bytes > 0),
            lines,
        };
        self.bytes += entry.retained_bytes();
        self.entries.push_back(entry);
        self.latest = revision;
        self.trim();
        true
    }
    /// Individual edits from a retained base, including touches cancelled by later edits.
    /// Each descriptor uses coordinates after its predecessor.
    pub fn transitions_since(&self, base: u64) -> Option<impl Iterator<Item = &ChangeDesc>> {
        Some(self.entries_since(base)?.map(|entry| &entry.desc))
    }
    /// Follow a complete logical line (including its terminator) through every
    /// retained store transition. Deletion is permanent, even across undo.
    pub fn map_line_since(&self, base: u64, line: Range<usize>) -> Option<Range<usize>> {
        self.entries_since(base)?
            .try_fold(line, |line, entry| entry.map_line(line))
    }
    fn entries_since(&self, base: u64) -> Option<impl Iterator<Item = &RevisionEntry>> {
        let first = if base == self.latest {
            self.entries.len()
        } else {
            self.entries
                .binary_search_by_key(&base, |entry| entry.base)
                .ok()?
        };
        Some(self.entries.range(first..))
    }
    /// Composes from an exact retained base, including across host revision jumps.
    pub fn rebase_since(&self, from_rev: u64) -> RebaseResult {
        self.compose_between(from_rev, self.latest, false)
    }
    /// Rebase read-only coordinates, skipping store commits with byte-identical
    /// text. Use `rebase_since` for selection and edit intent. Descriptors pushed
    /// without snapshots always retain their original mapping.
    pub fn rebase_text_since(&self, from_rev: u64) -> RebaseResult {
        self.rebase_text_between(from_rev, self.latest)
    }
    /// Map read-only coordinates between two exact revisions of the retained chain.
    /// Host revision numbers can jump, so both endpoints must be known.
    pub fn rebase_text_between(&self, from_rev: u64, to_rev: u64) -> RebaseResult {
        self.compose_between(from_rev, to_rev, true)
    }
    fn compose_between(&self, from_rev: u64, to_rev: u64, text_only: bool) -> RebaseResult {
        if from_rev > to_rev || to_rev > self.latest {
            return RebaseResult::FutureRevision;
        }
        let index = |rev| {
            if rev == self.latest {
                Some(self.entries.len())
            } else {
                self.entries
                    .binary_search_by_key(&rev, |entry| entry.base)
                    .ok()
            }
        };
        let (Some(start), Some(end)) = (index(from_rev), index(to_rev)) else {
            return RebaseResult::Evicted {
                oldest_available_rev: self.entries.front().map_or(self.latest, |e| e.base),
                latest_rev: self.latest,
            };
        };
        let mut changes = self
            .entries
            .range(start..end)
            .filter(|entry| !text_only || !entry.equivalent)
            .map(|entry| &entry.desc);
        let Some(first) = changes.next() else {
            return RebaseResult::Current;
        };
        let mut result = first.clone();
        for desc in changes {
            result = result.compose(desc).expect("contiguous revision chain");
        }
        RebaseResult::Composed(result)
    }
}

#[cfg(test)]
mod crlf_line_tests {
    use super::*;
    use crate::{ChangeSet, Rope, TextEdit};

    #[test]
    fn map_line_since_extends_line_range_when_cr_joins_inserted_lf() {
        let mut log = RevisionLog::new(0, 64, 64 * 1024);
        let r0 = Rope::from_text("a\rb\n");
        let line0 = r0.line_range(0).unwrap();
        assert_eq!(line0, 0..2);

        // Insert LF right after CR -> forms `a\r\nb\n`, so line 0 full range becomes 0..3.
        let cs1 = ChangeSet::from_edits(r0.len_bytes(), [TextEdit::insert(2, "\n")]).unwrap();
        let mut r1 = r0.clone();
        r1.apply_change_set(&cs1).unwrap();
        assert!(log.push_from(1, cs1.desc().clone(), Some((&r0, &r1))));
        let mapped1 = log.map_line_since(0, line0.clone()).unwrap();
        assert_eq!(mapped1, 0..3);
        assert!(r1.is_valid_cursor_boundary(mapped1.end));

        // Delete the joined LF (undoing the join) -> line 0 full range returns to 0..2.
        let cs2 = ChangeSet::from_edits(r1.len_bytes(), [TextEdit::delete(2, 3)]).unwrap();
        let mut r2 = r1.clone();
        r2.apply_change_set(&cs2).unwrap();
        assert!(log.push_from(2, cs2.desc().clone(), Some((&r1, &r2))));
        assert_eq!(log.map_line_since(0, line0).unwrap(), 0..2);

        // Deleting intervening bytes between CR and LF also merges into CRLF.
        let mut log2 = RevisionLog::new(0, 64, 64 * 1024);
        let s0 = Rope::from_text("a\rx\nb\n");
        let l0 = s0.line_range(0).unwrap();
        assert_eq!(l0, 0..2);
        let cs = ChangeSet::from_edits(s0.len_bytes(), [TextEdit::delete(2, 3)]).unwrap();
        let mut s1 = s0.clone();
        s1.apply_change_set(&cs).unwrap();
        assert!(log2.push_from(1, cs.desc().clone(), Some((&s0, &s1))));
        assert_eq!(log2.map_line_since(0, l0).unwrap(), 0..3);

        // Replacing line 1's leading byte with "\nx" joins line 0's CR with the inserted LF
        // while keeping line 1 anchored on the successor line 3..6 (matching 2-step delete+insert).
        let mut single = RevisionLog::new(0, 64, 64 * 1024);
        let mut split = RevisionLog::new(0, 64, 64 * 1024);
        let b0 = Rope::from_text("a\rbc\n");
        let line_a = b0.line_range(0).unwrap();
        let line_b = b0.line_range(1).unwrap();
        assert_eq!((line_a.clone(), line_b.clone()), (0..2, 2..5));

        let rep = ChangeSet::from_edits(b0.len_bytes(), [TextEdit::replace(2, 3, "\nx")]).unwrap();
        let mut b1 = b0.clone();
        b1.apply_change_set(&rep).unwrap();
        assert!(single.push_from(1, rep.desc().clone(), Some((&b0, &b1))));

        let d1 = ChangeSet::from_edits(b0.len_bytes(), [TextEdit::delete(2, 3)]).unwrap();
        let mut m1 = b0.clone();
        m1.apply_change_set(&d1).unwrap();
        assert!(split.push_from(1, d1.desc().clone(), Some((&b0, &m1))));
        let i2 = ChangeSet::from_edits(m1.len_bytes(), [TextEdit::insert(2, "\nx")]).unwrap();
        let mut m2 = m1.clone();
        m2.apply_change_set(&i2).unwrap();
        assert!(split.push_from(2, i2.desc().clone(), Some((&m1, &m2))));
        assert_eq!(b1, m2);

        assert_eq!(single.map_line_since(0, line_a.clone()).unwrap(), 0..3);
        assert_eq!(single.map_line_since(0, line_b.clone()).unwrap(), 3..6);
        assert_eq!(
            single.map_line_since(0, line_a.clone()),
            split.map_line_since(0, line_a)
        );
        assert_eq!(
            single.map_line_since(0, line_b.clone()),
            split.map_line_since(0, line_b.clone())
        );

        // Deleting the successor line 3..6 retires the anchor cleanly.
        let del_target = ChangeSet::from_edits(b1.len_bytes(), [TextEdit::delete(3, 6)]).unwrap();
        let mut b2 = b1.clone();
        b2.apply_change_set(&del_target).unwrap();
        assert!(single.push_from(2, del_target.desc().clone(), Some((&b1, &b2))));
        assert_eq!(single.map_line_since(0, line_b), None);

        // Multi-line prefix replacements after CR ("\nx\n" and "\n\nx") must match
        // 2-step delete+insert and anchor to the surviving suffix ("c\n"), so deleting
        // the newly inserted "x\n" line leaves the original line anchor alive.
        for replacement in ["\nx\n", "\n\nx"] {
            let mut single_ml = RevisionLog::new(0, 64, 64 * 1024);
            let mut split_ml = RevisionLog::new(0, 64, 64 * 1024);
            let r0 = Rope::from_text("a\rbc\nz");
            let l0 = r0.line_range(0).unwrap();
            let l1 = r0.line_range(1).unwrap();
            assert_eq!((l0.clone(), l1.clone()), (0..2, 2..5));

            let cs = ChangeSet::from_edits(r0.len_bytes(), [TextEdit::replace(2, 3, replacement)])
                .unwrap();
            let mut r1 = r0.clone();
            r1.apply_change_set(&cs).unwrap();
            assert!(single_ml.push_from(1, cs.desc().clone(), Some((&r0, &r1))));

            let d1 = ChangeSet::from_edits(r0.len_bytes(), [TextEdit::delete(2, 3)]).unwrap();
            let mut rm = r0.clone();
            rm.apply_change_set(&d1).unwrap();
            assert!(split_ml.push_from(1, d1.desc().clone(), Some((&r0, &rm))));
            let i2 =
                ChangeSet::from_edits(rm.len_bytes(), [TextEdit::insert(2, replacement)]).unwrap();
            let mut r2 = rm.clone();
            r2.apply_change_set(&i2).unwrap();
            assert!(split_ml.push_from(2, i2.desc().clone(), Some((&rm, &r2))));
            assert_eq!(r1, r2);

            assert_eq!(single_ml.map_line_since(0, l0.clone()), Some(0..3));
            assert_eq!(
                single_ml.map_line_since(0, l1.clone()),
                split_ml.map_line_since(0, l1.clone()),
                "mismatch for replacement={replacement:?}"
            );
            if replacement == "\nx\n" {
                assert_eq!(single_ml.map_line_since(0, l1.clone()), Some(5..7));
                // Deleting inserted "x\n" (3..5) must preserve the surviving "c\n" anchor at 3..5.
                let del_x =
                    ChangeSet::from_edits(r1.len_bytes(), [TextEdit::delete(3, 5)]).unwrap();
                let mut r_after = r1.clone();
                r_after.apply_change_set(&del_x).unwrap();
                assert!(single_ml.push_from(2, del_x.desc().clone(), Some((&r1, &r_after))));
                assert_eq!(single_ml.map_line_since(0, l1), Some(3..5));
            } else {
                assert_eq!(single_ml.map_line_since(0, l1), Some(4..7));
            }
        }
    }
}
