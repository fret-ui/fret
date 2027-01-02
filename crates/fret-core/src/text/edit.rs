use crate::tree::NodeCapabilities as Caps;
use std::ops::Range;

use fret_render::{Color, DrawList, Rect};
use parley::{Affinity, BaseDirection, BoundingBox, Cursor, Selection};
use smol_str::SmolStr;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use super::{
    DocRevision, RevisionRange, TextDirection, TextDocument, TextEditConfig, TextEditState,
    TextStyle, Utf16Range,
    bidi::paragraph_direction_at,
    buffer::EditBuffer,
    filter::{BeforeInputDecision, BeforeInputEvent, BeforeInputKind, BeforeInputPolicy},
    geometry::{Caret, EditGeometry, EditViewport},
    history::{Edit, EditKind, EditSelection, HistoryDirection},
    ime::ImeCommitState,
    offsets::Offsets,
    paint_mark,
    session::{EditorOwner, EditorSession},
};
use crate::{
    DirtyFlags, EventKind, NodeId, NodeKind, OccupantEpoch, SeatId, UiTree,
    behaviors::Interaction,
    input::{
        ChangeReason, ChangeSource, CommitPolicy, EditMode, EditPhase, KeyCode, KeyStroke,
        Modifiers, NavDirection, ShortcutPlatform,
    },
    semantics::SemanticsFlags,
    tree::{accessors, next_identity},
    value::UiValue,
};

impl TextDocument {
    fn apply(&mut self, changed: bool, selection: EditSelection) {
        self.revision = DocRevision(next_identity());
        if changed {
            assert!(
                self.content_revision < u64::MAX,
                "content revision exhausted"
            );
            self.content_revision += 1;
            self.committed_revision = self.content_revision;
        }
        self.selection = selection;
    }
}

impl Default for TextEditState {
    fn default() -> Self {
        Self::new(OccupantEpoch::INITIAL, SmolStr::default(), true)
    }
}

impl TextEditState {
    fn new(occupant_epoch: OccupantEpoch, text: SmolStr, share_source: bool) -> Self {
        let draft = if share_source {
            EditBuffer::shared(text)
        } else {
            EditBuffer::from(text.as_str())
        };
        Self::new_with_buffer(occupant_epoch, draft, share_source)
    }

    fn new_secret(occupant_epoch: OccupantEpoch, text: &str) -> Self {
        let mut draft = EditBuffer::from(text);
        draft.protect();
        Self::new_with_buffer(occupant_epoch, draft, false)
    }

    fn new_with_buffer(
        occupant_epoch: OccupantEpoch,
        draft: EditBuffer,
        share_source: bool,
    ) -> Self {
        let identity = next_identity();
        Self {
            document: TextDocument {
                offsets: Offsets::new(&draft),
                selection: EditSelection::at(draft.len()),
                draft,
                revision: DocRevision(identity),
                content_revision: 0,
                committed_revision: 0,
                composition_generation: 0,
                composition: None,
                history: Default::default(),
                share_source,
            },
            occupant_epoch,
            editor_incarnation: identity,
            privacy_epoch: identity,
            protected_state: !share_source,
            session_incarnation: 0,
            config: None,
            session: None,
            caret_elapsed: 0.0,
            settlement: Default::default(),
            selectable: false,
            selection_gesture: None,
            preferred_x: None,
            published: false,
            viewport: EditViewport::default(),
            ime_commit: ImeCommitState::Idle,
            ime_epoch: identity,
            text_run_epoch: identity,
            secret_baseline: None,
            before_input: None,
        }
    }

    pub(crate) fn sync_external_authoritative(&mut self, text: SmolStr) {
        let changed = if self.document.share_source && self.config.is_none() && !self.is_editing() {
            let changed = self.draft() != text.as_str();
            self.document.draft = EditBuffer::shared(text);
            changed
        } else {
            let len = self.draft().len();
            self.document.draft.replace(0..len, text.as_str())
        };
        self.settlement.clear_pending();
        self.sync_authoritative(changed);
    }

    pub(crate) fn sync_external_authoritative_str(&mut self, text: &str) {
        self.document.share_source = false;
        self.document.draft.protect();
        let len = self.draft().len();
        let changed = self.document.draft.replace(0..len, text);
        self.settlement.clear_pending();
        self.sync_authoritative(changed);
    }

    fn sync_authoritative(&mut self, changed: bool) {
        let ime_state = match self.ime_commit {
            ImeCommitState::Retired => Some(ImeCommitState::Retired),
            ImeCommitState::Idle if !self.composing() => None,
            _ => Some(ImeCommitState::Superseded),
        };
        self.reset_document(changed);
        if let Some(state) = ime_state {
            self.advance_ime_epoch(state);
        }
    }

    pub(super) fn reset_document(&mut self, changed: bool) {
        if changed {
            self.document.offsets = Offsets::new(self.draft());
        }
        let text = &self.document.draft;
        if let Some(session) = &mut self.session {
            session.baseline.clone_from(text);
        }
        let selection = if self.is_editing() {
            let mut selection = self
                .document
                .composition
                .take()
                .map_or(self.selection_state(), |mark| mark.selection);
            selection.bytes = selection.bytes.map(|byte| grapheme_floor(text, byte));
            selection
        } else {
            self.document.composition = None;
            EditSelection::at(text.len())
        };
        self.document.history.clear();
        self.apply_document(changed, selection);
        if !changed {
            self.invalidate_geometry();
        }
    }

    fn reinitialize(&mut self, occupant_epoch: OccupantEpoch) {
        let changed = self.session.take().is_some_and(|session| {
            let changed = self.document.draft != session.baseline;
            self.document.draft = session.baseline;
            changed
        });
        self.reset_document(changed);
        self.advance_ime_epoch(ImeCommitState::Retired);
        self.settlement = Default::default();
        self.occupant_epoch = occupant_epoch;
        self.editor_incarnation = self.doc_revision().0;
        self.secret_baseline = None;
        self.published = false;
        self.viewport = EditViewport::default();
        self.caret_elapsed = 0.0;
    }

    accessors! {
        pub(crate) fn invalidate_geometry(&mut self) -> () = {
            self.text_run_epoch = next_identity();
            self.viewport.geometry = None;
            self.viewport.last_reveal = None;
        };
        pub(super) fn reset_reveal(&mut self) -> () = { self.viewport.last_reveal = None; };
        /// Increases when the draft's bytes change.
        pub fn content_revision(&self) -> u64 = self.document.content_revision;
        /// Revision of the committed source, excluding provisional mark updates.
        pub fn committed_revision(&self) -> u64 = self.document.committed_revision;
        /// Identity of the current editing session.
        pub fn session_incarnation(&self) -> u64 = self.session_incarnation;
        /// Last change to composition ownership or marked text.
        pub fn composition_generation(&self) -> u64 = self.document.composition_generation;
        /// Directed UTF-8 anchor and focus in the draft.
        pub fn selection_bytes(&self) -> [usize; 2] = self.document.selection.bytes;
        /// Identifies the current document transaction, including selection and composition changes.
        pub fn doc_revision(&self) -> DocRevision = self.document.revision;
        /// Identifies the current editor within the retained node slot.
        pub fn editor_incarnation(&self) -> u64 = self.editor_incarnation;
        /// Provenance for the draft and installed text-run mapping.
        pub fn text_run_epoch(&self) -> u64 = self.text_run_epoch;
        pub(crate) fn belongs_to(&self, occupant_epoch: OccupantEpoch) -> bool = self.occupant_epoch == occupant_epoch;
        /// Records the current content for later equality checks without exporting it.
        pub fn mark_secret_baseline(&mut self) -> () = { self.secret_baseline = Some(self.document.draft.clone()); };
        /// Returns whether the current content equals the recorded baseline.
        pub fn matches_secret_baseline(&self) -> bool = self.secret_baseline.as_ref().is_some_and(|baseline| *baseline == self.document.draft);
        /// Borrows the current unmasked draft, including active preedit text.
        pub fn draft(&self) -> &str = self.document.draft.as_str();
        /// Returns the editor configuration, or `None` for selection-only state.
        pub fn config(&self) -> Option<TextEditConfig> = self.config;
        /// Reports whether a draft edit session is open.
        pub fn is_editing(&self) -> bool = self.session.is_some();
        pub(crate) fn is_draft_unmodified(&self) -> bool = self.session.as_ref().is_some_and(|session| session.baseline == self.document.draft);
        /// Returns the selection's focus endpoint as a UTF-8 byte offset.
        pub fn caret(&self) -> usize = self.document.selection.bytes[1];
        /// Returns the selection's focus endpoint as a UTF-16 code-unit offset.
        pub fn caret_utf16(&self) -> usize = self.utf16_offset(self.caret());
        /// Returns the selected UTF-8 byte range with endpoints in ascending order.
        pub fn selection(&self) -> Range<usize> = self.document.selection.range();
        pub(crate) fn composing(&self) -> bool = self.document.composition.is_some();
        /// Maps a UTF-8 scalar boundary in the current draft to UTF-16 units.
        pub fn utf16_at_byte(&self, byte:usize)->Option<usize> = self.draft().is_char_boundary(byte).then(||self.utf16_offset(byte));
        pub(super) fn utf16_byte_range(&self, range: Utf16Range) -> Option<Range<usize>> = self.document.offsets.range(self.draft(), range);
        pub(super) fn utf16_offset(&self, byte: usize) -> usize = self.document.offsets.units(self.draft(),byte);
        pub(super) fn to_utf16(&self, range: Range<usize>) -> Utf16Range = Utf16Range::new(self.utf16_offset(range.start), self.utf16_offset(range.end));
        pub(super) fn geometry<T>(&self, f: impl FnOnce(&EditGeometry, [f32; 2]) -> T) -> Option<T> = {
            Some(f(self.viewport.geometry.as_ref()?, self.viewport.edit_scroll))
        };
        pub(super) fn selection_in(&self, geometry: &EditGeometry) -> Selection = {
            let selection = self.selection_state();
            geometry.selection(selection.bytes, selection.affinity)
        };
        pub(super) fn selection_state(&self) -> EditSelection = self.document.selection;
    }

    pub(super) fn ime_anchor_rect(&self, geometry: &EditGeometry) -> Rect {
        geometry.caret_rect(self.selection_in(geometry).focus())
    }

    fn marked_rects(&self, geometry: &EditGeometry, mut visit: impl FnMut(Rect)) {
        if let Some(mark) = self.marked_range() {
            geometry
                .selection([mark.start, mark.end], [Affinity::Downstream; 2])
                .geometry_with(&geometry.layout, |r, _| visit(geometry.rect(r)));
        }
    }

    pub(super) fn range_bounds(&self, geometry: &EditGeometry, range: Range<usize>) -> Rect {
        let draft = self.draft();
        let range = if range.is_empty() {
            let pos = grapheme_floor(draft, range.start);
            pos..pos
        } else {
            let start = grapheme_floor(draft, range.start);
            let end = grapheme_ceil(draft, range.end);
            start..end
        };
        let selection = if range.start == self.caret() && range.is_empty() {
            self.selection_in(geometry).collapse()
        } else {
            geometry.selection([range.start, range.end], [Affinity::Downstream; 2])
        };
        let mut rect = None;
        selection.geometry_with(&geometry.layout, |rect_part, _| {
            rect = Some(rect.map_or(rect_part, |prev: BoundingBox| prev.union(rect_part)));
        });
        rect.map_or_else(
            || geometry.caret_rect(selection.focus()),
            |rect| geometry.rect(rect),
        )
    }

    pub(super) fn caret_at(&self, geometry: &EditGeometry, [x, y]: [f32; 2]) -> Caret {
        let mut caret = geometry.logical(Cursor::from_point(&geometry.layout, x, y));
        caret.byte = grapheme_floor(self.draft(), caret.byte);
        caret
    }

    pub(super) fn stamp_range(&self, range: Range<usize>) -> RevisionRange {
        RevisionRange {
            editor_incarnation: self.editor_incarnation(),
            doc_revision: self.doc_revision(),
            start: range.start,
            end: range.end,
        }
    }

    pub(super) fn validate_range(&self, range: RevisionRange) -> Option<Range<usize>> {
        if range.editor_incarnation != self.editor_incarnation()
            || range.doc_revision != self.doc_revision()
        {
            return None;
        }
        let bytes = range.start..range.end;
        self.draft().get(bytes.clone())?;
        Some(bytes)
    }

    pub(super) fn apply_document(&mut self, changed: bool, selection: EditSelection) {
        self.document.apply(changed, selection);
        self.selection_gesture = None;
        self.preferred_x = None;
        if changed {
            self.invalidate_geometry();
        }
    }

    pub(super) fn replace_recorded(
        &mut self,
        range: Range<usize>,
        text: &str,
        kind: EditKind,
        time_ns: u64,
        selection: Option<EditSelection>,
    ) -> bool {
        let removed = &self.document.draft[range.clone()];
        let before = self.document.selection;
        let start = range.start;
        let edit = (removed != text).then(|| Edit::new(start, removed, text));
        let changed = self.document.replace(range, text);
        let at = start + text.len();
        let context = self.document.offsets.context(self.draft(), at);
        let after = selection.unwrap_or_else(|| {
            EditSelection::at(context + grapheme_ceil(&self.draft()[context..], at - context))
        });
        if let Some(edit) = edit {
            self.document.share_source = false;
            self.document.history.record(
                edit,
                [before, after],
                kind,
                &self.document.draft,
                time_ns,
            );
        } else {
            self.document.history.stop_coalescing();
        }
        self.apply_document(changed, after);
        changed
    }

    pub(super) fn limit_replacement<'a>(&self, range: &Range<usize>, text: &'a str) -> &'a str {
        let Some(maximum) = self.config.and_then(|config| config.max_length) else {
            return text;
        };
        if text.is_empty() {
            return text;
        }
        let (draft, range) = self.replacement_base(range);
        let count = |byte| {
            if self.has_deferred() {
                draft[..byte].chars().count()
            } else {
                self.document.offsets.scalars(draft, byte)
            }
        };
        let retained = (count(range.start) + (count(draft.len()) - count(range.end))).min(maximum);
        limit_to_scalar_budget(&draft, range.start, text, maximum - retained)
    }

    fn replay_history(&mut self, direction: HistoryDirection) -> Option<bool> {
        let (draft, selection) = self
            .document
            .history
            .step(direction, &self.document.draft)?;
        let changed = self.draft() != draft.as_str();
        if changed {
            self.document.offsets = Offsets::new(&draft);
            self.document.draft = draft;
        }
        self.apply_document(changed, selection);
        self.retire_pending_ime();
        Some(changed)
    }
    pub(super) fn project_scroll(&self, geometry: &EditGeometry, reveal: bool) -> [f32; 2] {
        self.project_scroll_in(geometry, reveal, geometry.size)
    }

    fn project_scroll_in(&self, geometry: &EditGeometry, reveal: bool, size: [f32; 2]) -> [f32; 2] {
        if reveal {
            geometry.reveal(
                self.selection_in(geometry).focus(),
                self.viewport.edit_scroll,
                size,
            )
        } else {
            [0.0; 2]
        }
    }

    pub(super) fn caret_to_reveal(&mut self, origin: [f32; 2]) -> Option<Rect> {
        let geometry = self.viewport.geometry.as_ref()?;
        let caret = geometry
            .caret_rect(self.selection_in(geometry).focus())
            .translated(origin);
        let selected = self.selection_state();
        let stamp = (caret, selected.bytes, selected.affinity);
        (self.viewport.last_reveal.replace(stamp) != Some(stamp)).then_some(caret)
    }
    pub(super) fn paint_selection(
        &self,
        (geometry, origin): (&EditGeometry, [f32; 2]),
        selection_color: Color,
        document_range: Option<Range<usize>>,
        out: &mut DrawList,
    ) {
        if selection_color.a <= 0.0 {
            return;
        }
        let selection = document_range.map_or_else(
            || self.selection_in(geometry),
            |range| {
                geometry.selection(
                    [range.start, range.end],
                    [Affinity::Downstream, Affinity::Upstream],
                )
            },
        );
        selection.geometry_with(&geometry.layout, |r, _| {
            paint_mark(out, geometry.rect(r).translated(origin), selection_color)
        });
    }

    pub(super) fn paint_caret_and_ime(
        &self,
        (geometry, origin): (&EditGeometry, [f32; 2]),
        caret_color: Color,
        document_range: Option<Range<usize>>,
        caret_visible: bool,
        out: &mut DrawList,
    ) {
        if caret_color.a <= 0.0 {
            return;
        }
        self.marked_rects(geometry, |mut r| {
            r.y += r.height - 1.0;
            r.height = 1.0;
            paint_mark(out, r.translated(origin), caret_color);
        });
        if caret_visible {
            let selection = document_range.map_or_else(
                || self.selection_in(geometry),
                |range| {
                    geometry.selection(
                        [range.start, range.end],
                        [Affinity::Downstream, Affinity::Upstream],
                    )
                },
            );
            if selection.is_collapsed() {
                paint_mark(
                    out,
                    geometry.caret_rect(selection.focus()).translated(origin),
                    caret_color,
                );
            }
        }
    }
}

impl UiTree {
    /// Records the masked editor's current content as its opaque baseline.
    pub fn mark_secret_baseline(&mut self, id: NodeId) -> bool {
        if !self.secret_text(id) {
            return false;
        }
        let Some(edit) = self.text_edit_mut(id) else {
            return false;
        };
        edit.mark_secret_baseline();
        true
    }

    /// Installs or clears a host-injected [`BeforeInputPolicy`] on a text input node.
    ///
    /// The policy runs strictly before mutating the draft (typing, paste, cut, deletion, semantic
    /// edits, and final IME commits) and never interrupts active IME preedit composition.
    pub fn set_text_before_input(&mut self, id: NodeId, policy: Option<BeforeInputPolicy>) -> bool {
        self.refresh_text_occupant(id);
        let Some(edit) = self.text_edit_mut(id) else {
            return false;
        };
        edit.before_input = policy;
        true
    }

    /// Borrows the installed [`BeforeInputPolicy`] on `id`, if any.
    #[must_use]
    pub fn text_before_input(&self, id: NodeId) -> Option<&BeforeInputPolicy> {
        self.current_text_edit(id)?.before_input.as_ref()
    }

    /// Sets the hint painted when an input's draft is empty. Assistive technology reads the same hint.
    pub fn set_text_placeholder(&mut self, id: NodeId, hint: Option<SmolStr>) -> bool {
        let hint = hint.filter(|s| !s.is_empty());
        let current = self.authored_semantics(id);
        if !matches!(self.kind(id), Some(NodeKind::Text(_)))
            || current.and_then(|s| s.placeholder.as_ref()) == hint.as_ref()
        {
            return false;
        }
        let mut semantics = current.cloned().unwrap_or_default();
        semantics.placeholder = hint;
        self.set_semantics(id, (semantics != Default::default()).then_some(semantics));
        true
    }

    accessors! {
        /// Enables editing on focus for a plain-text node.
        pub fn set_text_input(&mut self, id: NodeId, config: Option<TextEditConfig>) -> () = {
            self.refresh_text_occupant(id);
            let previous = self.text_edit(id).and_then(TextEditState::config);
            if previous == config { return; }
            if let (Some(old), Some(next)) = (previous, config)
                && old.preserves_session(next)
            {
                let edit = &mut self.text_edits[id];
                edit.config = config;
                edit.invalidate_geometry();
                self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                return;
            }
            if config.is_some() && !matches!(self.kind(id), Some(NodeKind::Text(_))) { return; }
            self.clear_document_selections_in(id);
            let was_search = self.text_edit(id).and_then(TextEditState::config)
                .is_some_and(|config| config.ime_purpose == crate::ImePurpose::Search);
            if self.is_text_input(id) { let _ = self.cancel_text_editing(id); }
            if config.is_some() || self.is_text_selectable(id) {
                let reconfigure = self.text_edit(id).is_some();
                let Some(edit) = self.text_state_mut(id) else { return; };
                if reconfigure {
                    edit.reinitialize(edit.occupant_epoch);
                    self.sync_text_draft(id);
                }
                let edit = &mut self.text_edits[id];
                edit.config = config;
            } else {
                self.text_edits.remove(id);
            }
            self.refresh_text_pseudo(id);
            if was_search && !config.is_some_and(|config| config.ime_purpose == crate::ImePurpose::Search) {
                let channel = self.intern_state_attr_channel("search-query");
                self.clear_state_attr_channel(id, channel);
            } else {
                self.project_search_query(id);
            }
            let focused = self.focused_seats().find(|&(_, target)| target == id);
            if config.is_some() && let Some((seat, _)) = focused {
                let surface = self.focus_surface(seat).unwrap_or_else(|| self.interaction_root(id));
                self.focus_text_for_seat(surface, seat, id);
            }
            self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y);
        };
        pub(super) fn text_state_mut(&mut self, id: NodeId) -> Option<&mut TextEditState> = {
            self.refresh_text_occupant(id);
            self.materialize_cached_text_for_editor(id);
            let epoch = self.occupant_epoch(id)?;
            let secret = self.secret_text(id);
            let share_source = !secret;
            let initial = match self.kinds.get(id)? {
                NodeKind::Text(text) => text.clone(),
                NodeKind::RichText(rich) => rich.text.clone(),
                _ => return None,
            };
            if secret
                && let Some(NodeKind::Text(authored)) = self.kinds.get_mut(id)
                && !authored.is_empty()
            {
                *authored = SmolStr::default();
            }
            self.note(id, Caps::TEXT);
            Some(self.text_edits.entry(id)?.or_insert_with(|| if secret { TextEditState::new_secret(epoch, &initial) } else { TextEditState::new(epoch, initial, share_source) }))
        };
        pub(crate) fn current_text_edit(&self, id: NodeId) -> Option<&TextEditState> = {
            let edit = self.text_edit(id)?;
            edit.belongs_to(self.occupant_epoch(id)?).then_some(edit)
        };
        pub(super) fn text_edit_mut(&mut self, id: NodeId) -> Option<&mut TextEditState> = {
            let epoch = self.occupant_epoch(id)?;
            self.text_edits.get_mut(id).filter(|edit| edit.belongs_to(epoch))
        };
        pub(crate) fn refresh_text_occupant(&mut self, id: NodeId) -> () = {
            if let Some(edit) = self.text_edit(id)
                && self.occupant_epoch(id).is_some_and(|epoch| !edit.belongs_to(epoch))
            {
                self.retire_text_occupant(id);
            }
        };
        /// Closes an active draft, restores its baseline, and queues cancellation for a published edit.
        /// Returns whether an edit session was closed.
        #[must_use]
        pub fn cancel_text_editing(&mut self, id: NodeId) -> bool = self.finish_text(id, None, ChangeSource::Programmatic, ChangeReason::Programmatic);
        pub(crate) fn cancel_text_edits_in(&mut self, root: NodeId) -> () = {
            self.clear_document_selections_in(root);
            if self.text_edits.is_empty() { return; }
            let mut pending: smallvec::SmallVec<[_; 16]> = smallvec::smallvec![root];
            while let Some(id) = pending.pop() {
                let _ = self.cancel_text_editing(id);
                pending.extend(self.inline_children(id));
            }
        };
        pub(crate) fn is_text_input(&self, id: NodeId) -> bool = self.text_edit(id).is_some_and(|edit| edit.config.is_some());
        pub(crate) fn focus_text(&mut self, root: NodeId, id: NodeId) -> bool = self.focus_text_for_seat(root, SeatId::PRIMARY, id);
        pub(crate) fn focus_text_for_seat(&mut self, root: NodeId, seat: SeatId, id: NodeId) -> bool = {
            let editing = self.is_text_input(id) && self.begin_text_for_seat(root, seat, id);
            if editing { self.resume_text_ime_for_seat(root, seat, id); }
            editing
        };
    }

    /// Retires the editor credentials and draft session after the node's occupant epoch advances.
    pub(crate) fn retire_text_occupant(&mut self, node: NodeId) {
        self.clear_document_selections_in(node);
        let Some(epoch) = self.occupant_epoch(node) else {
            return;
        };
        let Some(edit) = self.text_edits.get_mut(node) else {
            return;
        };
        let editing = edit.is_editing();
        edit.before_input = None;
        edit.reinitialize(epoch);
        self.sync_text_draft(node);
        if editing {
            self.note(node, Caps::TEXT);
            self.finished_editing.insert(node);
        }
    }

    /// Opens a draft through the editor's interaction surface or ends it with blur settlement.
    pub fn set_text_editing(&mut self, id: NodeId, editing: bool) {
        if !editing {
            let seat = self
                .current_text_edit(id)
                .and_then(TextEditState::owner)
                .map_or(SeatId::PRIMARY, |owner| owner.seat.seat);
            let source = self.active_input_device_for_seat(seat).source();
            self.finish_text(id, Some(CommitPolicy::Blur), source, ChangeReason::Blur);
        } else {
            let seat = self.event_seat();
            let root = self
                .focus_surface(seat)
                .filter(|_| self.focused_for_seat(seat) == Some(id))
                .unwrap_or_else(|| self.interaction_root(id));
            self.begin_text_for_seat(root, seat, id);
        }
    }
    pub(crate) fn blur_text_for_seat(&mut self, id: NodeId, seat: SeatId, source: ChangeSource) {
        self.clear_document_selection(seat);
        if let Some(owner) = self.current_text_edit(id).and_then(TextEditState::owner) {
            if owner.seat.seat != seat {
                return;
            }
        } else if self
            .focused_seats()
            .any(|(other, target)| other != seat && target == id)
        {
            return;
        }
        self.blur_text(id, source);
    }

    pub(crate) fn blur_text(&mut self, id: NodeId, source: ChangeSource) {
        self.clear_document_owner(id);
        self.finish_text(id, Some(CommitPolicy::Blur), source, ChangeReason::Blur);
        let secret = self.secret_text(id);
        if let Some(edit) = self.text_edit_mut(id) {
            edit.reset_reveal();
            if secret {
                edit.document.history.clear();
            }
        }
        self.deselect_blurred_text(id);
    }

    fn deselect_blurred_text(&mut self, id: NodeId) {
        let Some(edit) = self.text_edit_mut(id) else {
            return;
        };
        edit.selection_gesture = None;
        if edit
            .config
            .is_none_or(|config| config.deselect_on_focus_loss)
            && !edit.selection().is_empty()
        {
            let caret = edit.visual_selection()[1];
            self.set_visual_selection(id, [caret; 2], None);
        }
    }

    pub(crate) fn select_text_on_focus(&mut self, id: NodeId) {
        if let Some(edit) = self.selection_edit(id)
            && edit.config.is_some_and(|config| config.select_all_on_focus)
            && !edit.composing()
        {
            self.set_text_selection(id, [0, edit.draft().len()]);
        }
    }

    pub(crate) fn finish_text(
        &mut self,
        id: NodeId,
        commit: Option<CommitPolicy>,
        source: ChangeSource,
        reason: ChangeReason,
    ) -> bool {
        self.finish_text_with_commit(id, commit, source, reason, false)
    }

    fn finish_text_with_commit(
        &mut self,
        id: NodeId,
        commit: Option<CommitPolicy>,
        source: ChangeSource,
        reason: ChangeReason,
        force_commit: bool,
    ) -> bool {
        let Some(owner) = self.current_text_edit(id).and_then(TextEditState::owner) else {
            if commit.is_none()
                && let Some(edit) = self.text_edit_mut(id)
            {
                edit.document.history.clear();
            }
            return false;
        };
        let surface = owner.surface.node;
        let seat = owner.seat.seat;
        self.with_input_origin(surface, seat, |tree| {
            let finished = tree.finish_owned_text(id, commit, source, reason, force_commit);
            if finished {
                tree.cancel_key_chords_on_seat(surface, seat);
            }
            finished
        })
    }

    fn finish_owned_text(
        &mut self,
        id: NodeId,
        commit: Option<CommitPolicy>,
        source: ChangeSource,
        reason: ChangeReason,
        force_commit: bool,
    ) -> bool {
        let binding = self.write_binding(id, "value");
        let discard = commit.is_none()
            || commit == Some(CommitPolicy::Blur)
                && binding.is_some_and(|b| {
                    !b.commit.commits_on_blur()
                        && !b.commit.commits_on_change()
                        && !b.commit.is_session()
                });
        let time_ns = self.frame_monotonic_ns();
        if self.text_edit(id).is_none() {
            return false;
        }
        if !discard && self.text_edit(id).is_some_and(TextEditState::composing) {
            let Some(marked) = self.text_edit(id).and_then(TextEditState::marked_range) else {
                return false;
            };
            let decision = {
                let edit = &self.text_edits[id];
                let candidate = &edit.draft()[marked.clone()];
                self.evaluate_before_input(
                    id,
                    edit,
                    &marked,
                    candidate,
                    BeforeInputKind::InsertFromComposition,
                )
            };
            match decision {
                BeforeInputDecision::Accept => {
                    let edit = &mut self.text_edits[id];
                    let Some(changed) = edit.commit_mark(None, time_ns, None) else {
                        return false;
                    };
                    self.publish_text_change(id, changed, source, ChangeReason::ImeCommit);
                }
                BeforeInputDecision::Reject => {
                    self.reject_composition_commit(id);
                }
                BeforeInputDecision::Replace(replacement) => {
                    let buf = replacement.into_buffer();
                    let edit = &mut self.text_edits[id];
                    let sanitized = single_line_text(edit, buf.as_str()).unwrap_or(buf);
                    let limited_buf =
                        EditBuffer::from(edit.limit_replacement(&marked, sanitized.as_str()));
                    let Some(changed) = edit.commit_mark(Some(limited_buf.as_str()), time_ns, None)
                    else {
                        return false;
                    };
                    self.publish_text_change(id, changed, source, ChangeReason::ImeCommit);
                }
            }
        }
        let edit = &mut self.text_edits[id];
        if discard && edit.has_deferred() && edit.clear_mark() {
            edit.advance_ime_epoch(ImeCommitState::Superseded);
        }
        let Some(session) = edit.session.take() else {
            return false;
        };
        edit.selection_gesture = None;
        let changed = edit.draft() != session.baseline.as_str();
        if discard {
            edit.document.draft = session.baseline;
            edit.sync_authoritative(changed);
        } else {
            edit.apply_document(false, edit.selection_state());
            edit.retire_pending_ime();
        }
        edit.document.history.finish_groups();
        edit.reset_reveal();
        let enabled = edit.config.is_some() || edit.selectable;
        let published = std::mem::take(&mut edit.published);
        self.sync_text_draft(id);
        if !self.secret_text(id)
            && let Some(binding) = binding.filter(|b| {
                published
                    || (changed || force_commit)
                        && commit.is_some_and(|c| b.commit.accepts_trigger(c))
            })
        {
            let phase = if discard {
                EditPhase::Cancel
            } else {
                EditPhase::Commit
            };
            let draft = self.text_edits[id].draft().into();
            self.text_action(id, binding, phase, source, reason, draft);
        }
        if !enabled {
            self.text_edits.remove(id);
        }
        self.note(id, Caps::TEXT);
        self.finished_editing.insert(id);
        true
    }

    /// Sets the complete value of a public text editor through its normal commit path.
    /// Setting an unchanged idle editor is a no-op. An active draft still commits.
    #[must_use]
    pub fn set_semantic_text_value(&mut self, root: NodeId, id: NodeId, value: &str) -> bool {
        if !self.semantic_action_allowed(root, id, crate::semantics::SemanticsActions::EDIT_TEXT) {
            return false;
        }
        let Some(edit) = self.current_text_edit(id).filter(|edit| !edit.composing()) else {
            return false;
        };
        let draft = edit.draft();
        if value != draft {
            let normalized = single_line_text(edit, value);
            if edit.limit_replacement(&(0..draft.len()), normalized.as_deref().unwrap_or(value))
                != draft
            {
                let range = Utf16Range::new(0, edit.utf16_offset(draft.len()));
                return self.edit_semantic_text_utf16(root, id, range, value);
            }
        }
        if !edit.is_editing() {
            return true;
        }
        if !self.owns_text_session(root, SeatId::PRIMARY, id) {
            return false;
        }

        let commit = self
            .write_binding(id, "value")
            .map_or(CommitPolicy::Blur, |binding| binding.commit);
        let reason = if commit.is_blur_only() {
            ChangeReason::Blur
        } else {
            ChangeReason::Typing
        };
        let committed = self.finish_text_with_commit(
            id,
            Some(commit),
            ChangeSource::Programmatic,
            reason,
            true,
        );
        if committed && self.focused() == Some(id) {
            self.focus_text(root, id);
        }
        committed
    }

    pub(crate) fn cancel_text_draft(
        &mut self,
        root: NodeId,
        id: NodeId,
        source: ChangeSource,
    ) -> bool {
        if source == ChangeSource::Keyboard
            && self
                .active_text_edit(id)
                .and_then(TextEditState::config)
                .is_some_and(|config| config.clear_on_escape)
            && self.clear_text(root, id, source)
        {
            return true;
        }
        let secret = self.secret_text(id);
        let pending = self
            .active_text_edit(id)
            .is_some_and(|edit| secret || edit.published || !edit.is_draft_unmodified());
        pending && self.finish_text(id, None, source, ChangeReason::Escape)
    }

    pub(crate) fn clear_linked_text(&mut self, control: NodeId, source: ChangeSource) -> bool {
        let Some(id) = self
            .text_clear_target(control)
            .filter(|&id| self.is_text_input(id))
        else {
            return false;
        };
        let seat = self.event_seat();
        let root = self.interaction_root(control);
        if !self.can_interact_for_seat(root, seat, control, Interaction::Activate)
            || !self.can_interact_for_seat(root, seat, id, Interaction::Edit)
        {
            return false;
        }
        if self
            .active_text_edit(id)
            .is_some_and(TextEditState::composing)
        {
            return true;
        }
        if self.focused_for_seat(seat) != Some(id) && !self.set_focus_for_seat(root, seat, id) {
            return false;
        }
        self.owns_text_session(root, seat, id) && {
            self.clear_text(root, id, source);
            true
        }
    }

    fn clear_text(&mut self, root: NodeId, id: NodeId, source: ChangeSource) -> bool {
        let secret = self.secret_text(id);
        let Some(edit) = self
            .active_text_edit(id)
            .filter(|edit| !edit.composing() && (secret || !edit.draft().is_empty()))
        else {
            return false;
        };
        self.replace_draft(
            root,
            id,
            0..edit.draft().len(),
            "",
            source,
            (
                EditKind::Isolated,
                ChangeReason::Typing,
                BeforeInputKind::DeleteContent,
            ),
        )
    }

    accessors! {
        pub(crate) fn begin_text(&mut self, root: NodeId, id: NodeId) -> bool = self.begin_text_for_seat(root, SeatId::PRIMARY, id);
        pub(crate) fn begin_text_for_seat(&mut self, root: NodeId, seat: SeatId, id: NodeId) -> bool = {
            if !matches!(self.kind(id), Some(NodeKind::Text(_))) || !self.can_interact_for_seat(root, seat, id, Interaction::Edit) { return false; }
            if let Some(owner) = self.current_text_edit(id).and_then(TextEditState::owner) {
                if self.owns_text_session(root, seat, id) { return true; }
                if seat != SeatId::PRIMARY || owner.seat.seat == seat { return false; }
                self.with_input_origin(owner.surface.node, owner.seat.seat, |tree| {
                    tree.blur_editor_ime(owner.surface.node, id);
                });
                let Some(surface) = self.occupant_id(root) else { return false; };
                let owner = EditorOwner { surface, seat: self.seat_stamp(seat) };
                if let Some(session) = self.text_edit_mut(id).and_then(|edit| edit.session.as_mut()) {
                    session.owner = owner;
                    return true;
                }
            }
            let Some(surface) = self.occupant_id(root) else { return false; };
            let owner = EditorOwner { surface, seat: self.seat_stamp(seat) };
            let Some(edit) = self.text_state_mut(id) else { return false; };
            if edit.selectable && edit.config.is_none() { return false; }
            edit.session_incarnation = next_identity();
            edit.session = Some(EditorSession { owner, baseline: edit.document.draft.clone() });
            edit.reset_reveal();
            edit.caret_elapsed = 0.0;
            self.mark_dirty(id, DirtyFlags::PAINT | DirtyFlags::A11Y);
            true
        };
    }

    fn text_action(
        &mut self,
        id: NodeId,
        binding: crate::WriteBinding,
        phase: EditPhase,
        source: ChangeSource,
        reason: ChangeReason,
        text: SmolStr,
    ) {
        let seat = self.seat_stamp(self.event_seat());
        let fingerprint = self.text_edits[id].settlement.standalone_key(&text);
        if let Some(tx) = self.emit_path_edit_returning_tx(
            id,
            binding.path,
            EditMode::Absolute(UiValue::Str(text.into())),
            phase,
            source,
            reason,
        ) {
            let pending =
                self.text_edits[id].record_proposal(binding, seat, tx, phase, fingerprint);
            self.stamp_text_action(id, pending);
        }
    }

    fn publish_text_change(
        &mut self,
        id: NodeId,
        changed: bool,
        source: ChangeSource,
        reason: ChangeReason,
    ) {
        let secret = self.secret_text(id);
        if changed && let Some(binding) = self.write_binding(id, "value") {
            let edit = &mut self.text_edits[id];
            if binding.commit.is_session() {
                if !secret {
                    let draft = edit.draft().into();
                    if !std::mem::replace(&mut edit.published, true)
                        && let Some(base) = edit
                            .session
                            .as_ref()
                            .map(|session| session.baseline.as_str().into())
                    {
                        self.text_action(id, binding, EditPhase::Begin, source, reason, base);
                    }
                    self.text_action(id, binding, EditPhase::Live, source, reason, draft);
                }
            } else if binding.commit.commits_on_change() {
                if let Some(session) = &mut edit.session {
                    session.baseline.clone_from(&edit.document.draft);
                }
                if !secret {
                    let draft = edit.draft().into();
                    self.text_action(id, binding, EditPhase::Commit, source, reason, draft);
                }
            }
        }
        if changed && !secret {
            let event = EventKind::named("change");
            if let Some(handler) = self.authored_handler(id, &event) {
                let draft = std::sync::Arc::from(self.text_edits[id].draft());
                let seat = self.event_seat();
                let (surface, tx) = self.trigger_origin(id);
                let _ = self.queue_scoped_authored_event(
                    id,
                    id,
                    &event,
                    handler,
                    crate::input::AuthoredEventInput {
                        source_kind: source,
                        seat,
                        surface,
                        tx,
                        point: None,
                        command_context: None,
                        payload: Some(UiValue::Str(draft)),
                    },
                );
            }
        }
        if changed || secret {
            let _ = self.emit_cue(
                id,
                crate::CueTrigger::ValueChange,
                source,
                self.event_seat(),
                self.center(id),
            );
        }
    }
    fn project_search_query(&mut self, id: NodeId) {
        if let Some(edit) = self.text_edit(id)
            && edit
                .config()
                .is_some_and(|config| config.ime_purpose == crate::ImePurpose::Search)
        {
            let active = !self.secret_text(id) && !edit.draft().is_empty();
            let channel = self.intern_state_attr_channel("search-query");
            self.set_state_attr(id, channel, "data-active", active.then_some("true"));
        }
    }

    /// Publishes the same invalidation for each accepted mutation of a masked draft.
    pub(crate) fn sync_text_draft(&mut self, id: NodeId) {
        self.sync_text_draft_from(id, None);
    }

    pub(crate) fn sync_text_draft_from(&mut self, id: NodeId, source: Option<&SmolStr>) {
        let secret = self.secret_text(id);
        let changed = if secret {
            let had_cached = self.kinds.clear_cached_text(id);
            let cleared_plain = match self.kinds.get_mut(id) {
                Some(NodeKind::Text(text)) if !text.is_empty() => {
                    *text = SmolStr::default();
                    true
                }
                _ => false,
            };
            had_cached || cleared_plain
        } else {
            let draft = self.text_edits[id].draft();
            match self.kinds.get_mut(id) {
                Some(NodeKind::Text(text)) if text.as_str() != draft => {
                    *text = source
                        .filter(|source| source.as_str() == draft)
                        .map_or_else(|| draft.into(), SmolStr::clone);
                    true
                }
                _ => false,
            }
        };
        let mut dirty = DirtyFlags::PAINT | DirtyFlags::A11Y;
        self.project_search_query(id);
        dirty.set(DirtyFlags::LAYOUT, changed || secret);
        self.mark_dirty(id, dirty);
        self.reset_caret_blink(id);
    }

    /// Unconditionally replaces a plain-text node's authoritative text from a borrowed slice.
    /// For `SemanticsFlags::SECRET` nodes, writes directly into the zeroized `EditBuffer`
    /// without allocating a `SmolStr` or mirroring plaintext into `NodeKind::Text`.
    pub fn set_text_authoritative_str(
        &mut self,
        id: NodeId,
        text: &str,
    ) -> Result<(), crate::TreeError> {
        self.links.get(id).ok_or(crate::TreeError::MissingNode)?;
        if self.stage_authoritative_text(id, text) {
            return Ok(());
        }
        self.refresh_text_occupant(id);
        if self.secret_text(id) && matches!(self.kinds.get(id), Some(NodeKind::Text(_))) {
            self.kinds.clear_cached_text(id);
            if let Some(NodeKind::Text(authored)) = self.kinds.get_mut(id)
                && !authored.is_empty()
            {
                *authored = SmolStr::default();
            }
            if let Some(edit) = self.text_edits.get_mut(id) {
                edit.sync_external_authoritative_str(text);
            } else {
                let epoch = self
                    .occupant_epoch(id)
                    .ok_or(crate::TreeError::MissingNode)?;
                self.note(id, Caps::TEXT);
                self.text_edits
                    .insert(id, TextEditState::new_secret(epoch, text));
            }
            self.sync_text_draft(id);
            return Ok(());
        }
        self.set_text_authoritative(id, text)
    }

    /// Updates a masked text editor's authoritative draft directly in its zeroized
    /// buffer without copying plaintext into `NodeKind::Text` or creating an `Arc<str>`.
    /// Respects live deferred-commit edit sessions the same way as declarative `"value"` updates.
    pub fn set_secret_editor_text(
        &mut self,
        id: NodeId,
        text: &str,
    ) -> Result<bool, crate::TreeError> {
        self.links.get(id).ok_or(crate::TreeError::MissingNode)?;
        self.refresh_text_occupant(id);
        if !matches!(self.kinds.get(id), Some(NodeKind::Text(_))) {
            return Ok(false);
        }
        if !self.text_edits.contains_key(id) {
            if self.secret_text(id) {
                let epoch = self
                    .occupant_epoch(id)
                    .ok_or(crate::TreeError::MissingNode)?;
                self.kinds.clear_cached_text(id);
                if let Some(NodeKind::Text(authored)) = self.kinds.get_mut(id)
                    && !authored.is_empty()
                {
                    *authored = SmolStr::default();
                }
                self.note(id, Caps::TEXT);
                self.text_edits
                    .insert(id, TextEditState::new_secret(epoch, text));
                self.sync_text_draft(id);
                return Ok(true);
            }
            self.set_text_authoritative(id, text)?;
            return Ok(true);
        }
        if self.stage_editor_readback(id, text, None) {
            return Ok(false);
        }
        let binding = self.write_binding(id, "value");
        let edit = &mut self.text_edits[id];
        if !edit.accepts_readback(binding) || edit.consume_standalone_echo(text) {
            return Ok(false);
        }
        if !edit.is_editing() && edit.draft() == text {
            if self.secret_text(id) {
                self.sync_text_draft(id);
            }
            return Ok(false);
        }
        let secret = self.secret_text(id);
        let edit = &mut self.text_edits[id];
        if secret {
            edit.sync_external_authoritative_str(text);
            self.sync_text_draft(id);
        } else {
            let next = SmolStr::new(text);
            edit.sync_external_authoritative(next.clone());
            self.sync_text_draft_from(id, Some(&next));
        }
        Ok(true)
    }

    pub(super) fn reject_composition_commit(&mut self, id: NodeId) {
        let mut touched = false;
        if let Some(edit) = self.text_edit_mut(id) {
            if edit.composing() {
                let _ = edit.clear_mark();
                touched = true;
            } else if matches!(edit.ime_commit, ImeCommitState::Pending(_)) {
                edit.apply_document(false, edit.selection_state());
                touched = true;
            }
            if touched {
                edit.advance_ime_epoch(ImeCommitState::Idle);
            } else {
                edit.ime_commit = ImeCommitState::Idle;
            }
        }
        if touched {
            self.sync_text_draft(id);
        }
        self.finish_dispatched_composition(id);
    }

    pub(super) fn evaluate_before_input(
        &self,
        id: NodeId,
        edit: &TextEditState,
        range: &Range<usize>,
        candidate: &str,
        input_kind: BeforeInputKind,
    ) -> BeforeInputDecision {
        let Some(policy) = edit.before_input.as_ref() else {
            return BeforeInputDecision::Accept;
        };
        let (draft, range) = edit.replacement_base(range);
        let count = |byte| {
            if edit.has_deferred() {
                draft[..byte].chars().count()
            } else {
                edit.document.offsets.scalars(draft, byte)
            }
        };
        let total_scalars = count(draft.len());
        let replaced_scalars = count(range.end) - count(range.start);
        let event = BeforeInputEvent::new(
            input_kind,
            range.clone(),
            candidate,
            &draft,
            self.secret_text(id),
            total_scalars,
            replaced_scalars,
        );
        policy.evaluate(&event, &draft)
    }

    pub(super) fn replace_draft(
        &mut self,
        root: NodeId,
        id: NodeId,
        range: Range<usize>,
        text: &str,
        source: ChangeSource,
        (kind, reason, input_kind): (EditKind, ChangeReason, BeforeInputKind),
    ) -> bool {
        self.replace_draft_with_selection(
            root,
            id,
            range,
            text,
            source,
            (kind, reason, input_kind, None),
        )
    }

    pub(super) fn replace_draft_with_selection(
        &mut self,
        root: NodeId,
        id: NodeId,
        range: Range<usize>,
        text: &str,
        source: ChangeSource,
        (kind, reason, input_kind, selection): (
            EditKind,
            ChangeReason,
            BeforeInputKind,
            Option<EditSelection>,
        ),
    ) -> bool {
        let seat = self.event_seat();
        if !self.owns_text_session(root, seat, id)
            || !self.can_interact_for_seat(root, seat, id, Interaction::Edit)
        {
            return false;
        }
        let time_ns = self.frame_monotonic_ns();
        let Some(edit) = self.active_text_edit(id) else {
            return false;
        };
        if edit.draft().get(range.clone()).is_none() {
            return false;
        }
        let normalized = single_line_text(edit, text);
        let candidate = normalized.as_deref().unwrap_or(text);
        let filtered_owned =
            match self.evaluate_before_input(id, edit, &range, candidate, input_kind) {
                BeforeInputDecision::Accept => None,
                BeforeInputDecision::Reject => {
                    if reason == ChangeReason::ImeCommit {
                        self.reject_composition_commit(id);
                    }
                    return false;
                }
                BeforeInputDecision::Replace(replacement) => {
                    let buf = replacement.into_buffer();
                    Some(single_line_text(edit, buf.as_str()).unwrap_or(buf))
                }
            };
        let filtered = filtered_owned.as_deref().unwrap_or(candidate);
        let text = edit.limit_replacement(&range, filtered);
        self.apply_validated_draft_with_selection(
            id,
            range,
            text,
            source,
            (kind, reason, selection),
            time_ns,
        )
    }

    pub(super) fn apply_validated_draft_with_selection(
        &mut self,
        id: NodeId,
        range: Range<usize>,
        text: &str,
        source: ChangeSource,
        (kind, reason, selection): (EditKind, ChangeReason, Option<EditSelection>),
        time_ns: u64,
    ) -> bool {
        let Some(edit) = self.text_edit_mut(id).filter(|edit| edit.is_editing()) else {
            return false;
        };
        let changed = if edit.composing() {
            if reason != ChangeReason::ImeCommit || edit.marked_range().as_ref() != Some(&range) {
                return false;
            }
            let Some(changed) = edit.commit_mark(Some(text), time_ns, selection) else {
                return false;
            };
            changed
        } else {
            edit.replace_recorded(range, text, kind, time_ns, selection)
        };
        if reason == ChangeReason::ImeCommit {
            edit.document.composition_generation = edit.doc_revision().0;
            edit.ime_commit = ImeCommitState::Idle;
        } else {
            edit.retire_pending_ime();
        }
        self.sync_text_draft(id);
        self.publish_text_change(id, changed, source, reason);
        true
    }

    accessors! {
        /// Returns only the live, immediate write channel of a protected editor.
        pub fn secret_change_path(&self, id: NodeId) -> Option<crate::PathId> = {
            let binding = self.write_binding(id, "value")?;
            (self.secret_text(id)
                && binding.commit.commits_on_change()
                && !self.text_commit_is_ime(id))
            .then_some(binding.path)
        };
        /// Reports whether the editor has active marked text or a pending IME-owned commit range.
        pub fn text_commit_is_ime(&self, id: NodeId) -> bool = self.active_text_edit(id)
            .is_some_and(|edit| edit.marked_range().is_some() || edit.pending_ime_range().is_some());
        pub(super) fn active_text_edit(&self, id: NodeId) -> Option<&TextEditState> = self.current_text_edit(id).filter(|edit| edit.is_editing());
        pub(crate) fn selection_edit(&self, id: NodeId) -> Option<&TextEditState> = self.current_text_edit(id).filter(|edit|
            edit.is_editing() || edit.selectable || edit.config.is_some() && self.has_presentation_flag(id, SemanticsFlags::READ_ONLY));
        /// Whether text from this node must stay out of public actions and receipts.
        pub fn secret_text(&self, id: NodeId) -> bool = self.display_presentation(id).is_private();
        fn clipboard_selection(&self, root: NodeId, seat: SeatId) -> Option<(NodeId, Range<usize>, &str)> = {
            let id = self.focused_for_seat(seat)?;
            if self.visible_text_seat(root, id) != Some(seat) { return None; }
            let edit = self.selection_edit(id).filter(|edit| !edit.composing())?;
            let range = edit.selection();
            if range.is_empty() || self.secret_text(id) { return None; }
            Some((id, range.clone(), edit.draft().get(range)?))
        };
        /// Borrows selected text without exporting secrets or active preedit.
        pub fn copy_selection(&self, root: NodeId) -> Option<&str> = self.copy_selection_for_seat(root, SeatId::PRIMARY);
        pub(crate) fn copy_selection_for_seat(&self, root: NodeId, seat: SeatId) -> Option<&str> =
            self.document_clipboard(root, seat).or_else(|| self.clipboard_selection(root, seat).map(|(_, _, text)| text));
        /// Cuts the selection through the binding commit path when copying is allowed.
        pub fn cut_selection(&mut self, root: NodeId, source: ChangeSource) -> Option<String> = {
            self.with_input_origin(root, SeatId::PRIMARY, |tree| tree.cut_focused_selection(root, source))
        };
        pub(crate) fn cut_focused_selection(&mut self, root: NodeId, source: ChangeSource) -> Option<String> = {
            let (id, range, text) = self.clipboard_selection(root, self.event_seat())?;
            self.active_text_edit(id)?;
            let text = text.to_owned();
            self.replace_draft(root, id, range, "", source, (EditKind::Isolated, ChangeReason::Typing, BeforeInputKind::DeleteByCut)).then_some(text)
        };
        /// Replaces the focused selection, including in password editors, outside preedit.
        #[must_use]
        pub fn paste_text(&mut self, root: NodeId, text: &str, source: ChangeSource) -> bool = {
            self.with_input_origin(root, SeatId::PRIMARY, |tree| tree.paste_focused_text(root, text, source))
        };
        pub(crate) fn paste_focused_text(&mut self, root: NodeId, text: &str, source: ChangeSource) -> bool = {
            let Some(id) = self.focused_for_seat(self.event_seat()) else { return false; };
            let Some(edit) = self.active_text_edit(id).filter(|edit| !edit.composing()) else { return false; };
            let range = edit.selection();
            self.replace_draft(root, id, range, text, source, (EditKind::Isolated, ChangeReason::Typing, BeforeInputKind::InsertPaste))
        };
        /// Fulfils a middle-button primary-selection request for the same focused editor.
        #[must_use]
        pub fn paste_primary_selection(&mut self, root: NodeId, id: NodeId, text: &str) -> bool = {
            if self.focused() != Some(id) || !self.window_has_focus(root)
                || !self.text_edit(id).and_then(TextEditState::config).is_some_and(|config| config.middle_mouse_paste)
            {
                return false;
            }
            self.paste_text(root, text, ChangeSource::Mouse)
        };
        pub(super) fn set_text_selection(&mut self, id: NodeId, selection: [usize; 2]) -> () = {
            self.set_visual_selection(id, selection.map(|byte| Caret { byte, ..Default::default() }), None);
        };
    }

    pub(super) fn parley_point(
        &self,
        id: NodeId,
        point: [f32; 2],
        origin: [f32; 2],
        scale: f32,
    ) -> Option<[f32; 2]> {
        let [x, y] = self.content_to_surface(id)?.unproject(point)?;
        Some([(x - origin[0]) * scale, (y - origin[1]) * scale])
    }

    pub(super) fn installed_text_point(
        &self,
        id: NodeId,
        point: [f32; 2],
        edit: &TextEditState,
        geometry: &EditGeometry,
        scroll: [f32; 2],
    ) -> Option<[f32; 2]> {
        let sample = self.text_projection(id);
        let scroll = sample.map_or(scroll, |sample| {
            let visible = self.content_in_box(id, sample.outer);
            let focused = self
                .text_selection_surface(id)
                .is_some_and(|root| self.is_text_selection_visible(root, id));
            edit.project_scroll_in(geometry, focused, [visible.width, visible.height])
        });
        let align = self.text_vertical_align(id);
        let origin =
            self.presented_text_origin(id, sample, self.content_bounds(id)?, |bounds, snap| {
                align.origin(bounds, scroll, snap, geometry.block, !geometry.single_line)
            });
        self.parley_point(id, point, origin, geometry.layout.scale())
    }

    pub(super) fn text_caret_at(
        &self,
        id: NodeId,
        edit: &TextEditState,
        point: [f32; 2],
    ) -> Option<Caret> {
        edit.geometry(|geometry, scroll| {
            let point = self.installed_text_point(id, point, edit, geometry, scroll)?;
            Some(edit.caret_at(geometry, point))
        })?
    }
    pub(super) fn set_visual_selection(
        &mut self,
        id: NodeId,
        selection: [Caret; 2],
        preferred_x: Option<f32>,
    ) -> bool {
        let Some(edit) = self.text_edit_mut(id) else {
            return false;
        };
        let marked = edit.marked_range();
        if edit.composing() && marked.is_none() {
            return false;
        }
        let selection = EditSelection {
            bytes: selection.map(|p| p.byte),
            affinity: selection.map(|p| p.affinity),
        };
        if !selection.bytes.into_iter().all(|byte| {
            let text = edit.draft();
            if !text.is_char_boundary(byte) {
                return false;
            }
            let context = edit.document.offsets.context(text, byte);
            is_grapheme_boundary(&text[context..], byte - context)
        }) {
            return false;
        }
        edit.document.history.stop_coalescing();
        edit.apply_document(false, selection);
        if let Some(marked) = marked {
            let owned = edit.stamp_ime_range(marked);
            if let Some(mark) = &mut edit.document.composition {
                mark.owned = owned;
            }
        }
        edit.retire_pending_ime();
        edit.preferred_x = preferred_x;
        self.clear_document_owner(id);
        self.mark_dirty(id, DirtyFlags::PAINT | DirtyFlags::A11Y);
        self.reset_caret_blink(id);
        true
    }

    /// Groups subsequent edits in this active session into one undo step.
    /// Nested groups close at the matching outermost `end_undo_group`.
    /// A successful undo or redo, an authoritative write, or session settlement closes the group.
    #[must_use]
    pub fn begin_undo_group(&mut self, id: NodeId) -> bool {
        self.text_edit_mut(id)
            .filter(|edit| edit.is_editing())
            .is_some_and(|edit| edit.document.history.begin_group())
    }

    /// Closes one level of the editor's undo group. Returns false if no group is open.
    #[must_use]
    pub fn end_undo_group(&mut self, id: NodeId) -> bool {
        self.text_edit_mut(id)
            .is_some_and(|edit| edit.document.history.end_group())
    }

    pub(crate) fn edit_history_key(
        &mut self,
        root: NodeId,
        id: NodeId,
        stroke: &KeyStroke,
    ) -> bool {
        let Some(direction) = HistoryDirection::from_stroke(stroke, self.shortcut_platform())
        else {
            return false;
        };
        let seat = self.event_seat();
        if !self.owns_text_session(root, seat, id)
            || !self.can_interact_for_seat(root, seat, id, Interaction::Edit)
        {
            return false;
        }
        let Some(edit) = self
            .text_edit_mut(id)
            .filter(|edit| edit.is_editing() && !edit.composing())
        else {
            return false;
        };
        let changed = edit.replay_history(direction);
        if changed.is_some() || self.secret_text(id) {
            self.sync_text_draft(id);
        }
        self.publish_text_change(
            id,
            changed.unwrap_or(false),
            ChangeSource::Keyboard,
            ChangeReason::Typing,
        );
        true
    }

    pub(crate) fn edit_text_key(&mut self, root: NodeId, id: NodeId, stroke: &KeyStroke) -> bool {
        use KeyCode::{Backspace, Delete, Enter, NumpadEnter};
        let platform = self.shortcut_platform();
        if stroke.modifiers.shift
            && !stroke.modifiers.shortcut()
            && let KeyCode::Arrow(direction @ (NavDirection::Left | NavDirection::Right)) =
                stroke.key
            && self.extend_document_arrow(id, direction == NavDirection::Left)
        {
            return true;
        }
        if let Some(edit) = self.text_edit_mut(id)
            && !edit.composing()
            && !stroke.modifiers.ctrl
            && !stroke.modifiers.meta
            && matches!(
                stroke.key,
                KeyCode::Character(_)
                    | KeyCode::Space
                    | KeyCode::Numpad0
                    | KeyCode::Numpad1
                    | KeyCode::Numpad2
                    | KeyCode::Numpad3
                    | KeyCode::Numpad4
                    | KeyCode::Numpad5
                    | KeyCode::Numpad6
                    | KeyCode::Numpad7
                    | KeyCode::Numpad8
                    | KeyCode::Numpad9
                    | KeyCode::NumpadAdd
                    | KeyCode::NumpadSubtract
                    | KeyCode::NumpadMultiply
                    | KeyCode::NumpadDivide
                    | KeyCode::NumpadDecimal
            )
        {
            edit.resume_ime();
        }
        let Some(edit) = self.selection_edit(id) else {
            return false;
        };
        if stroke.primary_letter_for(platform, b'a') {
            let len = edit.draft().len();
            if let Some(scope) = self.document_scope_for(id) {
                return self.select_document_all(self.event_seat(), scope);
            }
            self.set_text_selection(id, [0, len]);
            return true;
        }
        let cocoa = (platform == ShortcutPlatform::MacOs)
            .then(|| cocoa_editing_key(stroke))
            .flatten();
        let (stroke, hard_line) = cocoa
            .as_ref()
            .map_or((stroke, false), |(key, hard_line)| (key, *hard_line));
        let text = edit.draft();
        let caret = edit.caret();
        let mods = stroke.modifiers;
        let word_modifier = if platform == ShortcutPlatform::MacOs {
            mods.alt && !mods.meta && !mods.ctrl
        } else {
            mods.ctrl && !mods.alt && !mods.meta
        };
        let word = word_modifier && !self.secret_text(id);
        let primary = platform.is_primary(mods);
        let mac_command = platform == ShortcutPlatform::MacOs && primary;
        let mac_paragraph = platform == ShortcutPlatform::MacOs
            && word_modifier
            && edit.config.is_some_and(|config| config.multiline);
        let source = ChangeSource::Keyboard;
        match &stroke.key {
            Enter | NumpadEnter if edit.is_editing() => {
                let config = edit.config.unwrap_or_default();
                let explicit_submit = config.multiline && primary && config.submit_on_primary_enter;
                if config.multiline && !explicit_submit {
                    return !mods.shortcut()
                        && self.replace_draft(
                            root,
                            id,
                            edit.selection(),
                            "\n",
                            source,
                            (
                                EditKind::Isolated,
                                ChangeReason::Typing,
                                BeforeInputKind::InsertLineBreak,
                            ),
                        );
                }
                if mods.shortcut() && !primary {
                    return false;
                }
                let policy = self
                    .write_binding(id, "value")
                    .map(|binding| binding.commit);
                let blur_bound = policy.is_some_and(CommitPolicy::is_blur_only);
                let handled = blur_bound && !explicit_submit
                    || self.finish_text(
                        id,
                        Some(if blur_bound {
                            CommitPolicy::Blur
                        } else {
                            CommitPolicy::Enter
                        }),
                        source,
                        ChangeReason::Typing,
                    );
                if handled
                    && self.secret_text(id)
                    && let Some(edit) = self.text_edit_mut(id)
                {
                    edit.document.history.clear();
                }
                let submit = (mods.without_locks() == Modifiers::default() || explicit_submit)
                    && self.trigger(id, &EventKind::Submit, source);
                if handled
                    && policy.is_some_and(|p| !p.commits_on_enter() && !p.is_session())
                    && self.focused_for_seat(self.event_seat()) == Some(id)
                {
                    let _ = self.begin_text_for_seat(root, self.event_seat(), id);
                }
                return handled || submit;
            }
            Backspace | Delete if edit.is_editing() => {
                if mods.shortcut() && !(word_modifier || mac_command) {
                    return false;
                }
                let delete_to_line_edge = mac_command || hard_line;
                let mut range = edit.selection();
                let mut kind = EditKind::Isolated;
                if range.is_empty() {
                    let backwards = stroke.key == Backspace;
                    if !mods.shortcut() && !delete_to_line_edge {
                        kind = if backwards {
                            EditKind::Backspace
                        } else {
                            EditKind::Delete
                        };
                    }
                    let other = if delete_to_line_edge {
                        let end = if backwards {
                            KeyCode::Home
                        } else {
                            KeyCode::End
                        };
                        let boundary = edit.line_edge(&end, hard_line).byte;
                        if hard_line && boundary == caret && text[caret..].starts_with(LINE_BREAKS)
                        {
                            step_text(text, caret, false, false)
                        } else {
                            boundary
                        }
                    } else {
                        if word {
                            step_text(text, caret, backwards, true)
                        } else {
                            let context = edit.document.offsets.context(text, caret);
                            let local = &text[context..];
                            context
                                + adjacent_boundary(
                                    local,
                                    caret - context,
                                    backwards,
                                    super::offsets::visit,
                                )
                                .unwrap_or(if backwards {
                                    0
                                } else {
                                    local.len()
                                })
                        }
                    };
                    range = other.min(caret)..other.max(caret);
                }
                let input_kind = if stroke.key == Backspace {
                    BeforeInputKind::DeleteContentBackward
                } else {
                    BeforeInputKind::DeleteContentForward
                };
                return self.replace_draft(
                    root,
                    id,
                    range,
                    "",
                    source,
                    (kind, ChangeReason::Typing, input_kind),
                );
            }
            _ => {}
        }
        if mods.shortcut()
            && !match stroke.key {
                KeyCode::Home | KeyCode::End => (mods.ctrl ^ mods.meta) && !mods.alt,
                KeyCode::Arrow(NavDirection::Left | NavDirection::Right) => {
                    mac_command || word_modifier
                }
                KeyCode::Arrow(NavDirection::Up | NavDirection::Down) => {
                    mac_command || mac_paragraph
                }
                _ => false,
            }
        {
            return false;
        }
        if !self.document_selections.is_empty()
            && let Some(selection) = self.document_selection_for_seat(self.event_seat())
            && selection.anchor().node != selection.focus().node
        {
            use KeyCode::{Arrow, End, Home, PageDown, PageUp};
            use NavDirection::{Left, Right};

            let Some((start, end)) = selection.ordered_endpoints(self) else {
                return false;
            };
            // Plain Shift+Arrow extended the span above. Other selection gestures
            // exit at the moving endpoint, even when the owner is another leaf.
            let point = match stroke.key {
                Arrow(Left) | Home if !mods.shift => start,
                Arrow(Right) | End if !mods.shift => end,
                Arrow(_) | Home | End | PageUp | PageDown => selection.focus(),
                _ => return false,
            };
            return self.focus_document_point(root, self.event_seat(), point);
        }
        if !edit.is_editing()
            && edit.config.is_none()
            && !mods.shift
            && !matches!(
                stroke.key,
                KeyCode::Arrow(NavDirection::Left | NavDirection::Right)
            )
        {
            return false;
        }
        let Some((mut next, preferred_x)) = (match stroke.key {
            KeyCode::Arrow(direction @ (NavDirection::Up | NavDirection::Down))
                if mac_paragraph =>
            {
                Some((
                    paragraph_edge(text, caret, direction == NavDirection::Up),
                    None,
                ))
            }
            _ => {
                let direction = TextStyle::defaulted(self.text_style(id))
                    .resolve(self.layout.direction(id), None, 0.0)
                    .direction;
                edit.movement(
                    stroke,
                    mac_command,
                    word,
                    hard_line,
                    if self.secret_text(id) && direction == TextDirection::Auto {
                        TextDirection::Ltr
                    } else {
                        direction
                    },
                )
            }
        }) else {
            return false;
        };
        next.byte = grapheme_floor(text, next.byte);
        let anchor = if mods.shift {
            edit.visual_selection()[0]
        } else {
            next
        };
        self.set_visual_selection(id, [anchor, next], preferred_x)
    }
}

fn paragraph_edge(text: &str, mut caret: usize, up: bool) -> Caret {
    let byte = if up {
        if text[..caret].ends_with(LINE_BREAKS) {
            caret = step_text(text, caret, true, false);
        }
        text[..caret]
            .char_indices()
            .rfind(|(_, ch)| LINE_BREAKS.contains(ch))
            .map_or(0, |(index, ch)| index + ch.len_utf8())
    } else {
        if text[caret..].starts_with(LINE_BREAKS) {
            caret = step_text(text, caret, false, false);
        }
        text[caret..]
            .find(LINE_BREAKS)
            .map_or(text.len(), |index| caret + index)
    };
    Caret {
        byte,
        affinity: if up {
            Affinity::Downstream
        } else {
            Affinity::Upstream
        },
    }
}

fn cocoa_editing_key(stroke: &KeyStroke) -> Option<(KeyStroke, bool)> {
    use KeyCode::{Arrow, Backspace, Delete, End, Home, PageDown};
    use NavDirection::{Down, Left, Right, Up};

    let mods = stroke.modifiers;
    if !mods.ctrl || mods.alt || mods.meta {
        return None;
    }
    let KeyCode::Character(text) = &stroke.key else {
        return None;
    };
    let [letter] = text.as_bytes() else {
        return None;
    };
    let letter = letter.to_ascii_lowercase();
    let (key, hard_line) = match letter {
        b'a' => (Home, true),
        b'e' => (End, true),
        b'b' => (Arrow(Left), false),
        b'f' => (Arrow(Right), false),
        b'p' => (Arrow(Up), false),
        b'n' => (Arrow(Down), false),
        b'v' => (PageDown, false),
        b'h' if !mods.shift => (Backspace, false),
        b'd' if !mods.shift => (Delete, false),
        b'k' if !mods.shift => (Delete, true),
        _ => return None,
    };
    let modifiers = Modifiers {
        shift: mods.shift,
        ..Modifiers::default()
    };
    Some((KeyStroke::logical(key, modifiers), hard_line))
}

impl TextEditState {
    /// Selection anchor and focus, with their visual affinities.
    pub fn visual_selection(&self) -> [Caret; 2] {
        let selection = self.selection_state();
        std::array::from_fn(|i| Caret {
            byte: selection.bytes[i],
            affinity: selection.affinity[i],
        })
    }

    fn movement(
        &self,
        stroke: &KeyStroke,
        command: bool,
        word: bool,
        hard_line: bool,
        direction: TextDirection,
    ) -> Option<(Caret, Option<f32>)> {
        use KeyCode::{Arrow, End, Home, PageDown, PageUp};
        use NavDirection::{Down, Left, Right, Up};
        let mods = stroke.modifiers;
        let key = match stroke.key {
            Home if mods.ctrl || mods.meta => return Some((Caret::default(), None)),
            End if mods.ctrl || mods.meta => {
                return Some((
                    Caret {
                        byte: self.draft().len(),
                        affinity: Affinity::Upstream,
                    },
                    None,
                ));
            }
            Arrow(Up) if command => return Some((Caret::default(), None)),
            Arrow(Down) if command => {
                return Some((
                    Caret {
                        byte: self.draft().len(),
                        affinity: Affinity::Upstream,
                    },
                    None,
                ));
            }
            Arrow(Left) if command => Home,
            Arrow(Right) if command => End,
            Arrow(_) | Home | End | PageUp | PageDown => stroke.key.clone(),
            _ => return None,
        };
        if matches!(key, Home | End) {
            return Some((self.line_edge(&key, hard_line), None));
        }
        let moved = self.geometry(|g, _| {
            let layout = &g.layout;
            let selection = self.selection_in(g);
            let extend = mods.shift;
            if matches!(key, Arrow(Up | Down) | PageUp | PageDown) {
                let (cursor, x) = self.move_vertically(g, selection, &key, extend);
                return (g.logical(cursor), Some(x));
            }
            let moved = match key {
                Arrow(Left) if word && !g.masked() => {
                    selection.previous_visual_word(layout, extend)
                }
                Arrow(Right) if word && !g.masked() => selection.next_visual_word(layout, extend),
                Arrow(Left) => selection.previous_visual(layout, extend),
                Arrow(Right) => selection.next_visual(layout, extend),
                _ => unreachable!(),
            };
            let mut cursor = moved.focus();
            if let Arrow(direction @ (Left | Right)) = key {
                let step = if direction == Left {
                    Cursor::previous_visual
                } else {
                    Cursor::next_visual
                };
                while g.map.is_some()
                    && (selection.is_collapsed() || extend)
                    && cursor != selection.focus()
                    && g.logical(cursor).byte == self.caret()
                    || !is_grapheme_boundary(self.draft(), g.logical(cursor).byte)
                {
                    let next = step(&cursor, layout);
                    if next == cursor {
                        break;
                    }
                    cursor = next;
                }
            }
            (g.logical(cursor), None)
        });
        Some(moved.unwrap_or_else(|| {
            let caret = self.caret();
            let byte = match key {
                Arrow(dir @ (Left | Right)) => {
                    let rtl = paragraph_direction_at(self.draft(), caret, direction)
                        == BaseDirection::Rtl;
                    let reversed = (dir == Left) != rtl;
                    let range = self.selection();
                    if !mods.shift && !range.is_empty() && !word {
                        if reversed { range.start } else { range.end }
                    } else {
                        step_text(self.draft(), caret, reversed, word)
                    }
                }
                _ => caret,
            };
            (
                Caret {
                    byte,
                    ..Default::default()
                },
                None,
            )
        }))
    }

    fn line_edge(&self, key: &KeyCode, hard: bool) -> Caret {
        let start = *key == KeyCode::Home;
        self.geometry(|geometry, _| {
            let selection = self.selection_in(geometry);
            let layout = &geometry.layout;
            let moved = match (start, hard) {
                (true, true) => selection.hard_line_start(layout, false),
                (true, false) => selection.line_start(layout, false),
                (false, true) => selection.hard_line_end(layout, false),
                (false, false) => selection.line_end(layout, false),
            };
            geometry.logical(moved.focus())
        })
        .unwrap_or_else(|| {
            let caret = self.caret();
            let byte = if start {
                self.draft()[..caret]
                    .char_indices()
                    .rfind(|(_, ch)| LINE_BREAKS.contains(ch))
                    .map_or(0, |(i, ch)| i + ch.len_utf8())
            } else {
                self.draft()[caret..]
                    .find(LINE_BREAKS)
                    .map_or(self.draft().len(), |i| caret + i)
            };
            Caret {
                byte,
                ..Default::default()
            }
        })
    }

    fn move_vertically(
        &self,
        g: &EditGeometry,
        selection: Selection,
        key: &KeyCode,
        extend: bool,
    ) -> (Cursor, f32) {
        use KeyCode::{Arrow, PageUp};
        let layout = &g.layout;
        let caret = selection.focus().geometry(layout, 0.0);
        let scale = layout.scale();
        let x = self.preferred_x.unwrap_or(caret.x0 as f32 / scale);
        let y = caret.y0.midpoint(caret.y1) as f32;
        let up = matches!(key, Arrow(NavDirection::Up) | PageUp);
        let direction = if up { -1 } else { 1 };
        let target_y = if matches!(key, Arrow(_)) {
            let probe = selection.move_lines(layout, direction, extend).focus();
            let target = probe.geometry(layout, 0.0);
            if target.y0 == caret.y0 {
                return (probe, x);
            }
            target.y0.midpoint(target.y1) as f32
        } else {
            let line_height = (caret.y1 - caret.y0) as f32;
            let page = (g.size[1] * scale - line_height).max(line_height);
            y + direction as f32 * page
        };
        (Cursor::from_point(layout, x * scale, target_y), x)
    }
}

pub(super) fn replacement_caret(draft: &str, start: usize, text: &str) -> EditSelection {
    EditSelection::at(grapheme_ceil(draft, start + text.len()))
}

pub(super) fn is_grapheme_boundary(text: &str, index: usize) -> bool {
    text.is_char_boundary(index)
        && GraphemeCursor::new(index, text.len(), true).is_boundary(text, 0) == Ok(true)
}

/// Clamps a UTF-8 byte offset to the preceding or equal extended grapheme boundary.
pub fn grapheme_floor(text: &str, index: usize) -> usize {
    let index = text.floor_char_boundary(index);
    let mut cursor = GraphemeCursor::new(index, text.len(), true);
    if cursor.is_boundary(text, 0) == Ok(true) {
        index
    } else {
        cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
    }
}

/// Clamps a UTF-8 byte offset upward to the following or equal extended grapheme boundary.
pub fn grapheme_ceil(text: &str, index: usize) -> usize {
    let index = text.ceil_char_boundary(index);
    let mut cursor = GraphemeCursor::new(index, text.len(), true);
    if cursor.is_boundary(text, 0) == Ok(true) {
        index
    } else {
        cursor
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len())
    }
}

/// Returns the extended grapheme boundary immediately preceding `index` (or `0` at start).
pub fn prev_grapheme_boundary(text: &str, index: usize) -> usize {
    let index = grapheme_floor(text, index);
    adjacent_boundary(text, index, true, |_| {}).unwrap_or(0)
}

/// Returns the extended grapheme boundary immediately following `index` (or `text.len()` at end).
pub fn next_grapheme_boundary(text: &str, index: usize) -> usize {
    let index = grapheme_floor(text, index);
    adjacent_boundary(text, index, false, |_| {}).unwrap_or(text.len())
}

/// Shortens `text` inserted at `range_start` inside `draft` to at most `budget` Unicode scalars
/// without splitting an extended grapheme cluster (supplying real left context from `draft`).
pub(super) fn limit_to_scalar_budget<'a>(
    draft: &dyn super::InputTextContext,
    range_start: usize,
    text: &'a str,
    budget: usize,
) -> &'a str {
    if text.is_empty() || budget == 0 {
        return "";
    }
    let end = text
        .char_indices()
        .nth(budget)
        .map_or(text.len(), |(byte, _)| byte);
    if end == 0 || end == text.len() {
        return &text[..end];
    }
    // Regional indicators and combining sequences can join text already in the draft.
    // Supply the real left context on demand without materializing a candidate draft.
    let mut cursor = GraphemeCursor::new(range_start + end, range_start + text.len(), true);
    let provide = |cursor: &mut GraphemeCursor, at: usize| {
        let chunk = draft.chunk_before(at);
        cursor.provide_context(chunk, at - chunk.len());
    };
    loop {
        match cursor.is_boundary(text, range_start) {
            Ok(true) => return &text[..end],
            Err(unicode_segmentation::GraphemeIncomplete::PreContext(at)) => {
                provide(&mut cursor, at)
            }
            _ => break,
        }
    }
    loop {
        match cursor.prev_boundary(text, range_start) {
            Ok(Some(at)) => return &text[..at - range_start],
            Err(unicode_segmentation::GraphemeIncomplete::PreContext(at)) => {
                provide(&mut cursor, at)
            }
            _ => return "",
        }
    }
}
// Start with a small window. GraphemeCursor asks for more context only for
// clusters crossing the window or context-sensitive rules such as RI parity.
pub(super) fn adjacent_boundary(
    text: &str,
    caret: usize,
    backwards: bool,
    mut visit: impl FnMut(usize),
) -> Option<usize> {
    let mut radius = 64usize;
    loop {
        let start = text.floor_char_boundary(caret.saturating_sub(radius));
        let end = text.ceil_char_boundary(caret.saturating_add(radius).min(text.len()));
        let chunk = &text[start..end];
        visit(chunk.len());
        let mut cursor = GraphemeCursor::new(caret, text.len(), true);
        let result = if backwards {
            cursor.prev_boundary(chunk, start)
        } else {
            cursor.next_boundary(chunk, start)
        };
        match result {
            Ok(next) => return next,
            Err(_) if start > 0 || end < text.len() => radius = radius.saturating_mul(2),
            Err(_) => return None,
        }
    }
}
fn step_text(text: &str, caret: usize, backwards: bool, word: bool) -> usize {
    let next = if word {
        let mut words = text.unicode_word_indices();
        if backwards {
            words.rfind(|(i, _)| *i < caret).map(|(i, _)| i)
        } else {
            words.map(|(i, w)| i + w.len()).find(|&i| i > caret)
        }
    } else {
        adjacent_boundary(text, caret, backwards, |_| {})
    };
    next.unwrap_or(if backwards { 0 } else { text.len() })
}

pub(super) const LINE_BREAKS: [char; 7] = [
    '\n', '\r', '\u{2028}', '\u{2029}', '\u{85}', '\u{b}', '\u{c}',
];

pub(super) fn single_line_text(edit: &TextEditState, text: &str) -> Option<EditBuffer> {
    if edit.config().is_some_and(|config| config.multiline) || !text.contains(LINE_BREAKS) {
        return None;
    }
    let mut normalized = EditBuffer::default();
    for part in text.split(LINE_BREAKS) {
        normalized.append(part);
    }
    Some(normalized)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{FocusMode, NodeStyle, PathId, WriteBinding};

    pub(in crate::text) fn editor(value: &str) -> (UiTree, NodeId) {
        let mut tree = UiTree::new();
        let id = tree.spawn(
            NodeKind::Text(value.into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        );
        tree.set_text_input(id, Some(TextEditConfig::default()));
        assert!(tree.set_focus_in(id, id));
        (tree, id)
    }

    #[test]
    fn selectable_labels_share_long_text_until_edit_or_secret_presentation() {
        use crate::semantics::SemanticsNode;

        let text = SmolStr::new("One retained allocation serves both selectable labels.");
        let mut tree = UiTree::new();
        let spawn = |tree: &mut UiTree| {
            tree.spawn(
                NodeKind::Text(text.clone()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
        };
        let first = spawn(&mut tree);
        let second = spawn(&mut tree);
        for id in [first, second] {
            tree.set_text_selectable(id, true);
            assert_eq!(tree.text_edit(id).unwrap().draft().as_ptr(), text.as_ptr());
        }

        tree.node_mut(first)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
            .unwrap();
        assert!(tree.text_edit(first).unwrap().draft().is_empty());
        tree.set_text_authoritative_str(first, &text).unwrap();
        assert_eq!(tree.text_edit(first).unwrap().draft(), text.as_str());
        assert_ne!(
            tree.text_edit(first).unwrap().draft().as_ptr(),
            text.as_ptr()
        );

        tree.set_text_input(second, Some(TextEditConfig::default()));
        assert!(tree.set_focus_in(second, second));
        assert!(tree.insert_text(second, second, "!", ChangeSource::Keyboard));
        let edit = tree.text_edit(second).unwrap();
        assert_ne!(edit.draft().as_ptr(), text.as_ptr());
        assert!(edit.draft().ends_with('!'));
        assert_eq!(
            edit.session.as_ref().unwrap().baseline.as_str(),
            text.as_str()
        );
    }

    #[test]
    fn rollback_replacement_and_unmount_erase_owned_secret_drafts() {
        use crate::semantics::SemanticsNode;
        use crate::text::buffer::tests::assert_erased;

        let baseline = "An initial private editor value";
        let (mut tree, id) = editor(baseline);
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
            ))
            .unwrap();
        assert!(tree.text_edit(id).unwrap().draft().is_empty());
        tree.set_text_authoritative_str(id, baseline).unwrap();
        assert!(tree.set_text_selection_utf16(id, [baseline.len(); 2]));
        assert!(tree.insert_text(id, id, " with uncommitted edits", ChangeSource::Keyboard));
        let address = tree.text_edit(id).unwrap().draft().as_ptr();
        assert_erased(address, || assert!(tree.cancel_text_editing(id)));
        assert_eq!(tree.text_edit(id).unwrap().draft(), baseline);

        let address = tree.text_edit(id).unwrap().draft().as_ptr();
        assert_erased(address, || tree.set_text_authoritative(id, "").unwrap());
        assert!(tree.text_edit(id).unwrap().draft().is_empty());

        tree.set_text_authoritative(id, baseline).unwrap();
        let address = tree.text_edit(id).unwrap().draft().as_ptr();
        assert_erased(address, || assert!(tree.remove_subtree(id)));
        assert!(tree.text_edit(id).is_none());
    }

    #[test]
    fn privacy_transition_erases_the_protected_copy_on_replacement() {
        use crate::semantics::SemanticsNode;
        use crate::text::buffer::tests::assert_erased;

        let source = SmolStr::new("A long text selection initially shares its source");
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(source.clone()), NodeStyle::default());
        tree.set_text_selectable(id, true);
        assert_eq!(
            tree.text_edit(id).unwrap().draft().as_ptr(),
            source.as_ptr()
        );
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
            ))
            .unwrap();
        assert!(tree.text_edit(id).unwrap().draft().is_empty());
        tree.set_text_authoritative_str(id, &source).unwrap();
        let owned = tree.text_edit(id).unwrap().draft().as_ptr();
        assert_ne!(owned, source.as_ptr());
        assert_erased(owned, || {
            tree.node_mut(id).unwrap().set_semantics(None).unwrap()
        });
        assert!(tree.text_edit(id).unwrap().draft().is_empty());
    }

    pub(in crate::text) fn bind(tree: &mut UiTree, id: NodeId, commit: CommitPolicy) {
        tree.set_write_bindings(
            id,
            &[(
                "value".into(),
                WriteBinding {
                    path: PathId(7),
                    commit,
                },
            )],
        );
    }

    #[test]
    fn failed_undo_preserves_the_document_and_action_queue() {
        let (mut tree, id) = editor("é");
        bind(&mut tree, id, CommitPolicy::Session);
        assert!(tree.paste_text(id, "😀", ChangeSource::Keyboard));
        let undo = KeyStroke::logical(
            KeyCode::Character("z".into()),
            tree.shortcut_platform().primary_modifiers(),
        );
        let edit = &mut tree.text_edits[id];
        edit.document.draft = "é😃".into();
        let revision = edit.doc_revision();
        let content = edit.content_revision();
        let selection = edit.visual_selection();
        let actions = tree.pending_actions().len();
        assert!(tree.edit_history_key(id, id, &undo));
        let edit = tree.text_edit(id).unwrap();
        assert_eq!(edit.draft(), "é😃");
        assert_eq!(edit.doc_revision(), revision);
        assert_eq!(edit.content_revision(), content);
        assert_eq!(edit.visual_selection(), selection);
        assert_eq!(tree.pending_actions().len(), actions);

        tree.text_edits[id].document.draft = "é😀".into();
        assert!(tree.edit_history_key(id, id, &undo));
        assert_eq!(tree.text_edit(id).unwrap().draft(), "é");
        assert_eq!(tree.pending_actions().len(), actions + 1);
    }

    #[test]
    fn masked_editor_never_mirrors_plaintext_into_node_kind_text() {
        use crate::semantics::SemanticsNode;

        let (mut tree, id) = editor("initial-secret-plaintext-123456");
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
            ))
            .unwrap();
        assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
        assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
        assert!(tree.text_edit(id).unwrap().draft().is_empty());
        let seed = "initial-secret-plaintext-123456";
        tree.set_text_authoritative_str(id, seed).unwrap();
        assert!(tree.set_text_selection_utf16(id, [seed.len(); 2]));
        assert_eq!(
            tree.shaping_text_content(id).map(|c| c.as_str()),
            Some("initial-secret-plaintext-123456")
        );

        assert!(tree.insert_text(id, id, "-typed", ChangeSource::Keyboard));
        assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
        assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
        assert_eq!(
            tree.text_edit(id).unwrap().draft(),
            "initial-secret-plaintext-123456-typed"
        );
        assert_eq!(
            tree.shaping_text_content(id).map(|c| c.as_str()),
            Some("initial-secret-plaintext-123456-typed")
        );

        tree.set_text_authoritative(id, "replaced-secret-value-987654321")
            .unwrap();
        assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
        assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
        assert_eq!(
            tree.text_edit(id).unwrap().draft(),
            "replaced-secret-value-987654321"
        );

        assert!(
            tree.set_secret_editor_text(id, "direct-zeroized-secret-00000000")
                .unwrap()
        );
        assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
        assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
        assert_eq!(
            tree.text_edit(id).unwrap().draft(),
            "direct-zeroized-secret-00000000"
        );
    }
}
