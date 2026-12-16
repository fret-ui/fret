//! Host-owned undo and redo for applied edit commands.

use std::collections::VecDeque;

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
    commands: Vec<T>,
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
    pub fn mark_saved(&mut self) {
        self.saved_version = self.version;
        self.saved_revision = self.revision;
    }

    /// Whether the current persistent state differs from the last save point.
    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// Changes the retention cap, evicting oldest applied edits, then the farthest redo entries.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.trim();
    }

    /// Discards replayable entries while preserving the current document's save state.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.cursor = 0;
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
        self.push_entry(HistoryEntry::new(label, commands, mark_unsaved), merge_mode);
    }

    /// Records an already applied entry, assigning its version from this history.
    pub fn push_entry(&mut self, mut entry: HistoryEntry<T>, merge: MergeMode) {
        if entry.commands.is_empty() {
            return;
        }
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
            && (!entry.mark_unsaved || before != self.saved_revision)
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
    /// Returns `Ok(false)` when there is no entry to undo.
    pub fn try_undo<E>(&mut self, apply: impl FnOnce(&[T]) -> Result<(), E>) -> Result<bool, E> {
        let Some(index) = self.cursor.checked_sub(1) else {
            return Ok(false);
        };
        let entry = &self.entries[index];
        apply(&entry.undo.commands)?;
        self.replay(index, entry.before);
        Ok(true)
    }

    /// Reapplies the last undone group, advancing the history only on success.
    /// Returns `Ok(false)` when there is no entry to redo.
    pub fn try_redo<E>(&mut self, apply: impl FnOnce(&[T]) -> Result<(), E>) -> Result<bool, E> {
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
}
