//! IDE transactions and native overlay projections.
use super::*;
pub(super) enum Transition {
    Completion(SnippetSession),
    Ghost(String),
    Typing(String),
    Endings(LineEnding),
}
#[derive(Default, Clone, Copy)]
pub(super) struct Generations {
    pub completion_gen: u64,
    pub ghost_gen: u64,
    pub eol_gen: u64,
}
pub(super) struct Pending {
    pub write: Option<target::InputWrite>,
    pub mapping: EditMapping,
    pub generations: Generations,
    pub selection: SelectionSet,
    pub transition: Option<Transition>,
    pub attachment: fret_core::text::TextTargetStamp,
}
pub(super) struct IdeState {
    pub generations: Generations,
    pub(super) pending: std::collections::BTreeMap<ProposalId, Pending>,
    pub(super) transition: Option<Transition>,
    pub(super) completion: Option<CompletionSession>,
    pub(super) snippet: SnippetSession,
    pub(super) hints: Vec<InlayHint>,
    pub(super) ghost: String,
    pub(super) dirty: bool,
    pub(super) preferred_eol: LineEnding,
    pub(super) diagnostic_counts: (usize, usize),
    pub(super) diagnostics: RangeSet<Decoration>,
    pub(super) pending_ticks:
        std::collections::BTreeMap<(usize, BlockOwnerId, u64), Option<OverviewMarker>>,
    pub(super) incremental: std::collections::BTreeMap<BlockOwnerId, owner_marks::OwnerMarks>,
    pub(super) reset_owners: std::collections::BTreeSet<BlockOwnerId>,
    pub(super) owner_decorations: std::collections::BTreeMap<BlockOwnerId, RangeSet<Decoration>>,
    pub(super) overview_markers: Vec<OverviewMarker>,
    pub(super) git_diffs: Vec<GitDiffMarker>,
    pub(super) saved: Rope,
    pub(super) indent_label: String,
}
impl IdeState {
    // Provider data is immutable during owner updates. Query just the paragraph
    // window of each channel, preserving provider then owner paint precedence.
    pub(super) fn owned_marks(
        &self,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = (Option<BlockOwnerId>, usize, usize, &Decoration)> {
        std::iter::once((None, &self.diagnostics))
            .chain(
                self.owner_decorations
                    .iter()
                    .map(|(&owner, set)| (Some(owner), set)),
            )
            .flat_map(move |(owner, set)| {
                set.iter_between(from, to)
                    .map(move |(a, b, d)| (owner, a, b, d))
            })
            .chain(self.incremental.iter().flat_map(move |(&owner, marks)| {
                marks
                    .between(from, to)
                    .map(move |(a, b, d)| (Some(owner), a, b, d))
            }))
    }
    pub(super) fn marks(
        &self,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = (usize, usize, &Decoration)> {
        self.owned_marks(from, to).map(|(_, a, b, d)| (a, b, d))
    }
}
use crate::{
    DiagnosticSeverity, HistoryGroupKind, HoverCard, IdeKey, OverlaySnapshot, QuickFix,
    SignatureHelp,
};

pub(super) enum EditMapping {
    Ordinary,
    Parallel(Boundaries),
    Endings(Boundaries),
    History,
}

/// Keep individual ends before ChangeDesc coalesces adjacent replacements. Each entry
/// stores the cumulative shift immediately after that edit, including empty lines.
#[derive(Default)]
pub(super) struct Boundaries(Vec<(usize, usize, isize)>);
impl Boundaries {
    pub(super) fn push(&mut self, from: usize, to: usize, inserted: usize) {
        let delta = self.0.last().map_or(0, |v| v.2);
        self.0
            .push((from, to, delta + inserted as isize - (to - from) as isize));
    }
    fn map(&self, pos: usize) -> usize {
        let count = self.0.partition_point(|&(_, end, _)| end <= pos);
        if count == 0 {
            pos
        } else {
            pos.saturating_add_signed(self.0[count - 1].2)
        }
    }
    // History retains the canonical descriptor. Recover the individual terminators only
    // when every changed run is exactly a sequence of complete logical line endings.
    pub(super) fn from_history(old: &Rope, new: &Rope, desc: &ChangeDesc) -> Option<Self> {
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

impl EditorView {
    pub(super) fn apply_transition(&mut self, t: Transition, submitted: Generations) {
        let current = self.ide.generations;
        let completion = current.completion_gen == submitted.completion_gen;
        let ghost = current.ghost_gen == submitted.ghost_gen;
        match t {
            Transition::Completion(snippet) if completion => {
                self.ide.snippet = snippet;
                self.ide.completion = None;
                if ghost {
                    self.set_ghost_text("");
                }
            }
            Transition::Typing(text) => {
                if completion && let Some(session) = &mut self.ide.completion {
                    session.filter(&format!("{}{text}", session.query()));
                    self.ide.generations.completion_gen += 1;
                    session.batch_gen = self.ide.generations.completion_gen;
                }
                if !ghost {
                    return;
                }
                let rest = self
                    .ide
                    .ghost
                    .strip_prefix(&text)
                    .unwrap_or_default()
                    .to_owned();
                self.set_ghost_text(rest);
            }
            Transition::Ghost(rest) if ghost => self.set_ghost_text(rest),
            Transition::Endings(eol) if current.eol_gen == submitted.eol_gen => {
                self.ide.preferred_eol = eol
            }
            _ => {}
        }
        self.needs_layout = true;
    }
    /// Updates the saved history boundary after a successful host save.
    pub fn mark_saved(&mut self) {
        self.ide.saved = self.rope().clone();
        self.ide.dirty = false;
        self.isolate = true;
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
            error_count: self.ide.diagnostic_counts.0,
            warning_count: self.ide.diagnostic_counts.1,
            encoding: "UTF-8",
            eol: if rope.line_count() == 1 {
                self.ide.preferred_eol
            } else {
                rope.line_ending(0).unwrap_or_default()
            },
            language_id: self.grammar.id(),
            indent_label: &self.ide.indent_label,
            is_dirty: self.ide.dirty,
        }
    }

    pub(super) fn refresh_diagnostics(&mut self) {
        self.work.minimap.invalidate_diagnostics();
        self.ide.diagnostic_counts = (0, 0);
        if self.ide.overview_markers.is_empty() {
            for (_, _, dec) in self.ide.diagnostics.iter() {
                {
                    let mark = &dec.paint;
                    match mark.underline {
                        Some(UnderlineStyle::Wavy) => self.ide.diagnostic_counts.0 += 1,
                        Some(UnderlineStyle::Dotted | UnderlineStyle::Dashed) => {
                            self.ide.diagnostic_counts.1 += 1
                        }
                        _ => {}
                    }
                }
            }
        } else {
            for marker in &self.ide.overview_markers {
                match marker.severity {
                    DiagnosticSeverity::Error => self.ide.diagnostic_counts.0 += 1,
                    DiagnosticSeverity::Warning => self.ide.diagnostic_counts.1 += 1,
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
    ) -> Result<bool, TransactionError> {
        self.last_commit_result = None;
        if self.active_preedit().is_some() {
            return Ok(false);
        }
        let rope = self.rope();
        let byte = match command {
            EditorStatusCommand::SetLanguage(language) => {
                self.set_grammar(language.into_grammar());
                return Ok(true);
            }
            EditorStatusCommand::SetEol(eol) => {
                return self.edit_operation(|v| v.convert_eol(eol, time_ms));
            }
            EditorStatusCommand::GotoLine(line) => {
                rope.line_start_byte(line.saturating_sub(1).min(rope.line_count() - 1))
            }
            EditorStatusCommand::JumpNextDiagnostic | EditorStatusCommand::JumpPrevDiagnostic => {
                let head = self.selection().primary().head;
                let forward = command == EditorStatusCommand::JumpNextDiagnostic;
                let marks = self
                    .ide
                    .diagnostics
                    .iter()
                    .map(|(start, _, _)| start)
                    .filter(|&start| start <= rope.len_bytes());
                let lines = self
                    .ide
                    .overview_markers
                    .iter()
                    .filter_map(|m| rope.line_start_byte(m.line));
                if self.ide.diagnostics.is_empty() {
                    nearest(lines, head, forward)
                } else {
                    nearest(marks, head, forward)
                }
            }
        };
        let Some(byte) = byte else {
            return Ok(false);
        };
        self.unfold_and_select(byte, byte, cache);
        Ok(true)
    }

    fn convert_eol(&mut self, eol: LineEnding, time_ms: u64) -> Result<bool, TransactionError> {
        if eol == LineEnding::None {
            return Ok(false);
        }
        self.ide.generations.eol_gen += 1;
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
                return self.reject_edit();
            }
            let mut boundaries = Boundaries::default();
            for edit in &edits {
                boundaries.push(edit.from, edit.to, edit.insert.len());
            }
            let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
            let next = tagged_selection(
                &self.after(&changes)?,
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
            self.ide.transition = Some(Transition::Endings(eol));
            return self.submit(
                &changes,
                next,
                time_ms,
                HistoryGroupKind::Isolated,
                EditMapping::Endings(boundaries),
            );
        }
        self.ide.preferred_eol = eol;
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
        self.completion()?;
        Some(OverlaySnapshot {
            anchor: self.primary_caret_rect(cache)?,
            content: self.ide.completion.as_ref()?,
            token: None,
        })
    }
    /// Installs a provider response. The query is the replacement prefix before each caret.
    pub fn start_completion(&mut self, mut session: CompletionSession) {
        if let Some(binding) = &mut session.snapshot {
            if !binding.matches(self) {
                return;
            }
            binding.target = Some(self.input.session);
        }
        self.needs_layout = true;
        self.ide.generations.completion_gen += 1;
        session.batch_gen = self.ide.generations.completion_gen;
        self.ide.completion = Some(session);
    }
    pub(super) fn dismiss_expired_completion(&mut self) {
        if self.ide.completion.is_some() && self.completion().is_none() {
            // Expiry retires the popup. A host-approved snippet from this same
            // generation may still be waiting for the next store synchronization.
            self.ide.completion = None;
            self.frame.completion.bounds = None;
            self.needs_layout = true;
        }
    }
    /// Current candidate list.
    pub fn completion(&self) -> Option<&CompletionSession> {
        self.ide
            .completion
            .as_ref()
            .filter(|s| s.snapshot.as_ref().is_none_or(|b| b.matches(self)))
    }
    pub(crate) fn matches_live_completion(
        &self,
        id: fret_editor_core::StoreId,
        target: Option<fret_core::text::TextTargetStamp>,
    ) -> bool {
        !self.input.protected
            && target.is_none_or(|t| t == self.input.session)
            && self.store.try_borrow().is_ok_and(|s| {
                s.id() == id
                    && s.view(self.key).is_some_and(|v| {
                        v.document() == self.doc
                            && (self.pending_matches(self.revision, v)
                                || v.selection() == &self.selection)
                    })
                    && s.document(self.doc).is_some_and(|d| {
                        d.revision() == self.revision && d.rope().id() == self.rope.id()
                    })
            })
    }
    /// Whether Tab can visit another placeholder or the final exit.
    pub fn snippet_active(&self) -> bool {
        self.ide.snippet.active()
    }

    /// Alternatives for the current numbered placeholder.
    pub fn active_snippet_choices(&self) -> Option<&[String]> {
        self.ide.snippet.choices(&self.selection)
    }
    /// Replaces the entire current group, including previously typed text.
    pub fn select_snippet_choice(
        &mut self,
        choice_index: usize,
        time_ms: u64,
    ) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            if view.active_preedit().is_some() {
                return Ok(false);
            }
            let Some(text) = view
                .active_snippet_choices()
                .and_then(|c| c.get(choice_index))
                .cloned()
            else {
                return Ok(false);
            };
            let ranges: Vec<_> = view.ide.snippet.ranges().collect();
            if !view.allow_exact_insert(&ranges, &text) {
                return view.reject_edit();
            }
            view.replace_many(
                &ranges,
                &vec![text; ranges.len()],
                time_ms,
                HistoryGroupKind::Isolated,
            )
        })
    }
    /// Dispatches a semantic IDE key. False leaves the key to the host (including IME).
    pub fn handle_ide_key(
        &mut self,
        key: IdeKey,
        page_size: usize,
        time_ms: u64,
    ) -> Result<bool, TransactionError> {
        self.last_commit_result = None;
        if self.active_preedit().is_some() {
            return Ok(false);
        }
        self.dismiss_expired_completion();
        if let Some(session) = &mut self.ide.completion {
            self.needs_layout = true;
            if session.navigate(key, page_size) {
                self.ide.generations.completion_gen += 1;
                return Ok(true);
            }
            if key == IdeKey::Escape {
                self.ide.generations.completion_gen += 1;
                self.ide.completion = None;
                return Ok(true);
            }
            if matches!(key, IdeKey::Tab | IdeKey::Enter) && session.selected().is_some() {
                return self.commit_completion(time_ms);
            }
        }
        match key {
            IdeKey::Tab | IdeKey::BackTab if self.ide.snippet.active() => {
                let next = if key == IdeKey::Tab {
                    self.ide.snippet.advance(&self.rope)
                } else {
                    self.ide.snippet.retreat(&self.rope)
                };
                if let Some(selection) = next {
                    self.isolate = true;
                    self.set_selection(selection);
                    self.blink.caret_blink_visible = true;
                }
                Ok(true)
            }
            IdeKey::Tab | IdeKey::CtrlRight if self.ghost_text().is_some() => {
                self.edit_operation(|v| v.accept_ghost(key == IdeKey::CtrlRight, time_ms))
            }
            IdeKey::Escape if !self.ide.ghost.is_empty() => {
                self.set_ghost_text("");
                Ok(true)
            }
            IdeKey::Escape if self.ide.snippet.active() => {
                self.ide.snippet = SnippetSession::default();
                self.input.selection_gen += 1;
                self.needs_layout = true;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub(super) fn commit_completion(&mut self, time_ms: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            if view.active_preedit().is_some() {
                return Ok(false);
            }
            let Some(session) = view.ide.completion.as_ref() else {
                return Ok(false);
            };
            let Some(item) = session.selected() else {
                return Ok(false);
            };
            let structured = item.edit_range.is_some()
                || item.replace_range.is_some()
                || !item.additional_edits.is_empty();
            if structured && (session.snapshot.is_none() || view.selection.len() != 1)
                || session.snapshot.as_ref().is_some_and(|b| !b.matches(view))
            {
                return view.reject_edit();
            }
            let expanded = if let Some(raw) = &item.snippet_template {
                let Some(expanded) = CompletionItem::try_snippet(raw) else {
                    return view.reject_edit();
                };
                Some(expanded)
            } else {
                None
            };
            let insertion = expanded.as_ref().unwrap_or(item);
            let Some(instances) = insertion.instance_count(view.selection.len()) else {
                return view.reject_edit();
            };
            let text = insertion.insertion();
            let mut plan = Vec::new();
            if let Some(replace) = &item.replace_range
                && item.edit_range.as_ref().is_none_or(|insert| {
                    insert.start != replace.start
                        || insert.end > replace.end
                        || replace.end > view.rope().len_bytes()
                        || view.rope().snap_grapheme_floor(replace.end) != replace.end
                })
            {
                return view.reject_edit();
            }
            for (i, r) in view.selection().iter().enumerate() {
                let mut range = r.range();
                if let Some(insert) = &item.edit_range {
                    if !(insert.start..=insert.end).contains(&r.head) {
                        return view.reject_edit();
                    }
                    range = match session.mode {
                        CompletionInsertMode::Insert => insert.clone(),
                        CompletionInsertMode::Replace => {
                            item.replace_range.as_ref().unwrap_or(insert).clone()
                        }
                    };
                } else if r.is_collapsed() {
                    let Some(start) = r.head.checked_sub(session.query().len()) else {
                        return Ok(false);
                    };
                    if !view
                        .rope()
                        .slice(start..r.head)
                        .is_ok_and(|s| s.to_cow() == session.query())
                    {
                        return Ok(false);
                    }
                    range.start = start;
                }
                plan.push((range, text, Some(i)));
            }
            plan.extend(
                item.additional_edits
                    .iter()
                    .map(|(r, t)| (r.clone(), t.as_str(), None)),
            );
            plan.sort_unstable_by_key(|(r, _, _)| r.start);
            let bytes = plan
                .iter()
                .try_fold(0usize, |n, (_, t, _)| n.checked_add(t.len()));
            if !view.within_expanded_byte_budget(bytes)
                || plan
                    .windows(2)
                    .any(|p| p[0].0.end > p[1].0.start || p[0].0.start == p[1].0.start)
                || plan.iter().any(|(r, _, _)| {
                    r.start > r.end
                        || r.end > view.rope().len_bytes()
                        || [r.start, r.end]
                            .iter()
                            .any(|&b| view.rope().snap_grapheme_floor(b) != b)
                })
            {
                return view.reject_edit();
            }
            let ranges: Vec<_> = plan.iter().map(|(r, _, _)| r.clone()).collect();
            let proposed = plan.iter().map(|(_, t, _)| t.to_string()).collect();
            let mut snippet = SnippetSession::with_capacity(instances);
            let mut edits = Vec::with_capacity(plan.len());
            let (mut removed, mut inserted) = (0, 0);
            for (r, replacement, cursor) in plan {
                if let Some(i) = cursor {
                    snippet.add(
                        insertion,
                        r.start - removed + inserted,
                        i == view.selection().primary_index(),
                    );
                }
                removed += r.len();
                inserted += replacement.len();
                edits.push(TextEdit::replace(r.start, r.end, replacement));
            }
            let changes = ChangeSet::from_edits(view.rope().len_bytes(), edits)?;
            // The hook may also retire the provider while inspecting the proposed payload.
            if !view.allow_exact_batch(&ranges, changes.inserted_text(), proposed)
                || session
                    .snapshot
                    .as_ref()
                    .is_some_and(|binding| !binding.matches(view))
            {
                return view.reject_edit();
            }
            let candidate = view.after(&changes)?;
            if !snippet.valid_on(&candidate) {
                return view.reject_edit();
            }
            let Some(selection) = snippet.advance(&candidate) else {
                return Ok(false);
            };

            if changes.is_empty()
                && view
                    .document()
                    .is_some_and(|doc| doc.settlement_mode() == SettlementMode::Standalone)
            {
                view.ide.snippet = snippet;
                view.ide.completion = None;
                view.set_selection(selection);
                return Ok(true);
            }
            view.flush_selection()?;
            view.ide.transition = Some(Transition::Completion(snippet));
            let outcome = view.dispatch_edit(
                Transaction::new(changes, EditOrigin::UserInput, time_ms)
                    .with_selection(selection)
                    .with_history(HistoryPolicy::RecordSeparate),
                EditMapping::Ordinary,
            )?;
            Ok(!matches!(
                outcome,
                TransactionOutcome::Rejected | TransactionOutcome::Superseded
            ))
        })
    }

    // Stripping or rewriting a completion would invalidate the provider's byte ranges.
    fn allow_exact_insert(&self, ranges: &[Range<usize>], text: &str) -> bool {
        if !self.within_expanded_byte_budget(text.len().checked_mul(ranges.len())) {
            return false;
        }
        self.allow_exact_batch(ranges, text, vec![text.to_owned(); ranges.len()])
    }
    pub(super) fn allow_exact_batch(
        &self,
        ranges: &[Range<usize>],
        text: &str,
        proposed: Vec<String>,
    ) -> bool {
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
        self.enforce_policy_on_edits(BeforeInputKind::InsertReplacement, ranges, proposed.clone())
            .is_some_and(|v| v == proposed)
    }

    /// Replaces the inline preview. It follows the primary caret and pauses during IME.
    pub fn set_ghost_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.ide.ghost == text {
            return;
        }
        self.ide.generations.ghost_gen += 1;
        self.ide.ghost = text;
        self.sync_ghost_anchor(true);
        self.needs_layout = true;
    }
    pub(super) fn visible_ghost_anchor(&self) -> Option<usize> {
        self.ghost_text().map(|_| self.selection.primary().head)
    }
    pub(super) fn sync_ghost_anchor(&mut self, text_changed: bool) {
        let next = self.visible_ghost_anchor();
        let old = std::mem::replace(&mut self.work.ghost_anchor, next);
        if old != next || text_changed {
            for byte in [old, next.filter(|_| next != old)].into_iter().flatten() {
                let line = self.rope.byte_to_line(byte.min(self.rope.len_bytes()));
                self.work.invalidate_lines(line..=line);
            }
        }
    }
    /// Visible inline suggestion, suppressed during composition or range selection.
    pub fn ghost_text(&self) -> Option<&str> {
        (!self.ide.ghost.is_empty()
            && self.input.ime_preedit.is_none()
            && self.selection().primary().is_collapsed())
        .then_some(&self.ide.ghost)
    }
    fn accept_ghost(&mut self, word: bool, time_ms: u64) -> Result<bool, TransactionError> {
        let text = &self.ide.ghost;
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
            return self.reject_edit();
        }
        let changes = ChangeSet::from_edits(
            self.rope().len_bytes(),
            [TextEdit::replace(at, at, &text[..end])],
        )?;
        let next = tagged_selection(
            &self.after(&changes)?,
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
        self.ide.transition = Some(Transition::Ghost(text[end..].to_owned()));
        self.submit(
            &changes,
            next,
            time_ms,
            HistoryGroupKind::Isolated,
            EditMapping::Ordinary,
        )
    }
    /// Installs inline pills, snapping to document graphemes and preserving equal-anchor order.
    pub fn set_inlay_hints(&mut self, mut hints: Vec<InlayHint>) {
        hints.retain(|h| !h.visual.label.is_empty() && !h.visual.label.contains(['\n', '\r']));
        for hint in &mut hints {
            hint.anchor = self
                .rope()
                .snap_grapheme_floor(hint.anchor.min(self.rope().len_bytes()));
        }
        hints.sort_by_key(|h| h.anchor);
        if hints == self.ide.hints {
            return;
        }
        self.work.invalidate_chunks();
        self.ide.hints = hints;
        self.needs_layout = true;
    }
    /// View-local diagnostic spans at the synchronized revision.
    pub fn diagnostics(&self) -> &RangeSet<Decoration> {
        &self.ide.diagnostics
    }
    /// View-local diagnostic summary after document mapping.
    pub fn overview_markers(&self) -> &[OverviewMarker] {
        &self.ide.overview_markers
    }
    /// Sorted hints after document mapping.
    pub fn inlay_hints(&self) -> &[InlayHint] {
        &self.ide.hints
    }

    pub(super) fn sync_ide_after_edit(
        &mut self,
        old: &Rope,
        desc: &ChangeDesc,
        mapping: EditMapping,
    ) -> std::collections::BTreeSet<usize> {
        let endings = matches!(mapping, EditMapping::Endings(_));
        let retired = self.remap_incremental_marks(old, desc, endings);
        self.ide.dirty = self.ide.saved != *self.rope();
        if let EditMapping::Endings(map) = &mapping {
            self.ide
                .snippet
                .map_boundaries(|p| map.map(p), &self.selection);
            self.ide.snippet.revalidate(&self.rope, &self.selection);
            for hint in &mut self.ide.hints {
                hint.anchor = map.map(hint.anchor);
            }
            // Overview markers already use logical lines, which are invariant here.
            let mut diagnostics = crate::RangeSetBuilder::with_capacity(self.ide.diagnostics.len());
            for (from, to, value) in self.ide.diagnostics.iter() {
                diagnostics.add(map.map(from), map.map(to), value.clone());
            }
            self.ide.diagnostics = diagnostics.build();
            self.refresh_diagnostics();
            return retired;
        }
        self.ide.diagnostics = self.ide.diagnostics.map(desc);
        match mapping {
            EditMapping::History => self.ide.snippet = SnippetSession::default(),
            EditMapping::Parallel(boundaries) => {
                self.ide
                    .snippet
                    .map_parallel(&boundaries.0, &self.selection);
            }
            _ => self.ide.snippet.map(desc),
        }
        self.ide.snippet.revalidate(&self.rope, &self.selection);
        let mut cursor = desc.map_cursor();
        for hint in &mut self.ide.hints {
            hint.anchor = self
                .rope
                .snap_grapheme_floor(cursor.map_pos(hint.anchor, MapAssoc::After));
        }
        let mut cursor = desc.map_cursor();
        for marker in &mut self.ide.overview_markers {
            if let Some(start) = old.line_start_byte(marker.line) {
                marker.line = self
                    .rope
                    .byte_to_line(cursor.map_pos(start, MapAssoc::After));
            }
        }
        self.refresh_diagnostics();
        retired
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
