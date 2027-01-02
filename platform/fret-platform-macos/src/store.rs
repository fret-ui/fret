//! All ranges are local UTF-16 offsets. The host maps the publication to the document.
use std::{collections::VecDeque, fmt, ops::Range, sync::Arc};

/// Surface, occupant, session and publication revision.
pub type Stamp = [u64; 4];
/// A range within the preedit string paired with its visual treatment.
pub type Clause = (Range<usize>, PreeditClauseStyle);

/// Conversion state of a marked text segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditClauseStyle {
    /// Unconverted input.
    Raw,
    /// Converted text awaiting confirmation.
    Converted,
    /// The active conversion candidate.
    TargetSelected,
    /// Input flagged as invalid by the composition engine.
    Error,
}

/// Rectangle in logical points, relative to the top left of its coordinate space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalRect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Horizontal extent.
    pub width: f64,
    /// Vertical extent.
    pub height: f64,
}

/// How the input client chose the text to replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertKind {
    /// Type at the current selection.
    DirectTyping,
    /// Commit the active marked text.
    CompositionCommit,
    /// Replace a range supplied by the input client.
    ExplicitReplacement,
}

/// An edit queued by the native text client for the host to reconcile.
#[derive(PartialEq, Eq)]
pub enum MacOsImeEvent {
    /// Commit text or explicitly delete a range.
    InsertText {
        /// How the replacement was requested.
        kind: InsertKind,
        /// Whether the input client consumed the originating key event.
        consumed_key: bool,
        /// Committed text, empty for deletion.
        text: String,
        /// Explicit range in the shadow before the edit, if supplied.
        replacement_range: Option<Range<usize>>,
    },
    /// Start or revise an uncommitted composition.
    SetMarkedText {
        /// Whether the input client consumed the originating key event.
        consumed_key: bool,
        /// New preedit string.
        text: String,
        /// Selection relative to the new preedit string.
        selected_range: Range<usize>,
        /// Explicit range in the shadow before the edit, if supplied.
        replacement_range: Option<Range<usize>>,
        /// Styled segments relative to the new preedit string.
        clauses: Vec<Clause>,
    },
    /// End composition and keep its text.
    UnmarkText {
        /// Whether the input client consumed the originating key event.
        consumed_key: bool,
    },
    /// Restore the text and selection preceding the composition.
    CancelComposition {
        /// Whether the input client consumed the originating key event.
        consumed_key: bool,
    },
}
impl fmt::Debug for MacOsImeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InsertText { .. } => "InsertText",
            Self::SetMarkedText { .. } => "SetMarkedText",
            Self::UnmarkText { .. } => "UnmarkText",
            Self::CancelComposition { .. } => "CancelComposition",
        })
    }
}

#[derive(Clone)]
struct Mark {
    range: Range<usize>,
    explicit_empty: bool,
    seam: [bool; 2],
    original: Arc<[u16]>,
    selection: [usize; 2],
    clauses: Vec<Clause>,
}

impl Mark {
    fn inner_range(&self) -> Range<usize> {
        let start = self.range.start + usize::from(self.seam[0]);
        let end = self.range.end.saturating_sub(usize::from(self.seam[1]));
        start.min(end)..end
    }
}

struct Packet {
    stamp: Stamp,
    event: MacOsImeEvent,
    mark_before: Option<Mark>,
}

/// Synchronous UTF-16 mirror that applies speculative edits before host delivery.
/// Publish an authoritative snapshot after draining or rejecting queued changes.
#[derive(Default)]
pub struct MacOsShadowState {
    stamp: Option<Stamp>,
    protected: bool,
    text: Vec<u16>,
    selection: [usize; 2],
    marked: Option<Mark>,
    needs_discard: Option<Stamp>,
    caret: Option<LogicalRect>,
    geometry: Option<[u64; 2]>,
    rects: Vec<(Range<usize>, LogicalRect, [Option<usize>; 2])>,
    events: VecDeque<Packet>,
    last_popped_mark: Option<Option<Mark>>,
}
impl fmt::Debug for MacOsShadowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsShadowState")
            .field("protected", &self.protected)
            .field("active", &self.stamp.is_some())
            .finish_non_exhaustive()
    }
}
fn valid(text: &[u16], r: &Range<usize>) -> bool {
    r.start <= r.end
        && r.end <= text.len()
        && [r.start, r.end]
            .into_iter()
            .all(|i| !matches!(text.get(i), Some(0xdc00..=0xdfff)))
}
fn sorted([a, b]: [usize; 2]) -> Range<usize> {
    a.min(b)..a.max(b)
}

impl MacOsShadowState {
    /// Identify the active publication, including a protected one.
    pub fn stamp(&self) -> Option<Stamp> {
        self.stamp
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn coordinates(
        &self,
    ) -> (
        Option<Stamp>,
        Option<LogicalRect>,
        [usize; 2],
        Option<[u64; 2]>,
    ) {
        (self.stamp, self.caret, self.selection, self.geometry)
    }
    /// Start a new, idle document without overwriting undelivered callbacks.
    pub fn publish(&mut self, stamp: Stamp, text: &str, selection: [usize; 2]) -> bool {
        if self.has_events() || self.marked.is_some() {
            return false;
        }
        self.publish_authoritative(stamp, text, selection, None, [0; 2], (false, [false; 2]))
    }

    /// Finish a drain, including any abandoned tail. Preserve the original
    /// committed span across updates and shifts of the UTF-16 window.
    pub fn publish_authoritative(
        &mut self,
        stamp: Stamp,
        text: &str,
        selection: [usize; 2],
        marked: Option<Range<usize>>,
        [old_origin, origin]: [usize; 2],
        (explicit_empty, seam): (bool, [bool; 2]),
    ) -> bool {
        self.set_caret(None);
        self.text.clear();
        self.text.extend(text.encode_utf16());
        let seam_len = usize::from(seam[0]) + usize::from(seam[1]);
        if !valid(&self.text, &sorted(selection))
            || marked
                .as_ref()
                .is_some_and(|r| !valid(&self.text, r) || r.len() < seam_len)
        {
            self.disable();
            return false;
        }
        // A rejected popped edit predates any queued tail; otherwise the first
        // abandoned tail packet holds the mark immediately before that tail.
        let prior = if let Some(mark) = self.last_popped_mark.take() {
            mark
        } else if let Some(front) = self.events.pop_front() {
            front.mark_before
        } else {
            self.marked.take()
        };
        self.events.clear();
        self.marked = marked.map(|range| {
            let inner = range.start + usize::from(seam[0])..range.end - usize::from(seam[1]);
            if let Some(mut mark) = prior
                && self.stamp.is_some_and(|old| old[..3] == stamp[..3])
            {
                let restored_len = self.text.len() - inner.len() + mark.original.len();
                mark.selection = mark.selection.map(|i| {
                    old_origin
                        .checked_add(i)
                        .and_then(|i| i.checked_sub(origin))
                        .filter(|&i| i <= restored_len)
                        .unwrap_or(inner.start)
                });
                if mark.range.len() != range.len() {
                    mark.clauses.clear();
                }
                mark.explicit_empty = explicit_empty;
                mark.seam = seam;
                mark.range = range;
                mark
            } else {
                // A host-owned mark has no earlier AppKit splice to undo.
                Mark {
                    explicit_empty,
                    seam,
                    original: Arc::from(&self.text[inner]),
                    range,
                    selection,
                    clauses: Vec::new(),
                }
            }
        });
        if self.marked.is_some() || self.needs_discard.is_some_and(|old| old[..3] != stamp[..3]) {
            self.needs_discard = None;
        }
        self.stamp = Some(stamp);
        self.protected = false;
        self.selection = selection;
        true
    }
    /// Start a protected session without exposing surrounding text or selection.
    pub fn protect(&mut self, stamp: Stamp) {
        *self = Self {
            stamp: Some(stamp),
            protected: true,
            ..Self::default()
        };
    }
    /// Invalidate the native composition even if a speculative commit already
    /// removed the visible mark. The adapter discards it outside the shadow borrow.
    pub fn abandon_composition(&mut self) {
        self.needs_discard = self.stamp.or(self.needs_discard);
        self.disable();
    }
    /// Clear the publication and pending edits, preserving any native discard request.
    pub fn disable(&mut self) {
        let needs_discard = self.marked.as_ref().and(self.stamp).or(self.needs_discard);
        *self = Self {
            needs_discard,
            ..Self::default()
        };
    }
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn take_discard(&mut self) -> bool {
        self.needs_discard.take().is_some_and(|old| {
            self.marked.is_none() && self.stamp.is_none_or(|now| old[..3] == now[..3])
        })
    }
    /// Return the anchor and active end for a readable publication.
    pub fn selection(&self) -> Option<[usize; 2]> {
        (self.stamp.is_some() && !self.protected).then_some(self.selection)
    }
    /// Return the current composition span in shadow coordinates.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| m.range.clone())
    }
    /// Return styles relative to the active preedit, or an empty slice.
    pub fn clauses(&self) -> &[Clause] {
        self.marked.as_ref().map_or(&[], |m| m.clauses.as_slice())
    }
    /// Read a range whose endpoints are valid UTF-16 character boundaries.
    pub fn substring(&self, range: Range<usize>) -> Option<String> {
        self.selection()?;
        if !valid(&self.text, &range) {
            return None;
        }
        String::from_utf16(&self.text[range]).ok()
    }
    /// Clip the proposed end to the publication and return the actual range and text.
    pub fn proposed_substring(&self, range: Range<usize>) -> Option<(Range<usize>, String)> {
        let actual = range.start..range.end.min(self.text.len());
        let value = self.substring(actual.clone())?;
        Some((actual, value))
    }
    /// Invalidate cached geometry when the layout or presentation generation changes.
    pub fn set_geometry_stamp(&mut self, stamp: Option<[u64; 2]>) {
        if self.geometry != stamp {
            self.geometry = stamp;
            self.set_caret(None);
        }
    }
    /// Replace the caret in view coordinates and clear all cached text segments.
    pub fn set_caret(&mut self, rect: Option<LogicalRect>) {
        self.caret = rect;
        self.rects.clear();
    }
    /// Cache a view rectangle and the indices hit in its left and right halves.
    pub fn cache_segment(
        &mut self,
        range: Range<usize>,
        rect: LogicalRect,
        hits: [Option<usize>; 2],
    ) {
        if !self.protected && self.rects.len() < 128 && valid(&self.text, &range) {
            self.rects.push((range, rect, hits));
        }
    }
    /// Return the caret or longest cached prefix of the requested range and its bounds.
    pub fn first_rect(&self, r: Range<usize>) -> Option<(Range<usize>, LogicalRect)> {
        self.selection()?;
        if r.start > r.end {
            return None;
        }
        let mut end = r.end.min(self.text.len());
        if r.end > self.text.len()
            && end > r.start
            && matches!(self.text.get(end), Some(0xdc00..=0xdfff))
        {
            end -= 1;
        }
        let r = r.start..end;
        if !valid(&self.text, &r) {
            return None;
        }
        if r.is_empty() {
            if r.start == self.selection[1] {
                return Some((r, self.caret?));
            }
            if let Some((k, rect, _)) = self.rects.iter().find(|(k, _, _)| *k == r) {
                return Some((k.clone(), *rect));
            }
            if let Some((_, rect, _)) = self
                .rects
                .iter()
                .filter(|(k, _, _)| k.start == r.start && !k.is_empty())
                .min_by_key(|(k, _, _)| k.len())
            {
                return Some((
                    r,
                    LogicalRect {
                        width: 0.0,
                        ..*rect
                    },
                ));
            }
            let sel = sorted(self.selection);
            let in_selection = r.start >= sel.start && r.start <= sel.end;
            let in_mark = self
                .marked
                .as_ref()
                .is_some_and(|m| r.start >= m.range.start && r.start <= m.range.end);
            if in_selection || in_mark {
                return Some((r, self.caret?));
            }
            return None;
        }
        self.rects
            .iter()
            .filter(|(k, _, _)| k.start == r.start && k.end <= r.end && !k.is_empty())
            .max_by_key(|(k, _, _)| k.len())
            .map(|(k, rect, _)| (k.clone(), *rect))
    }
    /// Hit-test a point in logical view coordinates against the caret and segments.
    pub fn index_at(&self, [x, y]: [f64; 2]) -> Option<usize> {
        let hit = |r: &LogicalRect| {
            x >= r.x && x <= r.x + r.width.max(1.) && y >= r.y && y <= r.y + r.height
        };
        if self.caret.as_ref().is_some_and(hit) {
            return Some(self.selection()?[1]);
        }
        self.rects.iter().find_map(|(_, r, h)| {
            if hit(r) {
                h[usize::from(x >= r.x + r.width * 0.5)]
            } else {
                None
            }
        })
    }
    /// Whether any speculative edits await delivery.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }
    /// Inspect the oldest undelivered edit without removing it.
    pub fn front_event(&self) -> Option<&MacOsImeEvent> {
        self.events.front().map(|p| &p.event)
    }
    /// Take the oldest edit and its publication stamp, retaining rollback state.
    pub fn pop_event(&mut self) -> Option<(Stamp, MacOsImeEvent)> {
        let p = self.events.pop_front()?;
        self.last_popped_mark = Some(p.mark_before);
        Some((p.stamp, p.event))
    }
    /// The host accepted the popped edit, so only queued edits remain speculative.
    pub fn accept_popped_event(&mut self) {
        self.last_popped_mark = None;
    }
    fn push(&mut self, event: MacOsImeEvent, mark_before: Option<Mark>) -> bool {
        let Some(stamp) = self.stamp else {
            return false;
        };
        // Do not evict a predecessor and then apply edits relative to a missing splice.
        if self.events.len() >= 256 {
            // A finalizer may already have taken the working mark.
            if self.marked.is_some()
                || self
                    .events
                    .iter()
                    .any(|p| matches!(p.event, MacOsImeEvent::SetMarkedText { .. }))
            {
                self.abandon_composition();
            } else {
                self.disable();
            }
            return false;
        }
        self.events.push_back(Packet {
            stamp,
            event,
            mark_before,
        });
        true
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn consume_key(&mut self) {
        use MacOsImeEvent::*;
        if let Some(Packet {
            event:
                InsertText { consumed_key, .. }
                | SetMarkedText { consumed_key, .. }
                | UnmarkText { consumed_key }
                | CancelComposition { consumed_key },
            ..
        }) = self.events.back_mut()
        {
            *consumed_key = true;
        }
    }
    fn replacement(&self, r: &Option<Range<usize>>) -> Option<Range<usize>> {
        self.stamp?;
        if self.protected {
            return r.is_none().then_some(0..0);
        }
        let range = r
            .clone()
            .or_else(|| self.marked.as_ref().map(Mark::inner_range))
            .unwrap_or_else(|| sorted(self.selection));
        valid(&self.text, &range).then_some(range)
    }
    /// Update the preedit and queue it if the ranges are valid and capacity permits.
    pub fn set_marked_text(
        &mut self,
        text: String,
        selected_range: Range<usize>,
        replacement_range: Option<Range<usize>>,
        clauses: Vec<Clause>,
    ) -> bool {
        let Some(range) = self.replacement(&replacement_range) else {
            return false;
        };
        let units: Vec<_> = text.encode_utf16().collect();
        if !valid(&units, &selected_range) || clauses.iter().any(|(r, _)| !valid(&units, r)) {
            return false;
        }
        if text.is_empty() && replacement_range.is_none() {
            return self.cancel();
        }
        let mark_before = self.marked.clone();
        if !self.protected {
            let end = range.start + units.len();
            let mut mark = match self.marked.take() {
                Some(mark)
                    if mark.inner_range() == range
                        || (replacement_range.is_some() && mark.range == range) =>
                {
                    mark
                }
                Some(mark) => {
                    self.marked = Some(mark);
                    return false;
                }
                None => Mark {
                    range: range.clone(),
                    explicit_empty: false,
                    seam: [false; 2],
                    original: Arc::from(&self.text[range.clone()]),
                    selection: self.selection,
                    clauses: vec![],
                },
            };
            mark.explicit_empty = text.is_empty();
            mark.seam = [false; 2];
            mark.range = range.start..end;
            mark.clauses.clone_from(&clauses);
            self.selection = [
                range.start + selected_range.start,
                range.start + selected_range.end,
            ];
            self.text.splice(range, units);
            self.marked = Some(mark);
            self.set_caret(None);
        }
        self.push(
            MacOsImeEvent::SetMarkedText {
                consumed_key: false,
                text,
                selected_range,
                replacement_range,
                clauses,
            },
            mark_before,
        )
    }
    /// Queue a commit or replacement. An empty implicit commit cancels composition.
    pub fn insert_text(&mut self, text: String, replacement_range: Option<Range<usize>>) -> bool {
        let Some(range) = self.replacement(&replacement_range) else {
            return false;
        };
        let kind = if replacement_range.is_some() {
            InsertKind::ExplicitReplacement
        } else if self.marked.is_some() {
            InsertKind::CompositionCommit
        } else {
            InsertKind::DirectTyping
        };
        if text.is_empty() && replacement_range.is_none() {
            // AppKit deletion carries an explicit range. An empty implicit
            // commit restores the pre-mark document, including its selection.
            return self.marked.is_some() && self.cancel();
        }
        let mark_before = self.marked.take();
        if !self.protected {
            let end = range.start + text.encode_utf16().count();
            self.text.splice(range, text.encode_utf16());
            self.selection = [end; 2];
            self.set_caret(None);
        }
        self.push(
            MacOsImeEvent::InsertText {
                kind,
                consumed_key: false,
                text,
                replacement_range,
            },
            mark_before,
        )
    }
    /// Finish the composition, cancelling an explicitly empty mark.
    pub fn unmark(&mut self) -> bool {
        // A nonempty grapheme may have no visible bytes in the bounded window.
        if self.marked.as_ref().is_some_and(|mark| mark.explicit_empty) {
            return self.cancel();
        }
        let mark_before = self.marked.take();
        if let Some(mark) = &mark_before {
            self.selection = [mark.range.end; 2];
            self.set_caret(None);
        } else if !self.protected {
            return false;
        }
        self.push(
            MacOsImeEvent::UnmarkText {
                consumed_key: false,
            },
            mark_before,
        )
    }
    /// Undo the composition splice and queue a cancellation when admitted.
    pub fn cancel(&mut self) -> bool {
        let mark_before = self.marked.take();
        if let Some(mark) = &mark_before {
            self.text
                .splice(mark.inner_range(), mark.original.iter().copied());
            self.selection = mark.selection;
            self.set_caret(None);
        } else if !self.protected {
            return false;
        }
        self.push(
            MacOsImeEvent::CancelComposition {
                consumed_key: false,
            },
            mark_before,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_see_pending_writes_and_cancel_restores_direction() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "a😀b", [3, 1]));
        assert!(!s.insert_text("x".into(), Some(2..3)));
        assert!(s.substring(0..usize::MAX).is_none());
        assert!(s.set_marked_text(
            "ni".into(),
            1..2,
            None,
            vec![(0..2, PreeditClauseStyle::Raw)]
        ));
        assert_eq!(s.substring(0..4).unwrap(), "anib");
        assert_eq!(s.selection(), Some([2, 3]));
        assert!(s.cancel());
        assert_eq!(s.selection(), Some([3, 1]));
        assert_eq!(s.substring(1..3).unwrap(), "😀");
        assert!(!s.publish([2; 4], "", [0, 0]));
        s.protect([2; 4]);
        assert!(s.substring(0..0).is_none());
        assert!(s.insert_text("secret".into(), None));
        assert!(!format!("{s:?}{:?}", s.pop_event()).contains("secret"));
        assert!(s.text.is_empty());
    }
    #[test]
    fn unmark_commits_the_visible_span_and_collapses_the_selection() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "abc", [3, 1]));
        assert!(s.set_marked_text("字".into(), 0..1, None, vec![]));
        assert!(s.unmark());
        assert_eq!(s.selection(), Some([2, 2]));
        assert_eq!(s.substring(0..2).as_deref(), Some("a字"));
        assert!(!s.unmark());
    }
    #[test]
    fn queued_callbacks_keep_the_original_token_until_publication() {
        let mut s = MacOsShadowState::default();
        let first = [1, 2, 3, 4];
        let next = [1, 2, 3, 5];
        assert!(s.publish(first, "ab", [1, 1]));
        assert!(s.set_marked_text("ni".into(), 2..2, None, vec![]));
        assert!(s.insert_text("你".into(), Some(1..3)));
        assert_eq!(s.pop_event().unwrap().0, first);
        assert_eq!(s.stamp(), Some(first));
        assert!(matches!(
            s.pop_event(),
            Some((
                _,
                MacOsImeEvent::InsertText {
                    kind: InsertKind::ExplicitReplacement,
                    replacement_range: Some(r),
                    ..
                }
            )) if r == (1..3)
        ));
        assert!(s.publish(next, "a你b", [2, 2]));
        assert_eq!(s.stamp(), Some(next));
    }
    #[test]
    fn geometry_queries_reject_split_pairs_and_clear_on_redaction() {
        let mut s = MacOsShadowState::default();
        s.publish([1; 4], "a😀b", [1, 1]);
        let caret = LogicalRect {
            x: 12.,
            y: 10.,
            width: 1.,
            height: 16.,
        };
        let span = LogicalRect {
            width: 20.,
            ..caret
        };
        s.set_caret(Some(caret));
        s.cache_segment(1..3, span, [Some(1), Some(3)]);
        assert_eq!(s.first_rect(1..1), Some((1..1, caret)));
        assert_eq!(s.first_rect(1..3), Some((1..3, span)));
        assert_eq!(s.index_at([20., 18.]), Some(1));
        assert_eq!(s.index_at([28., 18.]), Some(3));
        assert_eq!(s.first_rect(1..2), None);
        assert_eq!(s.substring(2..3), None);
        s.protect([2; 4]);
        s.set_caret(Some(caret));
        assert_eq!(s.first_rect(0..0), None);
        assert_eq!(s.index_at([12., 18.]), None);
    }
    #[test]
    fn bounded_queue_invalidates_dependent_splices() {
        let mut s = MacOsShadowState::default();
        s.publish([0; 4], "", [0, 0]);
        for _ in 0..256 {
            assert!(s.insert_text("a".into(), None));
        }
        assert!(!s.insert_text("b".into(), None));
        assert!(s.stamp().is_none());
        assert!(!s.has_events());
    }

    #[test]
    fn overflow_keeps_one_discard_for_the_retired_composition_only() {
        let overflow = || {
            let mut s = MacOsShadowState::default();
            assert!(s.publish([1; 4], "", [0; 2]));
            for _ in 0..256 {
                assert!(s.set_marked_text("a".into(), 1..1, None, vec![]));
            }
            assert!(!s.set_marked_text("b".into(), 1..1, None, vec![]));
            assert!(s.stamp().is_none() && !s.has_events() && s.marked_range().is_none());
            s
        };
        let mut s = overflow();
        s.disable();
        assert!(s.take_discard());
        assert!(!s.take_discard());
        let mut s = overflow();
        assert!(s.publish([1, 1, 2, 1], "", [0; 2]));
        assert!(!s.take_discard());
        assert!(s.set_marked_text("new".into(), 3..3, None, vec![]));
        assert!(!s.take_discard());
    }

    #[test]
    fn explicit_empty_mark_is_reversible_until_an_explicit_deletion() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "abc", [2, 1]));
        assert!(s.set_marked_text(String::new(), 0..0, Some(0..2), vec![]));
        assert_eq!(s.marked_range(), Some(0..0));
        assert_eq!(s.substring(0..1).as_deref(), Some("c"));
        assert!(s.unmark());
        assert_eq!(s.substring(0..3).as_deref(), Some("abc"));
        assert_eq!(s.selection(), Some([2, 1]));
        assert!(s.insert_text(String::new(), Some(0..2)));
        assert_eq!(s.substring(0..1).as_deref(), Some("c"));
    }

    #[test]
    fn every_splice_invalidates_caret_and_segments() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "ab", [1; 2]));
        for step in 0..5 {
            let rect = LogicalRect::default();
            s.set_caret(Some(rect));
            s.cache_segment(0..1, rect, [Some(0), Some(1)]);
            assert!(match step {
                0 | 2 => s.set_marked_text("x".into(), 1..1, None, vec![]),
                1 => s.cancel(),
                3 => s.unmark(),
                _ => s.insert_text("z".into(), None),
            });
            assert!(s.first_rect(0..1).is_none());
            let caret = s.selection().unwrap()[1];
            assert!(s.first_rect(caret..caret).is_none());
            assert!(s.index_at([0., 0.]).is_none());
        }
    }

    #[test]
    fn authoritative_window_preserves_cancellation_and_drops_dependent_ranges() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "ab😀", [4, 2]));
        assert!(s.set_marked_text("ni".into(), 2..2, None, vec![]));
        s.pop_event().unwrap();
        s.accept_popped_event();
        let next = [1, 1, 1, 2];
        assert!(s.publish_authoritative(
            next,
            "bni",
            [3; 2],
            Some(1..3),
            [0, 1],
            (false, [false; 2]),
        ));
        assert!(s.cancel());
        assert_eq!(s.selection(), Some([3, 1]));
        assert_eq!(s.substring(0..3).as_deref(), Some("b😀"));
        assert!(s.insert_text("z".into(), Some(0..1)));
        assert!(s.publish_authoritative(next, "b😀", [3, 1], None, [1; 2], (false, [false; 2]),));
        assert!(!s.has_events());
    }

    #[test]
    fn direct_commit_and_explicit_replacement_are_distinct() {
        let mut s = MacOsShadowState::default();
        s.publish([1; 4], "ab", [1; 2]);
        s.set_marked_text("n".into(), 1..1, None, vec![]);
        s.insert_text("你".into(), None);
        s.insert_text("字".into(), Some(1..2));
        s.pop_event();
        for expected in [
            InsertKind::CompositionCommit,
            InsertKind::ExplicitReplacement,
        ] {
            assert!(
                matches!(s.pop_event(),Some((_,MacOsImeEvent::InsertText{kind,consumed_key:false,..})) if kind==expected)
            );
        }
    }

    #[test]
    fn rejected_popped_edit_predates_queued_tail_mark_metadata() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish([1; 4], "ab", [1, 1]));
        // Event 1 creates a speculative mark from idle (mark_before = None).
        assert!(s.set_marked_text("x".into(), 1..1, None, vec![]));
        // Event 2 queues behind it with mark_before = Some(mark from Event 1).
        assert!(s.set_marked_text("xy".into(), 2..2, None, vec![]));
        s.pop_event().unwrap();
        // Host rejects Event 1 (no accept_popped_event) and republishes a host-owned mark.
        let next = [1, 1, 1, 2];
        assert!(s.publish_authoritative(
            next,
            "azb",
            [2, 2],
            Some(1..2),
            [0, 0],
            (false, [false; 2]),
        ));
        // Must NOT inherit Event 1's speculative original ("") or selection ([1, 1]) from Event 2.
        assert!(s.cancel());
        assert_eq!(s.substring(0..3).as_deref(), Some("azb"));
        assert_eq!(s.selection(), Some([2, 2]));
    }

    #[test]
    fn first_rect_clips_oversized_end_and_resolves_empty_mark_anchor() {
        let mut s = MacOsShadowState::default();
        assert!(s.publish_authoritative(
            [1; 4],
            "a😀b",
            [4, 4],
            Some(1..4),
            [0, 0],
            (false, [false; 2]),
        ));
        let caret = LogicalRect {
            x: 40.,
            y: 10.,
            width: 1.,
            height: 16.,
        };
        let wide_mark = LogicalRect {
            x: 12.,
            y: 10.,
            width: 28.,
            height: 32.,
        };
        let cell = LogicalRect {
            x: 12.,
            y: 10.,
            width: 14.,
            height: 16.,
        };
        s.set_caret(Some(caret));
        // Before caching segments at mark start, empty query inside mark falls back to caret,
        // while an empty query outside both mark and selection stays None.
        assert_eq!(s.first_rect(1..1), Some((1..1, caret)));
        assert_eq!(s.first_rect(0..0), None);

        // With non-empty segments cached at pos, empty query derives a zero-width left edge
        // from the shortest segment (preserving single-line height).
        s.cache_segment(1..4, wide_mark, [None, None]);
        s.cache_segment(1..3, cell, [Some(1), Some(3)]);
        assert_eq!(
            s.first_rect(1..1),
            Some((
                1..1,
                LogicalRect {
                    width: 0.0,
                    ..cell
                }
            ))
        );
        // Oversized end is clipped to text.len() while in-bounds split surrogate stays rejected.
        assert_eq!(s.first_rect(1..30), Some((1..4, wide_mark)));
        assert_eq!(s.first_rect(1..2), None);
        assert_eq!(s.first_rect(5..30), None);

        // An explicitly cached empty segment takes precedence and does not shadow cell hit-tests.
        let exact_empty = LogicalRect {
            x: 12.,
            y: 10.,
            width: 1.,
            height: 16.,
        };
        s.set_caret(Some(caret));
        s.cache_segment(1..1, exact_empty, [None, None]);
        s.cache_segment(1..3, cell, [Some(1), Some(3)]);
        assert_eq!(s.first_rect(1..1), Some((1..1, exact_empty)));
        assert_eq!(s.index_at([12.5, 18.]), Some(1));
    }
}
