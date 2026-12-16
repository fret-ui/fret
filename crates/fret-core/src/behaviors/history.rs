//! Host-owned undo and redo for applied edit commands.

use std::collections::VecDeque;

use smallvec::SmallVec;
use smol_str::SmolStr;

/// How consecutive entries with the same label, merge mode, and save policy combine.
/// Use a shared label for transactions that can replay as a single entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MergeMode {
    /// Keep each transaction as a separate undo entry.
    #[default]
    Disable,
    /// Keep the first commands for undo and the last commands for redo. Each must be a
    /// self-contained snapshot that can replay across the entire gesture. Incremental deltas
    /// with preflight checks require contiguous endpoints. For reflected `DocumentEdit`
    /// receipts use `fret_inspector::GestureEditCoalescer`.
    Ends,
    /// Replay every command, forward for redo and in reverse for undo.
    All,
}

/// One recorded transaction. The history assigns `version` when the entry is pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry<T> {
    label: SmolStr,
    commands: SmallVec<[T; 1]>,
    version: u64,
    mark_unsaved: bool,
}

impl<T> HistoryEntry<T> {
    /// Creates an entry whose version will be assigned by its history.
    pub fn new(
        label: impl Into<SmolStr>,
        commands: impl IntoIterator<Item = T>,
        mark_unsaved: bool,
    ) -> Self {
        Self {
            label: label.into(),
            commands: commands.into_iter().collect(),
            version: 0,
            mark_unsaved,
        }
    }

    /// Label shown for this group of edits.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Commands in their original application order.
    pub fn commands(&self) -> &[T] {
        &self.commands
    }

    /// Persistent change version assigned when this entry is recorded.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether this entry changes the document revision.
    pub fn marks_unsaved(&self) -> bool {
        self.mark_unsaved
    }
}

#[derive(Debug)]
struct ReplayEntry<T> {
    undo: HistoryEntry<T>,
    redo: Option<HistoryEntry<T>>,
    merge: MergeMode,
    before: u64,
    after: u64,
}

impl<T> ReplayEntry<T> {
    fn redo(&self) -> &HistoryEntry<T> {
        self.redo.as_ref().unwrap_or(&self.undo)
    }
}

/// A single asynchronous write of a particular document state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SaveTicket {
    request_id: u64,
    revision: u64,
}

impl SaveTicket {
    /// Unique, increasing request identity, even for repeated revisions.
    pub fn request_id(self) -> u64 {
        self.request_id
    }

    /// Document state captured when the write started.
    pub fn revision(self) -> u64 {
        self.revision
    }
}

/// Document-owned history of already applied, labeled transactions.
#[derive(Debug)]
pub struct EditHistory<T> {
    entries: VecDeque<ReplayEntry<T>>,
    cursor: usize,
    capacity: usize,
    version: u64,
    saved_version: u64,
    revision: u64,
    saved_revision: u64,
    saves: Vec<(SaveTicket, u64)>,
    groups: Vec<HistoryEntry<T>>,
    last_timestamp_ns: Option<u64>,
    ignoring: bool,
}

impl<T> Default for EditHistory<T> {
    fn default() -> Self {
        Self::new(128)
    }
}

impl<T> EditHistory<T> {
    /// Creates an empty history with a cap on retained entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: VecDeque::new(),
            cursor: 0,
            version: 0,
            saved_version: 0,
            revision: 0,
            saved_revision: 0,
            saves: Vec::new(),
            groups: Vec::new(),
            last_timestamp_ns: None,
            ignoring: false,
        }
    }

    /// Cursor within the retained entries, immediately after the last applied entry.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Number of applied entries available to undo.
    pub fn undo_len(&self) -> usize {
        self.cursor
    }

    /// Number of undone entries available to redo.
    pub fn redo_len(&self) -> usize {
        self.entries.len() - self.cursor
    }

    /// Next entry available to undo.
    pub fn undo_entry(&self) -> Option<&HistoryEntry<T>> {
        let index = self.cursor.checked_sub(1)?;
        Some(&self.entries.get(index)?.undo)
    }

    /// Next entry available to redo.
    pub fn redo_entry(&self) -> Option<&HistoryEntry<T>> {
        Some(self.entries.get(self.cursor)?.redo())
    }

    /// Label of the next entry available to undo.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo_entry().map(HistoryEntry::label)
    }

    /// Label of the next entry available to redo.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo_entry().map(HistoryEntry::label)
    }

    /// Monotonic version of persistent changes, including successful persistent undo and redo.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Version observed the last time the owner saved the document.
    pub fn saved_version(&self) -> u64 {
        self.saved_version
    }

    /// Identity of the current document state, restored by undo and redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Identity of the document state captured by the last save.
    pub fn save_revision(&self) -> u64 {
        self.saved_revision
    }

    /// Marks the current version and revision as saved.
    /// Does nothing while a group is open.
    pub fn mark_saved(&mut self) {
        self.try_mark_saved();
    }

    /// Like [`Self::mark_saved`], returning false without mutation while grouping.
    pub fn try_mark_saved(&mut self) -> bool {
        if self.is_grouping() {
            return false;
        }
        self.saved_version = self.version;
        self.saved_revision = self.revision;
        self.saves.clear();
        true
    }

    /// Starts a write of the committed state, or returns None while grouping.
    /// Earlier writes may still complete during a group.
    pub fn begin_save(&mut self) -> Option<SaveTicket> {
        if self.is_grouping() {
            return None;
        }
        let ticket = SaveTicket {
            request_id: crate::tree::next_identity(),
            revision: self.revision,
        };
        self.saves.push((ticket, self.version));
        Some(ticket)
    }

    /// Accepts a pending write and supersedes all earlier requests, even on the same revision.
    /// A synchronous save also supersedes all outstanding requests.
    pub fn complete_save(&mut self, ticket: SaveTicket) -> bool {
        let Some(index) = self
            .saves
            .iter()
            .position(|&(pending, _)| pending == ticket)
        else {
            return false;
        };
        self.saved_version = self.saves[index].1;
        self.saved_revision = ticket.revision;
        self.saves.drain(..=index);
        true
    }

    /// Retires only this failed request. Returns false for unknown or superseded tickets.
    pub fn fail_save(&mut self, ticket: SaveTicket) -> bool {
        let Some(index) = self
            .saves
            .iter()
            .position(|&(pending, _)| pending == ticket)
        else {
            return false;
        };
        self.saves.remove(index);
        true
    }

    /// Whether any outstanding write can still advance the save point.
    pub fn has_in_flight_save(&self) -> bool {
        !self.saves.is_empty()
    }

    /// Includes persistent edits buffered in any open group, even before revision assignment.
    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision || self.groups.iter().any(HistoryEntry::marks_unsaved)
    }

    /// Changes the retention cap, evicting oldest applied edits, then the farthest redo entries.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.trim();
    }

    /// Discards replayable entries while preserving the current document's save state.
    /// Does nothing while a group is open.
    pub fn clear(&mut self) {
        self.try_clear();
    }

    /// Like [`Self::clear`], returning false without mutation while grouping.
    pub fn try_clear(&mut self) -> bool {
        if self.is_grouping() {
            return false;
        }
        self.last_timestamp_ns = None;
        self.entries.clear();
        self.cursor = 0;
        true
    }

    /// Whether at least one transaction group is open.
    pub fn is_grouping(&self) -> bool {
        !self.groups.is_empty()
    }

    /// Buffers commands until the outermost group commits. Its label wins.
    pub fn begin_group(&mut self, label: impl Into<SmolStr>) {
        if !self.ignoring {
            self.groups.push(HistoryEntry::new(label, [], false));
        }
    }

    /// Commits the innermost group into its parent or into history as one isolated entry.
    /// Returns false outside a group or when recording is suppressed.
    pub fn end_group(&mut self) -> bool {
        if self.ignoring {
            return false;
        }
        let Some(group) = self.groups.pop() else {
            return false;
        };
        self.push_entry(group, MergeMode::Disable);
        true
    }

    /// Drops only the innermost buffer. The owner rolls back already applied edits.
    pub fn abort_group(&mut self) -> bool {
        !self.ignoring && self.groups.pop().is_some()
    }

    /// Whether recording is suppressed by an enclosing callback.
    pub fn is_ignoring(&self) -> bool {
        self.ignoring
    }

    /// Suppresses recording in a nested scope, restoring the prior state even on unwind.
    pub fn with_ignoring<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        struct Restore<'a, T>(&'a mut EditHistory<T>, bool);
        impl<T> Drop for Restore<'_, T> {
            fn drop(&mut self) {
                self.0.ignoring = self.1;
            }
        }
        let previous = std::mem::replace(&mut self.ignoring, true);
        let guard = Restore(self, previous);
        run(guard.0)
    }

    /// Records an unlabeled persistent transaction and discards the current redo branch.
    pub fn push(&mut self, edit: T) {
        self.push_with("", [edit], MergeMode::Disable, true);
    }

    /// Records commands the owner has already applied. A transient entry (`mark_unsaved ==
    /// false`) remains undoable without changing the document version or dirty state.
    /// A persistent entry never merges across the current save point or a redo branch.
    pub fn push_with(
        &mut self,
        label: impl Into<SmolStr>,
        commands: impl IntoIterator<Item = T>,
        merge_mode: MergeMode,
        mark_unsaved: bool,
    ) {
        if !self.ignoring {
            self.push_entry(HistoryEntry::new(label, commands, mark_unsaved), merge_mode);
        }
    }

    /// Records an already applied entry, assigning its version from this history.
    pub fn push_entry(&mut self, entry: HistoryEntry<T>, merge: MergeMode) {
        self.record(entry, merge, None, None);
    }

    /// Records with an injected monotonic clock. A window includes its endpoint and
    /// slides with each push. Without a window the ordinary merge rules apply.
    pub fn push_at(
        &mut self,
        entry: HistoryEntry<T>,
        merge: MergeMode,
        timestamp_ns: u64,
        group_interval_ns: Option<u64>,
    ) {
        self.record(entry, merge, Some(timestamp_ns), group_interval_ns);
    }

    fn record(
        &mut self,
        mut entry: HistoryEntry<T>,
        merge: MergeMode,
        timestamp_ns: Option<u64>,
        interval: Option<u64>,
    ) {
        if self.ignoring || entry.commands.is_empty() {
            return;
        }
        if let Some(group) = self.groups.last_mut() {
            group.mark_unsaved |= entry.mark_unsaved;
            group.commands.extend(entry.commands);
            return;
        }
        let within_window = interval.is_none_or(|limit| {
            timestamp_ns
                .zip(self.last_timestamp_ns)
                .is_some_and(|(now, last)| {
                    now.checked_sub(last).is_some_and(|delta| delta <= limit)
                })
        });
        self.last_timestamp_ns = timestamp_ns;
        let before = self.revision;
        if entry.mark_unsaved {
            self.version += 1;
            self.revision = self.version;
        }
        entry.version = self.version;
        let at_tip = self.cursor == self.entries.len();
        self.entries.truncate(self.cursor);
        if at_tip
            && merge != MergeMode::Disable
            && within_window
            && (!entry.mark_unsaved
                || (before != self.saved_revision
                    && !self
                        .saves
                        .iter()
                        .any(|(ticket, _)| ticket.revision == before)))
            && let Some(previous) = self.entries.back_mut().filter(|previous| {
                previous.undo.label == entry.label
                    && previous.merge == merge
                    && previous.undo.mark_unsaved == entry.mark_unsaved
            })
        {
            previous.undo.version = entry.version;
            match merge {
                MergeMode::Ends => previous.redo = Some(entry),
                MergeMode::All | MergeMode::Disable => {
                    previous.undo.commands.extend(entry.commands)
                }
            }
            previous.after = self.revision;
        } else if self.capacity != 0 {
            self.entries.push_back(ReplayEntry {
                undo: entry,
                merge,
                redo: None,
                before,
                after: self.revision,
            });
            self.cursor += 1;
            self.trim();
        }
    }

    /// Undoes the last group, advancing the history only after a successful application.
    /// Replay commands in reverse order.
    /// Returns `Ok(false)` while grouping or when there is no entry to undo.
    pub fn try_undo<E>(&mut self, apply: impl FnOnce(&[T]) -> Result<(), E>) -> Result<bool, E> {
        if self.is_grouping() {
            return Ok(false);
        }
        let Some(index) = self.cursor.checked_sub(1) else {
            return Ok(false);
        };
        let entry = &self.entries[index];
        apply(&entry.undo.commands)?;
        self.replay(index, entry.before);
        Ok(true)
    }

    /// Reapplies the last undone group, advancing the history only on success.
    /// Returns `Ok(false)` while grouping or when there is no entry to redo.
    pub fn try_redo<E>(&mut self, apply: impl FnOnce(&[T]) -> Result<(), E>) -> Result<bool, E> {
        if self.is_grouping() {
            return Ok(false);
        }
        let Some(entry) = self.entries.get(self.cursor) else {
            return Ok(false);
        };
        apply(&entry.redo().commands)?;
        self.replay(self.cursor + 1, entry.after);
        Ok(true)
    }

    fn replay(&mut self, cursor: usize, revision: u64) {
        if self.revision != revision {
            self.version += 1;
            self.revision = revision;
        }
        self.last_timestamp_ns = None;
        self.cursor = cursor;
    }

    fn trim(&mut self) {
        let excess = self.entries.len().saturating_sub(self.capacity);
        let applied = excess.min(self.cursor);
        // Draining a deque from either end only visits the entries being evicted.
        self.entries.drain(..applied);
        self.cursor -= applied;
        self.entries.truncate(self.capacity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_merging_replays_both_ends_and_stops_at_the_save_point() {
        let mut history = EditHistory::new(4);
        history.push_with("Opacity", [(0, 1)], MergeMode::Ends, true);
        history.push_with("Opacity", [(1, 2)], MergeMode::Ends, true);
        assert_eq!(history.undo_len(), 1);
        let revision = history.revision();
        history.mark_saved();
        assert_eq!(history.saved_version(), history.version());

        let entry = history.undo_entry().unwrap();
        assert_eq!(entry.label(), "Opacity");
        assert_eq!(entry.commands(), [(0, 1)]);
        assert_eq!(entry.version(), history.version());
        assert!(entry.marks_unsaved());
        assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
        assert!(history.is_dirty());
        assert_eq!(history.redo_entry().unwrap().commands(), [(1, 2)]);
        assert!(history.try_redo::<()>(|_| Ok(())).unwrap());
        assert_eq!(history.revision(), revision);
        assert_eq!(history.save_revision(), revision);
        assert!(!history.is_dirty());

        history.push_with("Opacity", [(2, 3)], MergeMode::Ends, true);
        assert_eq!(history.undo_len(), 2);
        assert!(history.is_dirty());
        assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
        assert_eq!(history.revision(), history.save_revision());
        assert!(!history.is_dirty());
    }

    #[test]
    fn disable_keeps_entries_separate_and_all_appends_in_application_order() {
        let mut history = EditHistory::new(4);
        history.push_with("Selection", [1], MergeMode::Disable, false);
        history.push_with("Selection", [2], MergeMode::Disable, false);
        assert_eq!(history.undo_len(), 2);
        assert_eq!(history.version(), 0);
        history.push_with("Reorder", [3, 4], MergeMode::All, true);
        history.push_with("Reorder", [5], MergeMode::All, true);
        assert_eq!(history.undo_len(), 3);
        assert!(
            history
                .try_undo::<()>(|commands| {
                    assert_eq!(commands, [3, 4, 5]);
                    Ok(())
                })
                .unwrap()
        );
        assert!(!history.is_dirty());
        assert!(
            history
                .try_redo::<()>(|commands| {
                    assert_eq!(commands, [3, 4, 5]);
                    Ok(())
                })
                .unwrap()
        );
        assert!(history.is_dirty());
    }

    #[test]
    fn trimming_evicts_old_applied_entries_before_farther_redo_entries() {
        let mut history = EditHistory::new(4);
        for value in 1..=5 {
            history.push(value);
        }
        assert_eq!(history.cursor(), 4);
        for _ in 0..2 {
            assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
        }
        history.mark_saved();
        history.set_capacity(3);
        assert_eq!(history.undo_entry().unwrap().commands(), [3]);
        assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
        assert!(!history.try_undo::<()>(|_| unreachable!()).unwrap());
        history.set_capacity(2);
        for value in 3..=4 {
            assert!(
                history
                    .try_redo::<()>(|commands| {
                        assert_eq!(commands, [value]);
                        Ok(())
                    })
                    .unwrap()
            );
        }
        assert!(!history.try_redo::<()>(|_| unreachable!()).unwrap());
        let revision = history.revision();
        history.set_capacity(0);
        assert_eq!(history.undo_len(), 0);
        assert_eq!(history.redo_len(), 0);
        assert_eq!(history.revision(), revision);
        assert!(history.is_dirty());
    }

    #[test]
    fn rejected_replay_preserves_the_cursor_version_and_revision_in_both_directions() {
        let mut history = EditHistory::new(2);
        history.push_with("Opacity", [(0, 1)], MergeMode::Ends, true);
        history.push_with("Opacity", [(1, 2)], MergeMode::Ends, true);
        history.mark_saved();
        let saved = (history.cursor(), history.version(), history.revision());
        assert_eq!(
            history.try_undo(|commands| {
                assert_eq!(commands, [(0, 1)]);
                Err("undo rejected")
            }),
            Err("undo rejected")
        );
        assert_eq!(
            (history.cursor(), history.version(), history.revision()),
            saved
        );
        assert!(!history.is_dirty());

        assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
        let undone = (history.cursor(), history.version(), history.revision());
        assert_eq!(
            history.try_redo(|commands| {
                assert_eq!(commands, [(1, 2)]);
                Err("redo rejected")
            }),
            Err("redo rejected")
        );
        assert_eq!(
            (history.cursor(), history.version(), history.revision()),
            undone
        );
        assert!(history.is_dirty());
        assert!(history.try_redo::<()>(|_| Ok(())).unwrap());
        assert!(!history.is_dirty());
    }

    #[test]
    fn groups_commit_once_and_abort_preserves_redo() {
        let mut h = EditHistory::new(2);
        assert!(!h.abort_group());
        assert!(!h.end_group());
        h.push(0);
        h.try_undo::<()>(|_| Ok(())).unwrap();
        let version = h.version();
        h.begin_group("aborted");
        h.push(9);
        assert!(h.abort_group());
        h.begin_group("empty");
        h.push_with("", [], MergeMode::All, true);
        assert!(h.end_group());
        assert_eq!(h.redo_entry().unwrap().commands(), [0]);
        assert_eq!(h.version(), version);
        h.begin_group("outer");
        h.push_with("selection", [1], MergeMode::All, false);
        h.begin_group("discard");
        h.push(9);
        assert!(h.abort_group());
        h.begin_group("edit");
        h.push(2);
        h.push(3);
        assert!(h.end_group());
        assert!(!h.try_redo::<()>(|_| unreachable!()).unwrap());
        assert_eq!(h.redo_len(), 1);
        assert_eq!(h.revision(), h.save_revision());
        assert!(h.is_dirty());
        assert!(h.end_group());
        assert_eq!(
            (h.undo_len(), h.redo_len(), h.version()),
            (1, 0, version + 1)
        );
        assert_eq!(h.undo_label(), Some("outer"));
        assert_eq!(h.undo_entry().unwrap().commands(), [1, 2, 3]);
        assert!(h.is_dirty());
        h.try_undo::<()>(|_| Ok(())).unwrap();
        assert!(!h.is_dirty());
    }

    #[test]
    fn clear_preserves_open_edits_and_committed_history() {
        let mut h = EditHistory::default();
        h.push(0);
        assert!(h.try_mark_saved());
        h.begin_group("edit");
        h.push(1);
        assert!(!h.try_clear());
        h.clear();
        assert!(h.is_grouping() && h.is_dirty());
        assert_eq!(h.undo_len(), 1);
        assert!(h.end_group());
        assert_eq!(h.undo_entry().unwrap().commands(), [1]);
        assert!(h.try_clear());
        assert_eq!(h.undo_len(), 0);
        assert!(h.is_dirty());
    }

    #[test]
    fn marking_an_open_group_saved_cannot_clean_the_pre_group_revision() {
        let mut h = EditHistory::default();
        h.push(0);
        h.begin_group("edit");
        h.push(1);
        assert!(!h.try_mark_saved());
        h.mark_saved();
        assert!(h.end_group());
        assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
        assert_eq!((h.saved_version(), h.save_revision()), (0, 0));
        assert!(h.is_dirty());
    }

    #[test]
    fn open_groups_refuse_new_tickets_but_accept_earlier_completions() {
        let mut h = EditHistory::default();
        h.push(0);
        h.begin_group("edit");
        assert_eq!(h.begin_save(), None);
        h.push(1);
        assert_eq!(h.begin_save(), None);
        assert!(h.end_group());
        assert!(!h.has_in_flight_save());
        assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
        assert!(h.is_dirty());

        let ticket = h.begin_save().unwrap();
        h.begin_group("outer");
        h.push(2);
        h.begin_group("inner");
        h.mark_saved();
        assert!(h.complete_save(ticket));
        assert!(h.is_dirty());
        assert!(h.abort_group());
        assert!(h.is_dirty());
        assert!(h.end_group());
        assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
        assert!(!h.is_dirty());
    }

    #[test]
    fn timed_merge_requires_a_nonnegative_delta_within_the_inclusive_limit() {
        for (start, end, limit, entries) in [
            (5, 5, 10, 1),
            (5, 5, 0, 1),
            (5, 6, 0, 2),
            (1_000_000, 0, u64::MAX, 2),
            (5, 15, 10, 1),
            (5, 16, 10, 2),
        ] {
            let mut h = EditHistory::default();
            for t in [start, end] {
                h.push_at(
                    HistoryEntry::new("drag", [t], true),
                    MergeMode::Ends,
                    t,
                    Some(limit),
                );
            }
            assert_eq!(h.undo_len(), entries, "{start} -> {end} with {limit}");
        }
    }

    #[test]
    fn continuous_drag_keeps_both_endpoints_without_allocating() {
        let mut h = EditHistory::default();
        h.push_at(
            HistoryEntry::new("drag", [0], true),
            MergeMode::Ends,
            0,
            Some(1),
        );
        let measured = allocation_counter::measure(|| {
            for t in 1..=512 {
                h.push_at(
                    HistoryEntry::new("drag", [t], true),
                    MergeMode::Ends,
                    t,
                    Some(1),
                );
            }
        });
        assert_eq!(measured.count_total, 0);
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.undo_entry().unwrap().commands(), [0]);
        assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
        assert_eq!(h.redo_entry().unwrap().commands(), [512]);
    }

    #[test]
    fn timed_groups_slide_but_never_consume_a_pending_or_completed_save() {
        let mut h = EditHistory::default();
        let push = |h: &mut EditHistory<u64>, t| {
            h.push_at(
                HistoryEntry::new("drag", [t], true),
                MergeMode::All,
                t,
                Some(10),
            )
        };
        for t in [0, 10, 20] {
            push(&mut h, t);
        }
        assert_eq!(h.undo_entry().unwrap().commands(), [0, 10, 20]);
        push(&mut h, 19);
        assert_eq!(h.undo_entry().unwrap().commands(), [19]);
        assert_eq!(h.undo_len(), 2);
        push(&mut h, 30);
        assert_eq!(h.undo_len(), 3);
        h.mark_saved();
        push(&mut h, 31);
        assert_eq!(h.undo_len(), 4);
        let ticket = h.begin_save().unwrap();
        let version = h.version();
        push(&mut h, 32);
        assert!(h.complete_save(ticket));
        assert_eq!(h.saved_version(), version);
        assert!(h.is_dirty());
        h.try_undo::<()>(|_| Ok(())).unwrap();
        assert_eq!(h.revision(), ticket.revision());
        assert!(!h.is_dirty());
    }

    #[test]
    fn overlapping_saves_reject_foreign_failed_superseded_and_duplicate_requests() {
        let mut h = EditHistory::default();
        let mut other = EditHistory::<u8>::default();
        let first = h.begin_save().unwrap();
        let foreign = other.begin_save().unwrap();
        assert!(!h.complete_save(foreign));
        h.push(1);
        let failed = h.begin_save().unwrap();
        assert!(h.fail_save(failed));
        assert!(!h.fail_save(failed));
        assert!(!h.complete_save(failed));
        assert!(h.is_dirty());
        h.try_undo::<()>(|_| Ok(())).unwrap();
        let second = h.begin_save().unwrap();
        assert_eq!(first.revision(), second.revision());
        assert!(first.request_id() < second.request_id());
        assert!(h.complete_save(second));
        assert!(!h.complete_save(first));
        assert!(!h.complete_save(second));
        assert!(!h.has_in_flight_save());
        let old = h.begin_save().unwrap();
        h.push(2);
        let new = h.begin_save().unwrap();
        assert!(h.complete_save(old));
        assert!(h.has_in_flight_save());
        assert!(h.is_dirty());
        assert!(h.complete_save(new));
        assert!(!h.is_dirty());
        let stale = h.begin_save().unwrap();
        h.push(3);
        h.mark_saved();
        assert!(!h.complete_save(stale));
        assert!(!h.is_dirty());
    }

    #[test]
    fn ignoring_is_scoped_even_on_error_or_unwind() {
        let mut h = EditHistory::default();
        let result = h.with_ignoring(|h| {
            h.with_ignoring(|h| h.push(1));
            assert!(h.is_ignoring());
            h.push_at(HistoryEntry::new("", [2], true), MergeMode::All, 1, None);
            Err::<(), _>("rejected")
        });
        assert_eq!(result, Err("rejected"));
        assert!(!h.is_ignoring());
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                h.with_ignoring(|_| panic!("callback"));
            }))
            .is_err()
        );
        assert!(!h.is_ignoring());
        h.push(3);
        assert_eq!(h.undo_len(), 1);
    }

    #[test]
    fn zero_capacity_tracks_only_persistent_changes() {
        fn shared<T: Send + Sync>() {}
        shared::<EditHistory<u8>>();
        shared::<SaveTicket>();
        let mut h = EditHistory::new(1);
        h.push(1);
        h.try_undo::<()>(|_| Ok(())).unwrap();
        assert_eq!(h.redo_len(), 1);
        h.set_capacity(0);
        h.push(2);
        assert_eq!((h.version(), h.revision()), (3, 3));
        assert!(h.is_dirty());
        h.mark_saved();
        h.push_with("", [3], MergeMode::All, false);
        assert_eq!((h.version(), h.revision()), (3, 3));
        assert!(!h.is_dirty());
        assert_eq!((h.undo_len(), h.redo_len()), (0, 0));
    }
}
