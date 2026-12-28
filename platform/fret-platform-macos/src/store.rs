//! All ranges are local UTF-16 offsets. The host maps the publication to the document.
use std::{collections::VecDeque, fmt, ops::Range};

/// Surface, occupant, session and publication revision.
pub type Stamp = [u64; 4];
pub type Clause = (Range<usize>, PreeditClauseStyle);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditClauseStyle {
    Raw,
    Converted,
    TargetSelected,
    Error,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertKind {
    DirectTyping,
    CompositionCommit,
    ExplicitReplacement,
}

#[derive(PartialEq, Eq)]
pub enum MacOsImeEvent {
    InsertText {
        kind: InsertKind,
        consumed_key: bool,
        text: String,
        replacement_range: Option<Range<usize>>,
    },
    SetMarkedText {
        consumed_key: bool,
        text: String,
        selected_range: Range<usize>,
        replacement_range: Option<Range<usize>>,
        clauses: Vec<Clause>,
    },
    UnmarkText {
        consumed_key: bool,
    },
    CancelComposition {
        consumed_key: bool,
    },
    DoCommandBySelector(String),
    KeyDownFallback(u16),
    KeyUpFallback(u16),
}
impl fmt::Debug for MacOsImeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InsertText { .. } => "InsertText",
            Self::SetMarkedText { .. } => "SetMarkedText",
            Self::UnmarkText { .. } => "UnmarkText",
            Self::CancelComposition { .. } => "CancelComposition",
            Self::DoCommandBySelector(_) => "DoCommandBySelector",
            Self::KeyDownFallback(_) => "KeyDownFallback",
            Self::KeyUpFallback(_) => "KeyUpFallback",
        })
    }
}

struct Mark {
    range: Range<usize>,
    original: Vec<u16>,
    selection: [usize; 2],
    clauses: Vec<Clause>,
}

/// Immutable postcondition for one callback, even while AppKit is ahead.
pub struct EditReceipt {
    text: Vec<u16>,
    selection: [usize; 2],
    mark: Option<Range<usize>>,
}
impl fmt::Debug for EditReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditReceipt").finish_non_exhaustive()
    }
}
impl EditReceipt {
    pub fn units(&self) -> &[u16] {
        &self.text
    }
    pub fn selection(&self) -> [usize; 2] {
        self.selection
    }
    pub fn mark(&self) -> Option<Range<usize>> {
        self.mark.clone()
    }
}
struct Packet {
    stamp: Stamp,
    event: MacOsImeEvent,
    receipt: Option<EditReceipt>,
}

#[derive(Default)]
pub struct MacOsShadowState {
    stamp: Option<Stamp>,
    protected: bool,
    text: Vec<u16>,
    selection: [usize; 2],
    marked: Option<Mark>,
    caret: Option<LogicalRect>,
    geometry: Option<[u64; 2]>,
    rects: Vec<(Range<usize>, LogicalRect, [Option<usize>; 2])>,
    events: VecDeque<Packet>,
    pending: Option<EditReceipt>,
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
    /// The synchronous shadow can be several callbacks ahead of the host. Keep
    /// the transaction token until the last dependent edit has been applied.
    pub fn acknowledge(
        &mut self,
        next: Stamp,
        draft: &str,
        selection: [usize; 2],
    ) -> Option<Stamp> {
        let matches = self.pending.as_ref().map_or_else(
            || self.selection == selection && self.text.iter().copied().eq(draft.encode_utf16()),
            |r| r.selection == selection && r.units().iter().copied().eq(draft.encode_utf16()),
        );
        if !matches || self.protected || self.stamp?[..3] != next[..3] {
            self.events.clear();
            return None;
        }
        self.pending = None;
        if !self.has_events() {
            self.stamp = Some(next);
        }
        self.stamp
    }
    pub fn receipt(&self) -> Option<&EditReceipt> {
        self.pending.as_ref()
    }
    /// After the host verified the absolute overlap, move the final shadow to
    /// the settled window. Dependent callbacks still use the original ACP base.
    pub fn reconcile(
        &mut self,
        next: Stamp,
        draft: &str,
        selection: [usize; 2],
        mark: Option<Range<usize>>,
        origins: [usize; 2],
    ) -> Option<Stamp> {
        let current = self.stamp?;
        if self.protected || current[..3] != next[..3] {
            return None;
        }
        self.pending.take()?;
        if self.has_edits() {
            return Some(current);
        }
        let units: Vec<_> = draft.encode_utf16().collect();
        if !valid(&units, &sorted(selection)) {
            return None;
        }
        match (&mut self.marked, mark) {
            (Some(m), Some(range)) if valid(&units, &range) => {
                let [old, new] = origins;
                let restored_len = units.len() - range.len() + m.original.len();
                m.selection = m.selection.map(|i| {
                    old.checked_add(i)
                        .and_then(|i| i.checked_sub(new))
                        .filter(|&i| i <= restored_len)
                        .unwrap_or(range.start)
                });
                m.range = range;
            }
            (None, None) => (),
            _ => return None,
        }
        self.stamp = Some(next);
        self.text = units;
        self.selection = selection;
        self.set_caret(None);
        self.stamp
    }
    pub fn publish(&mut self, stamp: Stamp, text: &str, selection: [usize; 2]) -> bool {
        if !self.events.is_empty() || self.marked.is_some() {
            return false;
        }
        let units: Vec<_> = text.encode_utf16().collect();
        if !valid(&units, &sorted(selection)) {
            return false;
        }
        *self = Self {
            stamp: Some(stamp),
            text: units,
            selection,
            ..Self::default()
        };
        true
    }
    pub fn protect(&mut self, stamp: Stamp) {
        *self = Self {
            stamp: Some(stamp),
            protected: true,
            ..Self::default()
        };
    }
    pub fn disable(&mut self) {
        *self = Self::default();
    }
    pub fn selection(&self) -> Option<[usize; 2]> {
        (self.stamp.is_some() && !self.protected).then_some(self.selection)
    }
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| m.range.clone())
    }
    pub fn clauses(&self) -> &[Clause] {
        self.marked.as_ref().map_or(&[], |m| m.clauses.as_slice())
    }
    pub fn substring(&self, range: Range<usize>) -> Option<String> {
        self.selection()?;
        if !valid(&self.text, &range) {
            return None;
        }
        String::from_utf16(&self.text[range]).ok()
    }
    pub fn proposed_substring(&self, range: Range<usize>) -> Option<(Range<usize>, String)> {
        let actual = range.start..range.end.min(self.text.len());
        let value = self.substring(actual.clone())?;
        Some((actual, value))
    }
    pub fn set_geometry_stamp(&mut self, stamp: Option<[u64; 2]>) {
        if self.geometry != stamp {
            self.geometry = stamp;
            self.set_caret(None);
        }
    }
    pub fn set_caret(&mut self, rect: Option<LogicalRect>) {
        self.caret = rect;
        self.rects.clear();
    }
    pub fn cache_rect(&mut self, range: Range<usize>, rect: LogicalRect) {
        let start = range.start;
        self.cache_segment(range, rect, [Some(start); 2]);
    }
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
    pub fn first_rect(&self, r: Range<usize>) -> Option<(Range<usize>, LogicalRect)> {
        self.selection()?;
        if !valid(&self.text, &r) {
            return None;
        }
        if r.is_empty() && r.start == self.selection[1] {
            return Some((r, self.caret?));
        }
        self.rects
            .iter()
            .filter(|(k, _, _)| {
                k.start == r.start && k.end <= r.end && k.is_empty() == r.is_empty()
            })
            .max_by_key(|(k, _, _)| k.len())
            .map(|(k, r, _)| (k.clone(), *r))
    }
    pub fn index_at(&self, [x, y]: [f64; 2]) -> Option<usize> {
        let hit = |r: &LogicalRect| {
            x >= r.x && x <= r.x + r.width.max(1.) && y >= r.y && y <= r.y + r.height
        };
        if self.caret.as_ref().is_some_and(hit) {
            return Some(self.selection()?[1]);
        }
        self.rects
            .iter()
            .find(|(_, r, _)| hit(r))
            .and_then(|(_, r, h)| h[usize::from(x >= r.x + r.width * 0.5)])
    }
    pub fn has_edits(&self) -> bool {
        self.events.iter().any(|p| p.receipt.is_some())
    }
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }
    pub fn pop_event(&mut self) -> Option<(Stamp, MacOsImeEvent)> {
        let p = self.events.pop_front()?;
        self.pending = p.receipt;
        Some((p.stamp, p.event))
    }
    fn push(&mut self, event: MacOsImeEvent) -> bool {
        let Some(stamp) = self.stamp else {
            return false;
        };
        // Do not evict a predecessor and then apply edits relative to a missing splice.
        if self.events.len() >= 256 {
            self.disable();
            return false;
        }
        let receipt = (!self.protected
            && matches!(
                event,
                MacOsImeEvent::InsertText { .. }
                    | MacOsImeEvent::SetMarkedText { .. }
                    | MacOsImeEvent::CancelComposition { .. }
                    | MacOsImeEvent::UnmarkText { .. }
            ))
        .then(|| EditReceipt {
            text: self.text.clone(),
            selection: self.selection,
            mark: self.marked_range(),
        });
        self.events.push_back(Packet {
            stamp,
            event,
            receipt,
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
    pub fn command(&mut self, selector: String) -> bool {
        self.push(MacOsImeEvent::DoCommandBySelector(selector))
    }
    pub fn key_fallback(&mut self, code: u16, down: bool) -> bool {
        self.push(if down {
            MacOsImeEvent::KeyDownFallback(code)
        } else {
            MacOsImeEvent::KeyUpFallback(code)
        })
    }
    fn replacement(&self, r: &Option<Range<usize>>) -> Option<Range<usize>> {
        self.stamp?;
        if self.protected {
            return r.is_none().then_some(0..0);
        }
        let range = r
            .clone()
            .or_else(|| self.marked_range())
            .unwrap_or_else(|| sorted(self.selection));
        valid(&self.text, &range).then_some(range)
    }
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
        if text.is_empty() {
            return self.cancel();
        }
        let units: Vec<_> = text.encode_utf16().collect();
        if !valid(&units, &selected_range) || clauses.iter().any(|(r, _)| !valid(&units, r)) {
            return false;
        }
        let replacement_range = replacement_range.filter(|_| self.marked.is_none());
        if !self.protected {
            let end = range.start + units.len();
            let mut mark = match self.marked.take() {
                Some(mark) if mark.range == range => mark,
                Some(mark) => {
                    self.marked = Some(mark);
                    return false;
                }
                None => Mark {
                    range: range.clone(),
                    original: self.text[range.clone()].to_vec(),
                    selection: self.selection,
                    clauses: vec![],
                },
            };
            mark.range = range.start..end;
            mark.clauses.clone_from(&clauses);
            self.selection = [
                range.start + selected_range.start,
                range.start + selected_range.end,
            ];
            self.text.splice(range, units);
            self.marked = Some(mark);
            self.rects.clear();
        }
        self.push(MacOsImeEvent::SetMarkedText {
            consumed_key: false,
            text,
            selected_range,
            replacement_range,
            clauses,
        })
    }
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
        let replacement_range =
            replacement_range.filter(|r| Some(r) != self.marked_range().as_ref());
        if !self.protected {
            let end = range.start + text.encode_utf16().count();
            self.text.splice(range, text.encode_utf16());
            self.selection = [end; 2];
            self.marked = None;
            self.rects.clear();
        }
        self.push(MacOsImeEvent::InsertText {
            kind,
            consumed_key: false,
            text,
            replacement_range,
        })
    }
    pub fn unmark(&mut self) -> bool {
        if let Some(mark) = self.marked.take() {
            self.selection = [mark.range.end; 2];
            self.rects.clear();
        } else if !self.protected {
            return false;
        }
        self.push(MacOsImeEvent::UnmarkText {
            consumed_key: false,
        })
    }
    pub fn cancel(&mut self) -> bool {
        if let Some(mark) = self.marked.take() {
            self.text.splice(mark.range, mark.original);
            self.selection = mark.selection;
            self.rects.clear();
        } else if !self.protected {
            return false;
        }
        self.push(MacOsImeEvent::CancelComposition {
            consumed_key: false,
        })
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
    fn receipts_keep_the_original_token_until_the_batch_settles() {
        let mut s = MacOsShadowState::default();
        let first = [1, 2, 3, 4];
        let next = [1, 2, 3, 5];
        assert!(s.publish(first, "ab", [1, 1]));
        assert!(s.set_marked_text("ni".into(), 2..2, None, vec![]));
        assert!(s.insert_text("你".into(), Some(1..3)));
        s.pop_event();
        assert_eq!(s.acknowledge(next, "anib", [3, 3]), Some(first));
        assert!(matches!(
            s.pop_event(),
            Some((
                _,
                MacOsImeEvent::InsertText {
                    replacement_range: None,
                    ..
                }
            ))
        ));
        assert_eq!(s.acknowledge(next, "other", [2, 2]), None);
        assert_eq!(s.acknowledge(next, "a你b", [2, 2]), Some(next));
        assert_eq!(s.acknowledge([2; 4], "a你b", [2, 2]), None);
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
        s.cache_rect(1..3, span);
        assert_eq!(s.first_rect(1..1), Some((1..1, caret)));
        assert_eq!(s.first_rect(1..3), Some((1..3, span)));
        assert_eq!(s.index_at([20., 18.]), Some(1));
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
    fn rewrite_or_denial_aborts_the_dependent_batch() {
        for (draft, sel) in [("aXXb", 3), ("ab", 1), ("aYb", 2)] {
            let mut s = MacOsShadowState::default();
            s.publish([1; 4], "ab", [1; 2]);
            assert!(s.insert_text("X".into(), None));
            assert!(s.insert_text("Z".into(), Some(1..2)));
            assert!(matches!(
                s.pop_event(),
                Some((
                    _,
                    MacOsImeEvent::InsertText {
                        kind: InsertKind::DirectTyping,
                        ..
                    }
                ))
            ));
            assert_eq!(s.acknowledge([1; 4], draft, [sel; 2]), None);
            assert_eq!(s.pop_event(), None);
            assert!(s.publish([1; 4], draft, [sel; 2]));
            assert_eq!(s.substring(0..draft.len()).as_deref(), Some(draft));
        }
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
}
