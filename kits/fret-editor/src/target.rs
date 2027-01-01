//! Public and protected input publications. No live store borrow escapes a mutation.
use super::*;
// Keep native requests tied to the exact window they observed until layout catches up.
pub(super) struct PendingInput {
    stamp: TextInputStamp,
    window: Option<WindowedImeSnapshot>,
    base: usize,
    clauses: Vec<ValidatedClause>,
}
pub(super) struct InputSession {
    pub(super) ime_preedit: Option<ActivePreedit>,
    pub(super) ime_saved_folds: Option<(FoldTree, Option<usize>)>,
    pub(super) generation: Option<CompositionGeneration>,
    pub(super) linked: Vec<Range<DocByte>>,
    pub(super) pending: Option<Box<PendingInput>>,
    pub(super) session: fret_core::text::TextTargetStamp,
    pub(super) selection_gen: u64,
    pub(super) composition_gen: u64,
    pub(super) clauses: Vec<ValidatedClause>,
    pub(super) protected: bool,
}
impl InputSession {
    // A cleared mark still owns a committed range, but no longer splices the display.
    pub(super) fn visible_preedit(&self) -> Option<&ActivePreedit> {
        self.ime_preedit.as_ref().filter(|pre| !pre.awaiting_commit)
    }
}
use TextInputError as Error;
use fret_core::text::{Affinity, SemanticTextRun, Utf16Range, target::*};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(1);
pub(super) fn next_incarnation() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}
use crate::projection::utf16_to_utf8;
#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeEdge {
    Start,
    End,
    Caret,
}
impl RangeEdge {
    fn bias(self) -> Bias {
        match self {
            Self::End => Bias::Left,
            Self::Start | Self::Caret => Bias::Right,
        }
    }
    fn belongs_to(self, span: &Range<usize>, at: usize) -> bool {
        match self {
            Self::Start => span.contains(&at),
            Self::End => span.start < at && at <= span.end,
            Self::Caret => span.start <= at && at <= span.end,
        }
    }
}
impl PreparedViewportSnapshot {
    fn ime(&self) -> WindowedImeSnapshot {
        self.ime_for_selection(self.primary)
    }
    fn ime_for_selection(&self, selection: SelectionRange) -> WindowedImeSnapshot {
        if self.protected {
            return WindowedImeSnapshot::project(
                WindowedImeRequest::new(&Rope::new(), self.revision, SelectionRange::default())
                    .with_caret_rect(self.caret.unwrap_or_default()),
            );
        }
        let mut ime = WindowedImeSnapshot::project(
            WindowedImeRequest::new(&self.rope, self.revision, selection)
                .with_visible_bytes(self.window.clone())
                .with_caret_rect(self.caret.unwrap_or_default())
                .with_preedit(self.preedit.as_ref(), self.mark)
                .with_config(self.projection),
        );
        ime.preedit_ends_chunk = self.preedit.is_some()
            && self.map.semantic.windows(2).any(|pair| {
                let owner = &self.map.cache.slots[pair[0]];
                let next = &self.map.cache.slots[pair[1]];
                owner.line == next.line
                    && owner.chunk + 1 == next.chunk
                    && owner
                        .map
                        .runs
                        .last()
                        .is_some_and(|r| r.kind == TransformKind::Preedit)
            });
        ime
    }
    fn public(&self) -> Result<(), Error> {
        if self.protected {
            Err(Error::Protected)
        } else {
            Ok(())
        }
    }
    fn base(&self) -> usize {
        self.rope
            .byte_to_utf16(self.stamp.content.window_origin_byte)
            .unwrap_or_default()
    }
    fn local_range(&self, range: Utf16Range) -> Result<Utf16Range, Error> {
        self.public()?;
        let base = self.base();
        if range.start > range.end {
            return Err(Error::InvalidBoundary);
        }
        Ok(Utf16Range::new(
            range.start.checked_sub(base).ok_or(Error::OutOfWindow)?,
            range.end.checked_sub(base).ok_or(Error::OutOfWindow)?,
        ))
    }
    fn window_edge(
        &self,
        ime: &WindowedImeSnapshot,
        s: &ParagraphSlot,
        p: usize,
        end: bool,
    ) -> usize {
        let window = ime.window_rope_bytes();
        let edge = if end {
            RangeEdge::End
        } else {
            RangeEdge::Start
        };

        if let Some(pre) = &self.preedit
            && let Some(mark) = ime.preedit_window_bytes()
            && let Some(run) = s
                .map
                .runs
                .iter()
                .find(|v| v.kind == TransformKind::Preedit && edge.belongs_to(&v.display, p))
        {
            let raw = pre.display_range(&self.rope);
            let rel =
                (s.map.preedit_raw(run, p) + raw.start).saturating_sub(ime.preedit_clip_start());
            return ime.mark_edge(mark.start + rel.min(mark.len()), end);
        }
        let doc = s.map.transform_to_doc(DisplayByte(p), edge.bias()).0;
        ime.run_edge(doc.clamp(window.start, window.end), end)
            .unwrap_or_else(|| {
                if doc <= window.start {
                    0
                } else {
                    ime.window_text().len()
                }
            })
    }
    fn display_edge(
        &self,
        ime: &WindowedImeSnapshot,
        s: &ParagraphSlot,
        window_byte: usize,
        edge: RangeEdge,
    ) -> Option<usize> {
        if let Some(pre) = &self.preedit
            && let Some(mark) = ime.preedit_window_bytes()
            && edge.belongs_to(&mark, window_byte)
            && let Some(run) = s.map.runs.iter().find(|r| r.kind == TransformKind::Preedit)
        {
            let raw = window_byte - mark.start + ime.preedit_clip_start();
            return Some(
                s.map
                    .preedit_display(run, raw.saturating_sub(pre.display_range(&self.rope).start)),
            );
        }
        // A deletion leaves two source edges at the same window stop. A
        // range ending there must stop before the hidden source and its inlays.
        let doc = if edge == RangeEdge::End
            && ime
                .preedit_window_bytes()
                .is_some_and(|m| m.is_empty() && m.start == window_byte)
        {
            ime.preedit_replace_rope_bytes()?.start
        } else {
            ime.window_byte_to_rope_byte(window_byte)?
        };
        Some(s.map.doc_to_transform(DocByte(doc), edge.bias()).0)
    }
}
impl EditorView {
    fn live_stamp(&self) -> TextInputStamp {
        self.input
            .pending
            .as_ref()
            .map_or(self.frame.stamp, |p| p.stamp)
    }
    fn live_ime(&self) -> std::borrow::Cow<'_, WindowedImeSnapshot> {
        match self.input.pending.as_ref().and_then(|p| p.window.as_ref()) {
            Some(window) => std::borrow::Cow::Borrowed(window),
            None => std::borrow::Cow::Owned(self.frame.ime()),
        }
    }
    pub(super) fn refresh_input(&mut self) {
        let window = (!self.input.protected).then(|| {
            let mut config = self.config.projection;
            config.max_window_bytes = config.max_window_bytes.min(DEFAULT_MAX_WINDOW_BYTES);
            WindowedImeSnapshot::project(
                WindowedImeRequest::new(&self.rope, self.revision, self.selection.primary())
                    .with_visible_bytes(self.frame.window.clone())
                    .with_preedit(self.input.visible_preedit(), None)
                    .with_config(config),
            )
        });
        let origin = window.as_ref().map_or(0, |w| w.window_rope_bytes().start);
        let stamp = TextInputStamp::new(
            self.input.session,
            TextContentStamp::new(self.doc_id, self.revision, origin)
                .with_window_revision(self.input.composition_gen),
            TextCompositionStamp::new(self.input.selection_gen, self.input.composition_gen),
            TextGeometryStamp::default(),
        );
        self.input.pending = Some(Box::new(PendingInput {
            stamp,
            window,
            base: self.rope.byte_to_utf16(origin).unwrap_or_default(),
            clauses: self.input.clauses.clone(),
        }));
        self.needs_layout = true;
    }
    fn live_base(&self) -> usize {
        self.input
            .pending
            .as_ref()
            .map_or_else(|| self.frame.base(), |p| p.base)
    }
    fn check_public(&self) -> Result<(), Error> {
        if !self.is_attached() {
            return Err(Error::Unavailable);
        }
        if self.input.protected || self.input.pending.is_none() && self.frame.protected {
            return Err(Error::Protected);
        }
        Ok(())
    }
    fn live_range(&self, range: Utf16Range) -> Result<Utf16Range, Error> {
        self.check_public()?;
        if range.start > range.end {
            return Err(Error::InvalidBoundary);
        }
        let base = self.live_base();
        Ok(Utf16Range::new(
            range.start.checked_sub(base).ok_or(Error::OutOfWindow)?,
            range.end.checked_sub(base).ok_or(Error::OutOfWindow)?,
        ))
    }
    fn validate_boundaries(rope: &Rope, range: &Range<usize>) -> Result<(), Error> {
        if [range.start, range.end]
            .into_iter()
            .any(|i| !rope.is_valid_cursor_boundary(i) || rope.snap_grapheme_floor(i) != i)
        {
            return Err(Error::InvalidBoundary);
        }
        Ok(())
    }
    fn original(&self, range: Utf16Range) -> Result<Range<usize>, Error> {
        let r = self.live_range(range)?;
        let range = self
            .live_ime()
            .window_utf16_to_rope_range(r)
            .ok_or(Error::InvalidBoundary)?;
        Self::validate_boundaries(&self.rope, &range)?;
        Ok(range)
    }
    pub(super) fn initialize_target(&mut self) {
        self.input.session = TextTargetStamp::new(next_incarnation(), 1, Default::default());
        self.frame.rope = self.rope.clone();
        self.frame.revision = self.revision;
        self.frame.primary = self.selection.primary();
        self.frame.projection = self.config.projection;
        self.frame.preedit = self.input.visible_preedit().cloned();
        self.freeze_target();
    }
    /// Attach a host-issued target and seat identity.
    pub fn attach_input(&mut self, target: TextTargetStamp) {
        if self.input.session == target {
            return;
        }
        self.rotate_input_session(target);
    }
    pub(super) fn advance_input_session(&mut self) {
        let mut target = self.input.session;
        target.session_gen = target.session_gen.wrapping_add(1);
        self.rotate_input_session(target);
    }
    fn rotate_input_session(&mut self, target: TextTargetStamp) {
        self.ide.pending.clear();
        self.target_life = Rc::new(());
        self.input.session = target;
        self.frame.stamp.target = target;
        if let Some(p) = &mut self.input.pending {
            p.stamp.target = target;
        }
        // Focus can attach the seat during a body press. Only the previous
        // publication's overlay capture belongs to the old attachment.
        if matches!(self.pointer.drag_mode, DragMode::Overlay(_)) {
            self.pointer_up();
        }
        self.frame.hits.clear();
        self.ide.completion.take_if(|s| s.snapshot.is_some());
        self.frame.completion.bounds = None;
        self.published_completion.set(None);
        self.needs_layout = true;
        self.frame.incarnation = next_incarnation();
    }
    /// Suppress all surrounding-text and accessible-text exports immediately.
    pub fn set_protected(&mut self, value: bool) {
        if value == self.input.protected {
            return;
        }
        self.cancel_preedit();
        self.advance_input_session();
        self.input.protected = value;
        if value {
            self.ide.completion = None;
        }
        // Do not re-expose a previously protected publication before a fresh
        // layout. Cancelled marked text must never survive a privacy transition.
        self.frame.prepared_privacy = None;
        for (_, _, layer) in &mut self.extensions.layers {
            layer.invalidate_prepared_text();
        }
        self.frame.map = Default::default();
        self.frame.completion = Default::default();
        self.frame.protected = true;
        self.frame.preedit = None;
        self.frame.clauses.clear();
        self.reset_metrics();
        self.freeze_target();
    }
    pub(super) fn freeze_target(&mut self) {
        self.input.pending = None;
        let f = &mut self.frame;
        f.projection.max_window_bytes = f.projection.max_window_bytes.min(DEFAULT_MAX_WINDOW_BYTES);
        let origin = if f.protected {
            0
        } else if f.preedit.is_some() {
            WindowedImeRequest::new(&f.rope, f.revision, f.primary)
                .with_visible_bytes(f.window.clone())
                .with_preedit(f.preedit.as_ref(), f.mark)
                .with_config(f.projection)
                .origin()
        } else {
            crate::projection::compute_bounded_window_bytes(
                &f.rope,
                f.window.clone(),
                f.primary,
                f.projection.max_window_bytes,
                f.projection,
            )
            .start
        };
        let stamp = TextInputStamp::new(
            self.input.session,
            TextContentStamp::new(self.doc_id, self.revision, origin)
                .with_window_revision(self.input.composition_gen),
            TextCompositionStamp::new(self.input.selection_gen, self.input.composition_gen),
            TextGeometryStamp::new(f.map.cache.generation, f.map.cache.generation),
        );
        if stamp.target != f.stamp.target
            || stamp.content.doc_rev != f.stamp.content.doc_rev
            || stamp.composition != f.stamp.composition
        {
            f.incarnation = next_incarnation();
        }
        f.stamp = stamp;
    }
    /// Bounded display coordinates of the last prepared attachment.
    pub fn prepared_ime_window(&self) -> WindowedImeSnapshot {
        self.frame.ime()
    }
    fn semantic_range(&self) -> Option<Range<usize>> {
        let f = &self.frame;
        let clip = f.regions.code_rect;
        let mut ranges = f.map.rows().filter_map(|slot| {
            let top = clip.y - slot.origin[1];
            let lines = slot.paragraph.visual_lines();
            let first = lines.partition_point(|line| line.y_range.end <= top);
            let end = lines.partition_point(|line| line.y_range.start < top + clip.height);
            if first >= end {
                return None;
            }
            let edge = |at, side| slot.map.transform_to_doc(DisplayByte(at), side).0;
            Some(
                edge(lines[first].bytes.start, Bias::Left)
                    ..edge(lines[end - 1].bytes.end, Bias::Right),
            )
        });
        let first = ranges.next()?;
        Some(first.start..ranges.next_back().unwrap_or(first).end)
    }
    /// Identity of selection, composition and visible source driving semantic
    /// run slicing. Pure screen translation leaves relative geometry reusable.
    pub fn semantic_publication_key(&self) -> (u64, Range<usize>, usize) {
        let f = &self.frame;
        (
            f.incarnation,
            self.semantic_range().unwrap_or(0..0),
            f.stamp.content.window_origin_byte,
        )
    }
    /// Bounded platform surrounding text with reversible document offsets.
    pub fn project_windowed_ime(&mut self, cache: &mut TextLayoutCache) -> WindowedImeSnapshot {
        self.ensure_frame(cache);
        self.frame.ime()
    }
    fn replacement_selection(
        &self,
        range: &Range<usize>,
        raw: &str,
        effective: &str,
        next: &Rope,
        selection: [usize; 2],
    ) -> Result<SelectionRange, Error> {
        let start = self
            .rope
            .byte_to_utf16(range.start)
            .map_err(|_| Error::InvalidBoundary)?;
        let raw_end = start
            .checked_add(raw.encode_utf16().count())
            .ok_or(Error::InvalidBoundary)?;
        let len = effective.encode_utf16().count();
        // A policy rewrite must not turn an invalid stop in the requested splice
        // into a valid one. Include both joins when segmenting the raw edit.
        let requested = if raw == effective {
            None
        } else {
            let changes = ChangeSet::from_edits(
                self.rope.len_bytes(),
                [TextEdit::replace(range.start, range.end, raw)],
            )
            .map_err(|_| Error::InvalidBoundary)?;
            Some(self.after(&changes).map_err(|_| Error::InvalidBoundary)?)
        };
        let endpoint = |rope: &Rope, at| {
            let byte = rope.utf16_to_byte(at).map_err(|_| Error::InvalidBoundary)?;
            Self::validate_boundaries(rope, &(byte..byte))?;
            Ok::<_, Error>(byte)
        };
        let map = |i: usize| -> Result<usize, Error> {
            if let Some(requested) = &requested {
                endpoint(requested, i)?;
            }
            let pos = if i <= start || raw == effective {
                i
            } else if i >= raw_end {
                (start + len)
                    .checked_add(i - raw_end)
                    .ok_or(Error::InvalidBoundary)?
            } else {
                let rel = i - start;
                start
                    + self
                        .before_input_policy
                        .map_strip_utf16_offset(
                            &super::editing::RopeInput(&self.rope),
                            range,
                            raw,
                            rel,
                            len,
                        )
                        .unwrap_or(rel.min(len))
            };
            endpoint(next, pos)
        };
        Ok(SelectionRange::new(map(selection[0])?, map(selection[1])?))
    }
    fn replace_absolute(
        &mut self,
        r: Range<usize>,
        text: &str,
        selection_after: Option<[usize; 2]>,
    ) -> Result<bool, Error> {
        if text.len() > self.config.max_paste_expanded_bytes {
            return Err(Error::Rejected);
        }
        let ranges = [r.clone()];
        let proposed = [text.to_owned()];
        let value = match self.evaluate_hook_decision(
            BeforeInputKind::InsertReplacement,
            text,
            &ranges,
            &proposed,
        ) {
            BeforeInputDecision::Reject => return Err(Error::Rejected),
            BeforeInputDecision::Replace(s)
                if s.as_str().len() > self.config.max_paste_expanded_bytes =>
            {
                return Err(Error::Rejected);
            }
            BeforeInputDecision::Replace(s) => s.as_str().to_owned(),
            _ => text.to_owned(),
        };
        if value.len() > self.config.max_paste_expanded_bytes {
            return Err(Error::Rejected);
        }
        let values = self
            .enforce_policy_on_edits(BeforeInputKind::InsertReplacement, &ranges, vec![value])
            .ok_or(Error::Rejected)?;
        let value = &values[0];
        let cs = ChangeSet::from_edits(
            self.rope.len_bytes(),
            [TextEdit::replace(r.start, r.end, value)],
        )
        .map_err(|_| Error::InvalidBoundary)?;
        let next = self.after(&cs).map_err(|_| Error::InvalidBoundary)?;
        let directed = selection_after
            .map(|positions| self.replacement_selection(&r, text, value, &next, positions))
            .transpose()?;
        let primary = self.selection.primary_index();
        let selection = SelectionSet::from_ranges(
            self.selection.iter().enumerate().map(|(i, s)| {
                if i == primary {
                    if let Some(selection) = directed {
                        return selection;
                    }
                    SelectionRange::caret(next.snap_grapheme_ceil(r.start + value.len()))
                } else {
                    SelectionRange::new(
                        cs.desc().map_pos(s.anchor, MapAssoc::After),
                        cs.desc().map_pos(s.head, MapAssoc::After),
                    )
                }
            }),
            primary,
            &next,
        );
        let handled = self
            .submit(
                &cs,
                selection,
                0,
                HistoryGroupKind::Isolated,
                ide::EditMapping::Ordinary,
            )
            .map_err(|_| Error::Rejected)?;
        Ok(handled)
    }
    fn select_primary(&mut self, a: usize, b: usize) -> Result<(), Error> {
        self.synchronize();
        let shared = Rc::clone(&self.store);
        let mut store = shared.try_borrow_mut().map_err(|_| Error::Unavailable)?;
        let primary = self.selection.primary_index();
        let set = SelectionSet::from_ranges(
            self.selection.iter().enumerate().map(|(i, r)| {
                if i == primary {
                    SelectionRange::new(a, b)
                } else {
                    *r
                }
            }),
            primary,
            &self.rope,
        );
        self.commit_selection(&mut store, set)
            .map_err(|error| match error {
                TransactionError::InvalidComposition => Error::StaleComposition,
                _ => Error::Unavailable,
            })
    }
    fn check_current(&self) -> Result<(), Error> {
        self.check_input_state(true)
    }
    fn check_input_state(&self, require_selection: bool) -> Result<(), Error> {
        let stamp = self.live_stamp();
        let store = self.store.try_borrow().map_err(|_| Error::Unavailable)?;
        let view = store.view(self.key).ok_or(Error::Unavailable)?;
        if view.document() != self.doc {
            return Err(Error::Unavailable);
        }
        let doc = store.document(self.doc).ok_or(Error::Unavailable)?;
        if self.revision != stamp.content.doc_rev
            || doc.revision() != self.revision
            || stamp.content.window_rev != self.input.composition_gen
        {
            return Err(Error::StaleContent);
        }
        if !self.matches_composition(view.composition())
            || require_selection
                && (stamp.composition
                    != TextCompositionStamp::new(
                        self.input.selection_gen,
                        self.input.composition_gen,
                    )
                    || !self.pending_matches(doc.revision(), view)
                        && view.selection() != &self.selection)
        {
            return Err(Error::StaleComposition);
        }
        Ok(())
    }
}
// Keep native precedence order while walking the UTF-8 string only once.
pub(super) fn validate_clauses(
    value: &str,
    clauses: &[PreeditClause],
) -> Result<Vec<ValidatedClause>, Error> {
    let mut endpoints = Vec::with_capacity(2 * clauses.len());
    let mut validated = Vec::with_capacity(clauses.len());
    for (i, &clause) in clauses.iter().enumerate() {
        let r = clause.range();
        if r.start > r.end {
            return Err(Error::InvalidBoundary);
        }
        endpoints.extend([(r.start, i, false), (r.end, i, true)]);
        validated.push(ValidatedClause {
            clause,
            bytes: 0..0,
        });
    }
    endpoints.sort_unstable();
    let mut chars = value.chars();
    let (mut units, mut byte) = (0, 0);
    for (target, i, end) in endpoints {
        while units < target {
            let c = chars.next().ok_or(Error::OutOfWindow)?;
            units += c.len_utf16();
            byte += c.len_utf8();
        }
        if target != units {
            return Err(Error::InvalidBoundary);
        }
        let range = &mut validated[i].bytes;
        if end {
            range.end = byte;
        } else {
            range.start = byte;
        }
    }
    Ok(validated)
}
impl EditorView {
    fn native_bounds(&self, range: Utf16Range, union: bool) -> Result<TextRangeBounds, Error> {
        self.check_public()?;
        if self.input.pending.is_some() {
            return Err(Error::PendingLayout);
        }
        let f = &self.frame;
        let local = f.local_range(range)?;
        let ime = f.ime();
        let text = ime.window_text();
        let mut a = utf16_to_utf8(text, WindowUtf16(local.start))?;
        let b = utf16_to_utf8(text, WindowUtf16(local.end))?;
        if !union || a == b {
            return f.first_native_bounds(&ime, range, a, b);
        }
        // Consume the actual coverage of each shaped line. A missing row must
        // fail the entire extent, even if earlier rows were already resident.
        let mut start = range.start;
        let mut bounds: Option<Rect> = None;
        let mut precision = TextGeometryPrecision::Exact;
        while a < b {
            let rest = &text[a..b];
            let newline = if rest.starts_with("\r\n") {
                2
            } else {
                usize::from(rest.starts_with(['\r', '\n']))
            };
            if newline != 0
                && bounds.is_some()
                && a + newline < b
                && !rest[newline..].starts_with(['\r', '\n'])
            {
                a += newline;
                start += newline;
                continue;
            }
            let end = if newline == 0 { range.end } else { start };
            let line = f.first_native_bounds(
                &ime,
                Utf16Range::new(start, end),
                a,
                if newline == 0 { b } else { a },
            )?;
            if line.precision() == TextGeometryPrecision::Clipped {
                precision = TextGeometryPrecision::Clipped;
            }
            bounds = Some(match bounds {
                Some(previous) => previous
                    .bounding_union(line.rect())
                    .ok_or(Error::PendingLayout)?,
                None => line.rect(),
            });
            let next = line.actual().end + newline;
            if next <= start || next > range.end {
                return Err(Error::PendingLayout);
            }
            a += utf16_to_utf8(rest, WindowUtf16(next - start))?;
            start = next;
        }
        Ok(TextRangeBounds::new(
            bounds.ok_or(Error::PendingLayout)?,
            range,
            precision,
        ))
    }
}

impl PreparedViewportSnapshot {
    fn first_native_bounds(
        &self,
        ime: &WindowedImeSnapshot,
        range: Utf16Range,
        a: usize,
        b: usize,
    ) -> Result<TextRangeBounds, Error> {
        let f = self;
        let text = ime.window_text();
        let start = ime
            .window_byte_to_rope_byte(a)
            .ok_or(Error::InvalidBoundary)?;
        ime.window_byte_to_rope_byte(b)
            .ok_or(Error::InvalidBoundary)?;
        let precision = |rect: Rect| {
            if rect.y < f.regions.code_rect.y + f.top_occlusion_px() {
                TextGeometryPrecision::Clipped
            } else {
                TextGeometryPrecision::Exact
            }
        };
        if a == b && f.preedit.is_none() {
            let affinity = if start == f.primary.head {
                f.primary.affinity
            } else {
                VisualAffinity::Downstream
            };
            let caret = f
                .byte_rect(f.visible_endpoint(start), affinity)
                .ok_or(Error::PendingLayout)?;
            return Ok(TextRangeBounds::new(caret, range, precision(caret)));
        }
        let joined = ime.joined_break_affinity(a);
        let affinity = joined.unwrap_or(VisualAffinity::Downstream);
        let edge = if a == b {
            RangeEdge::Caret
        } else {
            RangeEdge::Start
        };
        let marked = joined.is_none()
            && ime
                .preedit_window_bytes()
                .is_some_and(|m| edge.belongs_to(&m, a));
        let owner = if marked {
            f.preedit.as_ref().map_or(start, |p| p.anchor_byte)
        } else {
            start
        };
        let candidates = f
            .map
            .rows()
            .filter(|s| !marked || s.map.runs.iter().any(|r| r.kind == TransformKind::Preedit));
        if a == b {
            let s = resolve_seam(candidates, owner, affinity, |s| s.source.clone())
                .ok_or(Error::PendingLayout)?;
            let from = f
                .display_edge(ime, s, a, edge)
                .ok_or(Error::InvalidBoundary)?;
            let caret = s
                .display_caret(from, affinity)
                .ok_or(Error::PendingLayout)?;
            return Ok(TextRangeBounds::new(caret, range, precision(caret)));
        }
        for s in candidates.filter(|s| s.source.start <= owner && owner <= s.source.end) {
            let Some(from) = f.display_edge(ime, s, a, edge) else {
                continue;
            };
            let Some(to) = f.display_edge(ime, s, b, RangeEdge::End) else {
                continue;
            };
            let Some(caret) = s.display_caret(from, affinity) else {
                continue;
            };
            if joined == Some(VisualAffinity::Upstream) {
                let actual = Utf16Range::new(range.start, range.end.min(range.start + 2));
                return Ok(TextRangeBounds::new(caret, actual, precision(caret)));
            }
            let Some(line) = s
                .paragraph
                .visual_lines()
                .iter()
                .find(|l| l.bytes.contains(&from))
            else {
                continue;
            };
            let end = to.min(line.bytes.end);
            if end <= from {
                continue;
            }
            if let Some(bounds) = s.paragraph.selection_bounds(s.map.preedit_ink(from..end)) {
                let edge = f.window_edge(ime, s, end, true).clamp(a, b);
                let covered = text
                    .get(a..edge)
                    .ok_or(Error::InvalidBoundary)?
                    .encode_utf16()
                    .count();
                return Ok(TextRangeBounds::new(
                    bounds.translated(s.origin),
                    Utf16Range::new(range.start, range.start + covered),
                    precision(bounds.translated(s.origin)),
                ));
            }
        }
        Err(Error::PendingLayout)
    }
}
impl TextInputTarget for EditorView {
    fn has_composition(&self) -> bool {
        self.input.ime_preedit.is_some()
    }
    fn has_pending_input(&self) -> bool {
        self.has_pending_host_proposals()
    }

    fn retire_surface(&mut self) {
        self.retire_band_layers();
        self.retire_store_state();
        if self.input.ime_preedit.is_some() {
            self.restore_preedit();
        }
        self.life = Rc::new(());
        self.ide.transition = None;
        self.ide.completion = None;
        self.ide.snippet = Default::default();
        self.pointer_up();
        self.blink.focused = false;
        self.input.generation = None;
        self.node = None;
        self.frame = Default::default();
        self.frame.protected = true;
        self.advance_input_session();
        self.freeze_target();
    }

    fn input_status(&self) -> TextInputStatus {
        if !self.is_attached() {
            return TextInputStatus::new(Default::default(), true, true);
        }
        TextInputStatus::new(
            self.live_stamp(),
            self.input.protected || self.input.pending.is_none() && self.frame.protected,
            false,
        )
    }
    fn input_projection(&self) -> TextInputProjection {
        let f = &self.frame;
        let stamp = self.live_stamp();
        let ready = self.input.pending.is_none();
        let caret = if ready {
            f.caret.unwrap_or_default()
        } else {
            Rect::default()
        };
        if !self.is_attached() {
            return TextInputProjection::Protected(ProtectedTextInputProjection::new(
                Default::default(),
                Rect::default(),
                ProtectedTextPurpose::Secret,
            ));
        }
        if self.input.protected || ready && f.protected {
            return TextInputProjection::Protected(ProtectedTextInputProjection::new(
                stamp,
                caret,
                ProtectedTextPurpose::Secret,
            ));
        }
        let ime = self.live_ime();
        let base = self.live_base();
        let first = stamp.content.window_origin_byte;
        let selection = [
            ime.selection_anchor_window_byte(),
            ime.selection_focus_window_byte(),
        ]
        .map(|b| first + b.unwrap_or(ime.selection_window_bytes().start));
        let target = self.input.ime_preedit.as_ref().map_or_else(
            || self.selection.primary().range(),
            ActivePreedit::replace_range,
        );
        let mut p = PublicTextInputProjection::new(
            stamp,
            ime.window_text().to_owned(),
            base,
            selection,
            DEFAULT_MAX_WINDOW_BYTES,
        )
        .expect("bounded UTF-8 window")
        .with_capabilities(true, false)
        .with_document_end(ime.covers_document_end(&self.rope))
        .with_committed_target(Utf16Range::new(
            self.rope.byte_to_utf16(target.start).unwrap(),
            self.rope.byte_to_utf16(target.end).unwrap(),
        ))
        .with_geometry(
            caret,
            ime.composition_rect(),
            !ready
                || ime.is_preedit_clipped()
                || f.caret.is_none()
                || caret.y < f.regions.code_rect.y + f.top_occlusion_px(),
        );
        if self
            .input
            .ime_preedit
            .as_ref()
            .is_some_and(|pre| pre.awaiting_commit)
        {
            p = p.awaiting_commit();
        } else if let Some(r) = ime.marked_range_utf16() {
            let mut clauses = vec![];
            let raw = ime.preedit_window_bytes().expect("marked splice");
            let leading_cr = crate::projection::is_crlf_interior(ime.window_text(), raw.start);
            let trailing_lf = crate::projection::is_crlf_interior(ime.window_text(), raw.end);
            if !ime.is_preedit_clipped() {
                let delta = usize::from(leading_cr);
                let source = self
                    .input
                    .pending
                    .as_ref()
                    .map_or(&f.clauses, |p| &p.clauses);
                clauses.extend(source.iter().map(|ValidatedClause { clause, .. }| {
                    let range = clause.range();
                    PreeditClause::new(
                        Utf16Range::new(range.start + delta, range.end + delta),
                        clause.style(),
                        clause.underline(),
                    )
                }));
            }
            let mut mark = MarkedRange::new(Utf16Range::new(r.start + base, r.end + base), clauses)
                .with_crlf_seam(leading_cr, trailing_lf);
            if ime.is_preedit_clipped() {
                mark = mark.with_clipped_start_byte(ime.preedit_clip_start());
            }
            p = p
                .with_marked(mark)
                .expect("validated clauses relative to the projected mark");
        }
        TextInputProjection::Public(p)
    }
    fn text_for_range(&self, range: Utf16Range) -> Result<TextInputWindowSlice, Error> {
        let r = self.live_range(range)?;
        let ime = self.live_ime();
        let t = ime.window_text();
        let a = utf16_to_utf8(t, WindowUtf16(r.start))?;
        let b = utf16_to_utf8(t, WindowUtf16(r.end))?;
        if [a, b]
            .into_iter()
            .any(|i| crate::projection::is_crlf_interior(t, i))
        {
            return Err(Error::InvalidBoundary);
        }
        Ok(TextInputWindowSlice::new(t[a..b].to_owned(), range))
    }
    fn bounds_for_range(&self, range: Utf16Range) -> Result<TextRangeBounds, Error> {
        self.native_bounds(range, false)
    }
    fn union_bounds_for_range(&self, range: Utf16Range) -> Result<TextRangeBounds, Error> {
        self.native_bounds(range, true)
    }
    fn nearest_position_at_point(&self, [x, y]: [f32; 2]) -> Result<TextHitPosition, Error> {
        let rect = self.frame.regions.code_rect;
        let right = (rect.x + rect.width).next_down();
        let bottom = (rect.y + rect.height).next_down();
        if self.input.pending.is_some() || right < rect.x || bottom < rect.y {
            return self.position_at_point([x, y]);
        }
        self.position_at_point([x.clamp(rect.x, right), y.clamp(rect.y, bottom)])
    }
    fn position_at_point(&self, pos: [f32; 2]) -> Result<TextHitPosition, Error> {
        let f = &self.frame;
        self.check_public()?;
        if self.input.pending.is_some() {
            return Err(Error::PendingLayout);
        }
        let EditorViewHit::Text { byte, affinity, .. } = f.hit_test(pos) else {
            return Err(Error::OutOfWindow);
        };
        let ime = f.ime();
        let window_byte = if let Some(pre) = &f.preedit
            && let Some(mark) = ime.preedit_window_bytes()
            && let Some(s) = f.nearest(pos)
            && let Some(hit) = s.hit(pos)
        {
            let at = hit.byte_offset;
            let run = s.map.runs.iter().find(|r| r.kind == TransformKind::Preedit);
            if let Some(run) = run.filter(|r| RangeEdge::Caret.belongs_to(&r.display, at)) {
                let raw = pre.display_range(&f.rope).start + s.map.preedit_raw(run, at);
                mark.start + raw.saturating_sub(ime.preedit_clip_start()).min(mark.len())
            } else {
                // A pure insertion gives the prefix and suffix the same document
                // byte. Prefer the physical side of the mark or slice seam.
                let end = match run {
                    Some(r) => at < r.display.start,
                    None if at == 0 || byte == s.source.start => false,
                    None if at == s.map.text.len() || byte == s.source.end => true,
                    None => affinity == VisualAffinity::Upstream,
                };
                ime.run_edge(byte, end).ok_or(Error::OutOfWindow)?
            }
        } else {
            ime.rope_byte_to_window_byte(byte)
                .ok_or(Error::OutOfWindow)?
        };
        let units = ime
            .window_text()
            .get(..window_byte)
            .ok_or(Error::InvalidBoundary)?
            .encode_utf16()
            .count();
        let affinity = ime.joined_break_affinity(window_byte).unwrap_or(affinity);
        Ok(TextHitPosition::new(
            units + f.base(),
            if affinity == VisualAffinity::Downstream {
                Affinity::Downstream
            } else {
                Affinity::Upstream
            },
            TextGeometryPrecision::Exact,
        ))
    }
    fn apply_input(&mut self, request: TextInputRequest) -> Result<TextInputOutcome, Error> {
        use TextInputRequest::*;
        // All stamped writes need exclusive access, even those that only change
        // the mark. Release the guard before entering the store transaction.
        drop(
            self.store
                .try_borrow_mut()
                .map_err(|_| Error::Unavailable)?,
        );
        if self.has_pending_input() && !matches!(request, CancelComposition { .. }) {
            return Err(Error::Rejected);
        }
        // Absolute ranges survive selection motion, but still name the published preedit window.
        self.check_input_state(!matches!(request, ReplaceRange { .. }))?;
        let resolved = request.resolve_for_input(self.live_stamp(), self.has_composition());
        let Some(request) = resolved? else {
            return Ok(TextInputOutcome::Unchanged);
        };
        match request {
            TypeText { text, time_ns, .. } => {
                return self.stamped_write(|view| {
                    view.insert_text(
                        text.as_str(),
                        BeforeInputKind::InsertText,
                        time_ns / 1_000_000,
                    )
                    .map_err(|_| Error::Rejected)
                });
            }
            InsertText { text, .. } => {
                return self.stamped_write(|view| {
                    if view.input.ime_preedit.is_some() {
                        view.ime_commit(text.as_str(), 0)
                            .map_err(|_| Error::Rejected)
                    } else if view.ide.snippet.linked(&view.selection) {
                        view.insert_text(text.as_str(), BeforeInputKind::InsertReplacement, 0)
                            .map_err(|_| Error::Rejected)
                    } else {
                        view.replace_absolute(view.selection.primary().range(), text.as_str(), None)
                    }
                });
            }
            ReplaceRange {
                range_utf16,
                text,
                selection_after_utf16,
                ..
            } => {
                let range = self.original(range_utf16)?;
                self.synchronize();
                return self.stamped_write(|view| {
                    view.replace_absolute(range, text.as_str(), selection_after_utf16)
                });
            }
            SetSelection {
                selection_utf16: [a, b],
                ..
            } => {
                let r = self.original(Utf16Range::new(a.min(b), a.max(b)))?;
                if a <= b {
                    self.select_primary(r.start, r.end)?
                } else {
                    self.select_primary(r.end, r.start)?
                }
            }
            SetMarkedText {
                replace_range_utf16,
                text,
                relative_selection_utf16: [a, b],
                clauses,
                ..
            } => {
                let value = text.as_str();
                if value.len() > self.config.max_paste_expanded_bytes {
                    return Err(Error::Rejected);
                }
                let start = utf16_to_utf8(value, WindowUtf16(a.min(b)))?;
                let end = utf16_to_utf8(value, WindowUtf16(a.max(b)))?;
                let validated = validate_clauses(value, &clauses)?;
                let r = if let Some(range) = replace_range_utf16 {
                    self.original(range)?
                } else {
                    self.input.ime_preedit.as_ref().map_or(
                        self.selection.primary().range(),
                        ActivePreedit::replace_range,
                    )
                };
                let mut pre = ActivePreedit::new(r.start, value, start..end).with_replace_range(r);
                pre.reversed = a > b;
                self.ime_begin_or_update(pre).map_err(|_| Error::Rejected)?;
                self.input.clauses = validated;
            }
            CommitComposition { text, .. } => {
                if self.input.ime_preedit.is_none() {
                    return Err(Error::StaleComposition);
                }
                return self.stamped_write(|v| {
                    v.ime_commit(text.as_str(), 0).map_err(|_| Error::Rejected)
                });
            }
            UnmarkText { expected } => {
                let text = self
                    .input
                    .ime_preedit
                    .as_ref()
                    .filter(|pre| !pre.awaiting_commit)
                    .ok_or(Error::StaleComposition)?
                    .text
                    .clone();
                if text.is_empty() {
                    return self.apply_input(CancelComposition { expected });
                }
                return self.stamped_write(|v| v.ime_commit(&text, 0).map_err(|_| Error::Rejected));
            }
            ClearMarkedText { .. } => {
                let Some(pre) = self.input.visible_preedit() else {
                    return Ok(TextInputOutcome::Unchanged);
                };
                let range = pre.replace_range();
                let mut pending =
                    ActivePreedit::new(range.start, "", 0..0).with_replace_range(range);
                pending.awaiting_commit = true;
                self.ime_begin_or_update(pending)
                    .map_err(|_| Error::StaleComposition)?;
            }
            CancelComposition { .. } => {
                if self.input.ime_preedit.is_none() {
                    return Ok(TextInputOutcome::Unchanged);
                }
                self.ime_set_preedit(None)
                    .map_err(|_| Error::StaleComposition)?;
            }
            DeleteSurrounding {
                before_bytes,
                after_bytes,
                ..
            } => {
                self.check_public()?;
                let ime = self.live_ime();
                let anchor = ime
                    .selection_anchor_window_byte()
                    .ok_or(Error::OutOfWindow)?;
                let focus = ime
                    .selection_focus_window_byte()
                    .ok_or(Error::OutOfWindow)?;
                let a = anchor
                    .min(focus)
                    .checked_sub(before_bytes)
                    .ok_or(Error::InvalidBoundary)?;
                let b = anchor
                    .max(focus)
                    .checked_add(after_bytes)
                    .ok_or(Error::InvalidBoundary)?;
                let (lo, hi) = (anchor.min(focus), anchor.max(focus));
                let mut spans = Vec::with_capacity(2);
                for span in [a..lo, hi..b] {
                    if !span.is_empty() {
                        let range = ime
                            .translate_window_edit(span)
                            .ok_or(Error::InvalidBoundary)?;
                        Self::validate_boundaries(&self.rope, &range)?;
                        spans.push(range);
                    }
                }
                if spans.is_empty() {
                    return Ok(TextInputOutcome::Unchanged);
                }
                drop(ime);
                let cs = ChangeSet::from_edits(
                    self.rope.len_bytes(),
                    spans.iter().map(|r| TextEdit::delete(r.start, r.end)),
                )
                .map_err(|_| Error::InvalidBoundary)?;
                let next = self.after(&cs).map_err(|_| Error::InvalidBoundary)?;
                // SelectionSet::map snaps endpoints. Reject a seam that would move
                // either directed endpoint before consulting policy or publishing.
                let primary = self.selection.primary();
                let mapped = |pos| cs.desc().map_pos(pos, MapAssoc::After);
                Self::validate_boundaries(&next, &(mapped(primary.anchor)..mapped(primary.head)))?;
                return self.stamped_write(|v| {
                    let kind = if before_bytes > 0 {
                        BeforeInputKind::DeleteContentBackward
                    } else {
                        BeforeInputKind::DeleteContentForward
                    };
                    let empty = vec![String::new(); spans.len()];
                    if !matches!(
                        v.evaluate_hook_decision(kind, "", &spans, &empty),
                        BeforeInputDecision::Accept
                    ) || !v
                        .enforce_policy_on_edits(kind, &spans, empty)
                        .is_some_and(|texts| texts.iter().all(String::is_empty))
                    {
                        return Err(Error::Rejected);
                    }
                    let selection = v.selection.map(cs.desc(), MapAssoc::After, &next);
                    v.submit(
                        &cs,
                        selection,
                        0,
                        HistoryGroupKind::Isolated,
                        ide::EditMapping::Ordinary,
                    )
                    .map_err(|_| Error::Rejected)
                });
            }
            _ => return Err(Error::Rejected),
        }
        self.refresh_input();
        Ok(TextInputOutcome::Applied)
    }
}
impl EditorView {
    fn stamped_write(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<bool, Error>,
    ) -> Result<TextInputOutcome, Error> {
        self.last_commit_result = None;
        let handled = op(self)?;
        if !handled
            && matches!(
                self.last_commit_result,
                Some(Ok(TransactionOutcome::Rejected))
            )
        {
            return Err(Error::Rejected);
        }
        self.refresh_input();
        Ok(match self.last_commit_result {
            Some(Ok(TransactionOutcome::Proposed(_))) => TextInputOutcome::Pending,
            Some(Ok(TransactionOutcome::Unchanged)) => TextInputOutcome::Unchanged,
            _ if handled => TextInputOutcome::Applied,
            _ => TextInputOutcome::Unchanged,
        })
    }
}
struct AccessibleRun {
    key: u64,
    placeholder: bool,
    line: usize,
    visual: usize,
    doc: Range<usize>,
    run: SemanticTextRun,
}
struct Publication {
    ime: WindowedImeSnapshot,
    runs: Vec<AccessibleRun>,
}
impl Publication {
    fn endpoint_index(
        ime: &WindowedImeSnapshot,
        runs: &[AccessibleRun],
        byte: usize,
        affinity: VisualAffinity,
    ) -> Option<usize> {
        ime.resolve_endpoint(
            (0..runs.len()).filter(|&i| !runs[i].placeholder),
            byte,
            affinity,
            |&i| runs[i].run.bytes(),
        )
        .or_else(|| {
            runs.iter()
                .position(|r| r.placeholder && r.run.bytes().start == byte)
        })
    }
    fn endpoint(&self, byte: usize, affinity: VisualAffinity) -> Option<(u64, usize)> {
        let r = &self.runs[Self::endpoint_index(&self.ime, &self.runs, byte, affinity)?];
        let mut at = r.run.bytes().start;
        for (i, &n) in r.run.lengths().iter().enumerate() {
            if at >= byte {
                return Some((r.key, i));
            }
            at += n as usize;
        }
        Some((r.key, r.run.lengths().len()))
    }
    fn byte(&self, (key, i): (u64, usize)) -> Result<usize, Error> {
        let r = &self
            .runs
            .iter()
            .find(|r| r.key == key)
            .ok_or(Error::OutOfWindow)?;
        if r.placeholder {
            return (i <= 1)
                .then_some(r.doc.start)
                .ok_or(Error::InvalidBoundary);
        }
        let r = &r.run;
        let p = r.bytes().start
            + r.lengths()
                .get(..i)
                .ok_or(Error::InvalidBoundary)?
                .iter()
                .map(|n| *n as usize)
                .sum::<usize>();
        self.ime
            .window_byte_to_rope_byte(p)
            .ok_or(Error::InvalidBoundary)
    }
}
/// Maps one shaped visual run into the bounded, unexpanded native window.
struct SemanticLine<'a> {
    frame: &'a PreparedViewportSnapshot,
    ime: &'a WindowedImeSnapshot,
    slot: &'a ParagraphSlot,
    original: &'a SemanticTextRun,
    index: usize,
    first: usize,
    accesskit: bool,
}
impl SemanticLine<'_> {
    fn edge(&self, segment: Option<&TransformRun>, p: usize, end: bool) -> usize {
        let (s, ime) = (self.slot, self.ime);
        let window = ime.window_rope_bytes();
        if let Some(seg) = segment {
            if seg.kind == TransformKind::Preedit
                && let Some(mark) = ime.preedit_window_bytes()
                && let Some(pre) = &self.frame.preedit
            {
                let raw = pre.display_range(&self.frame.rope).start + s.map.preedit_raw(seg, p);
                return ime.mark_edge(
                    mark.start + raw.saturating_sub(ime.preedit_clip_start()).min(mark.len()),
                    end,
                );
            }
            let byte = if seg.kind == TransformKind::Text {
                seg.doc.start + p - seg.display.start
            } else if p == seg.display.start {
                seg.doc.start
            } else {
                seg.doc.end
            };
            return ime
                .run_edge(byte.clamp(window.start, window.end), end)
                .unwrap_or_default();
        }
        self.frame.window_edge(ime, s, p, end)
    }
    fn fragment(
        &self,
        part: Range<usize>,
        segment: Option<&TransformRun>,
    ) -> Option<AccessibleRun> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let (s, ime, original) = (self.slot, self.ime, self.original);
        let kind = segment.map_or(TransformKind::Text, |r| r.kind);
        if matches!(kind, TransformKind::Inlay | TransformKind::Ghost) {
            return None;
        }
        let fold = kind == TransformKind::Fold;
        let placeholder = fold && self.accesskit;
        if fold
            && (!part.contains(&(segment?.display.start + 1))
                || !self.accesskit && !s.source.is_empty())
        {
            return None;
        }
        let doc_edge = |p, end| {
            s.map
                .transform_to_doc(DisplayByte(p), if end { Bias::Left } else { Bias::Right })
                .0
        };
        // An empty header still owns a text stop before the ellipsis. The
        // window has no placeholder bytes, so expose just that stop there.
        let doc = if fold && !placeholder {
            s.source.clone()
        } else if let Some(seg) = segment
            && !matches!(seg.kind, TransformKind::Text)
        {
            seg.doc.clone()
        } else {
            doc_edge(part.start, false)..doc_edge(part.end, true)
        };
        let edge = |p, end| self.edge(segment, p, end);
        let start = if fold {
            edge(segment?.display.start, false)
        } else {
            edge(part.start, false)
        };
        let end = if fold { start } else { edge(part.end, true) };
        let text = ime.window_text().get(start..end)?;
        let mut bounds = original.bounds();
        // When the selection fills the window exactly, a line can touch it
        // at just one endpoint. Keep that caret stop without exporting text
        // from outside the window (including across a hard line break).
        let doc = if !fold && text.is_empty() && !part.is_empty() {
            if self.frame.preedit.is_some()
                || ![
                    ime.selection_anchor_window_byte(),
                    ime.selection_focus_window_byte(),
                ]
                .contains(&Some(start))
            {
                return None;
            }
            let window = ime.window_rope_bytes();
            let (byte, display, affinity) = if doc.start == window.end {
                (doc.start, part.start, VisualAffinity::Downstream)
            } else if doc.end == window.start {
                (doc.end, part.end, VisualAffinity::Upstream)
            } else {
                return None;
            };
            bounds = s.display_caret(display, affinity)?;
            bounds.width = 0.;
            byte..byte
        } else {
            doc
        };
        let mut positions = Vec::new();
        let mut widths = Vec::new();
        let mut lengths = Vec::new();
        let mut cursor = start;
        let mut p = original.bytes().start;
        for (i, &n) in original.lengths().iter().enumerate() {
            let from = p;
            p += n as usize;
            if p <= part.start || from >= part.end {
                continue;
            }
            let next = edge(p.min(part.end), true).clamp(cursor, end);
            if !placeholder
                && next > cursor
                && next - cursor <= 255
                && ime.window_text().is_char_boundary(next)
            {
                lengths.push((next - cursor) as u8);
                positions.push(original.positions()[i]);
                widths.push(original.widths()[i]);
                cursor = next;
            }
        }
        if cursor != end {
            return None;
        }
        if fold && !placeholder {
            bounds.width = 0.;
        } else if placeholder {
            lengths.push(3);
            positions.push(0.);
            if let Some(rect) = s.paragraph.selection_bounds(part.clone()) {
                bounds = rect.translated(s.origin);
            }
            widths.push(bounds.width);
        } else if part != original.bytes() && !positions.is_empty() {
            let left = positions.iter().copied().fold(f32::INFINITY, f32::min);
            let right = positions
                .iter()
                .zip(&widths)
                .map(|(p, w)| p + w)
                .fold(left, f32::max);
            bounds.x += left;
            bounds.width = right - left;
            for x in &mut positions {
                *x -= left;
            }
        }
        let mut identity = DefaultHasher::new();
        (
            s.line, s.chunk, self.index, &doc, &part, kind as u8, &lengths,
        )
            .hash(&mut identity);
        let word_starts = crate::projection::compute_cluster_word_starts(
            if placeholder { "…" } else { text },
            &lengths,
        );
        let run = SemanticTextRun::new(start..end, original.line(), bounds, original.direction())
            .with_clusters(lengths, word_starts, positions, widths)
            .with_hard_break(original.hard_break() && original.bytes().end == part.end);
        Some(AccessibleRun {
            key: identity.finish(),
            placeholder,
            line: s.line,
            visual: s.visual_start + run.line() - self.first,
            doc,
            run,
        })
    }
}
impl PreparedViewportSnapshot {
    fn publication(&self, accesskit: bool) -> Publication {
        let mut selection = self.primary;
        if self.preedit.is_none() {
            selection.anchor = self.visible_endpoint(selection.anchor);
            selection.head = self.visible_endpoint(selection.head);
        }
        self.publication_in(accesskit, self.ime_for_selection(selection), selection)
    }
    fn publication_in(
        &self,
        accesskit: bool,
        ime: WindowedImeSnapshot,
        selection: SelectionRange,
    ) -> Publication {
        let mut runs = Vec::new();
        let mut base = 0;
        let mut scratch = Vec::new();
        if !self.protected {
            for s in self.map.semantic_rows() {
                let window = ime.window_rope_bytes();
                if s.source.start > window.end || s.source.end < window.start {
                    continue;
                }
                let first = base;
                base = s
                    .paragraph
                    .collect_semantic_runs_at_line(s.origin, base, &mut scratch);
                let synthetic_only = s.source.is_empty()
                    && !s.map.runs.is_empty()
                    && s.map
                        .runs
                        .iter()
                        .all(|run| matches!(run.kind, TransformKind::Ghost | TransformKind::Inlay));
                for (index, original) in scratch.drain(..).enumerate() {
                    // The byte-window API groups contiguous source and preedit fragments on
                    // one visual line. AccessKit needs distinct identities for each transform.
                    let line = SemanticLine {
                        frame: self,
                        ime: &ime,
                        slot: s,
                        original: &original,
                        index,
                        first,
                        accesskit,
                    };
                    if synthetic_only {
                        // A logical empty line owns one caret stop even when a
                        // synthetic label wraps into multiple visual lines.
                        if index == 0
                            && let Some(mut stop) = line.fragment(0..0, None)
                        {
                            let affinity = if selection.head == s.source.start {
                                selection.affinity
                            } else {
                                VisualAffinity::Downstream
                            };
                            let (bounds, row) = s
                                .caret_line(s.source.start, affinity)
                                .unwrap_or((original.bounds(), 0));
                            stop.visual = s.visual_start + row;
                            stop.run = stop.run.with_line(first + row);
                            stop.run = stop.run.with_bounds(Rect {
                                width: 0.,
                                ..bounds
                            });
                            runs.push(stop);
                        }
                        continue;
                    }
                    if original.bytes().is_empty()
                        || !accesskit
                            && !s.map.runs.iter().any(|r| {
                                matches!(
                                    r.kind,
                                    TransformKind::Inlay
                                        | TransformKind::Ghost
                                        | TransformKind::Fold
                                )
                            })
                    {
                        runs.extend(line.fragment(original.bytes(), None));
                    } else {
                        let from = s
                            .map
                            .runs
                            .partition_point(|r| r.display.end <= original.bytes().start);
                        for seg in &s.map.runs[from..] {
                            if seg.display.start >= original.bytes().end {
                                break;
                            }
                            let part = seg.display.start.max(original.bytes().start)
                                ..seg.display.end.min(original.bytes().end);
                            if !part.is_empty() {
                                runs.extend(line.fragment(part, Some(seg)));
                            }
                        }
                    }
                }
            }
        }
        let limit = self.projection.max_runs;
        if runs.len() > limit {
            let focus = ime.selection_focus_window_byte().unwrap_or_default();
            let pos = Publication::endpoint_index(&ime, &runs, focus, self.primary.affinity)
                .unwrap_or_else(|| runs.partition_point(|r| r.run.bytes().end < focus));
            let mut start = pos.saturating_sub(limit / 2).min(runs.len() - limit);
            // Reserve the far edge of the focus window for the anchor. Both
            // endpoints stay addressable even with only two runs available.
            if limit > 1
                && let Some(anchor) = ime.selection_anchor_window_byte().and_then(|b| {
                    Publication::endpoint_index(&ime, &runs, b, self.primary.affinity)
                })
            {
                if anchor < start {
                    runs.swap(anchor, start);
                } else if anchor >= start + limit {
                    if pos == start + limit - 1 {
                        start += 1;
                    }
                    runs.swap(anchor, start + limit - 1);
                }
            }
            runs.drain(..start);
            runs.truncate(limit);
        }
        Publication { ime, runs }
    }
}
impl EditorView {
    /// Visit bounded viewport text in full display byte coordinates. The
    /// semantic window can slide independently of the native caret window.
    /// Set `split_transforms` to give tabs and preedit separate fragments.
    /// A focused editor also retains addressable selection endpoints in the
    /// remaining budget, even when their rows are outside the viewport.
    pub fn visit_viewport_text_runs(
        &self,
        split_transforms: bool,
        mut visit: impl FnMut(SemanticTextRun, &str),
    ) {
        let f = &self.frame;
        if f.protected || self.input.pending.is_some() || !self.is_attached() {
            return;
        }
        let Some(visible) = self.semantic_range() else {
            return;
        };
        let primary = f.primary;
        let contains = |p| visible.start <= p && p <= visible.end;
        let range = f.preedit.as_ref().map(ActivePreedit::replace_range);
        let mark_visible = range.as_ref().is_some_and(|r| contains(r.start));
        let selection = if mark_visible || contains(primary.head) && contains(primary.anchor) {
            primary
        } else {
            SelectionRange::caret(visible.start + visible.len() / 2)
        };
        let ime = WindowedImeSnapshot::project(
            WindowedImeRequest::new(&f.rope, f.revision, selection)
                .with_visible_bytes(visible.clone())
                .with_preedit(f.preedit.as_ref().filter(|_| mark_visible), f.mark)
                .with_config(f.projection),
        );
        let p = f.publication_in(split_transforms, ime, selection);
        let mut runs = Vec::new();
        let mut remaining = f.projection.max_window_bytes;
        for piece in p.runs {
            if piece.placeholder
                || piece.doc.end < visible.start
                || piece.doc.start > visible.end
                || piece.run.bounds().y + piece.run.bounds().height <= f.regions.code_rect.y
                || piece.run.bounds().y >= f.regions.code_rect.y + f.regions.code_rect.height
            {
                continue;
            }
            let mut run = piece.run;
            let text = &p.ime.window_text()[run.bytes()];
            let Some(mut start) = p.ime.window_to_display_byte(run.bytes().start) else {
                continue;
            };
            if !mark_visible
                && let Some(pre) = &f.preedit
                && start >= pre.replace_range().end
            {
                start = start - pre.replace_range().len() + pre.text.len();
            }
            run = run.with_bytes(start..start + text.len());
            remaining -= text.len();
            runs.push((run, text));
        }
        let pins;
        if self.is_focused()
            && runs.len() < f.projection.max_runs
            && (!contains(primary.head) || !contains(primary.anchor))
        {
            pins = f.publication(split_transforms);
            let endpoints = [
                pins.ime.selection_focus_window_byte(),
                pins.ime.selection_anchor_window_byte(),
            ]
            .map(|at| {
                at.and_then(|offset| {
                    Publication::endpoint_index(&pins.ime, &pins.runs, offset, primary.affinity)
                })
            });
            for (index, pin) in pins.runs.into_iter().enumerate() {
                if runs.len() == f.projection.max_runs {
                    break;
                }
                if !endpoints.contains(&Some(index)) {
                    continue;
                }
                if pin.placeholder || pin.run.bytes().len() > remaining {
                    continue;
                }
                let Some(start) = pins.ime.window_to_display_byte(pin.run.bytes().start) else {
                    continue;
                };
                let text = &pins.ime.window_text()[pin.run.bytes()];
                let end = start + text.len();
                if runs.iter().any(|(r, _)| {
                    r.bytes().start == start || r.bytes().start < end && start < r.bytes().end
                }) {
                    continue;
                }
                let run = pin.run.with_bytes(start..end);
                remaining -= text.len();
                runs.push((run, text));
            }
            runs.sort_by_key(|(r, _)| r.bytes().start);
        }
        for (run, text) in runs {
            visit(run, text);
        }
    }
    /// Window descriptors for hosts exposing byte-based selection APIs.
    pub fn project_windowed_a11y(&mut self, cache: &mut TextLayoutCache) -> WindowedA11yProjection {
        self.ensure_frame(cache);
        let p = self.frame.publication(false);
        let runs = p
            .runs
            .into_iter()
            .map(|s| {
                let r = s.run;
                let window_bytes = r.bytes();
                let bounds = r.bounds();
                let direction = r.direction();
                let hard_break = r.hard_break();
                let (character_lengths, word_starts, character_positions, character_widths) =
                    r.into_clusters();
                WindowedTextRun {
                    doc_line: s.line,
                    visual_line: s.visual,
                    window_bytes,
                    rope_bytes: s.doc,
                    bounds,
                    direction,
                    character_lengths,
                    character_positions,
                    character_widths,
                    word_starts,
                    hard_break,
                }
            })
            .collect();
        WindowedA11yProjection::new(p.ime, runs)
    }
}
fn withdrawn_meta() -> TextA11yProjectionMeta {
    TextA11yProjectionMeta::new(Default::default(), 0, Rect::default()).with_protected(true)
}
impl TextA11ySource for EditorView {
    fn try_a11y_meta(&self) -> Option<TextA11yProjectionMeta> {
        let f = &self.frame;
        Some(if self.read_attachment().ok()?.is_none() {
            withdrawn_meta()
        } else {
            TextA11yProjectionMeta::new(f.stamp, f.incarnation, f.regions.code_rect)
                .with_windowed(true)
                .with_multiline(true)
                .with_set_value(false)
                .with_protected(f.protected)
        })
    }
    fn a11y_meta(&self) -> TextA11yProjectionMeta {
        self.try_a11y_meta().unwrap_or_else(withdrawn_meta)
    }
    fn visit_a11y_runs(&self, visit: &mut dyn FnMut(TextA11yRunRef<'_>)) {
        if self.frame.protected || self.input.pending.is_some() || !self.is_attached() {
            return;
        }
        let p = self.frame.publication(true);
        for r in &p.runs {
            visit(TextA11yRunRef::new(
                r.key,
                if r.placeholder {
                    "…"
                } else {
                    &p.ime.window_text()[r.run.bytes()]
                },
                &r.run,
            ));
        }
    }
    fn a11y_selection(&self) -> Option<TextA11ySelection> {
        if self.frame.protected || self.input.pending.is_some() || !self.is_attached() {
            return None;
        }
        let p = self.frame.publication(true);
        let endpoint = |byte| p.endpoint(byte, self.frame.primary.affinity);
        let focus = p.ime.selection_focus_window_byte().and_then(endpoint);
        let anchor = p.ime.selection_anchor_window_byte().and_then(endpoint);
        // A clipped endpoint must not erase the other, addressable caret.
        Some(TextA11ySelection::new(anchor.or(focus)?, focus.or(anchor)?))
    }
    fn apply_a11y_action(&mut self, action: TextA11yAction) -> Result<TextInputOutcome, Error> {
        if self.has_pending_input() {
            return Err(Error::Rejected);
        }
        if self.input.pending.is_some() {
            return Err(Error::PendingLayout);
        }
        self.frame.public()?;
        self.check_current()?;
        if action.expected_action_incarnation() != self.frame.incarnation {
            return Err(Error::StaleSession);
        }
        match action {
            TextA11yAction::SetSelection { selection, .. } => {
                let p = self.frame.publication(true);
                self.select_primary(p.byte(selection.anchor)?, p.byte(selection.focus)?)?;
            }
            TextA11yAction::ReplaceSelectedText { text, .. } => {
                return self.stamped_write(|v| {
                    v.replace_absolute(v.selection.primary().range(), text.as_str(), None)
                });
            }
            _ => return Err(Error::Rejected),
        }
        self.refresh_input();
        Ok(TextInputOutcome::Applied)
    }
}
