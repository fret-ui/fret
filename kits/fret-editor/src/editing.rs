//! Single transaction boundary for host, gesture, command and IME edits.
use super::*;
use ide::{EditMapping, Pending, Transition};
fn collect_range_bytes<'a>(rope: &'a Rope, start: usize, end: usize, out: &mut Vec<&'a [u8]>) {
    out.clear();
    if start >= end {
        return;
    }
    let lo = rope.snap_boundary_floor(start);
    let hi = rope.snap_boundary_ceil(end);
    let mut skip = start - lo;
    let mut remaining = end - start;
    if let Ok(chunks) = rope.chunks_in(lo..hi) {
        for chunk in chunks {
            let mut bytes = chunk.as_bytes();
            if skip > 0 {
                let s = skip.min(bytes.len());
                bytes = &bytes[s..];
                skip -= s;
            }
            if bytes.is_empty() {
                continue;
            }
            let take = bytes.len().min(remaining);
            out.push(&bytes[..take]);
            remaining -= take;
            if remaining == 0 {
                break;
            }
        }
    }
}

// If the log rolled over, recover the unchanged prefix and suffix from the two
// persistent snapshots. The ambiguous middle is a replacement, never a guess
// about which deleted spans might have survived.
fn recover_mapping(old: &Rope, new: &Rope) -> ChangeDesc {
    let common = old.len_bytes().min(new.len_bytes());
    let mut start = 0usize;
    {
        let mut a_chunks = old.chunks();
        let mut b_chunks = new.chunks();
        let mut sa: &[u8] = &[];
        let mut sb: &[u8] = &[];
        loop {
            if sa.is_empty() {
                sa = match a_chunks.next() {
                    Some(s) => s.as_bytes(),
                    None => break,
                };
            }
            if sb.is_empty() {
                sb = match b_chunks.next() {
                    Some(s) => s.as_bytes(),
                    None => break,
                };
            }
            let take = sa.len().min(sb.len());
            if sa[..take] == sb[..take] {
                start += take;
                sa = &sa[take..];
                sb = &sb[take..];
            } else {
                start += sa[..take]
                    .iter()
                    .zip(&sb[..take])
                    .take_while(|(a, b)| a == b)
                    .count();
                break;
            }
        }
    }
    while !old.is_valid_cursor_boundary(start) || !new.is_valid_cursor_boundary(start) {
        start -= 1;
    }

    const SUFFIX_WINDOW_BYTES: usize = 16 * 1024;
    let max_suffix = common - start;
    let mut suffix = 0usize;
    let mut old_chunks = Vec::new();
    let mut new_chunks = Vec::new();
    'suffix: while suffix < max_suffix {
        let step = (max_suffix - suffix).min(SUFFIX_WINDOW_BYTES);
        let old_end = old.len_bytes() - suffix;
        let new_end = new.len_bytes() - suffix;
        collect_range_bytes(old, old_end - step, old_end, &mut old_chunks);
        collect_range_bytes(new, new_end - step, new_end, &mut new_chunks);
        let mut sa: &[u8] = &[];
        let mut sb: &[u8] = &[];
        let mut matched_window = 0usize;
        while matched_window < step {
            if sa.is_empty() {
                sa = match old_chunks.pop() {
                    Some(bytes) => bytes,
                    None => break 'suffix,
                };
            }
            if sb.is_empty() {
                sb = match new_chunks.pop() {
                    Some(bytes) => bytes,
                    None => break 'suffix,
                };
            }
            let take = sa.len().min(sb.len());
            let tail_a = &sa[sa.len() - take..];
            let tail_b = &sb[sb.len() - take..];
            if tail_a == tail_b {
                matched_window += take;
                suffix += take;
                sa = &sa[..sa.len() - take];
                sb = &sb[..sb.len() - take];
            } else {
                suffix += tail_a
                    .iter()
                    .rev()
                    .zip(tail_b.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                break 'suffix;
            }
        }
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
        self.retire_band_layers();
        self.detached = true;
        self.tracked_proposals.clear();
        self.pending_cancel_proposals.clear();
        self.pending_cancel_composition = None;
        self.pending_publish_folds = false;
        self.advance_input_session();
        self.pointer.drag_mode = DragMode::None;
        self.pointer.drag_rehit_pending = false;
        self.ide.transition = None;
        self.input.pending = None;
        self.input.ime_preedit = None;
        self.input.ime_saved_folds = None;
        self.input.clauses.clear();
        self.input.linked.clear();
        self.pending_selection = None;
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
    fn retire_transient_layers(&mut self, doc: &Document) -> Vec<BlockBand> {
        let mut transient = Vec::new();
        for i in (0..self.extensions.layers.len()).rev() {
            let (handle, _, layer) = &self.extensions.layers[i];
            let Some(id) = layer.transient_line_anchor() else {
                continue;
            };
            let survives = self.block_band(id).is_some_and(|mut band| {
                let (BlockPlacement::BeforeLine(line) | BlockPlacement::AfterLine(line)) =
                    &mut band.placement
                else {
                    return true;
                };
                let Some(mapped) = self
                    .rope
                    .line_range(*line)
                    .and_then(|range| doc.revision_log().map_line_since(self.revision, range))
                else {
                    return false;
                };
                *line = doc.rope().byte_to_line(mapped.start);
                transient.push(band);
                true
            });
            if !survives {
                self.remove_layer(*handle);
            }
        }
        transient
    }
    fn map_revision(&mut self, rope: Rope, revision: u64, desc: &ChangeDesc, mapping: EditMapping) {
        self.cancel_selection_drag();
        if let Some((folds, _)) = self.input.ime_saved_folds.take() {
            self.change_folds(|f| *f = folds);
        }
        let anchor = self.reading_anchor();
        let old = std::mem::replace(&mut self.rope, rope);
        self.revision = revision;
        self.ide.completion.take_if(|s| s.snapshot.is_some());
        self.invalidate_overview_cache();
        self.pending_selection = None;
        let recovered = if matches!(mapping, EditMapping::Endings(_)) {
            None
        } else {
            ide::Boundaries::from_history(&old, &self.rope, desc)
        };
        let endings = matches!(mapping, EditMapping::Endings(_)) || recovered.is_some();
        let mapping = match (mapping, recovered) {
            (EditMapping::History, Some(boundaries)) => EditMapping::Endings(boundaries),
            (mapping, _) => mapping,
        };
        self.work.bands.remap(
            &mut self.viewport,
            &old,
            &self.rope,
            desc,
            revision,
            endings,
        );
        let new = self.rope.clone();
        let mut map = bands::line_mapper(&old, &new, desc, endings);
        self.restore_anchor(anchor, |line| map(line).line);
        self.work.invalidate_chunks();
        self.needs_layout = true;
        let retired = self.sync_ide_after_edit(&old, desc, mapping);
        if !retired.is_empty() {
            let mut map = bands::line_mapper(&old, &new, desc, endings);
            for line in retired {
                let line = map(line).line;
                self.invalidate_owner_metrics(line..=line);
            }
        }
        self.remap_language(&old, desc, endings);
    }
    /// Refresh the retained document and selection before attaching revision-bound extensions.
    pub fn synchronize(&mut self) {
        if !self.flush_cancellations() {
            return;
        }
        let shared = Rc::clone(&self.store);
        let Ok(store) = shared.try_borrow() else {
            return;
        };
        if let Some(Ok(TransactionOutcome::Proposed(p))) = &self.last_commit_result
            && let Some(outcome) = p.settlement()
        {
            self.last_commit_result = Some(Ok(outcome.clone()));
        }
        let (Some(view), Some(d)) = (store.view(self.key), store.document(self.doc)) else {
            self.detach();
            return;
        };
        let changed = self.revision != d.revision();
        if self.pending_selection.is_some() && !self.pending_matches(d.revision(), view) {
            self.pending_selection = None;
            self.cancel_selection_drag();
        }
        // Even a same-value write supersedes the pointer's selection authority.
        let external_selection_changed = view.selection_generation() != self.store_selection_gen;
        if self.pending_selection.is_none()
            && external_selection_changed
            && (self.pointer.drag_mode.selecting() || self.pointer.drag_rehit_pending)
        {
            self.cancel_selection_drag();
        }
        self.store_selection_gen = view.selection_generation();
        if self.pending_selection.is_none() && self.selection != *view.selection() {
            self.cancel_selection_drag();
            if !changed {
                self.ide.snippet.move_selection(view.selection());
            }
            self.selection.clone_from(view.selection());
            self.sync_ghost_anchor(false);
            self.input.selection_gen += 1;
            self.needs_layout = true;
        }
        let had_view_proposal = self.tracks_host_proposal();
        let settled = view.settled_proposal(d.revision());
        if changed {
            let pending = settled
                .and_then(|id| self.ide.pending.remove(&id))
                .filter(|p| p.attachment == self.input.session);
            if pending.is_none() {
                self.ide.completion = None;
                self.set_ghost_text("");
            }
            let approved = pending.filter(|p| {
                view.approved_proposal(d.revision()) == settled && self.selection == p.selection
            });
            let (mapping, transition) = match approved {
                Some(p) => (p.mapping, p.transition.map(|t| (t, p.generations))),
                None => (EditMapping::Ordinary, None),
            };
            // Composition can erase a deletion followed by an undo or reinsertion.
            // Check transient reservations against the individual steps first.
            let transient = self.retire_transient_layers(d);
            let rebase = d.revision_log().rebase_since(self.revision);
            let evicted = matches!(rebase, RebaseResult::Evicted { .. });
            let desc = match rebase {
                RebaseResult::Composed(desc) => desc,
                _ => recover_mapping(&self.rope, d.rope()),
            };
            self.map_revision(d.rope().clone(), d.revision(), &desc, mapping);
            // A join can preserve a line even if the composed deletion covers
            // all its original bytes. The stepwise placement is authoritative.
            for band in transient {
                if self.block_band(band.id()) != Some(band) {
                    self.upsert_block_band(band);
                }
            }
            if let Some((t, generations)) = transition {
                self.apply_transition(t, generations);
            }
            if evicted {
                self.schedule_background_work();
            }
        }
        self.tracked_proposals
            .retain(|id| d.proposal(*id).is_some());
        self.ide.pending.retain(|id, _| {
            d.proposal(*id)
                .is_some_and(|p| p.base_revision() == d.revision())
        });
        let composition = view.composition();
        let import = changed || !self.matches_composition(composition);
        let same_mark = import
            && composition.is_some_and(|c| {
                self.input.generation == Some(c.generation())
                    && self
                        .input
                        .ime_preedit
                        .as_ref()
                        .is_some_and(|pre| pre.text == c.text())
            });
        let awaiting_commit = same_mark
            && self
                .input
                .ime_preedit
                .as_ref()
                .is_some_and(|p| p.awaiting_commit);
        let clauses = if same_mark {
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
            self.work.folds_dirty = true;
            self.change_folds(|f| *f = view.folds().clone());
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
            pre.awaiting_commit = awaiting_commit;
            self.install_preedit(pre, c.generation(), c.linked().to_vec());
            self.input.clauses = clauses;
        }
        // A frame may have frozen the pre-approval projection while the host decided.
        if changed && (settled.is_some() || had_view_proposal || self.input.pending.is_some()) {
            self.refresh_input();
        }
        drop(store);
        if self.pending_selection.is_some() && !self.detached {
            let _ = self.try_flush_selection();
        }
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
    pub(super) fn pending_matches(&self, revision: u64, view: &View) -> bool {
        self.pending_selection == Some((revision, view.selection_generation()))
            && view.composition().is_none()
    }
    // A read borrow may span several drag updates. Compare the original base
    // under the same exclusive borrow that publishes the final selection.
    pub(super) fn try_flush_selection(&mut self) -> Result<bool, TransactionError> {
        if !self.flush_cancellations() {
            return Ok(false);
        }
        self.require_attachment()?;
        if self.pending_selection.is_none() {
            return Ok(true);
        }
        let Ok(mut store) = self.store.try_borrow_mut() else {
            return Ok(false);
        };
        let doc = store
            .document(self.doc)
            .ok_or(TransactionError::InvalidHandle)?;
        let view = store
            .view(self.key)
            .ok_or(TransactionError::InvalidHandle)?;
        if !self.pending_matches(doc.revision(), view) {
            drop(store);
            self.pending_selection = None;
            self.cancel_selection_drag();
            self.synchronize();
            return Ok(false);
        }
        store.set_selection_ref(self.key, &self.selection)?;
        self.store_selection_gen = store.view(self.key).unwrap().selection_generation();
        self.pending_selection = None;
        Ok(true)
    }
    pub(super) fn flush_selection(&mut self) -> Result<(), TransactionError> {
        self.try_flush_selection()?
            .then_some(())
            .ok_or(TransactionError::InvalidHandle)
    }
    /// Replace cursors and retire any current composition.
    pub fn set_selection(&mut self, s: SelectionSet) {
        self.synchronize();
        let selection = s.normalize(&self.rope);
        let shared = Rc::clone(&self.store);
        if let Ok(mut store) = shared.try_borrow_mut() {
            let _ = self.commit_selection(&mut store, selection);
        } else if self.is_attached() && self.input.ime_preedit.is_none() {
            // A local pointer press may run inside a host read borrow. It
            // supersedes any older drag and starts from the synchronized base.
            self.pending_selection = Some((self.revision, self.store_selection_gen));
            self.install_selection(selection);
        }
    }
    // Native selection requests require synchronous publication. Acquire the
    // writer before touching either the local selection or a live mark.
    pub(super) fn commit_selection(
        &mut self,
        store: &mut EditorStore,
        selection: SelectionSet,
    ) -> Result<(), TransactionError> {
        if let Some(g) = self.input.ime_preedit.as_ref().and(self.input.generation) {
            if !store.cancel_composition(self.key, g) {
                return Err(TransactionError::InvalidComposition);
            }
            self.restore_preedit();
        }
        store.set_selection_ref(self.key, &selection)?;
        self.store_selection_gen = store.view(self.key).unwrap().selection_generation();
        self.pending_selection = None;
        self.install_selection(selection);
        Ok(())
    }
    fn install_selection(&mut self, selection: SelectionSet) {
        self.cancel_selection_drag();
        self.last_commit_result = None;
        self.selection = selection;
        self.invalidate_selection();
    }
    fn invalidate_selection(&mut self) {
        self.sync_ghost_anchor(false);
        self.ide.snippet.move_selection(&self.selection);
        self.input.selection_gen += 1;
        self.needs_layout = true;
    }
    pub(super) fn selection_changed(&mut self) {
        self.invalidate_selection();
        self.pending_selection
            .get_or_insert((self.revision, self.store_selection_gen));
        let _ = self.try_flush_selection();
    }
    /// Result of the current edit, including host correlation and reaction errors.
    pub fn last_commit_result(&self) -> Option<&EditorCommitResult> {
        self.last_commit_result.as_ref()
    }
    /// Consume the current result once.
    pub fn take_last_commit_result(&mut self) -> Option<EditorCommitResult> {
        self.last_commit_result.take()
    }
    fn record(&mut self, result: EditorCommitResult) -> EditorCommitResult {
        self.last_commit_result = Some(result.clone());
        result
    }
    // Never let an operation planned before a mark arrived retire that mark.
    fn synchronize_edit(&mut self) -> bool {
        let composition = self.input.composition_gen;
        self.synchronize();
        self.detached || composition == self.input.composition_gen
    }
    pub(super) fn edit_operation(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<bool, TransactionError>,
    ) -> Result<bool, TransactionError> {
        self.last_commit_result = None;
        let result = if self.synchronize_edit() {
            op(self)
        } else {
            self.reject_edit()
        };
        self.ide.transition = None;
        if self.last_commit_result.is_none() {
            match &result {
                Err(e) => {
                    let _ = self.record(Err(e.clone()));
                }
                Ok(_) => {
                    let _ = self.record(Ok(TransactionOutcome::Unchanged));
                }
            }
        }
        result
    }
    pub(super) fn reject_edit(&mut self) -> Result<bool, TransactionError> {
        self.record(Ok(TransactionOutcome::Rejected))?;
        Ok(false)
    }
    fn outcome_of(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<bool, TransactionError>,
    ) -> EditorCommitResult {
        op(self)?;
        self.last_commit_result
            .clone()
            .unwrap_or(Ok(TransactionOutcome::Unchanged))
    }
    /// Insert and report the exact transaction receipt.
    pub fn insert_text_with_outcome(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        time: u64,
    ) -> EditorCommitResult {
        self.outcome_of(|v| v.insert_text(text, kind, time))
    }
    /// Paste and report the exact transaction receipt.
    pub fn paste_with_outcome(&mut self, text: &str, time: u64) -> EditorCommitResult {
        self.outcome_of(|v| v.paste(text, time))
    }
    /// Execute a command and report the exact transaction receipt.
    pub fn execute_command_with_outcome(
        &mut self,
        command: CommandId,
        time: u64,
    ) -> EditorCommitResult {
        self.outcome_of(|v| v.execute_command(command, time))
    }
    /// Undo and report the exact transaction receipt.
    pub fn undo_with_outcome(&mut self) -> EditorCommitResult {
        self.execute_command_with_outcome(CommandId::Undo, 0)
    }
    /// Redo and report the exact transaction receipt.
    pub fn redo_with_outcome(&mut self) -> EditorCommitResult {
        self.execute_command_with_outcome(CommandId::Redo, 0)
    }
    /// Select an alternative and return its exact transaction receipt.
    pub fn select_snippet_choice_with_outcome(
        &mut self,
        choice_index: usize,
        time_ms: u64,
    ) -> EditorCommitResult {
        self.outcome_of(|v| v.select_snippet_choice(choice_index, time_ms))
    }
    /// Accept the selected completion and report the exact transaction receipt.
    pub fn commit_completion_with_outcome(&mut self, time: u64) -> EditorCommitResult {
        self.outcome_of(|v| v.commit_completion(time))
    }
    fn finish(
        &mut self,
        outcome: TransactionOutcome,
        mapping: EditMapping,
    ) -> Result<bool, TransactionError> {
        self.reflect_outcome(&outcome, mapping)?;
        self.record_handled(outcome)
    }
    fn record_handled(&mut self, outcome: TransactionOutcome) -> Result<bool, TransactionError> {
        let handled = matches!(
            outcome,
            TransactionOutcome::Committed(_)
                | TransactionOutcome::CommittedWithFollowUpError { .. }
                | TransactionOutcome::Proposed(_)
        );
        self.record(Ok(outcome))?;
        Ok(handled)
    }
    fn reflect_outcome(
        &mut self,
        outcome: &TransactionOutcome,
        mapping: EditMapping,
    ) -> Result<(), TransactionError> {
        let delta = match outcome {
            TransactionOutcome::Committed(delta)
            | TransactionOutcome::CommittedWithFollowUpError { delta, .. } => delta,
            TransactionOutcome::Proposed(p) => {
                self.track_proposal(p.proposal_id());
                self.synchronize();
                return Ok(());
            }
            _ => {
                self.synchronize();
                return Ok(());
            }
        };
        let shared = self.store.clone();
        let store = shared
            .try_borrow()
            .map_err(|_| TransactionError::InvalidHandle)?;
        let doc = store
            .document(self.doc)
            .ok_or(TransactionError::InvalidHandle)?;
        if doc.revision() == delta.revision() {
            let view = store
                .view(self.key)
                .ok_or(TransactionError::InvalidHandle)?;
            self.store_selection_gen = view.selection_generation();
            self.selection.clone_from(view.selection());
            self.sync_ghost_anchor(false);
            self.input.selection_gen += 1;
            if self.ide.transition.is_none() {
                self.ide.completion = None;
                self.set_ghost_text("");
            }
            let transient = self.retire_transient_layers(doc);
            self.map_revision(
                doc.rope().clone(),
                doc.revision(),
                delta.transaction().changes().desc(),
                mapping,
            );
            for band in transient {
                if self.block_band(band.id()) != Some(band) {
                    self.upsert_block_band(band);
                }
            }
        }
        drop(store);
        self.synchronize();
        self.clamp_scroll_to_extents();
        Ok(())
    }
    /// Reports whether the input was handled, including pending host proposals.
    /// Use [`Self::apply_change_set_with_outcome`] to distinguish settlement states.
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        group: HistoryGroupKind,
    ) -> Result<bool, TransactionError> {
        // Unlike typing and paste, a caller-supplied plan cannot be rebuilt
        // after importing another selection or document revision.
        let planned = (self.revision, self.input.selection_gen);
        self.edit_operation(|view| {
            if planned != (view.revision, view.input.selection_gen) {
                return view.reject_edit();
            }
            if changes.is_empty() {
                return view.submit(changes, selection, time_ms, group, EditMapping::Ordinary);
            }
            let outcome = view.apply_synchronized_change_set(
                changes,
                selection,
                time_ms,
                EditOrigin::UserInput,
                HistoryPolicy::Record(group),
            )?;
            Ok(matches!(
                outcome,
                TransactionOutcome::Committed(_)
                    | TransactionOutcome::CommittedWithFollowUpError { .. }
                    | TransactionOutcome::Proposed(_)
            ))
        })
    }
    /// Submit an edit with an explicit origin and undo policy, retaining the
    /// proposal (including its ID) or the committed transaction outcome.
    pub fn apply_change_set_with_outcome(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        origin: EditOrigin,
        policy: HistoryPolicy,
    ) -> EditorCommitResult {
        self.last_commit_result = None;
        let planned = (self.revision, self.input.selection_gen);
        if !self.synchronize_edit() || planned != (self.revision, self.input.selection_gen) {
            return self.record(Ok(TransactionOutcome::Rejected));
        }
        self.apply_synchronized_change_set(changes, selection, time_ms, origin, policy)
    }
    fn apply_synchronized_change_set(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        origin: EditOrigin,
        policy: HistoryPolicy,
    ) -> EditorCommitResult {
        if !changes.is_empty() {
            if changes.inserted_text().len() > self.config.max_paste_expanded_bytes {
                return self.record(Ok(TransactionOutcome::Rejected));
            }
            let ranges: Vec<_> = changes.edits().map(|e| e.from..e.to).collect();
            let proposed: Vec<_> = changes.edits().map(|e| e.insert.to_owned()).collect();
            if !self.allow_exact_batch(&ranges, changes.inserted_text(), proposed) {
                return self.record(Ok(TransactionOutcome::Rejected));
            }
        }
        self.cancel_preedit();
        if let Err(e) = self.flush_selection() {
            return self.record(Err(e));
        }
        self.dispatch_edit(
            Transaction::new(changes.clone(), origin, time_ms)
                .with_selection(selection)
                .with_history(policy),
            EditMapping::Ordinary,
        )
    }
    /// Settle a host proposal and synchronize this view with the published state.
    pub fn settle_host_proposal(
        &mut self,
        id: ProposalId,
        decision: HostSettlementDecision,
    ) -> EditorCommitResult {
        self.last_commit_result = None;
        if !self.flush_cancellations() {
            return self.record(Err(TransactionError::InvalidHandle));
        }
        let shared = Rc::clone(&self.store);
        let Ok(mut store) = shared.try_borrow_mut() else {
            return self.record(Err(TransactionError::InvalidHandle));
        };
        if id.store_id() != store.id()
            || store.view(self.key).map(View::document) != Some(self.doc)
            || store.document(self.doc).and_then(|d| d.proposal_source(id)) != Some(self.key)
        {
            return self.record(Err(TransactionError::InvalidHandle));
        }
        let result = store.settle_host_proposal(id, decision);
        drop(store);
        self.synchronize();
        self.record(result)
    }
    pub(super) fn dispatch_edit(
        &mut self,
        mut tx: Transaction,
        mapping: EditMapping,
    ) -> EditorCommitResult {
        if std::mem::take(&mut self.isolate)
            && matches!(tx.history_policy(), HistoryPolicy::Record(_))
        {
            tx = tx.with_history(HistoryPolicy::RecordSeparate);
        }
        let expected = tx.changes().clone();
        let selection = tx.selection().cloned();
        let result = self
            .store
            .try_borrow_mut()
            .map_err(|_| TransactionError::InvalidHandle)?
            .dispatch_transaction(self.doc, Some(self.key), tx.at_revision(self.revision));
        if let Ok(outcome) = &result {
            self.reflect_submission(outcome, &expected, selection, mapping)?;
        }
        self.record(result)
    }
    fn parallel_mapping(&self, ranges: &[Range<usize>], texts: &[String]) -> EditMapping {
        if !self.ide.snippet.can_map_parallel(&self.selection)
            || ranges.len() != self.ide.snippet.ranges().count()
            || !texts.windows(2).all(|w| w[0] == w[1])
        {
            return EditMapping::Ordinary;
        }
        let mut relative = None;
        let mut boundaries = ide::Boundaries::default();
        for ((range, text), owner) in ranges.iter().zip(texts).zip(self.ide.snippet.ranges()) {
            if range.start < owner.start || range.end > owner.end {
                return EditMapping::Ordinary;
            }
            let local = range.start - owner.start..range.end - owner.start;
            if relative.as_ref().is_some_and(|r| *r != local) {
                return EditMapping::Ordinary;
            }
            relative = Some(local);
            boundaries.push(range.start, range.end, text.len());
        }
        EditMapping::Parallel(boundaries)
    }
    fn reflect_submission(
        &mut self,
        outcome: &TransactionOutcome,
        expected: &ChangeSet,
        selection: Option<SelectionSet>,
        mapping: EditMapping,
    ) -> Result<(), TransactionError> {
        let generations = self.ide.generations;
        let exact = match outcome {
            TransactionOutcome::Committed(d)
            | TransactionOutcome::CommittedWithFollowUpError { delta: d, .. } => {
                let store = self
                    .store
                    .try_borrow()
                    .map_err(|_| TransactionError::InvalidHandle)?;
                d.transaction().changes() == expected
                    && d.transaction().selection() == selection.as_ref()
                    && store
                        .document(self.doc)
                        .is_some_and(|doc| doc.revision() == d.revision())
                    && store.view(self.key).map(|v| v.selection()) == selection.as_ref()
            }
            TransactionOutcome::Proposed(p) => {
                p.changes() == expected && Some(p.selection()) == selection.as_ref()
            }
            TransactionOutcome::Unchanged => expected.is_empty(),
            _ => false,
        };
        let mapping = if exact {
            mapping
        } else {
            EditMapping::Ordinary
        };
        let compatible = exact
            && match &self.ide.transition {
                Some(Transition::Typing(text)) => {
                    expected.edits().all(|e| e.insert == text.as_str())
                }
                _ => true,
            };
        if let TransactionOutcome::Proposed(p) = outcome {
            self.track_proposal(p.proposal_id());
            self.synchronize();
            let transition = self.ide.transition.take();
            if transition.is_none() && matches!(mapping, EditMapping::Ordinary) {
                return Ok(());
            }
            // Bound both halves of the continuation. Supersede the oldest live proposal.
            if self.ide.pending.len() >= 64
                && let Some((&id, _)) = self.ide.pending.first_key_value()
            {
                if let Ok(mut store) = self.store.try_borrow_mut() {
                    store.settle_host_proposal(id, HostSettlementDecision::Superseded)?;
                } else if !self.pending_cancel_proposals.contains(&id) {
                    self.pending_cancel_proposals.push(id);
                }
                self.ide.pending.remove(&id);
            }
            self.ide.pending.insert(
                p.proposal_id(),
                Pending {
                    attachment: self.input.session,
                    transition: transition.filter(|_| compatible),
                    generations,
                    mapping,
                    selection: p.selection().clone(),
                },
            );
        } else {
            self.reflect_outcome(outcome, mapping)?;
            if let Some(t) = self.ide.transition.take()
                && compatible
                && selection.as_ref() == Some(&self.selection)
            {
                self.apply_transition(t, generations);
            }
        }
        Ok(())
    }
    pub(super) fn submit(
        &mut self,
        changes: &ChangeSet,
        selection: SelectionSet,
        time_ms: u64,
        group: HistoryGroupKind,
        mapping: EditMapping,
    ) -> Result<bool, TransactionError> {
        if self.input.ime_preedit.is_some() {
            self.ime_set_preedit(None)?;
        }
        self.flush_selection()?;
        if changes.is_empty() {
            let changed = self.selection != selection;
            if changed {
                self.set_selection(selection);
            }
            return Ok(changed);
        }
        let tx = Transaction::new(changes.clone(), EditOrigin::UserInput, time_ms)
            .with_selection(selection)
            .with_history(HistoryPolicy::Record(group));
        let outcome = self.dispatch_edit(tx, mapping)?;
        Ok(matches!(
            outcome,
            TransactionOutcome::Committed(_)
                | TransactionOutcome::CommittedWithFollowUpError { .. }
                | TransactionOutcome::Proposed(_)
        ))
    }
    /// Runs a platform-neutral kernel command.
    pub fn execute_command(
        &mut self,
        command: CommandId,
        time_ms: u64,
    ) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.require_attachment()?;
            if view.ide.snippet.linked(&view.selection) {
                let insert = match command {
                    CommandId::InsertNewline => Some(("\n", BeforeInputKind::InsertLineBreak)),
                    CommandId::InsertTab => Some(("\t", BeforeInputKind::InsertText)),
                    _ => None,
                };
                if let Some((text, kind)) = insert {
                    return view.insert_batch(text, kind, HistoryGroupKind::Isolated, time_ms);
                }
            }
            let plan = plan_command_edit(
                &view.rope,
                &view.selection,
                command,
                view.config.max_paste_expanded_bytes,
            );
            match plan {
                Err(ChangeError::ExpansionLimit) => return view.reject_edit(),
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
                        InsertNewline => {
                            (BeforeInputKind::InsertLineBreak, HistoryGroupKind::Isolated)
                        }
                        _ => (BeforeInputKind::InsertText, HistoryGroupKind::Isolated),
                    };
                    return view.planned(edit, kind, group, time_ms);
                }
                Ok(None) => (),
            }
            view.cancel_preedit();
            view.flush_selection()?;
            let previous_generation = view.input.selection_gen;
            let outcome = view
                .store
                .try_borrow_mut()
                .map_err(|_| TransactionError::InvalidHandle)?
                .execute_command(view.key, command, time_ms)?;
            let changed = view.finish(outcome, EditMapping::History)?
                || view.input.selection_gen != previous_generation;
            // A history command can supersede a native write before the next frame.
            // Keep its already-published input window in step with the store.
            if changed && view.input.pending.is_some() {
                view.refresh_input();
            }
            Ok(changed)
        })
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
        self.planned_with_inserts(edit, None, kind, group, time)
    }
    fn planned_with_inserts(
        &mut self,
        edit: MultiCursorEdit,
        inserts: Option<Vec<String>>,
        kind: BeforeInputKind,
        group: HistoryGroupKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        self.require_attachment()?;
        let (changes, selection) = edit.into_parts();
        if changes.inserted_text().len() > self.config.max_paste_expanded_bytes {
            return self.reject_edit();
        }
        if changes.is_empty() {
            return self.apply_change_set(&changes, selection, time, group);
        }
        // Generated commands retain per-cursor strings and their own caret placement.
        // Never try to split the canonical inserted text at guessed byte offsets.
        let logical = inserts.filter(|_| self.ide.snippet.linked(&self.selection));
        // Adjacent deletes have already coalesced in the kernel. Recover
        // their logical boundaries only if they reproduce the canonical edit.
        let mut ranges: Vec<_> = if logical.is_some() {
            self.selection.iter().map(|s| s.range()).collect()
        } else {
            changes.edits().map(|e| e.from..e.to).collect()
        };
        if self.ide.snippet.linked(&self.selection)
            && changes.inserted_text().is_empty()
            && ranges.len() < self.selection.len()
        {
            let raw: Vec<_> = self
                .selection
                .iter()
                .map(|s| match kind {
                    BeforeInputKind::DeleteContentBackward if s.is_collapsed() => {
                        prev_grapheme_boundary_rope(&self.rope, s.head)..s.head
                    }
                    BeforeInputKind::DeleteContentForward if s.is_collapsed() => {
                        s.head..next_grapheme_boundary_rope(&self.rope, s.head)
                    }
                    _ => s.range(),
                })
                .collect();
            if ChangeSet::from_edits(
                self.rope.len_bytes(),
                raw.iter().map(|r| TextEdit::replace(r.start, r.end, "")),
            )
            .is_ok_and(|c| c.desc() == changes.desc())
            {
                ranges = raw;
            }
        }
        let mut texts =
            logical.unwrap_or_else(|| changes.edits().map(|e| e.insert.to_owned()).collect());
        texts.resize(ranges.len(), String::new());
        let mut rewritten = false;
        match self.evaluate_hook_decision(kind, changes.inserted_text(), &ranges, &texts) {
            BeforeInputDecision::Reject => return self.reject_edit(),
            BeforeInputDecision::Replace(s) => {
                if !self.within_expanded_byte_budget(s.as_str().len().checked_mul(texts.len())) {
                    return self.reject_edit();
                }
                texts.fill(s.as_str().to_owned());
                rewritten = true
            }
            _ => {}
        }
        let Some(final_texts) = self.enforce_policy_on_edits(kind, &ranges, texts) else {
            return self.reject_edit();
        };
        if rewritten
            || !final_texts
                .iter()
                .flat_map(|s| s.bytes())
                .eq(changes.inserted_text().bytes())
        {
            return self.replace_many(&ranges, &final_texts, time, group);
        }
        self.submit(
            &changes,
            selection,
            time,
            group,
            self.parallel_mapping(&ranges, &final_texts),
        )
    }
    /// Delete previous graphemes.
    pub fn backspace(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.planned(
                view.selection.build_backspace(&view.rope)?,
                BeforeInputKind::DeleteContentBackward,
                HistoryGroupKind::DeleteBackward,
                time,
            )
        })
    }
    /// Delete an adjacent empty pair as one step.
    pub fn smart_backspace(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.planned(
                plan_smart_backspace(&view.rope, &view.selection)?,
                BeforeInputKind::DeleteContentBackward,
                HistoryGroupKind::DeleteBackward,
                time,
            )
        })
    }
    /// Delete the next graphemes.
    pub fn delete_forward(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.planned(
                view.selection.build_delete_forward(&view.rope)?,
                BeforeInputKind::DeleteContentForward,
                HistoryGroupKind::DeleteForward,
                time,
            )
        })
    }
    fn generated(
        &mut self,
        plan: Result<(MultiCursorEdit, Vec<String>), ChangeError>,
        kind: BeforeInputKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        match plan {
            Err(ChangeError::ExpansionLimit) => self.reject_edit(),
            Err(error) => Err(error.into()),
            Ok((edit, inserts)) => self.planned_with_inserts(
                edit,
                Some(inserts),
                kind,
                HistoryGroupKind::Isolated,
                time,
            ),
        }
    }
    /// Insert a language-aware pair or step past a closer.
    pub fn insert_pair_or_skip(&mut self, ch: char, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.generated(
                plan_insert_pair_or_skip_with_inserts(
                    &view.rope,
                    &view.selection,
                    ch,
                    view.config.max_paste_expanded_bytes,
                ),
                BeforeInputKind::InsertText,
                time,
            )
        })
    }
    /// Preserve line endings and indent the new line.
    pub fn smart_newline(&mut self, unit: &str, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            if view.rope.line_count() == 1 && view.ide.preferred_eol != LineEnding::Lf {
                return view.insert_text(
                    view.ide.preferred_eol.as_str(),
                    BeforeInputKind::InsertLineBreak,
                    time,
                );
            }
            view.generated(
                plan_smart_newline_with_inserts(
                    &view.rope,
                    &view.selection,
                    unit,
                    view.config.max_paste_expanded_bytes,
                ),
                BeforeInputKind::InsertLineBreak,
                time,
            )
        })
    }
    /// Toggle the provider's line comment prefix.
    pub fn toggle_line_comment(&mut self, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            let Some(prefix) = view.grammar.line_comment() else {
                return Ok(false);
            };
            match plan_toggle_line_comment_bounded(
                &view.rope,
                &view.selection,
                prefix,
                view.config.max_paste_expanded_bytes,
            ) {
                Err(ChangeError::ExpansionLimit) => view.reject_edit(),
                result => view.planned(
                    result?,
                    BeforeInputKind::InsertReplacement,
                    HistoryGroupKind::Isolated,
                    time,
                ),
            }
        })
    }
    /// Insert at every cursor with batch policy validation and a checked expansion budget.
    pub fn insert_text(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            if kind == BeforeInputKind::InsertFromComposition {
                return view.ime_commit(text, time);
            }
            if kind == BeforeInputKind::InsertPaste {
                return view.paste(text, time);
            }
            view.require_attachment()?;
            if !view.within_expanded_byte_budget(text.len().checked_mul(view.selection.len())) {
                return view.reject_edit();
            }
            let group = if kind == BeforeInputKind::InsertText
                && !text.contains(['\r', '\n'])
                && text.chars().count() == 1
            {
                HistoryGroupKind::Typing
            } else {
                HistoryGroupKind::Isolated
            };
            if view.ide.completion.is_some() || !view.ide.ghost.is_empty() {
                view.ide.transition = Some(Transition::Typing(text.to_owned()));
            }
            view.insert_batch(text, kind, group, time)
        })
    }
    /// Distribute clipboard rows with the kernel's multi-cursor paste planner.
    pub fn paste(&mut self, text: &str, time: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.require_attachment()?;
            view.insert_batch(
                text,
                BeforeInputKind::InsertPaste,
                HistoryGroupKind::Isolated,
                time,
            )
        })
    }
    fn insert_batch(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        group: HistoryGroupKind,
        time: u64,
    ) -> Result<bool, TransactionError> {
        let count = self.selection.len();
        // Keep logical sites separate until policy has seen each selection.
        // Adjacent replacements can coalesce in the canonical change set.
        if count == 1
            && self.before_input_hook.is_none()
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
        let ranges = self.ide.snippet.targets(&self.selection);
        let count = ranges.len();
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
            return self.reject_edit();
        };
        match self.evaluate_hook_decision(kind, text, &ranges, &proposed) {
            BeforeInputDecision::Reject => return self.reject_edit(),
            BeforeInputDecision::Replace(s) => {
                let Some(v) = distribute(s.as_str()) else {
                    return self.reject_edit();
                };
                proposed = v;
            }
            _ => {}
        }
        let Some(texts) = self.enforce_policy_on_edits(kind, &ranges, proposed) else {
            return self.reject_edit();
        };
        self.replace_many(&ranges, &texts, time, group)
    }
    pub(super) fn replace_many(
        &mut self,
        ranges: &[Range<usize>],
        texts: &[String],
        time: u64,
        group: HistoryGroupKind,
    ) -> Result<bool, TransactionError> {
        if !self.within_expanded_byte_budget(
            texts.iter().try_fold(0usize, |n, s| n.checked_add(s.len())),
        ) {
            return self.reject_edit();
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
            SelectionRange::caret(next.snap_grapheme_ceil(at))
        });
        let primary = if ranges.len() == self.selection.len() {
            self.selection.primary_index()
        } else {
            ranges
                .iter()
                .position(|r| r == &self.selection.primary().range())
                .unwrap_or(0)
        };
        let selection = SelectionSet::from_ranges(carets, primary, &next);
        let handled = self.submit(
            &changes,
            selection,
            time,
            group,
            self.parallel_mapping(ranges, texts),
        )?;
        Ok(handled)
    }
    pub(super) fn after(&self, changes: &ChangeSet) -> Result<Rope, ChangeError> {
        let mut next = self.rope.clone();
        next.apply_change_set(changes)?;
        Ok(next)
    }
    pub(super) fn cancel_preedit(&mut self) {
        if self.input.ime_preedit.is_some() {
            if let Some(g) = self.input.generation {
                if let Ok(mut store) = self.store.try_borrow_mut() {
                    if store.cancel_composition(self.key, g)
                        && let Some(view) = store.view(self.key)
                    {
                        self.store_selection_gen = view.selection_generation();
                    }
                } else {
                    self.pending_cancel_composition = Some(g);
                }
            }
            self.restore_preedit();
        }
    }
    pub(super) fn restore_preedit(&mut self) {
        self.input.linked.clear();
        if let Some(pre) = self.input.ime_preedit.take() {
            let line = self.rope.byte_to_line(pre.anchor_byte);
            self.work.invalidate_lines(line..=line);
        }
        self.sync_ghost_anchor(false);
        self.input.clauses.clear();
        self.input.composition_gen += 1;
        self.needs_layout = true;
        if let Some((f, _)) = self.input.ime_saved_folds.take() {
            self.work.folds_dirty = true;
            self.change_folds(|folds| *folds = f);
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
                let mut store = self
                    .store
                    .try_borrow_mut()
                    .map_err(|_| TransactionError::InvalidHandle)?;
                if !store.cancel_composition(self.key, g) {
                    drop(store);
                    self.synchronize();
                    return Err(TransactionError::InvalidComposition);
                }
                self.store_selection_gen = store.view(self.key).unwrap().selection_generation();
                drop(store);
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
        self.last_commit_result = None;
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
        pre.cursor_utf8 = pre.snapped_cursor();
        let cur_s = pre.cursor_utf8.start;
        let cur_e = pre.cursor_utf8.end;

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
        let mut store = shared
            .try_borrow_mut()
            .map_err(|_| TransactionError::InvalidHandle)?;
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
        self.store_selection_gen = store.view(self.key).unwrap().selection_generation();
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
        self.cancel_selection_drag();
        if self.input.ime_preedit.as_ref().is_none_or(|old| {
            old.awaiting_commit != pre.awaiting_commit
                || old.joins_base_break(&self.rope) != pre.joins_base_break(&self.rope)
        }) {
            if let Some((folds, _)) = self.input.ime_saved_folds.take() {
                self.work.folds_dirty = true;
                self.change_folds(|f| *f = folds);
            }
            let range = pre.replace_range();
            let start =
                self.rope.byte_to_line(range.start) - usize::from(pre.joins_base_break(&self.rope));
            let end = self.rope.byte_to_line(range.end);
            if !pre.awaiting_commit && (start < end || self.viewport.folds().is_line_hidden(start))
            {
                let original = self.viewport.folds().clone();
                self.work.folds_dirty = true;
                self.change_folds(|folds| {
                    folds.fold_all(
                        original
                            .ranges()
                            .filter(|r| r.end_line < start || r.start_line > end)
                            .chain([FoldRange::new(start, end)]),
                    );
                });
                self.input.ime_saved_folds = Some((original, (start < end).then_some(start)));
            }
        }

        self.input.generation = Some(g);
        self.input.linked = linked;
        if self.input.ime_preedit.as_ref().is_none_or(|old| {
            old.replace_range() != pre.replace_range()
                || old.text != pre.text
                || old.awaiting_commit != pre.awaiting_commit
        }) {
            let line = self.rope.byte_to_line(pre.anchor_byte);
            self.work.invalidate_lines(line..=line);
        }
        self.input.ime_preedit = Some(pre);
        self.sync_ghost_anchor(false);
        self.input.clauses.clear();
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
        if self.has_pending_host_proposals()
            || self.input.ime_preedit.is_none()
            || self.composition_generation() != generation
        {
            return Ok(false);
        }
        let matches = self
            .store
            .try_borrow()
            .map_err(|_| TransactionError::InvalidHandle)?
            .view(self.key)
            .is_some_and(|view| self.matches_composition(view.composition()));
        if !matches {
            return Ok(false);
        }
        // Admission must precede synchronization and policy callbacks.
        drop(
            self.store
                .try_borrow_mut()
                .map_err(|_| TransactionError::InvalidHandle)?,
        );
        self.ime_commit(text, time_ms)
    }

    /// Commits finalized IME text at the verified preedit replacement anchor (never duplicating
    /// across unrelated secondary multi-cursors) through [`BeforeInputPolicy`], clearing active
    /// preedit state.
    pub fn ime_commit(&mut self, text: &str, time_ms: u64) -> Result<bool, TransactionError> {
        self.edit_operation(|view| {
            view.require_attachment()?;
            let expected = view.input.ime_preedit.as_ref().and(view.input.generation);
            view.synchronize();
            if expected != view.input.ime_preedit.as_ref().and(view.input.generation) {
                return Err(TransactionError::InvalidComposition);
            }
            if view.input.ime_preedit.is_none() {
                view.ime_begin_or_update(ActivePreedit::new(
                    view.selection.primary().from(),
                    "",
                    0..0,
                ))?;
            }
            let target = view
                .input
                .ime_preedit
                .as_ref()
                .ok_or(TransactionError::InvalidComposition)?
                .replace_range();
            let linked = view.ide.snippet.linked(&view.selection)
                && target == view.selection.primary().range();
            let mut ranges: Vec<_> = view
                .input
                .linked
                .iter()
                .map(|r| r.start.0..r.end.0)
                .collect();
            ranges.insert(
                ranges.partition_point(|r| r.start < target.start),
                target.clone(),
            );
            if linked {
                ranges = view.ide.snippet.targets(&view.selection);
            }
            if !view.within_expanded_byte_budget(text.len().checked_mul(ranges.len())) {
                return view.reject_edit();
            }
            let proposed_initial = vec![text.to_owned(); ranges.len()];
            let effective = match view.evaluate_hook_decision(
                BeforeInputKind::InsertFromComposition,
                text,
                &ranges,
                &proposed_initial,
            ) {
                BeforeInputDecision::Accept => text.to_owned(),
                BeforeInputDecision::Reject => return view.reject_edit(),
                BeforeInputDecision::Replace(rep) => {
                    if !view
                        .within_expanded_byte_budget(rep.as_str().len().checked_mul(ranges.len()))
                    {
                        return view.reject_edit();
                    }
                    rep.as_str().to_owned()
                }
            };
            if !view.within_expanded_byte_budget(effective.len().checked_mul(ranges.len())) {
                return view.reject_edit();
            }
            let Some(final_texts) = view.enforce_policy_on_edits(
                BeforeInputKind::InsertFromComposition,
                &ranges,
                vec![effective; ranges.len()],
            ) else {
                return view.reject_edit();
            };
            let mut store = view
                .store
                .try_borrow_mut()
                .map_err(|_| TransactionError::InvalidHandle)?;
            if !view.matches_composition(
                store
                    .view(view.key)
                    .ok_or(TransactionError::InvalidHandle)?
                    .composition(),
            ) {
                return Err(TransactionError::InvalidComposition);
            }
            let g = view
                .input
                .generation
                .ok_or(TransactionError::InvalidComposition)?;
            let mapping = view.parallel_mapping(&ranges, &final_texts);
            let sites = if linked && ranges.len() > view.selection.len() {
                ranges.as_slice()
            } else {
                &[]
            };
            let (outcome, plan) = store.commit_composition_with_sites(
                view.key,
                g,
                &final_texts[0],
                time_ms,
                sites,
            )?;
            drop(store);
            view.restore_preedit();
            let (changes, selection) = plan.into_parts();
            view.reflect_submission(&outcome, &changes, Some(selection), mapping)?;
            view.record_handled(outcome)
        })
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
        let uniform = (self.ide.snippet.linked(&self.selection) || !self.input.linked.is_empty())
            && ranges.len() > 1;
        let texts = self.rewrite_edits(kind, ranges, proposed)?;
        (!uniform || texts.windows(2).all(|w| w[0] == w[1])).then_some(texts)
    }
    fn rewrite_edits(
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

pub(super) struct RopeInput<'a>(pub(super) &'a Rope);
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

#[cfg(test)]
mod editing_tests {
    use super::*;

    #[test]
    fn recover_mapping_handles_multi_chunk_prefix_and_suffix() {
        let prefix = "alpha-prefix-line\n".repeat(1200);
        let suffix = "omega-suffix-🦀-line\n".repeat(1200);
        let old = Rope::from_text(&format!("{prefix}OLD_MIDDLE{suffix}"));
        let new = Rope::from_text(&format!("{prefix}NEW_MIDDLE_TEXT{suffix}"));
        let desc = recover_mapping(&old, &new);
        assert_eq!(desc.length(), old.len_bytes());
        assert_eq!(desc.new_length(), new.len_bytes());
        let ranges: Vec<_> = desc.iter_changed_ranges().collect();
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].old_from, prefix.len());
        assert_eq!(ranges[0].old_to, prefix.len() + "OLD_MIDDLE".len());
        assert_eq!(ranges[0].new_from, prefix.len());
        assert_eq!(ranges[0].new_to, prefix.len() + "NEW_MIDDLE_TEXT".len());
    }
}
