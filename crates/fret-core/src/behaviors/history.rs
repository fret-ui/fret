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
