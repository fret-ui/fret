use super::*;
use TextInputError as Error;
use fret_core::text::{Utf16Range, target::*};
/// Credentials and exact selection behind a bounded native publication.
#[derive(Debug)]
pub struct ActiveNativeWindow {
    base_doc_rev: u64,
    true_directed_selection: [Point; 2],
    selection_truncated: bool,
    window_linear_range: Range<usize>,
    projection: PublicTextInputProjection,
}
impl ActiveNativeWindow {
    /// Revision of the committed text.
    pub fn base_doc_rev(&self) -> u64 {
        self.base_doc_rev
    }
    /// Directed endpoints before clipping.
    pub fn true_directed_selection(&self) -> [Point; 2] {
        self.true_directed_selection
    }
    /// Whether either endpoint lies outside the window.
    pub fn selection_truncated(&self) -> bool {
        self.selection_truncated
    }
    /// Absolute display byte range.
    pub fn window_linear_range(&self) -> Range<usize> {
        self.window_linear_range.clone()
    }
}
#[derive(Default)]
pub(super) struct Session {
    pub generation: u64,
    pub selection_gen: u64,
    pub mark: Option<ProvisionalComposition>,
    window: Option<ActiveNativeWindow>,
    target: Option<TextTargetStamp>,
    pub(super) pending: Vec<Step>,
    pub(super) pending_bytes: usize,
    stream_error: Option<DocError>,
    pub(super) stale_queue: bool,
}
pub(super) struct ProvisionalComposition {
    cancel_selection: [Point; 2],
    pub committed_target: [Point; 2],
    pub full_preedit: String,
    pub cursor: [usize; 2],
    display_selection: [Point; 2],
    linear_selection: [usize; 2],
    pub clauses: Vec<PreeditClause>,
    pub underlines: Vec<fret_editor::PreeditUnderline>,
    pub awaiting: bool,
    splice_map: SpliceMap,
}
#[derive(Clone)]
struct SpliceMap {
    bytes: Range<usize>,
    units: Range<usize>,
    mark_bytes: usize,
    mark_units: usize,
}
impl SpliceMap {
    fn source(&self, r: Utf16Range) -> Result<Utf16Range, Error> {
        let a = self.units.start;
        let b = a + self.mark_units;
        if r.start == a && r.end == b {
            return Ok(Utf16Range::new(a, self.units.end));
        }
        if r.end <= a {
            return Ok(r);
        }
        if r.start >= b {
            return Ok(Utf16Range::new(
                r.start - b + self.units.end,
                r.end - b + self.units.end,
            ));
        }
        Err(Error::InvalidBoundary)
    }
    fn display(&self, u: usize) -> usize {
        if u <= self.units.start {
            u
        } else {
            self.units.start + self.mark_units + u.saturating_sub(self.units.end)
        }
    }
}
impl Session {
    pub fn visible(&self) -> Option<&ProvisionalComposition> {
        self.mark.as_ref().filter(|m| !m.awaiting)
    }
    pub fn display_selection(&self, s: &DocState, selection: [Point; 2]) -> [Point; 2] {
        if let Some(m) = self.visible() {
            return m.display_selection;
        }
        selection.map(|p| {
            if s.block_by_id(p.block()).unwrap().kind().atomic() {
                Point::new(p.block(), 3 * p.offset())
            } else {
                p
            }
        })
    }
    pub fn overlay<'a>(
        &'a self,
        s: &DocState,
        n: &doc::BlockNode,
    ) -> Option<(Range<usize>, &'a str)> {
        self.visible()?.overlay(s, n)
    }
}
impl ProvisionalComposition {
    fn covers_object(&self, s: &DocState, id: Id) -> bool {
        let [a, b] = self.committed_target;
        (id == a.block() && a.offset() == 0
            || s.compare_order(id, a.block()).is_ok_and(|o| o.is_gt()))
            && (id == b.block() && b.offset() == 1
                || s.compare_order(id, b.block()).is_ok_and(|o| o.is_lt()))
    }
    pub fn overlay<'a>(
        &'a self,
        s: &DocState,
        n: &doc::BlockNode,
    ) -> Option<(Range<usize>, &'a str)> {
        let m = self;
        let [a, b] = m.committed_target;
        if s.compare_order(n.id(), a.block()).ok()?.is_lt()
            || s.compare_order(n.id(), b.block()).ok()?.is_gt()
        {
            return None;
        }
        if n.kind().atomic() {
            // A covered object disappears. At a gap the object survives beside
            // the temporary text, which has its own local byte coordinates.
            let covered = self.covers_object(s, n.id());
            if n.id() == a.block() && (covered || !m.full_preedit.is_empty()) {
                return Some((0..3, &m.full_preedit));
            }
            return covered.then_some((0..3, ""));
        }
        let start = if n.id() == a.block() { a.offset() } else { 0 };
        let end = if n.id() == b.block() {
            b.offset()
        } else {
            n.end()
        };
        Some((
            start..end,
            if n.id() == a.block() {
                &m.full_preedit
            } else {
                ""
            },
        ))
    }
}
pub(super) fn byte(text: &str, u: usize) -> Option<usize> {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n == u {
            return Some(i);
        }
        n += c.len_utf16();
        if n > u {
            return None;
        }
    }
    (n == u).then_some(text.len())
}
fn offsets(s: &DocState, p: Point) -> (usize, usize) {
    let (b, u) = s.native_text().offsets(p).unwrap();
    (b as usize, u as usize)
}
// Walk only the requested editable leaves. Long rope paragraphs stay chunked.
fn append(s: &DocState, range: Range<usize>, out: &mut String) {
    let mut at = range.start;
    while at < range.end {
        let p = s.native_text().point_at_utf8(at as u64).unwrap();
        let n = s.block_by_id(p.block()).unwrap();
        let start = if n.kind().atomic() {
            p.offset() * 3
        } else {
            p.offset()
        };
        let len = if n.kind().atomic() { 3 } else { n.end() };
        let take = (len - start).min(range.end - at);
        let r = start..start + take;
        if n.kind().atomic() {
            out.push_str(&"\u{fffc}"[r])
        } else if let Some(doc::BlockText::Compact(t)) = n.inline().map(|i| i.storage()) {
            out.push_str(&t[r])
        } else {
            let rope = n
                .code()
                .or_else(|| match n.inline()?.storage() {
                    doc::BlockText::Rope(r) => Some(r.as_ref()),
                    _ => None,
                })
                .unwrap();
            for chunk in rope.chunks_in(r).unwrap() {
                out.push_str(chunk)
            }
        }
        at += take;
        if at < range.end {
            out.push('\n');
            at += 1
        }
    }
}
// Only the two adjacent clusters can be joined by the splice. Normalize
// before clipping so window edges never determine the actual caret.
fn normalized_selection(
    s: &DocState,
    [a, b]: [Point; 2],
    mark: &str,
    cursor: [usize; 2],
) -> ([Point; 2], [usize; 2]) {
    let first = s.block_by_id(a.block()).unwrap();
    let last = s.block_by_id(b.block()).unwrap();
    let left = offsets(s, a).0;
    let right = offsets(s, b).0;
    let mut display = String::new();
    if !first.kind().atomic() && a.offset() > 0 {
        let prev = first.prev_editable_offset(a.offset());
        append(s, left - (a.offset() - prev)..left, &mut display);
        if display.ends_with(doc::OBJECT) {
            display.clear();
        }
    }
    let start = display.len();
    display.push_str(mark);
    let end = display.len();
    // Include the canonical separator even when the splice ends at a leaf
    // boundary. A trailing CR can consume that LF and move into the next leaf.
    if b.offset() == last.end() && right < s.native_utf8_len() as usize {
        display.push('\n');
    } else if !last.kind().atomic() {
        let next = last.next_editable_offset(b.offset());
        append(s, right..right + (next - b.offset()), &mut display);
        if display[end..].starts_with(doc::OBJECT) {
            display.truncate(end);
        }
    }
    let normalized =
        fret_editor::normalize_splice_selection(&display, start..end, cursor.map(|i| start + i));
    let local = normalized.map(|i| {
        if i > end {
            if b.offset() == last.end() {
                return s
                    .native_text()
                    .point_at_utf8((right + i - end) as u64)
                    .unwrap();
            }
            if a.block() != b.block() {
                return Point::new(b.block(), i - end);
            }
        }
        let origin = if first.kind().atomic() {
            0
        } else {
            a.offset() - start
        };
        Point::new(a.block(), origin + i)
    });
    (local, normalized.map(|i| left - start + i))
}
#[cfg(test)]
thread_local! { static WINDOW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
fn window(
    s: &DocState,
    selection: [Point; 2],
    ime: &Session,
    stamp: TextInputStamp,
    cap: usize,
) -> ActiveNativeWindow {
    #[cfg(test)]
    WINDOW_BUILDS.set(WINDOW_BUILDS.get() + 1);
    let visible = ime.visible();
    let [a, b] = selection.map(|p| offsets(s, p));
    let target = ime
        .mark
        .as_ref()
        .map(|m| m.splice_map.units.clone())
        .unwrap_or(a.1.min(b.1)..a.1.max(b.1));
    let empty = SpliceMap {
        bytes: 0..0,
        units: 0..0,
        mark_bytes: 0,
        mark_units: 0,
    };
    let splice = visible.map_or(&empty, |m| &m.splice_map);
    let mark = visible.map_or("", |m| m.full_preedit.as_str());
    let start = splice.bytes.start;
    let end = start + splice.mark_bytes;
    let total = s.native_utf8_len() as usize - splice.bytes.len() + splice.mark_bytes;
    let sel = visible.map_or([a.0, b.0], |m| m.linear_selection);
    let lo = sel[0].min(sel[1]);
    let hi = sel[0].max(sel[1]);
    let mut left = if hi - lo > cap {
        sel[1].saturating_sub(cap / 2)
    } else {
        lo.saturating_sub((cap - (hi - lo)) / 2)
    }
    .min(total.saturating_sub(cap));
    let mut right = left.saturating_add(cap).min(total);
    if mark.len() > cap {
        let cursor = sel.map(|at| at.clamp(start, end) - start);
        let clip = fret_editor::clipped_preedit_range(mark, cursor, cap);
        left = start + clip.start;
        right = start + clip.end;
        let spare = cap - clip.len();
        if left == start {
            left = left.saturating_sub(spare);
        }
        if right == end {
            right = total.min(right.saturating_add(spare));
        }
    } else if visible.is_some() {
        // Reserve the whole mark before spending the remaining budget on context.
        left = left.clamp(end.saturating_sub(cap), start);
        right = left.saturating_add(cap).min(total);
    }
    let unit = |p: usize| -> Option<usize> {
        if (start..=end).contains(&p) {
            Some(splice.units.start + mark.get(..p - start)?.encode_utf16().count())
        } else {
            let src = if p < start {
                p
            } else {
                p - end + splice.bytes.end
            };
            let pt = s.native_text().point_at_utf8(src as u64).ok()?;
            Some(splice.display(offsets(s, pt).1))
        }
    };
    while left < right && unit(left).is_none() {
        left += 1
    }
    while right > left && unit(right).is_none() {
        right -= 1
    }
    if unit(left).is_none() {
        left = sel[1];
        right = left
    }
    let mut text = String::with_capacity(right - left);
    append(s, left..right.min(start), &mut text);
    if left < end && right > start {
        text.push_str(&mark[left.saturating_sub(start)..right.min(end) - start])
    }
    if right > end {
        append(
            s,
            splice.bytes.end + left.saturating_sub(end)..splice.bytes.end + right - end,
            &mut text,
        )
    }
    let mut stamp = stamp;
    stamp.content.window_origin_byte = left;
    let mut p = PublicTextInputProjection::new(
        stamp,
        text,
        unit(left).unwrap(),
        sel.map(|v| v.clamp(left, right)),
        cap,
    )
    .unwrap()
    .with_document_end(right == total)
    .with_committed_target(Utf16Range::new(target.start, target.end))
    .with_capabilities(true, false);
    if let Some(m) = visible {
        let l = left.max(start);
        let r = right.min(end);
        let u = unit(l).unwrap();
        let v = unit(r).unwrap();
        let skip = u.saturating_sub(splice.units.start);
        let inside_crlf = |at: usize| {
            let i = at - left;
            i > 0 && p.text().as_bytes().get(i - 1..=i) == Some(b"\r\n")
        };
        let leading = inside_crlf(l);
        let trailing = inside_crlf(r);
        let delta = usize::from(leading);
        let clauses = m
            .clauses
            .iter()
            .filter_map(|c| {
                let a = c.range().start.max(skip);
                let b = c.range().end.min(skip + v - u);
                (a < b).then(|| {
                    PreeditClause::new(
                        Utf16Range::new(a - skip + delta, b - skip + delta),
                        c.style(),
                        c.underline(),
                    )
                })
            })
            .collect();
        let mut marked = MarkedRange::new(
            Utf16Range::new(u - delta, v + usize::from(trailing)),
            clauses,
        )
        .with_crlf_seam(leading, trailing);
        if l > start || r < end {
            marked = marked.with_clipped_start_byte(l - start)
        }
        p = p.with_marked(marked).unwrap()
    } else if ime.mark.is_some() {
        p = p.awaiting_commit()
    }
    ActiveNativeWindow {
        base_doc_rev: s.revision(),
        true_directed_selection: selection,
        selection_truncated: lo < left || hi > right,
        window_linear_range: left..right,
        projection: p,
    }
}
impl RichEditorView {
    /// Bind the native seat and target generation supplied by the host.
    pub fn attach_input(&mut self, target: TextTargetStamp) {
        if self.ime.target != Some(target) {
            if self.cancel_composition() {
                self.flush_pending_stream();
            }
            self.ime.target = Some(target);
            self.tokens.retire();
            self.refresh_window()
        }
    }
    /// Current public surrounding-text window.
    pub fn native_window(&self) -> Option<&ActiveNativeWindow> {
        self.ime.window.as_ref()
    }
    /// Includes a cleared mark awaiting final text.
    pub fn is_composing(&self) -> bool {
        self.ime.mark.is_some()
    }
    pub(super) fn stamp(&self) -> TextInputStamp {
        let origin = self
            .ime
            .window
            .as_ref()
            .map_or(0, |w| w.window_linear_range.start);
        TextInputStamp::new(
            self.ime
                .target
                .unwrap_or_else(|| TextTargetStamp::new(self.view_id, 1, Default::default())),
            TextContentStamp::new(self.state().doc_id().get(), self.state().revision(), origin)
                .with_window_revision(self.ime.generation),
            TextCompositionStamp::new(self.ime.selection_gen, self.ime.generation),
            TextGeometryStamp::new(self.flow.layout_gen, self.flow.geometry_gen),
        )
    }
    pub(super) fn refresh_window(&mut self) {
        self.ime.window = if self.protected {
            None
        } else {
            self.selection.map(|sel| {
                window(
                    self.state(),
                    sel,
                    &self.ime,
                    self.stamp(),
                    self.config.projection.max_window_bytes.min(3999),
                )
            })
        }
    }
    fn public(&self) -> Result<&PublicTextInputProjection, Error> {
        self.ime
            .window
            .as_ref()
            .map(|w| &w.projection)
            .ok_or(if self.protected {
                Error::Protected
            } else {
                Error::Unavailable
            })
    }
    fn absolute(&self, r: Utf16Range) -> Result<Range<usize>, Error> {
        let p = self.public()?;
        let origin = p.window_origin_utf16();
        if r.start > r.end {
            return Err(Error::InvalidBoundary);
        }
        let pos = |u: usize| {
            let v = u.checked_sub(origin).ok_or(Error::OutOfWindow)?;
            if v > p.text().encode_utf16().count() {
                return Err(Error::OutOfWindow);
            }
            byte(p.text(), v).ok_or(Error::InvalidBoundary)
        };
        Ok(pos(r.start)?..pos(r.end)?)
    }
    fn points(&self, r: Option<Utf16Range>) -> Result<[Point; 2], Error> {
        let Some(mut range) = r else {
            return self
                .ime
                .mark
                .as_ref()
                .map(|m| m.committed_target)
                .or(self.selection)
                .ok_or(Error::Unavailable);
        };
        self.absolute(range)?;
        if let Some(m) = self.ime.visible() {
            let projected = self.public()?.marked().ok_or(Error::StaleComposition)?;
            if range == projected.range() {
                if projected.clipped_start_byte().is_some() {
                    return Err(Error::OutOfWindow);
                }
                return Ok(m.committed_target);
            }
            let mark = projected.range();
            if range.start < mark.end && range.end > mark.start {
                return Err(Error::InvalidBoundary);
            }
            range = m.splice_map.source(range)?
        }
        let [a, b] = [range.start, range.end].map(|i| {
            self.state()
                .native_text()
                .point_at_utf16(i as u64)
                .map_err(|_| Error::InvalidBoundary)
        });
        Ok([a?, b?])
    }
    fn clear_slot_marks(&mut self) {
        for slot in &mut self.pool.slots {
            if slot.view.has_composition() {
                let _ = slot.view.ime_set_preedit(None);
            }
        }
    }
    fn finish_mark(&mut self) {
        self.clear_slot_marks();
        self.flow
            .clear_provisional(self.doc.state(), &self.config, &self.shapes, &self.pool);
        self.ime.mark = None;
        self.pool.composing = None;
        self.ime.generation += 1;
        self.tokens.changed_selection();
        self.refresh_window();
        self.sync_code(None);
    }
    /// Publish buffered input once after the host has dispatched the entire native batch.
    /// Failed batches remain available through [`Self::take_pending_stream`].
    pub fn flush_pending_stream(&mut self) {
        if self.is_composing() || self.ime.stale_queue {
            return;
        }
        self.flush_pending_text();
        #[cfg(feature = "formats")]
        if self.ime.pending.is_empty()
            && let Err(error) = self.flush_markdown()
        {
            self.ime.stream_error = Some(error);
        }
    }
    // Markdown publication calls this half of the flush to avoid re-entry.
    pub(super) fn flush_pending_text(&mut self) {
        if self.is_composing() || self.ime.stale_queue || self.ime.pending.is_empty() {
            return;
        }
        let old = self.doc.snapshot();
        let before = self.directed();
        match self.doc.apply_external_steps(
            self.ime.pending.iter().cloned(),
            before,
            doc::MapAssoc::Before,
        ) {
            Ok(commit) => {
                self.ime.pending.clear();
                self.ime.pending_bytes = 0;
                self.after_change(&old, &commit, false);
            }
            Err(error) => self.ime.stream_error = Some(error),
        }
    }
    /// Recover the full batch for reconciliation, including after a mapping conflict.
    pub fn take_pending_stream(&mut self) -> Vec<Step> {
        self.ime.pending_bytes = 0;
        self.ime.stale_queue = false;
        std::mem::take(&mut self.ime.pending)
    }
    pub(super) fn cancel_composition(&mut self) -> bool {
        if let Some(m) = &self.ime.mark {
            self.whole_document_selected = false;
            self.selection = Some(m.cancel_selection);
            self.finish_mark();
            true
        } else {
            false
        }
    }
    fn step_budget(&self) -> usize {
        let budget = self.config.max_pending_bytes;
        #[cfg(feature = "formats")]
        let budget = budget.saturating_sub(self.markdown.as_ref().map_or(0, |m| m.pending.len()));
        budget
    }
    /// Admit plain text stream steps. During composition the bounded queue is flushed as one history skip.
    pub fn queue_or_apply_stream_steps(&mut self, steps: Vec<Step>) -> Result<(), DocError> {
        if self.ime.stale_queue {
            return Err(DocError::StalePatch);
        }
        if !self.is_composing() {
            self.flush_pending_stream();
            if !self.ime.pending.is_empty() {
                return Err(self.ime.stream_error.unwrap_or(DocError::StalePatch));
            }
            let old = self.doc.snapshot();
            let commit =
                self.doc
                    .apply_external_steps(steps, self.directed(), doc::MapAssoc::Before)?;
            self.after_change(&old, &commit, false);
            return Ok(());
        }
        self.ime.pending_bytes = stream_charge(self.ime.pending_bytes, &steps, self.step_budget())?;
        self.ime.pending.extend(steps);
        Ok(())
    }
    /// Take a deferred stream conflict after the composition has settled.
    pub fn take_stream_error(&mut self) -> Option<DocError> {
        self.ime.stream_error.take()
    }
    // A cross-block mark is anchored in the first leaf. Its surviving suffix
    // starts in the final leaf, immediately after the mark in native coordinates.
    fn display_base(&self, id: Id) -> Option<usize> {
        let base = self
            .state()
            .native_text()
            .offsets(Point::new(id, 0))
            .ok()?
            .0 as usize;
        let Some(m) = self.ime.visible() else {
            return Some(base);
        };
        let splice = &m.splice_map;
        if id == m.committed_target[0].block()
            && self.state().block_by_id(id).ok()?.kind().atomic()
            && !m.full_preedit.is_empty()
        {
            return Some(splice.bytes.start);
        }
        if base <= splice.bytes.start {
            return Some(base);
        }
        let end = splice.bytes.start + splice.mark_bytes;
        if base < splice.bytes.end {
            return (id == m.committed_target[1].block()).then_some(end);
        }
        Some(end + (base - splice.bytes.end))
    }
    fn native_bounds(&self, r: Utf16Range, union: bool) -> Result<TextRangeBounds, Error> {
        let p = self.public()?;
        let local = self.absolute(r)?;
        if !self.runs_current() {
            return Err(Error::PendingLayout);
        }
        let start = p.window_origin_byte() + local.start;
        let end = p.window_origin_byte() + local.end;
        let mut result: Option<Rect> = None;
        let mut covered = start;
        let mut precision = TextGeometryPrecision::Exact;
        for i in &self.flow.items {
            let Some(base) = self.display_base(i.id) else {
                continue;
            };
            let e = &self.shapes.entries[&i.id];
            let leaf = self.leaf(*i).ok_or(Error::PendingLayout)?;
            let limit = base + leaf.display_len();
            if limit < start || base > end {
                continue;
            }
            let l = start.saturating_sub(base);
            let mut h = end.min(limit) - base;
            let has_break = limit < end
                && p.text().as_bytes().get(limit - p.window_origin_byte()) == Some(&b'\n');
            let mut separator = has_break && (union || l == h);
            if start != end && l == h && !separator {
                continue;
            }
            if base > covered {
                return Err(Error::PendingLayout);
            }
            if leaf.code.is_none() && !leaf.atomic && e.local_range(l..h).is_none() {
                return Err(Error::PendingLayout);
            }
            if !union
                && leaf.code.is_none()
                && let Some(line) = e
                    .paragraph
                    .visual_lines()
                    .iter()
                    .find(|line| line.bytes.contains(&(l - e.text_origin())))
            {
                h = h.min(e.text_origin() + line.bytes.end)
            }
            let mut include = |rect: Rect| {
                result = Some(result.map_or(rect, |r| r.bounding_union(rect).unwrap_or(r)))
            };
            if l == h {
                if !separator {
                    let affinity = if self.selection.is_some_and(|p| {
                        self.ime.display_selection(self.state(), p)[1] == Point::new(i.id, l)
                    }) {
                        self.nav.affinity
                    } else {
                        Affinity::Downstream
                    };
                    include(leaf.caret(l, affinity).ok_or(Error::PendingLayout)?);
                }
            } else if let Some(view) = leaf.code {
                let window = e.code_window.as_ref().ok_or(Error::PendingLayout)?;
                let range = Utf16Range::new(
                    window.units(l).ok_or(Error::OutOfWindow)?,
                    window.units(h).ok_or(Error::OutOfWindow)?,
                );
                let b = if union {
                    view.union_bounds_for_range(range)?
                } else {
                    view.bounds_for_range(range)?
                };
                if b.actual().start != range.start || union && b.actual() != range {
                    return Err(Error::PendingLayout);
                }
                if b.precision() != TextGeometryPrecision::Exact {
                    precision = b.precision();
                }
                h = window
                    .display_byte(b.actual().end)
                    .ok_or(Error::InvalidBoundary)?;
                include(b.rect());
            } else {
                leaf.rects(l..h, &mut include)
            }
            if !separator
                && has_break
                && base + h == limit
                && limit > p.window_origin_byte()
                && p.text().as_bytes().get(limit - 1 - p.window_origin_byte()) == Some(&b'\r')
            {
                separator = true;
            }
            covered = base + h;
            if separator {
                // A synthetic break belongs to the preceding end stop, just
                // like the LF in a trailing CR + inter-leaf LF pair.
                include(
                    leaf.caret(h, Affinity::Upstream)
                        .ok_or(Error::PendingLayout)?,
                );
                covered += 1;
            }
            if !union || covered == end {
                break;
            }
        }
        if union && covered != end {
            return Err(Error::PendingLayout);
        }
        let actual_end = p.window_origin_utf16()
            + p.text()
                .get(..covered - p.window_origin_byte())
                .ok_or(Error::InvalidBoundary)?
                .encode_utf16()
                .count();
        Ok(TextRangeBounds::new(
            result.ok_or(Error::PendingLayout)?,
            Utf16Range::new(r.start, actual_end),
            precision,
        ))
    }
    fn commit_native(
        &mut self,
        points: [Point; 2],
        text: &str,
        after: Option<[usize; 2]>,
    ) -> Result<(), Error> {
        let composing = self.is_composing();
        self.replace(points, text, after).map_err(|e| match e {
            DocError::CapacityExhausted => Error::ReadOnly,
            DocError::InvalidBoundary => Error::InvalidBoundary,
            _ => Error::Rejected,
        })?;
        if composing {
            self.finish_mark();
            self.flush_pending_stream();
        }
        Ok(())
    }
}
impl TextInputTarget for RichEditorView {
    fn finish_input_batch(&mut self) {
        self.flush_pending_stream();
    }
    fn has_pending_input(&self) -> bool {
        self.pool.pending()
    }
    fn has_composition(&self) -> bool {
        self.is_composing()
    }
    fn retire_surface(&mut self) {
        self.reset_authoring();
        self.cancel_composition();
        self.flush_pending_stream();
        self.ime.target = None;
        self.view_id = unique();
        self.tokens.retire();
        self.pool.slots.clear();
        self.flow.hosts.clear();
        self.refresh_window()
    }
    fn input_status(&self) -> TextInputStatus {
        TextInputStatus::new(self.stamp(), self.protected, false)
    }
    fn input_projection(&self) -> TextInputProjection {
        let caret = self.flow.caret.unwrap_or_default();
        if self.protected {
            return TextInputProjection::Protected(ProtectedTextInputProjection::new(
                self.stamp(),
                caret,
                ProtectedTextPurpose::Secret,
            ));
        }
        let stamp = self.stamp();
        let projection = match self.public() {
            Ok(p) => p.clone().with_geometry_stamp(stamp.geometry),
            Err(_) => PublicTextInputProjection::new(stamp, String::new(), 0, [0; 2], 0).unwrap(),
        };
        debug_assert_eq!(projection.stamp(), stamp);
        TextInputProjection::Public(projection.with_geometry(
            caret,
            self.is_composing().then_some(caret),
            self.flow.caret.is_none(),
        ))
    }
    fn text_for_range(&self, r: Utf16Range) -> Result<TextInputWindowSlice, Error> {
        Ok(TextInputWindowSlice::new(
            self.public()?.text()[self.absolute(r)?].to_owned(),
            r,
        ))
    }
    fn bounds_for_range(&self, r: Utf16Range) -> Result<TextRangeBounds, Error> {
        self.native_bounds(r, false)
    }
    fn union_bounds_for_range(&self, r: Utf16Range) -> Result<TextRangeBounds, Error> {
        self.native_bounds(r, true)
    }
    fn position_at_point(&self, pos: [f32; 2]) -> Result<TextHitPosition, Error> {
        let projection = self.public()?;
        if !self.runs_current() {
            return Err(Error::PendingLayout);
        }
        let i = self
            .flow
            .items
            .iter()
            .find(|i| {
                pos[0] >= i.rect.x
                    && pos[0] < i.rect.x + i.rect.width
                    && pos[1] >= i.rect.y
                    && pos[1] < i.rect.y + i.rect.height
            })
            .ok_or(Error::OutOfWindow)?;
        let base = self.display_base(i.id).ok_or(Error::OutOfWindow)?;
        let (offset, affinity) = self
            .leaf(*i)
            .and_then(|leaf| leaf.display_hit(pos))
            .ok_or(Error::OutOfWindow)?;
        let local = (base + offset)
            .checked_sub(projection.window_origin_byte())
            .ok_or(Error::OutOfWindow)?;
        let u = projection.window_origin_utf16()
            + projection
                .text()
                .get(..local)
                .ok_or(Error::OutOfWindow)?
                .encode_utf16()
                .count();
        Ok(TextHitPosition::new(
            u,
            affinity,
            TextGeometryPrecision::Exact,
        ))
    }
    fn apply_input(&mut self, request: TextInputRequest) -> Result<TextInputOutcome, Error> {
        use TextInputRequest::*;
        // The shared resolver rejects typing over a live mark. Rich input treats
        // it as a literal commit with the same target, content and composition stamp.
        let request = match request {
            TypeText { expected, text, .. } if self.is_composing() => {
                CommitComposition { expected, text }
            }
            other => other,
        };
        let Some(req) = request.resolve_for_input(self.stamp(), self.is_composing())? else {
            return Ok(TextInputOutcome::Unchanged);
        };
        if self.protected
            && !matches!(
                req,
                InsertText { .. } | TypeText { .. } | CancelComposition { .. }
            )
        {
            return Err(Error::Protected);
        }
        match req {
            SetMarkedText {
                replace_range_utf16,
                text,
                relative_selection_utf16,
                clauses,
                ..
            } => {
                let full_preedit = text.as_str();
                let underlines = fret_editor::preedit_underlines(full_preedit, &clauses)
                    .map_err(|_| Error::InvalidBoundary)?;
                let [l, r] = relative_selection_utf16
                    .map(|u| byte(full_preedit, u).ok_or(Error::InvalidBoundary));
                let (l, r) = (l?, r?);
                let mut points = self.points(replace_range_utf16)?;
                if offsets(self.state(), points[0]) > offsets(self.state(), points[1]) {
                    points.swap(0, 1)
                }
                let [a, b] = points.map(|p| offsets(self.state(), p));
                let splice_map = SpliceMap {
                    bytes: a.0..b.0,
                    units: a.1..b.1,
                    mark_bytes: full_preedit.len(),
                    mark_units: full_preedit.encode_utf16().count(),
                };
                let owner = points[0].block();
                let single_code = points[1].block() == owner
                    && self
                        .state()
                        .block_by_id(owner)
                        .is_ok_and(|n| n.code().is_some());
                if single_code && self.promote(owner) == PromotionOutcome::DeferredPromotion {
                    return Err(Error::ReadOnly);
                }
                let (display_selection, linear_selection) =
                    normalized_selection(self.state(), points, full_preedit, [l, r]);
                let next = ProvisionalComposition {
                    cancel_selection: self.selection.ok_or(Error::Unavailable)?,
                    committed_target: points,
                    full_preedit: full_preedit.into(),
                    cursor: [l, r],
                    display_selection,
                    linear_selection,
                    clauses,
                    underlines,
                    awaiting: false,
                    splice_map,
                };
                // Every resident source receives its own bounded splice. The
                // outer session remains the only owner of native credentials.
                for slot in &mut self.pool.slots {
                    slot.set_focus(
                        self.focused && self.selection.is_some_and(|[_, b]| b.block() == slot.id),
                    );
                    slot.project_mark(self.doc.state(), &next)
                        .map_err(|_| Error::Rejected)?;
                }
                self.flow.clear_provisional(
                    self.doc.state(),
                    &self.config,
                    &self.shapes,
                    &self.pool,
                );
                let state = self.doc.state();
                self.flow
                    .hosts
                    .retain(|id, _| !next.covers_object(state, *id));
                self.reset_authoring();
                self.whole_document_selected = false;
                self.ime.mark = Some(next);
                self.pool.composing = single_code.then_some(owner);
                self.ime.generation += 1;
                self.tokens.changed_selection();
                self.refresh_window();
                self.flow.pending_caret_reveal = true;
            }
            CancelComposition { .. } => {
                self.cancel_composition();
            }
            ClearMarkedText { .. } => {
                if let Some(m) = &mut self.ime.mark {
                    m.awaiting = true;
                    self.flow.clear_provisional(
                        self.doc.state(),
                        &self.config,
                        &self.shapes,
                        &self.pool,
                    );
                    self.clear_slot_marks();
                    self.sync_code(None);
                    self.tokens.changed_selection();
                    self.ime.generation += 1;
                    self.refresh_window()
                }
            }
            UnmarkText { .. } => {
                if let Some(m) = self.ime.visible().filter(|m| !m.full_preedit.is_empty()) {
                    self.commit_native(m.committed_target, &m.full_preedit.clone(), None)?
                } else if self.cancel_composition() {
                    self.flush_pending_stream();
                }
            }
            ReplaceRange {
                range_utf16,
                text,
                selection_after_utf16,
                ..
            } => self.commit_native(
                self.points(Some(range_utf16))?,
                text.as_str(),
                selection_after_utf16,
            )?,
            TypeText { text, .. } => self.type_text(text.as_str()).map_err(|_| Error::Rejected)?,
            CommitComposition { text, .. } | InsertText { text, .. } => {
                if self.is_composing() {
                    self.commit_native(self.points(None)?, text.as_str(), None)?
                } else {
                    self.insert_text(text.as_str())
                        .map_err(|_| Error::Rejected)?
                }
            }
            SetSelection {
                selection_utf16: [a, b],
                ..
            } => {
                let mut p = self.points(Some(Utf16Range::new(a.min(b), a.max(b))))?;
                if a > b {
                    p.swap(0, 1)
                }
                let was_composing = self.cancel_composition();
                self.set_selection(p[0], p[1])
                    .map_err(|_| Error::InvalidBoundary)?;
                if was_composing {
                    self.flush_pending_stream();
                }
            }
            DeleteSurrounding {
                before_bytes,
                after_bytes,
                ..
            } => {
                if self.native_window().is_none_or(|w| w.selection_truncated) {
                    return Err(Error::OutOfWindow);
                }
                let p = self.public()?;
                let [a, b] = p.local_selection_bytes();
                let l = a
                    .min(b)
                    .checked_sub(before_bytes)
                    .ok_or(Error::OutOfWindow)?;
                let r = a
                    .max(b)
                    .checked_add(after_bytes)
                    .filter(|v| *v <= p.text().len())
                    .ok_or(Error::OutOfWindow)?;
                let [l, r] = [l, r].map(|i| {
                    self.state()
                        .native_text()
                        .point_at_utf8((p.window_origin_byte() + i) as u64)
                        .map_err(|_| Error::InvalidBoundary)
                });
                let (l, r) = (l?, r?);
                if before_bytes == 0 && after_bytes == 0 {
                    return Ok(TextInputOutcome::Unchanged);
                }
                if self.is_composing() {
                    return Err(Error::StaleComposition);
                }
                let old = self.doc.snapshot();
                let selected = self.selection.ok_or(Error::Unavailable)?;
                let commit = self
                    .doc
                    .prepare_delete_surrounding(selected, l, r)
                    .map_err(|_| Error::InvalidBoundary)?
                    .publish();
                self.after_change(&old, &commit, false);
                self.flow.pending_caret_reveal = true;
            }
            _ => return Err(Error::Rejected),
        }
        self.paint_rev += 1;
        Ok(TextInputOutcome::Applied)
    }
}

impl RichEditorView {
    pub(super) fn rebase_pending(&mut self, old: &DocState, commit: &doc::Commit, undo: bool) {
        if self.ime.stale_queue
            || self.ime.pending.is_empty()
            || commit.mapping().steps().is_empty()
        {
            return;
        }
        let mut mapped = self.ime.pending.clone();
        match rebase_queue(&mut mapped, old, self.doc.state(), commit, undo)
            .and_then(|()| stream_charge(0, &mapped, self.step_budget()))
        {
            Ok(bytes) => {
                self.ime.pending = mapped;
                self.ime.pending_bytes = bytes;
            }
            Err(e) => {
                self.ime.stale_queue = true;
                self.ime.stream_error = Some(e);
            }
        }
    }
}
fn stream_charge(mut bytes: usize, steps: &[Step], limit: usize) -> Result<usize, DocError> {
    for s in steps {
        let len = match s {
            Step::ReplaceText(_, _, t)
                if t.marks().spans().is_empty() && t.objects().is_empty() =>
            {
                t.len()
                    .saturating_add(size_of::<doc::InlineContent>() + 2 * size_of::<usize>())
            }
            Step::ReplaceCodeText(_, c) => c.retained_bytes(),
            Step::InsertBlock(_, _, b)
                if b.children.is_empty()
                    && b.kind == Kind::Paragraph
                    && b.attrs.is_empty()
                    && b.content.objects().is_empty()
                    && b.content.marks().spans().is_empty() =>
            {
                size_of::<doc::Block>()
                    .saturating_add(
                        b.children
                            .capacity()
                            .saturating_mul(size_of::<doc::Block>()),
                    )
                    .saturating_add(b.content.len())
            }
            _ => return Err(DocError::Schema),
        };
        bytes = bytes.saturating_add(len).saturating_add(size_of::<Step>());
        if bytes > limit {
            return Err(DocError::CapacityExhausted);
        }
    }
    Ok(bytes)
}
// Each descriptor relates the two documents *after* the preceding queued
// steps. Concurrent insertions at a shared gap follow the committed edit.
fn rebase_queue(
    steps: &mut [Step],
    old: &DocState,
    new: &DocState,
    commit: &doc::Commit,
    undo: bool,
) -> Result<(), DocError> {
    use doc::StepMap::*;
    let conflict = DocError::StalePatch;
    let mut gaps = HashMap::<ParentId, Vec<QueuedGap>>::new();
    for step in &mut *steps {
        if let Step::InsertBlock(parent, index, _) = step {
            *index = map_gap(old, new, *parent, *index, gaps.entry(*parent).or_default())?;
        }
    }
    // Commute one map at a time through the entire queue. Later edits are
    // expressed after earlier queued replacements, so the cut itself moves.
    let maps = commit.mapping().steps();
    for i in 0..maps.len() {
        let map = &maps[if undo { maps.len() - 1 - i } else { i }];
        match map {
            Text(block, d) => {
                let mut d = if undo { d.invert() } else { d.clone() };
                for edit in &mut *steps {
                    if let Step::ReplaceText(id, ..) | Step::ReplaceCodeText(id, _) = edit
                        && id == block
                    {
                        (*edit, d) = edit.rebase_text(&d).map_err(|_| conflict)?;
                    }
                }
            }
            Split(left, cut, right, _) | Join(left, right, cut, _) => {
                let split = matches!(map, Split(..)) != undo;
                let mut cut = *cut;
                for edit in &mut *steps {
                    match edit {
                        Step::ReplaceText(id, r, text) if id == left => {
                            if split && r.start >= cut {
                                *id = *right;
                                *r = r.start - cut..r.end - cut;
                            } else {
                                if r.end > cut {
                                    return Err(conflict);
                                }
                                cut = (cut - r.len()).checked_add(text.len()).ok_or(conflict)?;
                            }
                        }
                        Step::ReplaceText(id, r, _) if !split && id == right => {
                            *id = *left;
                            *r = r.start.checked_add(cut).ok_or(conflict)?
                                ..r.end.checked_add(cut).ok_or(conflict)?;
                        }
                        Step::ReplaceCodeText(id, _) if id == left || id == right => {
                            return Err(conflict);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    for edit in steps {
        if let Step::ReplaceText(id, ..) | Step::ReplaceCodeText(id, _) = edit {
            new.block_by_id(*id).map_err(|_| conflict)?;
        }
    }
    Ok(())
}

// Keep both gaps in coordinates *without* queued siblings. The rank within
// an original gap comes from the caller's sequential insertion positions.
struct QueuedGap {
    position: usize,
    original: usize,
    mapped: usize,
}
fn map_gap(
    old: &DocState,
    new: &DocState,
    parent: ParentId,
    position: usize,
    inserted: &mut Vec<QueuedGap>,
) -> Result<usize, DocError> {
    let mut original = position;
    for prior in inserted.iter().rev() {
        if prior.position < original {
            original -= 1;
        }
    }
    let count = old.child_count(parent)?;
    let neighbor = |at| {
        let id = old.child(parent, at)?;
        (new.parent_of(id).ok()? == parent)
            .then(|| new.sibling_index(id).ok())
            .flatten()
    };
    let mapped = if original == count {
        new.child_count(parent)?
    } else if original > count {
        return Err(DocError::StalePatch);
    } else if let Some(right) = neighbor(original) {
        right
    } else if original == 0 {
        0
    } else {
        neighbor(original - 1).ok_or(DocError::StalePatch)? + 1
    };
    let earlier = inserted.iter().filter(|p| p.original < original).count();
    let within = (position - original)
        .checked_sub(earlier)
        .ok_or(DocError::StalePatch)?;
    let preceding = inserted
        .iter()
        .filter(|p| (p.mapped, p.original) < (mapped, original))
        .count();
    inserted.push(QueuedGap {
        position,
        original,
        mapped,
    });
    Ok(mapped + preceding + within)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_native_text_survives_geometry_changes() {
        let d = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![doc::Block::new(Kind::Paragraph, "text"); 100],
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let before = WINDOW_BUILDS.get();
        let mut previous = v.stamp().geometry;
        for width in [300., 200., 200.] {
            v.scroll_by(12.);
            v.prepare_frame(Rect::new(0., 0., width, 100.), &mut cache);
            let measured = allocation_counter::measure(|| {
                let TextInputProjection::Public(p) = v.input_projection() else {
                    panic!()
                };
                assert_eq!(p.stamp(), v.stamp());
                assert_ne!(p.stamp().geometry, previous);
                previous = p.stamp().geometry;
            });
            assert_eq!(measured.bytes_total, 0);
        }
        assert_eq!(WINDOW_BUILDS.get(), before);
    }
}
