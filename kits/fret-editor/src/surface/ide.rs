//! IDE transactions and native overlay projections.
use super::*;
use crate::{
    DiagnosticSeverity, HistoryGroupKind, HoverCard, IdeKey, OverlaySnapshot, QuickFix,
    SignatureHelp,
};

pub(super) enum EditMapping<'a> {
    Ordinary,
    Parallel(&'a [Range<usize>], &'a [String]),
    Endings(Boundaries),
    History,
}

/// Keep individual ends before ChangeDesc coalesces adjacent replacements. Each entry
/// stores the cumulative shift immediately after that edit, including empty lines.
#[derive(Default)]
pub(super) struct Boundaries(Vec<(usize, isize)>);
impl Boundaries {
    fn push(&mut self, from: usize, to: usize, inserted: usize) {
        let delta = self.0.last().map_or(0, |v| v.1);
        self.0
            .push((to, delta + inserted as isize - (to - from) as isize));
    }
    fn map(&self, pos: usize) -> usize {
        let count = self.0.partition_point(|&(end, _)| end <= pos);
        if count == 0 {
            pos
        } else {
            pos.saturating_add_signed(self.0[count - 1].1)
        }
    }
    // History retains the canonical descriptor. Recover the individual terminators only
    // when every changed run is exactly a sequence of complete logical line endings.
    fn from_history(old: &Rope, new: &Rope, desc: &ChangeDesc) -> Option<Self> {
        if old.line_count() != new.line_count() {
            return None;
        }
        let mut result = Self::default();
        for change in desc.iter_changed_ranges() {
            let mut a = change.old_from;
            let mut b = change.new_from;
            if a == change.old_to || b == change.new_to {
                return None;
            }
            let mut line = old.byte_to_line(a);
            while a < change.old_to {
                let old_end = old.line_start_byte(line + 1)?;
                let new_end = new.line_start_byte(line + 1)?;
                if old_end - old.line_ending(line)?.len_bytes() != a
                    || new_end - new.line_ending(line)?.len_bytes() != b
                {
                    return None;
                }
                result.push(a, old_end, new_end - b);
                a = old_end;
                b = new_end;
                line += 1;
            }
            if a != change.old_to || b != change.new_to {
                return None;
            }
        }
        Some(result)
    }
}

impl EditorViewportSurface {
    /// Updates the saved history boundary after a successful host save.
    pub fn mark_saved(&mut self) {
        self.saved = self.rope().clone();
        self.dirty = false;
        self.document.break_history_group();
    }

    /// Borrows a status row without allocating or walking diagnostic lists.
    pub fn status_snapshot(&self) -> EditorStatusSnapshot<'_> {
        let rope = self.rope();
        let pos = rope
            .byte_to_line_col(self.selection().primary().head)
            .unwrap_or_default();
        let selected_chars = self
            .selection()
            .iter()
            .filter(|r| !r.is_collapsed())
            .map(|r| {
                rope.byte_to_char(r.to()).unwrap_or_default()
                    - rope.byte_to_char(r.from()).unwrap_or_default()
            })
            .sum();
        EditorStatusSnapshot {
            line: pos.line + 1,
            column: pos.col + 1,
            selection_count: self.selection().len(),
            selected_chars,
            error_count: self.diagnostic_counts.0,
            warning_count: self.diagnostic_counts.1,
            encoding: "UTF-8",
            eol: if rope.line_count() == 1 {
                self.preferred_eol
            } else {
                rope.line_ending(0).unwrap_or_default()
            },
            language_id: self.grammar.id(),
            indent_label: &self.indent_label,
            is_dirty: self.dirty,
        }
    }

    pub(super) fn refresh_diagnostics(&mut self) {
        self.diagnostic_counts = (0, 0);
        if self.overview_markers.is_empty() {
            for (_, _, dec) in self.diagnostics.iter() {
                if let Decoration::Mark(mark) = dec {
                    match mark.underline {
                        Some(UnderlineStyle::Wavy) => self.diagnostic_counts.0 += 1,
                        Some(UnderlineStyle::Dotted | UnderlineStyle::Dashed) => {
                            self.diagnostic_counts.1 += 1
                        }
                        _ => {}
                    }
                }
            }
        } else {
            for marker in &self.overview_markers {
                match marker.severity {
                    DiagnosticSeverity::Error => self.diagnostic_counts.0 += 1,
                    DiagnosticSeverity::Warning => self.diagnostic_counts.1 += 1,
                    _ => {}
                }
            }
        }
    }

    /// Runs a status action, returning false for an unavailable action or active composition.
    pub fn status_command(
        &mut self,
        command: EditorStatusCommand,
        time_ms: u64,
        cache: &mut TextLayoutCache,
    ) -> Result<bool, ChangeError> {
        if self.active_preedit().is_some() {
            return Ok(false);
        }
        let rope = self.rope();
        let byte = match command {
            EditorStatusCommand::SetLanguage(language) => {
                self.set_grammar(language.into_grammar());
                return Ok(true);
            }
            EditorStatusCommand::SetEol(eol) => return self.convert_eol(eol, time_ms),
            EditorStatusCommand::GotoLine(line) => {
                rope.line_start_byte(line.saturating_sub(1).min(rope.line_count() - 1))
            }
            EditorStatusCommand::JumpNextDiagnostic | EditorStatusCommand::JumpPrevDiagnostic => {
                let head = self.selection().primary().head;
                let forward = command == EditorStatusCommand::JumpNextDiagnostic;
                let marks = self
                    .diagnostics
                    .iter()
                    .map(|(start, _, _)| start)
                    .filter(|&start| start <= rope.len_bytes());
                let lines = self
                    .overview_markers
                    .iter()
                    .filter_map(|m| rope.line_start_byte(m.line));
                if self.diagnostics.is_empty() {
                    nearest(lines, head, forward)
                } else {
                    nearest(marks, head, forward)
                }
            }
        };
        let Some(byte) = byte else {
            return Ok(false);
        };
        self.primary_affinity = EditorAffinity::Downstream;
        self.unfold_and_select(byte, byte, cache);
        Ok(true)
    }

    fn convert_eol(&mut self, eol: LineEnding, time_ms: u64) -> Result<bool, ChangeError> {
        if eol == LineEnding::None {
            return Ok(false);
        }
        let rope = self.rope();
        let mut edits = Vec::new();
        for line in 0..rope.line_count() - 1 {
            let ending = rope.line_ending(line).unwrap_or_default();
            if ending != eol {
                let end = rope.line_start_byte(line + 1).unwrap_or(rope.len_bytes());
                edits.push(TextEdit::replace(
                    end - ending.len_bytes(),
                    end,
                    eol.as_str(),
                ));
            }
        }
        if !edits.is_empty() {
            let ranges: Vec<_> = edits.iter().map(|e| e.from..e.to).collect();
            if !self.allow_exact_insert(&ranges, eol.as_str()) {
                return Ok(false);
            }
            let mut boundaries = Boundaries::default();
            for edit in &edits {
                boundaries.push(edit.from, edit.to, edit.insert.len());
            }
            let next = SelectionSet::normalize_tagged_heap(
                self.selection()
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let a = boundaries.map(r.from());
                        let b = boundaries.map(r.to());
                        (
                            if r.is_reversed() {
                                SelectionRange::new(b, a)
                            } else {
                                SelectionRange::new(a, b)
                            },
                            i == self.selection().primary_index(),
                        )
                    })
                    .collect(),
            );
            let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
            let old = rope.clone();
            self.document
                .apply_change_set(&changes, next, time_ms, HistoryGroupKind::Isolated)?;
            self.sync_edit(&old, changes.desc(), EditMapping::Endings(boundaries));
        }
        self.preferred_eol = eol;
        Ok(true)
    }

    /// Projects a hover card over the actual token under the pointer.
    pub fn hover_snapshot<'a>(
        &mut self,
        pos: [f32; 2],
        card: &'a HoverCard,
        cache: &mut TextLayoutCache,
    ) -> Option<OverlaySnapshot<'a, HoverCard>> {
        let (token, anchor) = self.hovered_token_rect(pos, cache)?;
        Some(OverlaySnapshot {
            anchor,
            content: card,
            token: Some(token),
        })
    }
    /// Projects signature help at the live composition or document caret.
    pub fn signature_snapshot<'a>(
        &mut self,
        help: &'a SignatureHelp,
        cache: &mut TextLayoutCache,
    ) -> Option<OverlaySnapshot<'a, SignatureHelp>> {
        Some(OverlaySnapshot {
            anchor: self.primary_caret_rect(cache)?,
            content: help,
            token: None,
        })
    }
    /// Projects an action list at the caret.
    pub fn quick_fix_snapshot<'a>(
        &mut self,
        fixes: &'a [QuickFix],
        cache: &mut TextLayoutCache,
    ) -> Option<OverlaySnapshot<'a, [QuickFix]>> {
        Some(OverlaySnapshot {
            anchor: self.primary_caret_rect(cache)?,
            content: fixes,
            token: None,
        })
    }
    /// Borrows ranked results together with a fresh portal anchor.
    pub fn completion_snapshot(
        &mut self,
        cache: &mut TextLayoutCache,
    ) -> Option<OverlaySnapshot<'_, CompletionSession>> {
        self.completion.as_ref()?;
        Some(OverlaySnapshot {
            anchor: self.primary_caret_rect(cache)?,
            content: self.completion.as_ref()?,
            token: None,
        })
    }
    /// Installs a provider response. The query is the replacement prefix before each caret.
    pub fn start_completion(&mut self, session: CompletionSession) {
        self.completion = Some(session);
    }
    /// Current candidate list.
    pub fn completion(&self) -> Option<&CompletionSession> {
        self.completion.as_ref()
    }
    /// Whether Tab can visit another placeholder or the final exit.
    pub fn snippet_active(&self) -> bool {
        self.snippet.active()
    }

    /// Dispatches a semantic IDE key. False leaves the key to the host (including IME).
    pub fn handle_ide_key(
        &mut self,
        key: IdeKey,
        page_size: usize,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        if self.active_preedit().is_some() {
            return Ok(false);
        }
        if let Some(session) = &mut self.completion {
            if session.navigate(key, page_size) {
                return Ok(true);
            }
            if key == IdeKey::Escape {
                self.completion = None;
                return Ok(true);
            }
            if matches!(key, IdeKey::Tab | IdeKey::Enter) && session.selected().is_some() {
                return self.commit_completion(time_ms);
            }
        }
        match key {
            IdeKey::Tab if self.snippet.active() => {
                if let Some(selection) = self.snippet.advance() {
                    self.document.break_history_group();
                    self.document.set_selection(selection);
                    self.caret_blink_visible = true;
                }
                Ok(true)
            }
            IdeKey::Tab | IdeKey::CtrlRight if self.ghost_text().is_some() => {
                self.accept_ghost(key == IdeKey::CtrlRight, time_ms)
            }
            IdeKey::Escape if !self.ghost.is_empty() => {
                self.set_ghost_text("");
                Ok(true)
            }
            IdeKey::Escape if self.snippet.active() => {
                self.snippet = SnippetSession::default();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn commit_completion(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        let Some(session) = self.completion.as_ref() else {
            return Ok(false);
        };
        let Some(item) = session.selected() else {
            return Ok(false);
        };
        let mut ranges = Vec::new();
        let mut previous_end = 0;
        for r in self.selection().iter() {
            let mut range = r.range();
            if r.is_collapsed() {
                let Some(start) = r.head.checked_sub(session.query().len()) else {
                    return Ok(false);
                };
                if start < previous_end
                    || !self
                        .rope()
                        .slice(start..r.head)
                        .is_ok_and(|s| s.to_cow() == session.query())
                {
                    return Ok(false);
                }
                range.start = start;
            }
            previous_end = range.end;
            ranges.push(range);
        }
        let text = item.insertion();
        if !self.allow_exact_insert(&ranges, text) {
            return Ok(false);
        }
        let mut snippet = SnippetSession::default();
        let mut edits = Vec::new();
        let mut removed = 0;
        for (i, r) in ranges.iter().enumerate() {
            snippet.add(
                item,
                r.start - removed + i * text.len(),
                i == self.selection().primary_index(),
            );
            removed += r.len();
            edits.push(TextEdit::replace(r.start, r.end, text));
        }
        let changes = ChangeSet::from_edits(self.rope().len_bytes(), edits)?;
        let Some(selection) = snippet.advance() else {
            return Ok(false);
        };
        self.unfold_at_selections();
        self.apply_change_set(&changes, selection, time_ms, HistoryGroupKind::Isolated)?;
        self.completion = None;
        self.snippet = snippet;
        Ok(true)
    }

    // Stripping or rewriting a completion would invalidate the provider's byte ranges.
    fn allow_exact_insert(&self, ranges: &[Range<usize>], text: &str) -> bool {
        let proposed = vec![text.to_owned(); ranges.len()];
        match self.evaluate_hook_decision(
            BeforeInputKind::InsertReplacement,
            text,
            ranges,
            &proposed,
        ) {
            BeforeInputDecision::Reject => return false,
            BeforeInputDecision::Replace(_) => return false,
            _ => {}
        }
        self.enforce_policy_on_edits(ranges, proposed)
            .is_some_and(|v| v.iter().all(|s| s == text))
    }

    /// Replaces the inline preview. It follows the primary caret and pauses during IME.
    pub fn set_ghost_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.ghost == text {
            return;
        }
        self.inline_prefixes.retain(|p| !p.has_ghost());
        self.ghost = text;
        self.prepared_overflow.clear();
        for slot in &mut self.shaped_cache.slots {
            if matches!(slot.display_key, DisplayKey::Ghost(_)) {
                slot.occupied = false;
            }
        }
        self.shaped_cache.rebuild_index();
        self.recompute_max_content_width();
    }
    /// Visible inline suggestion, suppressed during composition or range selection.
    pub fn ghost_text(&self) -> Option<&str> {
        (!self.ghost.is_empty()
            && self.active_preedit().is_none()
            && self.selection().primary().is_collapsed())
        .then_some(&self.ghost)
    }
    fn accept_ghost(&mut self, word: bool, time_ms: u64) -> Result<bool, ChangeError> {
        let text = &self.ghost;
        let mut end = text.len();
        if word {
            let mut in_word = false;
            for (i, ch) in text.char_indices() {
                if is_word_char(ch) {
                    in_word = true;
                } else if in_word {
                    end = fret_core::text::grapheme_ceil(text, i);
                    break;
                }
            }
        }
        let at = self.selection().primary().head;
        if !self.allow_exact_insert(std::slice::from_ref(&(at..at)), &text[..end]) {
            return Ok(false);
        }
        let changes = ChangeSet::from_edits(
            self.rope().len_bytes(),
            [TextEdit::replace(at, at, &text[..end])],
        )?;
        let next = SelectionSet::normalize_tagged_heap(
            self.selection()
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let map = |byte| changes.desc().map_pos(byte, MapAssoc::After);
                    (
                        SelectionRange::new(map(r.anchor), map(r.head)),
                        i == self.selection().primary_index(),
                    )
                })
                .collect(),
        );
        let remaining = text[end..].to_owned();
        self.apply_change_set(&changes, next, time_ms, HistoryGroupKind::Isolated)?;
        self.set_ghost_text(remaining);
        Ok(true)
    }
    /// Installs inline pills, snapping to document graphemes and preserving equal-anchor order.
    pub fn set_inlay_hints(&mut self, mut hints: Vec<InlayHint>) {
        hints.retain(|h| !h.visual.label.is_empty() && !h.visual.label.contains(['\n', '\r']));
        for hint in &mut hints {
            hint.anchor =
                snap_grapheme_floor_rope(self.rope(), hint.anchor.min(self.rope().len_bytes()));
        }
        hints.sort_by_key(|h| h.anchor);
        if hints == self.hints {
            return;
        }
        // An index into the host list is cached on each shaped fragment. Keep unaffected
        // lines and rebase those indices if a provider inserted hints on earlier lines.
        for slot in &mut self.shaped_cache.slots {
            if !slot.occupied {
                continue;
            }
            let Some(start) = self.document.rope().line_start_byte(slot.line_index) else {
                continue;
            };
            let covered = |items: &[InlayHint]| {
                let first = items.partition_point(|h| h.anchor < start + slot.slice_start);
                let last = items.partition_point(|h| h.anchor <= start + slot.slice_end);
                first..last
            };
            let old = covered(&self.hints);
            let new = covered(&hints);
            if slot.slice_is_partial || self.hints[old.clone()] != hints[new.clone()] {
                slot.occupied = false;
            } else if old.start != new.start {
                for fragment in &mut slot.inline_boxes {
                    if let Some(i) = &mut fragment.hint {
                        *i = (*i - old.start) + new.start;
                    }
                }
            }
        }
        self.inline_prefixes.clear();
        self.hints = hints;
        self.shaped_cache.rebuild_index();
        self.prepared_overflow.clear();
        self.recompute_max_content_width();
    }
    /// Sorted hints after document mapping.
    pub fn inlay_hints(&self) -> &[InlayHint] {
        &self.hints
    }

    pub(super) fn sync_ide_after_edit(
        &mut self,
        old: &Rope,
        desc: &ChangeDesc,
        mapping: EditMapping,
    ) {
        self.inline_prefixes.clear();
        self.dirty = self.saved != *self.rope();
        self.completion = None;
        self.set_ghost_text("");
        let recovered;
        let endings = match &mapping {
            EditMapping::Endings(map) => Some(map),
            EditMapping::History => {
                recovered = Boundaries::from_history(old, self.rope(), desc);
                recovered.as_ref()
            }
            _ => None,
        };
        if let Some(map) = endings {
            self.snippet
                .map_boundaries(|p| map.map(p), self.document.selection());
            for hint in &mut self.hints {
                hint.anchor = map.map(hint.anchor);
            }
            // Overview markers already use logical lines, which are invariant here.
            let mut diagnostics = crate::RangeSetBuilder::with_capacity(self.diagnostics.len());
            for (from, to, value) in self.diagnostics.iter() {
                diagnostics.add(map.map(from), map.map(to), value.clone());
            }
            self.diagnostics = diagnostics.build();
            self.refresh_diagnostics();
            return;
        }
        self.diagnostics = self.diagnostics.map(desc);
        match mapping {
            EditMapping::History => self.snippet = SnippetSession::default(),
            EditMapping::Parallel(ranges, texts) if self.snippet.active() => {
                let mut boundaries = Boundaries::default();
                for (r, text) in ranges.iter().zip(texts) {
                    boundaries.push(r.start, r.end, text.len());
                }
                self.snippet
                    .map_boundaries(|p| boundaries.map(p), self.document.selection());
            }
            _ => self.snippet.map(desc),
        }
        let mut cursor = desc.map_cursor();
        for hint in &mut self.hints {
            hint.anchor = snap_grapheme_floor_rope(
                self.document.rope(),
                cursor.map_pos(hint.anchor, MapAssoc::After),
            );
        }
        let mut cursor = desc.map_cursor();
        for marker in &mut self.overview_markers {
            if let Some(start) = old.line_start_byte(marker.line) {
                marker.line = self
                    .document
                    .rope()
                    .byte_to_line(cursor.map_pos(start, MapAssoc::After));
            }
        }
        self.refresh_diagnostics();
    }
}

fn nearest(bytes: impl Iterator<Item = usize>, head: usize, forward: bool) -> Option<usize> {
    bytes.min_by_key(|&b| {
        if forward {
            (b <= head, b)
        } else {
            (b >= head, usize::MAX - b)
        }
    })
}
