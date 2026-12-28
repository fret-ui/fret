//! Single transaction boundary for host, gesture, command and IME edits.
use super::*;
use ide::EditMapping;
// If the log rolled over, recover the unchanged prefix and suffix from the two
// persistent snapshots. The ambiguous middle is a replacement, never a guess
// about which deleted spans might have survived.
fn recover_mapping(old: &Rope, new: &Rope) -> ChangeDesc {
    let common = old.len_bytes().min(new.len_bytes());
    let mut start = old
        .chunks()
        .flat_map(str::bytes)
        .zip(new.chunks().flat_map(str::bytes))
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_valid_cursor_boundary(start) || !new.is_valid_cursor_boundary(start) {
        start -= 1;
    }
    let mut suffix = 0;
    while suffix < common - start
        && old.byte_at(old.len_bytes() - 1 - suffix) == new.byte_at(new.len_bytes() - 1 - suffix)
    {
        suffix += 1;
    }
    while !old.is_valid_cursor_boundary(old.len_bytes() - suffix)
        || !new.is_valid_cursor_boundary(new.len_bytes() - suffix)
    {
        suffix -= 1;
    }
    ChangeDesc::from_edits(
        old.len_bytes(),
        [ChangeSpec::replace(
            start,
            old.len_bytes() - suffix,
            new.len_bytes() - start - suffix,
        )],
    )
    .expect("bounded snapshot difference")
}
impl EditorView {
    fn detach(&mut self) {
        if self.detached {
            return;
        }
        self.detached = true;
        self.input.session.session_gen = self.input.session.session_gen.wrapping_add(1);
        self.input.pending = None;
        self.input.ime_preedit = None;
        self.input.ime_saved_folds = None;
        self.input.clauses.clear();
        self.input.linked.clear();
        self.pending_selection = false;
        self.blink.focused = false;
        self.background = Default::default();
        self.work = Default::default();
        self.frame = Default::default();
        self.frame.protected = true;
        self.viewport.invalidate();
        self.needs_layout = false;
    }
    fn require_attachment(&mut self) -> Result<(), TransactionError> {
        if self.is_attached() {
            return Ok(());
        }
        if self.store.try_borrow().is_ok() {
            self.detach();
        }
        Err(TransactionError::InvalidHandle)
    }
    fn map_revision(
        &mut self,
        rope: Rope,
        revision: u64,
        desc: &ChangeDesc,
        mapping: EditMapping<'_>,
    ) {
        let old = std::mem::replace(&mut self.rope, rope);
        self.revision = revision;
        self.pending_selection = false;
        if let Some(folds) = self.input.ime_saved_folds.take() {
            *self.viewport.folds_mut() = folds;
        }
        self.work.remap_spacers(&old, &self.rope, desc);
        self.scroll_y += self
            .viewport
            .apply_change_desc(&old, &self.rope, desc, revision);
        self.work.invalidate_chunks();
        self.max_content_width = 0.;
        self.needs_layout = true;
        self.sync_ide_after_edit(&old, desc, mapping);
        self.remap_language(&old, desc);
    }
    pub(super) fn synchronize(&mut self) {
        let shared = Rc::clone(&self.store);
        let Ok(store) = shared.try_borrow() else {
            return;
        };
        let (Some(view), Some(d)) = (store.view(self.key), store.document(self.doc)) else {
            self.detach();
            return;
        };
        let changed = self.revision != d.revision();
        if changed {
            self.pending_selection = false;
        }
        if !self.pending_selection && self.selection != *view.selection() {
            self.selection.clone_from(view.selection());
            self.input.selection_gen += 1;
            self.needs_layout = true;
        }
        if changed {
            let rebase = d.revision_log().rebase_since(self.revision);
            let evicted = matches!(rebase, RebaseResult::Evicted { .. });
            let desc = match rebase {
                RebaseResult::Composed(desc) => desc,
                _ => recover_mapping(&self.rope, d.rope()),
            };
            self.map_revision(d.rope().clone(), d.revision(), &desc, EditMapping::Ordinary);
            if evicted {
                self.schedule_background_work();
            }
        }
        let composition = view.composition();
        let import = changed || !self.matches_composition(composition);
        let clauses = if import
            && composition.is_some_and(|c| {
                self.input.generation == Some(c.generation())
                    && self
                        .input
                        .ime_preedit
                        .as_ref()
                        .is_some_and(|pre| pre.text == c.text())
            }) {
            std::mem::take(&mut self.input.clauses)
        } else {
            Vec::new()
        };
        if import && self.input.ime_preedit.is_some() {
            self.restore_preedit();
        }
        if self.input.ime_preedit.is_none()
            && !self
                .viewport
                .folds()
                .all_collapsed_ranges_including_nested()
                .eq(view.folds().all_collapsed_ranges_including_nested())
        {
            *self.viewport.folds_mut() = view.folds().clone();
            self.needs_layout = true;
        }
        if import && let Some(c) = composition {
            let r = c
                .replacement()
                .map_or_else(|| self.selection.primary().range(), |r| r.start.0..r.end.0);
            let cursor = c
                .relative_selection()
                .map_or(c.text().len()..c.text().len(), |r| r.start.0..r.end.0);
            let mut pre = ActivePreedit::new(r.start, c.text(), cursor).with_replace_range(r);
            pre.reversed = c.reversed();
            self.install_preedit(pre, c.generation(), c.linked().to_vec());
            self.input.clauses = clauses;
        }
        drop(store);
        if self.background.revision != self.revision {
            self.reset_language();
        }
    }
    pub(super) fn matches_composition(&self, c: Option<&ActiveComposition>) -> bool {
        let (Some(pre), Some(c)) = (&self.input.ime_preedit, c) else {
            return self.input.ime_preedit.is_none() && c.is_none();
        };
        let range = c
            .replacement()
            .map_or_else(|| self.selection.primary().range(), |r| r.start.0..r.end.0);
        self.input.generation == Some(c.generation())
            && range == pre.replace_range()
            && self.input.linked == c.linked()
            && pre.text == c.text()
            && pre.reversed == c.reversed()
            && c.relative_selection()
                .is_none_or(|r| (r.start.0..r.end.0) == pre.cursor_utf8)
    }
    pub(super) fn flush_selection(&mut self) -> Result<(), TransactionError> {
        self.require_attachment()?;
        if self.pending_selection {
            self.store
                .borrow_mut()
                .set_selection_ref(self.key, &self.selection)?;
            self.pending_selection = false;
        }
        Ok(())
    }
    /// Replace cursors and retire any current composition.
    pub fn set_selection(&mut self, s: SelectionSet) {
        self.cancel_preedit();
        self.selection = s.normalize(&self.rope);
        self.selection_changed();
    }
    pub(super) fn selection_changed(&mut self) {
        self.input.selection_gen += 1;
        self.needs_layout = true;
        self.pending_selection = true;
        let _ = self.flush_selection();
    }
    pub(super) fn finish(
        &mut self,
        outcome: TransactionOutcome,
        mapping: EditMapping<'_>,
    ) -> Result<bool, TransactionError> {
        let (delta, error) = match outcome {
            TransactionOutcome::Committed(delta) => (delta, None),
            TransactionOutcome::CommittedWithFollowUpError { delta, error, .. } => {
                (delta, Some(error))
            }
            TransactionOutcome::Proposed(_) => return Ok(true),
            TransactionOutcome::Unchanged => {
                self.synchronize();
                return Ok(false);
            }
        };
        let shared = self.store.clone();
        let store = shared.borrow();
        let doc = store
            .document(self.doc)
            .ok_or(TransactionError::InvalidHandle)?;
        if doc.revision() == delta.revision() {
            self.selection = store
                .view(self.key)
                .ok_or(TransactionError::InvalidHandle)?
                .selection()
                .clone();
            self.input.selection_gen += 1;
            self.map_revision(
                doc.rope().clone(),
                doc.revision(),
                delta.transaction().changes().desc(),
                mapping,
            );
        }
        drop(store);
        self.synchronize();
        self.clamp_scroll_to_extents();
        if let Some(e) = error {
            return Err(e);
        }
        Ok(true)
    }
    /// Submit one atomic kernel transaction with a post-edit selection.
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        group: HistoryGroupKind,
    ) -> Result<bool, TransactionError> {
        if !changes.is_empty() {
            if changes.inserted_text().len() > self.config.max_paste_expanded_bytes {
                return Ok(false);
            }
            let ranges: Vec<_> = changes.edits().map(|e| e.from..e.to).collect();
            let proposed: Vec<_> = changes.edits().map(|e| e.insert.to_owned()).collect();
            if !self.allow_exact_batch(&ranges, changes.inserted_text(), proposed) {
                return Ok(false);
            }
        }
        self.submit(changes, selection, time_ms, group, EditMapping::Ordinary)
    }
    pub(super) fn submit(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        group: HistoryGroupKind,
        mapping: EditMapping<'_>,
    ) -> Result<bool, TransactionError> {
        self.cancel_preedit();
        self.flush_selection()?;
        if changes.is_empty() {
            let changed = self.selection != selection;
            self.set_selection(selection);
            return Ok(changed);
        }
        let group = if std::mem::take(&mut self.isolate) {
            HistoryGroupKind::Isolated
        } else {
            group
        };
        let tx = Transaction::new(changes.clone(), EditOrigin::UserInput, time_ms)
            .with_selection(selection)
            .at_revision(self.revision)
            .with_history(HistoryPolicy::Record(group));
        let outcome = self
            .store
            .borrow_mut()
            .dispatch_transaction(self.doc, Some(self.key), tx)?;
        self.finish(outcome, mapping)
    }
    /// Runs a platform-neutral kernel command.
    pub fn execute_command(
        &mut self,
        command: CommandId,
        time_ms: u64,
    ) -> Result<bool, TransactionError> {
        self.synchronize();
        self.require_attachment()?;
        let plan = plan_command_edit(
            &self.rope,
            &self.selection,
            command,
            self.config.max_paste_expanded_bytes,
        );
        match plan {
            Err(ChangeError::ExpansionLimit) => return Ok(false),
            Err(e) => return Err(e.into()),
            Ok(Some(edit)) => {
                use CommandId::*;
                let (kind, group) = match command {
                    DeleteBackward => (
                        BeforeInputKind::DeleteContentBackward,
                        HistoryGroupKind::DeleteBackward,
                    ),
                    DeleteForward => (
                        BeforeInputKind::DeleteContentForward,
                        HistoryGroupKind::DeleteForward,
                    ),
                    DeleteWordBackward | Outdent => (
                        BeforeInputKind::DeleteContentBackward,
                        HistoryGroupKind::Isolated,
                    ),
                    DeleteLine | DeleteWordForward => (
                        BeforeInputKind::DeleteContentForward,
                        HistoryGroupKind::Isolated,
                    ),
                    InsertNewline => (BeforeInputKind::InsertLineBreak, HistoryGroupKind::Isolated),
                    _ => (BeforeInputKind::InsertText, HistoryGroupKind::Isolated),
                };
                return self.planned(edit, kind, group, time_ms);
            }
            Ok(None) => (),
        }
        self.cancel_preedit();
        self.flush_selection()?;
        let previous_generation = self.input.selection_gen;
        let outcome = self
            .store
            .borrow_mut()
            .execute_command(self.key, command, time_ms)?;
        Ok(self.finish(outcome, EditMapping::History)?
            || self.input.selection_gen != previous_generation)
    }
    /// Undo the latest history group.
    pub fn undo(&mut self) -> Result<bool, TransactionError> {
        self.execute_command(CommandId::Undo, 0)
    }
    /// Replay the next history group.
    pub fn redo(&mut self) -> Result<bool, TransactionError> {
        self.execute_command(CommandId::Redo, 0)
    }
    fn planned(
        &mut self,
        edit: MultiCursorEdit,
        kind: BeforeInputKind,
        group: HistoryGroupKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        self.require_attachment()?;
        let (changes, selection) = edit.into_parts();
        if changes.inserted_text().len() > self.config.max_paste_expanded_bytes {
            return Ok(false);
        }
        if changes.is_empty() {
            return self.apply_change_set(&changes, selection, time, group);
        }
        let ranges: Vec<_> = changes.edits().map(|e| e.from..e.to).collect();
        let mut texts: Vec<_> = changes.edits().map(|e| e.insert.to_owned()).collect();
        let mut rewritten = false;
        match self.evaluate_hook_decision(kind, changes.inserted_text(), &ranges, &texts) {
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(s) => {
                if !self.within_expanded_byte_budget(s.as_str().len().checked_mul(texts.len())) {
                    return Ok(false);
                }
                texts.fill(s.as_str().to_owned());
                rewritten = true
            }
            _ => {}
        }
        let Some(final_texts) = self.enforce_policy_on_edits(kind, &ranges, texts) else {
            return Ok(false);
        };
        if rewritten
            || !changes
                .edits()
                .map(|e| e.insert)
                .eq(final_texts.iter().map(String::as_str))
        {
            return self.replace_many(&ranges, &final_texts, time, group);
        }
        self.submit(
            &changes,
            selection,
            time,
            group,
            EditMapping::Parallel(&ranges, &final_texts),
        )
    }
    /// Delete previous graphemes.
    pub fn backspace(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.planned(
            self.selection.build_backspace(&self.rope)?,
            BeforeInputKind::DeleteContentBackward,
            HistoryGroupKind::DeleteBackward,
            time,
        )
    }
    /// Delete an adjacent empty pair as one step.
    pub fn smart_backspace(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.planned(
            plan_smart_backspace(&self.rope, &self.selection)?,
            BeforeInputKind::DeleteContentBackward,
            HistoryGroupKind::DeleteBackward,
            time,
        )
    }
    /// Delete the next graphemes.
    pub fn delete_forward(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.planned(
            self.selection.build_delete_forward(&self.rope)?,
            BeforeInputKind::DeleteContentForward,
            HistoryGroupKind::DeleteForward,
            time,
        )
    }
    fn generated(
        &mut self,
        plan: Result<MultiCursorEdit, ChangeError>,
        kind: BeforeInputKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        match plan {
            Err(ChangeError::ExpansionLimit) => Ok(false),
            Err(error) => Err(error.into()),
            Ok(edit) => self.planned(edit, kind, HistoryGroupKind::Isolated, time),
        }
    }
    /// Insert a language-aware pair or step past a closer.
    pub fn insert_pair_or_skip(&mut self, ch: char, time: u64) -> Result<bool, TransactionError> {
        self.generated(
            plan_insert_pair_or_skip_bounded(
                &self.rope,
                &self.selection,
                ch,
                self.config.max_paste_expanded_bytes,
            ),
            BeforeInputKind::InsertText,
            time,
        )
    }
    /// Preserve line endings and indent the new line.
    pub fn smart_newline(&mut self, unit: &str, time: u64) -> Result<bool, TransactionError> {
        if self.rope.line_count() == 1 && self.ide.preferred_eol != LineEnding::Lf {
            return self.insert_text(
                self.ide.preferred_eol.as_str(),
                BeforeInputKind::InsertLineBreak,
                time,
            );
        }
        self.generated(
            plan_smart_newline_bounded(
                &self.rope,
                &self.selection,
                unit,
                self.config.max_paste_expanded_bytes,
            ),
            BeforeInputKind::InsertLineBreak,
            time,
        )
    }
    /// Toggle the provider's line comment prefix.
    pub fn toggle_line_comment(&mut self, time: u64) -> Result<bool, TransactionError> {
        let Some(prefix) = self.grammar.line_comment() else {
            return Ok(false);
        };
        self.generated(
            plan_toggle_line_comment_bounded(
                &self.rope,
                &self.selection,
                prefix,
                self.config.max_paste_expanded_bytes,
            ),
            BeforeInputKind::InsertReplacement,
            time,
        )
    }
    /// Insert at every cursor with batch policy validation and a checked expansion budget.
    pub fn insert_text(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        if kind == BeforeInputKind::InsertFromComposition {
            return self.ime_commit(text, time);
        }
        if kind == BeforeInputKind::InsertPaste {
            return self.paste(text, time);
        }
        self.require_attachment()?;
        if !self.within_expanded_byte_budget(text.len().checked_mul(self.selection.len())) {
            return Ok(false);
        }
        let group = if kind == BeforeInputKind::InsertText
            && !text.contains(['\r', '\n'])
            && text.chars().count() == 1
        {
            HistoryGroupKind::Typing
        } else {
            HistoryGroupKind::Isolated
        };
        let mut completion = self.ide.completion.take();
        let ghost = self.ide.ghost.strip_prefix(text).map(str::to_owned);
        let outcome = self.insert_batch(text, kind, group, time);
        if matches!(outcome, Ok(true)) {
            if let Some(session) = completion.as_mut() {
                let query = format!("{}{text}", session.query());
                session.filter(&query);
            }
            if let Some(suffix) = ghost {
                self.set_ghost_text(suffix);
            }
        }
        self.ide.completion = completion;
        outcome
    }
    /// Distribute clipboard rows with the kernel's multi-cursor paste planner.
    pub fn paste(&mut self, text: &str, time: u64) -> Result<bool, TransactionError> {
        self.require_attachment()?;
        self.insert_batch(
            text,
            BeforeInputKind::InsertPaste,
            HistoryGroupKind::Isolated,
            time,
        )
    }
    fn insert_batch(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        group: HistoryGroupKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        let count = self.selection.len();
        if self.before_input_hook.is_none()
            && self.within_expanded_byte_budget(count.checked_mul(text.len()))
            && !self.ide.snippet.active()
        {
            let plan = if kind == BeforeInputKind::InsertPaste {
                self.selection.build_paste(&self.rope, text)?
            } else {
                self.selection.build_insert_text(&self.rope, text)?
            };
            return self.planned(plan, kind, group, time);
        }
        let ranges: Vec<_> = self.selection.iter().map(|r| r.range()).collect();
        let distribute = |s: &str| -> Option<Vec<String>> {
            if kind == BeforeInputKind::InsertPaste
                && let Some(rows) = distribute_paste_lines(s, count)
            {
                let bytes = rows
                    .iter()
                    .try_fold(0usize, |n, row| n.checked_add(row.len()));
                return self
                    .within_expanded_byte_budget(bytes)
                    .then(|| rows.into_iter().map(str::to_owned).collect());
            }
            self.within_expanded_byte_budget(count.checked_mul(s.len()))
                .then(|| vec![s.to_owned(); count])
        };
        let Some(mut proposed) = distribute(text) else {
            return Ok(false);
        };
        match self.evaluate_hook_decision(kind, text, &ranges, &proposed) {
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(s) => {
                let Some(v) = distribute(s.as_str()) else {
                    return Ok(false);
                };
                proposed = v;
            }
            _ => {}
        }
        let Some(texts) = self.enforce_policy_on_edits(kind, &ranges, proposed) else {
            return Ok(false);
        };
        self.replace_many(&ranges, &texts, time, group)
    }
    fn replace_many(
        &mut self,
        ranges: &[Range<usize>],
        texts: &[String],
        time: u64,
        group: HistoryGroupKind,
    ) -> Result<bool, TransactionError> {
        if !self.within_expanded_byte_budget(
            texts.iter().try_fold(0usize, |n, s| n.checked_add(s.len())),
        ) {
            return Ok(false);
        }
        let changes = ChangeSet::from_edits(
            self.rope.len_bytes(),
            ranges
                .iter()
                .zip(texts)
                .map(|(r, s)| TextEdit::replace(r.start, r.end, s)),
        )?;
        let next = self.after(&changes)?;
        let mut shift = 0isize;
        let carets = ranges.iter().zip(texts).map(|(r, s)| {
            let at = r.start.saturating_add_signed(shift) + s.len();
            shift = at as isize - r.end as isize;
            SelectionRange::caret(next.snap_boundary_ceil(at))
        });
        let selection = SelectionSet::from_ranges(carets, self.selection.primary_index(), &next);
        self.submit(
            &changes,
            selection,
            time,
            group,
            EditMapping::Parallel(ranges, texts),
        )
    }
    pub(super) fn after(&self, changes: &ChangeSet) -> Result<Rope, ChangeError> {
        let mut next = self.rope.clone();
        next.apply_change_set(changes)?;
        Ok(next)
    }
    pub(super) fn cancel_preedit(&mut self) {
        if self.input.ime_preedit.is_some() {
            if let Some(g) = self.input.generation {
                self.store.borrow_mut().cancel_composition(self.key, g);
            }
            self.restore_preedit();
        }
    }
    fn restore_preedit(&mut self) {
        self.input.linked.clear();
        self.input.ime_preedit = None;
        self.input.clauses.clear();
        self.work.invalidate_chunks();
        self.input.composition_gen += 1;
        self.needs_layout = true;
        if let Some(f) = self.input.ime_saved_folds.take() {
            *self.viewport.folds_mut() = f;
        }
    }
    /// Updates the active composition without changing the document or its undo history.
    /// The original selection remains bound until cancellation or an isolated commit.
    pub fn ime_set_preedit(
        &mut self,
        preedit: Option<ActivePreedit>,
    ) -> Result<(), TransactionError> {
        self.require_attachment()?;
        let Some(pre) = preedit else {
            if self.input.ime_preedit.is_some() {
                let g = self
                    .input
                    .generation
                    .ok_or(TransactionError::InvalidComposition)?;
                if !self.store.borrow_mut().cancel_composition(self.key, g) {
                    self.synchronize();
                    return Err(TransactionError::InvalidComposition);
                }
                self.restore_preedit();
            }
            return Ok(());
        };
        self.ime_begin_or_update(pre).map(|_| ())
    }

    /// Last issued generation. A canceled or committed generation is no longer active.
    #[must_use]
    pub fn composition_generation(&self) -> u64 {
        self.input.generation.map_or(0, CompositionGeneration::get)
    }

    /// Starts or updates a composition, returning the token for its asynchronous commit.
    /// Empty preedit text keeps the composition live. Use `ime_set_preedit(None)` to cancel.
    pub fn ime_begin_or_update(&mut self, mut pre: ActivePreedit) -> Result<u64, TransactionError> {
        self.synchronize();
        self.flush_selection()?;
        let range = if pre.explicit_replace_range().is_none()
            && let Some(old) = &self.input.ime_preedit
            && old.anchor_byte == pre.anchor_byte
        {
            old.replace_range()
        } else {
            pre.snapped_range(self.rope(), self.selection().primary())
        };
        pre = pre.with_replace_range(range.clone());
        let cur_s =
            fret_core::text::grapheme_floor(&pre.text, pre.cursor_utf8.start.min(pre.text.len()));
        let cur_e =
            fret_core::text::grapheme_ceil(&pre.text, pre.cursor_utf8.end.min(pre.text.len()))
                .max(cur_s);
        pre.cursor_utf8 = cur_s..cur_e;

        let linked: Vec<_> = if self
            .input
            .ime_preedit
            .as_ref()
            .is_some_and(|p| p.replace_range() == range)
        {
            self.input.linked.clone()
        } else if self.ide.snippet.linked(&self.selection)
            && self.selection.primary().range() == range
        {
            self.selection
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != self.selection.primary_index())
                .map(|(_, r)| DocByte(r.from())..DocByte(r.to()))
                .collect()
        } else {
            vec![]
        };
        let shared = self.store.clone();
        let mut store = shared.borrow_mut();
        let active = store
            .view(self.key)
            .ok_or(TransactionError::InvalidHandle)?
            .composition();
        if !self.matches_composition(active) {
            return Err(TransactionError::InvalidComposition);
        }
        let reuse = active.filter(|c| {
            c.replacement()
                .map_or_else(|| self.selection.primary().range(), |r| r.start.0..r.end.0)
                == range
                && c.linked() == linked
        });
        let g = if let Some(c) = reuse {
            c.generation()
        } else {
            if let Some(g) = active.map(ActiveComposition::generation) {
                if !store.cancel_composition(self.key, g) {
                    return Err(TransactionError::InvalidComposition);
                }
                self.restore_preedit();
            }
            store.start_composition(
                self.key,
                Some(DocByte(range.start)..DocByte(range.end)),
                linked.clone(),
            )?
        };
        store.update_directed_composition(
            self.key,
            g,
            &pre.text,
            Some(DocByte(cur_s)..DocByte(cur_e)),
            pre.reversed,
        )?;
        drop(store);
        self.install_preedit(pre, g, linked);
        Ok(g.get())
    }
    fn install_preedit(
        &mut self,
        pre: ActivePreedit,
        g: CompositionGeneration,
        linked: Vec<Range<DocByte>>,
    ) {
        if self
            .input
            .ime_preedit
            .as_ref()
            .is_none_or(|old| old.joins_base_break(&self.rope) != pre.joins_base_break(&self.rope))
        {
            if let Some(folds) = self.input.ime_saved_folds.take() {
                *self.viewport.folds_mut() = folds;
            }
            let range = pre.replace_range();
            let start =
                self.rope.byte_to_line(range.start) - usize::from(pre.joins_base_break(&self.rope));
            let end = self.rope.byte_to_line(range.end);
            if start < end || self.viewport.folds().is_line_hidden(start) {
                let original = self.viewport.folds().clone();
                let delta = self.viewport.update_folds_anchored(|folds| {
                    folds.fold_all(
                        original
                            .ranges()
                            .filter(|r| r.end_line < start || r.start_line > end)
                            .chain([FoldRange::new(start, end)]),
                    );
                });
                self.input.ime_saved_folds = Some(original);
                self.scroll_y = (self.scroll_y + delta).max(0.0);
            }
        }

        self.input.generation = Some(g);
        self.input.linked = linked;
        self.input.ime_preedit = Some(pre);
        self.input.clauses.clear();
        self.work.invalidate_chunks();
        self.input.composition_gen += 1;
        self.needs_layout = true;
    }
    /// Borrows the currently active IME preedit composition, if any.
    #[inline]
    #[must_use]
    pub fn active_preedit(&self) -> Option<&ActivePreedit> {
        self.is_attached()
            .then_some(self.input.ime_preedit.as_ref())
            .flatten()
    }

    /// Commits only if the named composition is still active. Stale events leave any
    /// newer composition and the document untouched.
    pub fn ime_commit_for_generation(
        &mut self,
        generation: u64,
        text: &str,
        time_ms: u64,
    ) -> Result<bool, TransactionError> {
        self.require_attachment()?;
        if self.input.ime_preedit.is_none() || self.composition_generation() != generation {
            return Ok(false);
        }
        self.ime_commit(text, time_ms)
    }

    /// Commits finalized IME text at the verified preedit replacement anchor (never duplicating
    /// across unrelated secondary multi-cursors) through [`BeforeInputPolicy`], clearing active
    /// preedit state.
    pub fn ime_commit(&mut self, text: &str, time_ms: u64) -> Result<bool, TransactionError> {
        self.require_attachment()?;
        let expected = self.input.ime_preedit.as_ref().and(self.input.generation);
        self.synchronize();
        if expected != self.input.ime_preedit.as_ref().and(self.input.generation) {
            return Err(TransactionError::InvalidComposition);
        }
        if self.input.ime_preedit.is_none() {
            self.ime_begin_or_update(ActivePreedit::new(
                self.selection.primary().from(),
                "",
                0..0,
            ))?;
        }
        let target = self
            .input
            .ime_preedit
            .as_ref()
            .ok_or(TransactionError::InvalidComposition)?
            .replace_range();
        let linked = !self.input.linked.is_empty();
        let mut ranges: Vec<_> = self
            .input
            .linked
            .iter()
            .map(|r| r.start.0..r.end.0)
            .collect();
        ranges.insert(ranges.partition_point(|r| r.start < target.start), target);
        if !self.within_expanded_byte_budget(text.len().checked_mul(ranges.len())) {
            return Ok(false);
        }
        let proposed_initial = vec![text.to_owned(); ranges.len()];
        let effective = match self.evaluate_hook_decision(
            BeforeInputKind::InsertFromComposition,
            text,
            &ranges,
            &proposed_initial,
        ) {
            BeforeInputDecision::Accept => text.to_owned(),
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(rep) => {
                if !self.within_expanded_byte_budget(rep.as_str().len().checked_mul(ranges.len())) {
                    return Ok(false);
                }
                rep.as_str().to_owned()
            }
        };
        if !self.within_expanded_byte_budget(effective.len().checked_mul(ranges.len())) {
            return Ok(false);
        }
        let Some(final_texts) = self.enforce_policy_on_edits(
            BeforeInputKind::InsertFromComposition,
            &ranges,
            vec![effective; ranges.len()],
        ) else {
            return Ok(false);
        };
        if linked {
            // A shared scalar limit may strip only the last mirror. Never split a linked edit.
            if !final_texts.windows(2).all(|w| w[0] == w[1]) {
                return Ok(false);
            }
        }
        let mut store = self.store.borrow_mut();
        if !self.matches_composition(
            store
                .view(self.key)
                .ok_or(TransactionError::InvalidHandle)?
                .composition(),
        ) {
            return Err(TransactionError::InvalidComposition);
        }
        let g = self
            .input
            .generation
            .ok_or(TransactionError::InvalidComposition)?;
        let outcome = store.commit_composition(self.key, g, &final_texts[0], time_ms)?;
        drop(store);
        self.restore_preedit();
        self.finish(outcome, EditMapping::Parallel(&ranges, &final_texts))
    }
    pub(super) fn within_expanded_byte_budget(&self, expanded_bytes: Option<usize>) -> bool {
        expanded_bytes.is_some_and(|n| n <= self.config.max_paste_expanded_bytes)
    }
    fn fits_replacements(&self, ranges: &[Range<usize>], bytes: usize) -> bool {
        self.within_expanded_byte_budget(Some(bytes))
            && ranges
                .iter()
                .try_fold(self.rope.len_bytes(), |n, r| n.checked_sub(r.len()))
                .and_then(|n| n.checked_add(bytes))
                .is_some_and(|projected| projected <= crate::MAX_ROPE_BYTES)
    }
    pub(super) fn evaluate_hook_decision(
        &self,
        kind: BeforeInputKind,
        data: &str,
        ranges: &[Range<usize>],
        proposed: &[String],
    ) -> BeforeInputDecision {
        let Some(hook) = &self.before_input_hook else {
            return BeforeInputDecision::Accept;
        };
        let rope = self.rope();
        let mut replaced_scalars = 0usize;
        for r in ranges {
            if let Ok(slice) = rope.slice(r.clone()) {
                for chunk in slice.chunks() {
                    replaced_scalars = replaced_scalars.saturating_add(chunk.chars().count());
                }
            }
        }
        let inserted_scalars: usize = proposed.iter().map(|s| s.chars().count()).sum();
        let event = EditorBeforeInputEvent {
            kind,
            data,
            doc_len_bytes: rope.len_bytes(),
            doc_len_scalars: rope.len_chars(),
            replaced_scalars,
            inserted_scalars,
        };
        hook(&event)
    }

    pub(super) fn enforce_policy_on_edits(
        &self,
        kind: BeforeInputKind,
        ranges: &[Range<usize>],
        proposed: Vec<String>,
    ) -> Option<Vec<String>> {
        use fret_core::text::{InputEdit, InputRewriter, InputTransformation};
        let bytes = proposed
            .iter()
            .try_fold(0usize, |n, s| n.checked_add(s.len()))?;
        if ranges.len() != proposed.len() || !self.fits_replacements(ranges, bytes) {
            return None;
        }
        if matches!(self.before_input_policy, BeforeInputPolicy::AllowAll) {
            return Some(proposed);
        }
        let source = RopeInput(&self.rope);
        let edits: Vec<_> = ranges
            .iter()
            .cloned()
            .zip(proposed)
            .map(|(r, s)| InputEdit::new(r, s))
            .collect();
        // Committed IME text must pass the same policy as typed text. Provisional
        // marked text never enters this transaction path.
        let input = InputTransformation::new(&source, &edits, kind, false)
            .ok()?
            .with_secret(self.input.protected);
        let result = match self.before_input_policy.rewrite(&input) {
            Ok(result) => result,
            // A stripped-to-empty insertion rejects an individual core input. For
            // distributed insertion, keep the longest accepted prefix and leave
            // later cursors untouched when the shared scalar budget runs out.
            Err(_)
                if matches!(
                    self.before_input_policy,
                    BeforeInputPolicy::Charset {
                        charset: fret_core::text::InputCharset::Any,
                        mode: fret_core::text::FilterMode::Strip,
                        max_scalars: Some(_)
                    }
                ) && edits.len() > 1
                    && ranges.iter().all(Range::is_empty) =>
            {
                let mut accepted = None;
                let mut low = 0;
                let mut high = edits.len();
                while low + 1 < high {
                    let mid = low + (high - low) / 2;
                    let prefix = InputTransformation::new(&source, &edits[..mid], kind, false)
                        .ok()?
                        .with_secret(self.input.protected);
                    if let Ok(result) = self.before_input_policy.rewrite(&prefix) {
                        accepted = Some(result);
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
                let mut result = accepted?;
                result
                    .edits
                    .extend(ranges[low..].iter().cloned().map(|r| InputEdit::new(r, "")));
                result
            }
            Err(_) => return None,
        };
        let bytes = result
            .edits
            .iter()
            .try_fold(0usize, |n, e| n.checked_add(e.text.as_str().len()))?;
        if !self.fits_replacements(ranges, bytes) {
            return None;
        }
        Some(
            result
                .edits
                .into_iter()
                .map(|e| e.text.as_str().to_owned())
                .collect(),
        )
    }
}

struct RopeInput<'a>(&'a Rope);
impl fret_core::text::InputTextContext for RopeInput<'_> {
    fn len_bytes(&self) -> usize {
        self.0.len_bytes()
    }
    fn is_char_boundary(&self, byte: usize) -> bool {
        self.0.is_char_boundary(byte)
    }
    fn count_scalars(&self, r: Range<usize>) -> usize {
        self.0.byte_to_char(r.end).unwrap() - self.0.byte_to_char(r.start).unwrap()
    }
    fn chunk_before(&self, end: usize) -> &str {
        let start = self.0.snap_boundary_floor(end.saturating_sub(1024));
        self.0
            .chunks_in(start..end)
            .ok()
            .and_then(|it| it.last())
            .unwrap_or_default()
    }
}
