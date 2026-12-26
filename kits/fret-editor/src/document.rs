//! High-level hostless [`EditorDocument`] combining [`Rope`], multi-cursor [`SelectionSet`],
//! grouped [`UndoHistory`], and automatically mapped/restored [`RangeSet<Decoration>`] layers.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    change::{ChangeDesc, ChangeError, ChangeSet},
    decoration::Decoration,
    history::{HistoryConfig, HistoryGroupKind, UndoHistory},
    range_set::RangeSet,
    rope::Rope,
    selection::{SelectionRange, SelectionSet},
    viewport::VirtualLineViewport,
};

static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

fn next_doc_id() -> u64 {
    NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed)
}

/// Cohesive hostless editor document state integrating [`Rope`], [`SelectionSet`],
/// [`UndoHistory`], and [`RangeSet<Decoration>`] layers.
///
/// Every document edit, undo, and redo automatically maps/restores all attached decoration layers
/// (including resurrecting decorations deleted by an undone edit), assigns a globally unique
/// [`Self::doc_id`], and increments [`Self::revision`] so [`VirtualLineViewport`] can safely
/// reuse untouched visible line slots without cross-document cache collisions.
#[derive(Debug)]
pub struct EditorDocument {
    doc_id: u64,
    rope: Rope,
    selection: SelectionSet,
    history: UndoHistory,
    decorations: Vec<RangeSet<Decoration>>,
    revision: u64,
}

impl Clone for EditorDocument {
    fn clone(&self) -> Self {
        Self {
            // A cloned document is an independent document identity so edits to a clone cannot
            // collide in a shared `VirtualLineViewport` cache.
            doc_id: next_doc_id(),
            rope: self.rope.clone(),
            selection: self.selection.clone(),
            history: self.history.clone(),
            decorations: self.decorations.clone(),
            revision: self.revision,
        }
    }
}

impl Default for EditorDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorDocument {
    /// Creates an empty document with a single caret at byte `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::from_text("")
    }

    /// Creates a document initialized with `text` and default [`HistoryConfig`].
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        Self::with_history_config(text, HistoryConfig::default())
    }

    /// Creates a document initialized with `text` and explicit [`HistoryConfig`].
    #[must_use]
    pub fn with_history_config(text: &str, config: HistoryConfig) -> Self {
        Self {
            doc_id: next_doc_id(),
            rope: Rope::from_text(text),
            selection: SelectionSet::caret(0),
            history: UndoHistory::with_config(config),
            decorations: Vec::new(),
            revision: 1,
        }
    }

    /// Globally unique document identity used by [`VirtualLineViewport`] to prevent cross-document
    /// slot-cache reuse when multiple documents share the same [`Self::revision`].
    #[inline]
    #[must_use]
    pub const fn doc_id(&self) -> u64 {
        self.doc_id
    }

    /// Borrows the backing [`Rope`].
    #[inline]
    #[must_use]
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Borrows the current multi-cursor [`SelectionSet`].
    #[inline]
    #[must_use]
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }

    /// Borrows the [`UndoHistory`].
    #[inline]
    #[must_use]
    pub fn history(&self) -> &UndoHistory {
        &self.history
    }

    /// Borrows all attached [`RangeSet<Decoration>`] layers.
    #[inline]
    #[must_use]
    pub fn decorations(&self) -> &[RangeSet<Decoration>] {
        &self.decorations
    }

    /// Borrows a single decoration layer by index.
    #[inline]
    #[must_use]
    pub fn decoration_layer(&self, index: usize) -> Option<&RangeSet<Decoration>> {
        self.decorations.get(index)
    }

    /// Monotonic document content revision incremented on every non-empty text mutation.
    #[inline]
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Attaches a new [`RangeSet<Decoration>`] layer and returns its index.
    pub fn add_decoration_layer(&mut self, layer: RangeSet<Decoration>) -> usize {
        let idx = self.decorations.len();
        self.decorations.push(layer);
        idx
    }

    /// Replaces decoration layer `index`, returning `false` if out of bounds.
    pub fn set_decoration_layer(&mut self, index: usize, layer: RangeSet<Decoration>) -> bool {
        if let Some(slot) = self.decorations.get_mut(index) {
            *slot = layer;
            true
        } else {
            false
        }
    }

    /// Explicitly breaks the active undo coalescing group.
    #[inline]
    pub fn break_history_group(&mut self) {
        self.history.break_history_group();
    }

    /// Installs a new normalized [`SelectionSet`] and breaks history coalescing if selection moved.
    pub fn set_selection(&mut self, selection: SelectionSet) {
        let normalized = selection.normalize(&self.rope);
        if normalized != self.selection {
            self.selection = normalized;
            self.history.break_history_group();
        }
    }

    /// Updates the multi-cursor selection in place from reusable scratch ranges (`0 B` even for
    /// 5+ cursors once warmed), breaking history coalescing when selection changes.
    pub(crate) fn update_selection_from_tagged_in_place(
        &mut self,
        tagged: &mut Vec<(SelectionRange, bool)>,
    ) {
        if self
            .selection
            .replace_from_tagged_in_place(tagged, &self.rope)
        {
            self.history.break_history_group();
        }
    }

    /// Adds a collapsed cursor at `byte` (`Alt+Click`).
    pub fn add_cursor_at(&mut self, byte: usize, goal_x: Option<f32>) {
        let next = self.selection.add_cursor_at(&self.rope, byte, goal_x);
        self.set_selection(next);
    }

    /// Adds a cursor one logical line above each active cursor, preserving `goal_x`.
    pub fn add_cursor_above(&mut self) {
        let next = self.selection.add_cursor_above(&self.rope);
        self.set_selection(next);
    }

    /// Adds a cursor one logical line below each active cursor, preserving `goal_x`.
    pub fn add_cursor_below(&mut self) {
        let next = self.selection.add_cursor_below(&self.rope);
        self.set_selection(next);
    }

    /// Selects the next occurrence of the primary selection (`Ctrl/Cmd+D`), seeding word under
    /// caret when collapsed and wrapping around EOF.
    pub fn select_next_occurrence(&mut self) {
        let next = self.selection.select_next_occurrence(&self.rope);
        self.set_selection(next);
    }

    /// Selects all non-overlapping occurrences of the primary selection across the document.
    pub fn select_all_occurrences(&mut self) {
        let next = self.selection.select_all_occurrences(&self.rope);
        self.set_selection(next);
    }

    /// Collapses a multi-cursor set down to only its primary cursor.
    pub fn collapse_to_primary(&mut self) {
        let next = self.selection.collapse_to_primary();
        self.set_selection(next);
    }

    /// Applies an explicit [`ChangeSet`] + post-edit selection, maps all attached decoration
    /// layers (saving cheap `Arc`-shared decoration snapshots for exact undo resurrection),
    /// records history with `timestamp_ms`, and returns the inverse [`ChangeSet`].
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        next_selection: SelectionSet,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) -> Result<ChangeSet, ChangeError> {
        let before_selection = self.selection.clone();
        let before_decorations = self.decorations.clone();
        let inverse = self
            .rope
            .apply_change_set_with_decorations(changes, &mut self.decorations)?;
        let normalized_after = next_selection.normalize(&self.rope);
        if !changes.is_empty() {
            self.revision = self.revision.saturating_add(1);
            let after_decorations = self.decorations.clone();
            self.history.record_with_decorations(
                changes,
                inverse.clone(),
                before_selection,
                normalized_after.clone(),
                before_decorations,
                after_decorations,
                timestamp_ms,
                group_kind,
            );
        } else {
            self.history.break_history_group();
        }
        self.selection = normalized_after;
        Ok(inverse)
    }

    /// Inserts `text` in parallel at every cursor as one atomic history transaction.
    pub fn insert_text(&mut self, text: &str, timestamp_ms: u64) -> Result<ChangeSet, ChangeError> {
        let kind = if text.contains('\n') || text.contains('\r') || text.chars().nth(1).is_some() {
            HistoryGroupKind::Isolated
        } else {
            HistoryGroupKind::Typing
        };
        self.insert_text_with_group(text, timestamp_ms, kind)
    }

    /// Inserts `text` in parallel at every cursor with an explicit [`HistoryGroupKind`].
    pub fn insert_text_with_group(
        &mut self,
        text: &str,
        timestamp_ms: u64,
        group_kind: HistoryGroupKind,
    ) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self
            .selection
            .build_insert_text(&self.rope, text)?
            .into_parts();
        self.apply_change_set(&changes, selection, timestamp_ms, group_kind)
    }

    /// Pastes `clipboard` with multi-line cursor distribution as one atomic isolated transaction.
    pub fn paste(&mut self, clipboard: &str, timestamp_ms: u64) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self
            .selection
            .build_paste(&self.rope, clipboard)?
            .into_parts();
        self.apply_change_set(
            &changes,
            selection,
            timestamp_ms,
            HistoryGroupKind::Isolated,
        )
    }

    /// Executes parallel backspace across every cursor as one atomic transaction.
    pub fn backspace(&mut self, timestamp_ms: u64) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self.selection.build_backspace(&self.rope)?.into_parts();
        self.apply_change_set(
            &changes,
            selection,
            timestamp_ms,
            HistoryGroupKind::DeleteBackward,
        )
    }

    /// Executes parallel forward delete across every cursor as one atomic transaction.
    pub fn delete_forward(&mut self, timestamp_ms: u64) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self
            .selection
            .build_delete_forward(&self.rope)?
            .into_parts();
        self.apply_change_set(
            &changes,
            selection,
            timestamp_ms,
            HistoryGroupKind::DeleteForward,
        )
    }

    /// Indents every unique line touched by any cursor in one atomic isolated transaction.
    pub fn indent(&mut self, indent: &str, timestamp_ms: u64) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self
            .selection
            .build_indent(&self.rope, indent)?
            .into_parts();
        self.apply_change_set(
            &changes,
            selection,
            timestamp_ms,
            HistoryGroupKind::Isolated,
        )
    }

    /// Outdents every unique line touched by any cursor in one atomic isolated transaction.
    pub fn outdent(
        &mut self,
        tab_width: usize,
        timestamp_ms: u64,
    ) -> Result<ChangeSet, ChangeError> {
        let (changes, selection) = self
            .selection
            .build_outdent(&self.rope, tab_width)?
            .into_parts();
        self.apply_change_set(
            &changes,
            selection,
            timestamp_ms,
            HistoryGroupKind::Isolated,
        )
    }

    /// Undoes the latest grouped transaction, restoring text, exact multi-cursor selection, and
    /// all attached decoration layers, returning the applied [`ChangeDesc`] for incremental view
    /// synchronization (folds, diagnostics, syntax state).
    pub fn undo_with_desc(&mut self) -> Result<Option<ChangeDesc>, ChangeError> {
        let Some(step) = self
            .history
            .undo_with_decorations(&mut self.rope, &mut self.decorations)?
        else {
            return Ok(None);
        };
        let desc = step.changes().desc().clone();
        self.selection = step.selection().clone();
        self.revision = self.revision.saturating_add(1);
        Ok(Some(desc))
    }

    /// Redoes the latest undone transaction, restoring text, exact multi-cursor selection, and
    /// all attached decoration layers, returning the applied [`ChangeDesc`] for incremental view
    /// synchronization.
    pub fn redo_with_desc(&mut self) -> Result<Option<ChangeDesc>, ChangeError> {
        let Some(step) = self
            .history
            .redo_with_decorations(&mut self.rope, &mut self.decorations)?
        else {
            return Ok(None);
        };
        let desc = step.changes().desc().clone();
        self.selection = step.selection().clone();
        self.revision = self.revision.saturating_add(1);
        Ok(Some(desc))
    }

    /// Undoes the latest grouped transaction, restoring text, exact multi-cursor selection, and
    /// all attached decoration layers (including previously deleted decorations).
    pub fn undo(&mut self) -> Result<bool, ChangeError> {
        Ok(self.undo_with_desc()?.is_some())
    }

    /// Redoes the latest undone transaction, restoring text, exact multi-cursor selection, and
    /// all attached decoration layers.
    pub fn redo(&mut self) -> Result<bool, ChangeError> {
        Ok(self.redo_with_desc()?.is_some())
    }

    /// Projects visible lines, decorations, and multi-cursor carets/selections into `viewport`
    /// keyed by [`Self::doc_id`] and [`Self::revision`] with `0 B` steady-state allocations.
    pub fn project_viewport(
        &self,
        viewport: &mut VirtualLineViewport,
        scroll_y: f64,
        viewport_height: f64,
    ) {
        viewport.project_with_doc_id(
            self.doc_id,
            &self.rope,
            self.revision,
            scroll_y,
            viewport_height,
            &self.decorations,
            &self.selection,
        );
    }
}
