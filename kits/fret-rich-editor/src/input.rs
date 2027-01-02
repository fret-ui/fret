use super::*;
impl RichEditorView {
    fn document_range(&self) -> Option<[Point; 2]> {
        let state = self.state();
        let start = first(state)?;
        let last = state.editable_at(state.editable_count() - 1)?;
        Some([start, Point::new(last.id(), last.end())])
    }
    fn covers_document(&self, [a, b]: [Point; 2]) -> bool {
        self.document_range()
            .is_some_and(|range| [a, b] == range || [b, a] == range)
    }
    pub(super) fn is_whole_document_selection(&self, [a, b]: [Point; 2]) -> bool {
        self.whole_document_selected && self.covers_document([a, b])
    }
    /// Select the complete root forest, including descendants hidden by folding.
    pub fn select_all(&mut self) -> Result<(), DocError> {
        let [a, b] = self.document_range().ok_or(DocError::InvalidBoundary)?;
        self.set_selection(a, b)?;
        self.whole_document_selected = true;
        Ok(())
    }
    /// Install a directed, visible grapheme selection.
    pub fn set_selection(&mut self, a: Point, b: Point) -> Result<(), DocError> {
        self.update_selection(a, b, Default::default())
    }
    pub(super) fn update_selection(
        &mut self,
        a: Point,
        b: Point,
        mut nav: RichFlowNavigator,
    ) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        for p in [a, b] {
            self.state().native_text().offsets(p)?;
        }
        self.whole_document_selected = false;
        if a == b {
            nav.anchor_affinity = nav.affinity
        }
        let moved =
            self.nav.affinity != nav.affinity || self.nav.anchor_affinity != nav.anchor_affinity;
        self.nav = nav;
        if moved || self.selection != Some([a, b]) {
            self.selection_changed();
            self.selection = Some([a, b]);
            self.ime.selection_gen += 1;
            self.paint_rev += 1;
            self.tokens.changed_selection();
            self.refresh_window();
        }
        self.sync_code(None);
        Ok(())
    }
    pub(super) fn directed(&self) -> Option<DocSelection> {
        self.selection.map(|[a, b]| DocSelection::Text(a, b))
    }
    pub(super) fn after_change(&mut self, old: &DocState, commit: &doc::Commit, undo: bool) {
        self.whole_document_selected = false;
        self.reset_authoring();
        self.rebase_pending(old, commit, undo);
        self.shapes.remap(self.doc.state(), commit, undo);
        self.flow.changed(
            (old, self.doc.state()),
            commit,
            &self.config,
            &self.shapes,
            &self.pool,
            undo,
        );
        self.nav = Default::default();
        self.selection = match self.doc.selection() {
            Some(DocSelection::Text(a, b)) => Some([*a, *b]),
            _ => first(self.state()).map(|p| [p; 2]),
        };
        self.ime.selection_gen += 1;
        self.paint_rev += 1;
        self.tokens.changed_selection();
        self.sync_code(Some((commit, undo)));
        if !self.is_composing() {
            self.refresh_window()
        }
    }
    /// Apply one structural or inline command in the document's undo history.
    pub fn apply(&mut self, step: Step) -> Result<(), DocError> {
        self.whole_document_selected = false;
        self.record([step], |c, before| Ok(c.map_selection(before)))
    }
    pub(super) fn record(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        resolve: impl FnOnce(
            &doc::Commit,
            &Option<DocSelection>,
        ) -> Result<Option<DocSelection>, DocError>,
    ) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        let old = self.doc.snapshot();
        let before = self.directed();
        let commit = self.doc.transact_with_selection(
            steps,
            doc::HistoryPolicy::Record,
            before.clone(),
            |c| resolve(c, &before),
        )?;
        self.after_change(&old, &commit, false);
        Ok(())
    }
    /// Replace the current selection, delegating live source edits to host settlement.
    pub fn insert_text(&mut self, text: &str) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        self.whole_document_selected = false;
        self.replace(self.selection.ok_or(DocError::InvalidBoundary)?, text, None)
    }
    pub(super) fn replace(
        &mut self,
        [a, b]: [Point; 2],
        text: &str,
        after: Option<[usize; 2]>,
    ) -> Result<(), DocError> {
        let old = self.doc.snapshot();
        let commit = if a.block() == b.block() && old.block_by_id(a.block())?.code().is_some() {
            let PromotionOutcome::Mounted(lease) = self.promote(a.block()) else {
                return Err(DocError::CapacityExhausted);
            };
            let rev = self.mounted(a.block()).unwrap().revision().checked_add(1);
            self.settle_source([a, b], lease, text, rev, after)?
        } else {
            self.doc.replace_selection_with_selection(
                DocSelection::Text(a, b),
                doc::DocSlice::text(text),
                self.directed(),
                |c| replacement_selection(c, after),
            )?
        };
        self.after_change(&old, &commit, false);
        self.flow.pending_caret_reveal = true;
        Ok(())
    }
    /// Restore a single document history frame, including embedded sources.
    pub fn undo(&mut self) -> Result<bool, DocError> {
        self.travel(true)
    }
    /// Replay a single history frame.
    pub fn redo(&mut self) -> Result<bool, DocError> {
        self.travel(false)
    }
    fn travel(&mut self, undo: bool) -> Result<bool, DocError> {
        self.whole_document_selected = false;
        let before_selection = self.selection;
        let was_composing = self.cancel_composition();
        let old = self.doc.snapshot();
        let commit = if undo {
            self.doc.undo_commit()?
        } else {
            self.doc.redo_commit()?
        }
        .cloned();
        if let Some(c) = &commit {
            self.after_change(&old, c, undo);
            if self.selection != before_selection {
                self.flow.pending_caret_reveal = true;
            }
        }
        if was_composing {
            self.flush_pending_stream();
        }
        Ok(commit.is_some())
    }
    /// Click the nearest caret or activate a control in the leading margin.
    pub fn click(&mut self, pos: [f32; 2], double: bool) -> Result<PromotionOutcome, DocError> {
        if !geometry::contains(self.flow.bounds, pos) {
            return Err(DocError::InvalidBoundary);
        }
        let (p, affinity, kind) = self.hit(pos).ok_or(DocError::InvalidBoundary)?;
        self.whole_document_selected = false;
        let was_composing = self.cancel_composition();
        let n = self.state().block_by_id(p.block())?;
        if kind == HitKind::Control {
            let kind = match n.kind() {
                Kind::TaskListItem { checked } => Some(Kind::TaskListItem { checked: !*checked }),
                Kind::Toggle { collapsed } => Some(Kind::Toggle {
                    collapsed: !*collapsed,
                }),
                _ => None,
            };
            if let Some(k) = kind {
                self.apply(Step::ConvertBlock(p.block(), k))?;
                if was_composing {
                    self.flush_pending_stream();
                }
                return Ok(PromotionOutcome::NotCode);
            }
        }
        let range = if double && !n.kind().atomic() {
            if let Some(rope) = n.code() {
                fret_editor::word_range_at(rope, p.offset())
            } else if let Some(inline) = n.inline() {
                word_range_in_inline(inline, p.offset())
            } else {
                None
            }
        } else {
            None
        };
        let outcome = self.promote(p.block());
        if outcome != PromotionOutcome::DeferredPromotion {
            let r = range.unwrap_or(p.offset()..p.offset());
            self.update_selection(
                Point::new(p.block(), r.start),
                Point::new(p.block(), r.end),
                RichFlowNavigator {
                    affinity,
                    preferred_x: None,
                    anchor_affinity: affinity,
                },
            )?
        }
        if was_composing {
            self.flush_pending_stream();
        }
        Ok(outcome)
    }
    /// Extend a drag without sorting away its direction.
    pub fn drag(&mut self, pos: [f32; 2]) -> Result<(), DocError> {
        let a = self.selection.ok_or(DocError::InvalidBoundary)?[0];
        let (b, affinity, _) = self.hit(pos).ok_or(DocError::InvalidBoundary)?;
        self.update_selection(
            a,
            b,
            RichFlowNavigator {
                affinity,
                preferred_x: None,
                ..self.nav
            },
        )
    }
}

pub(super) fn replacement_selection(
    c: &doc::Commit,
    after: Option<[usize; 2]>,
) -> Result<Option<DocSelection>, DocError> {
    if let Some([a, b]) = after {
        let native = c.state().native_text();
        Ok(Some(DocSelection::Text(
            native.point_at_utf16(a as u64)?,
            native.point_at_utf16(b as u64)?,
        )))
    } else {
        Ok(c.caret().map(|p| DocSelection::Text(p, p)))
    }
}

fn word_range_in_inline(inline: &doc::InlineContent, offset: usize) -> Option<Range<usize>> {
    const WINDOW_HALF: usize = 256;
    match inline.storage() {
        doc::BlockText::Rope(rope) => {
            let snapped = rope.snap_grapheme_floor(offset);
            let line = rope.byte_to_line(snapped);
            let content = rope.line_content_range(line)?;
            if content.is_empty() {
                return None;
            }
            if content.len() <= WINDOW_HALF * 2 {
                return fret_editor::word_range_at(rope, snapped);
            }
            let clamped = snapped.clamp(content.start, content.end);
            let win_start =
                rope.snap_boundary_floor(clamped.saturating_sub(WINDOW_HALF).max(content.start));
            let win_end =
                rope.snap_boundary_ceil(clamped.saturating_add(WINDOW_HALF).min(content.end));
            let slice = rope.slice(win_start..win_end).ok()?;
            let cow = slice.to_cow();
            fret_editor::word_range_at(&doc::Rope::from_text(&cow), clamped - win_start)
                .map(|r| (win_start + r.start)..(win_start + r.end))
        }
        doc::BlockText::Compact(text) => {
            if text.is_empty() {
                return None;
            }
            let clamped = text.floor_char_boundary(offset.min(text.len()));
            let line_start = text[..clamped].rfind('\n').map_or(0, |i| i + 1);
            let mut line_end = text[clamped..]
                .find('\n')
                .map_or(text.len(), |i| clamped + i);
            if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
                line_end -= 1;
            }
            if line_start >= line_end {
                return None;
            }
            let clamped = clamped.min(line_end);
            let win_start =
                text.floor_char_boundary(clamped.saturating_sub(WINDOW_HALF).max(line_start));
            let win_end =
                text.ceil_char_boundary(clamped.saturating_add(WINDOW_HALF).min(line_end));
            fret_editor::word_range_at(
                &doc::Rope::from_text(&text[win_start..win_end]),
                clamped - win_start,
            )
            .map(|r| (win_start + r.start)..(win_start + r.end))
        }
    }
}
