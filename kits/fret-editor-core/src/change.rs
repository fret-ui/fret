//! Immutable edit descriptors (`ChangeDesc`), text diffs (`ChangeSet`), and transactions.
//!
//! Modeled after CodeMirror 6's `ChangeDesc` / `ChangeSet`:
//! - Compact alternating retain/replace sections in canonical normalized form.
//! - Strict monoid composition associativity `(c1 ∘ c2) ∘ c3 == c1 ∘ (c2 ∘ c3)`, exact
//!   pointwise position homomorphism for surviving positions (and pure insertions), and
//!   the canonical merged-replace envelope law when adjacent replacements coalesce.

use std::{fmt, ops::Range};

pub(crate) use crate::coords::MapAssoc;

/// Errors produced when building, composing, or applying document changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChangeError {
    /// A generated edit exceeds its caller-supplied insertion budget.
    ExpansionLimit,
    /// An edit range had `from > to`.
    InvalidRange {
        /// Supplied start byte offset.
        from: usize,
        /// Supplied end byte offset.
        to: usize,
    },
    /// An edit range extended beyond the document length.
    OutOfBounds {
        /// Supplied offset.
        offset: usize,
        /// Document length in bytes.
        doc_len: usize,
    },
    /// Two edits in the same batch overlapped (`prev.to > next.from`).
    OverlappingEdits {
        /// End of the earlier edit.
        prev_to: usize,
        /// Start of the overlapping edit.
        next_from: usize,
    },
    /// Composing or applying two changes whose intermediate document lengths disagreed.
    LengthMismatch {
        /// Expected document length.
        expected: usize,
        /// Actual supplied document length.
        actual: usize,
    },
    /// A byte offset did not fall on a UTF-8 character boundary in the target string.
    InvalidUtf8Boundary {
        /// Offending byte offset.
        offset: usize,
    },
    /// An endpoint splits a CRLF line ending.
    SplitCrLf {
        /// Offending byte offset.
        offset: usize,
    },
    /// Computing merged section or post-change lengths overflowed `usize::MAX`.
    LengthOverflow,
    /// Reserving buffer capacity for an edit or its inverse failed (e.g. huge shared-rope delete).
    AllocationFailed {
        /// Requested byte capacity that could not be reserved.
        bytes: usize,
    },
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ExpansionLimit => f.write_str("expanded edit exceeds its byte budget"),
            Self::InvalidRange { from, to } => write!(f, "invalid edit range {from}..{to}"),
            Self::OutOfBounds { offset, doc_len } => {
                write!(f, "edit offset {offset} exceeds document length {doc_len}")
            }
            Self::OverlappingEdits { prev_to, next_from } => {
                write!(f, "overlapping edits: {prev_to} > {next_from}")
            }
            Self::LengthMismatch { expected, actual } => {
                write!(
                    f,
                    "document length mismatch: expected {expected}, got {actual}"
                )
            }
            Self::InvalidUtf8Boundary { offset } => {
                write!(f, "offset {offset} is not a UTF-8 character boundary")
            }
            Self::SplitCrLf { offset } => write!(f, "offset {offset} splits a CRLF line ending"),
            Self::LengthOverflow => write!(f, "document or inserted length overflowed usize::MAX"),
            Self::AllocationFailed { bytes } => {
                write!(f, "failed to allocate {bytes} bytes for change payload")
            }
        }
    }
}

impl std::error::Error for ChangeError {}

/// Single atomic length-only edit specification for [`ChangeDesc::from_edits`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChangeSpec {
    /// Start byte offset in the original document.
    pub from: usize,
    /// End byte offset in the original document (`>= from`).
    pub to: usize,
    /// Number of bytes inserted to replace `from..to`.
    pub insert_len: usize,
}

impl ChangeSpec {
    /// Creates a replacement of `from..to` with `insert_len` bytes.
    #[must_use]
    pub const fn replace(from: usize, to: usize, insert_len: usize) -> Self {
        Self {
            from,
            to,
            insert_len,
        }
    }

    /// Creates a pure insertion of `insert_len` bytes at `pos`.
    #[must_use]
    pub const fn insert(pos: usize, insert_len: usize) -> Self {
        Self {
            from: pos,
            to: pos,
            insert_len,
        }
    }

    /// Creates a pure deletion of `from..to`.
    #[must_use]
    pub const fn delete(from: usize, to: usize) -> Self {
        Self {
            from,
            to,
            insert_len: 0,
        }
    }
}

/// Old and new byte bounds of one contiguous replaced region inside a [`ChangeDesc`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChangedRange {
    /// Start offset in the pre-change document.
    pub old_from: usize,
    /// End offset in the pre-change document.
    pub old_to: usize,
    /// Start offset in the post-change document.
    pub new_from: usize,
    /// End offset in the post-change document.
    pub new_to: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChangeSection {
    pub(crate) old_len: usize,
    /// `None` denotes retaining `old_len` untouched bytes; `Some(ins)` replaces `old_len` with `ins`.
    pub(crate) inserted: Option<usize>,
}

impl ChangeSection {
    #[inline]
    pub(crate) const fn new_len(self) -> usize {
        match self.inserted {
            None => self.old_len,
            Some(ins) => ins,
        }
    }

    #[inline]
    pub(crate) const fn is_replace(self) -> bool {
        self.inserted.is_some()
    }
}

fn push_section(
    sections: &mut Vec<ChangeSection>,
    section: ChangeSection,
) -> Result<(), ChangeError> {
    match section.inserted {
        None => {
            if section.old_len == 0 {
                return Ok(());
            }
            if let Some(last) = sections.last_mut()
                && last.inserted.is_none()
            {
                last.old_len = last
                    .old_len
                    .checked_add(section.old_len)
                    .ok_or(ChangeError::LengthOverflow)?;
                return Ok(());
            }
            sections.push(section);
            Ok(())
        }
        Some(ins) => {
            if section.old_len == 0 && ins == 0 {
                return Ok(());
            }
            if let Some(last) = sections.last_mut()
                && let Some(prev_ins) = &mut last.inserted
            {
                let merged_old = last
                    .old_len
                    .checked_add(section.old_len)
                    .ok_or(ChangeError::LengthOverflow)?;
                let merged_ins = prev_ins
                    .checked_add(ins)
                    .ok_or(ChangeError::LengthOverflow)?;
                last.old_len = merged_old;
                *prev_ins = merged_ins;
                return Ok(());
            }
            sections.push(section);
            Ok(())
        }
    }
}

/// Compact, length-only description of a document change supporting exact position mapping
/// and associative composition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeDesc {
    sections: Vec<ChangeSection>,
    old_len: usize,
    new_len: usize,
}

impl ChangeDesc {
    /// Transport a replacement without absorbing concurrent changes. At a
    /// shared insertion gap, `None` rejects the ambiguous order.
    pub fn map_disjoint(
        &self,
        range: Range<usize>,
        shared_gap: Option<MapAssoc>,
    ) -> Result<Range<usize>, ChangeError> {
        validate_range(self.length(), range.start, range.end)?;
        let mut side = MapAssoc::After;
        for r in self.iter_changed_ranges() {
            if range.is_empty() && range.start == r.old_from {
                side = if r.old_from == r.old_to {
                    shared_gap.ok_or(ChangeError::OverlappingEdits {
                        prev_to: r.old_to,
                        next_from: range.start,
                    })?
                } else {
                    MapAssoc::Before
                };
            }
            if range.start < r.old_to && range.end > r.old_from {
                return Err(ChangeError::OverlappingEdits {
                    prev_to: r.old_to,
                    next_from: range.start,
                });
            }
        }
        let start = self.map_pos(range.start, side);
        Ok(start..if range.is_empty() {
            start
        } else {
            self.map_pos(range.end, MapAssoc::Before)
        })
    }

    /// Constructs an identity change over a document of `doc_len` bytes.
    #[must_use]
    pub fn empty(doc_len: usize) -> Self {
        let mut sections = Vec::new();
        if doc_len > 0 {
            sections.push(ChangeSection {
                old_len: doc_len,
                inserted: None,
            });
        }
        Self {
            sections,
            old_len: doc_len,
            new_len: doc_len,
        }
    }

    /// Constructs a canonical [`ChangeDesc`] from non-overlapping edits (sorted automatically).
    pub fn from_edits(
        doc_len: usize,
        edits: impl IntoIterator<Item = ChangeSpec>,
    ) -> Result<Self, ChangeError> {
        Self::from_edits_vec(doc_len, edits.into_iter().collect())
    }

    fn from_edits_vec(doc_len: usize, edits: Vec<ChangeSpec>) -> Result<Self, ChangeError> {
        let sorted = sorted_edits(doc_len, edits, |e| (e.from, e.to))?;
        // Check overlap lazily so an earlier length overflow retains precedence.
        let mut cursor = 0;
        Self::from_sorted(
            doc_len,
            sorted.into_iter().map(|edit| {
                check_overlap(cursor, edit.from)?;
                cursor = edit.to;
                Ok(edit)
            }),
        )
    }

    fn from_sorted(
        doc_len: usize,
        sorted: impl ExactSizeIterator<Item = Result<ChangeSpec, ChangeError>>,
    ) -> Result<Self, ChangeError> {
        let mut sections = Vec::with_capacity(sorted.len() * 2 + 1);
        let mut cursor = 0usize;
        let mut new_len = 0usize;
        for edit in sorted {
            let edit = edit?;
            if edit.from > cursor {
                let retain = edit.from - cursor;
                push_section(
                    &mut sections,
                    ChangeSection {
                        old_len: retain,
                        inserted: None,
                    },
                )?;
                new_len = new_len
                    .checked_add(retain)
                    .ok_or(ChangeError::LengthOverflow)?;
            }
            let del = edit.to - edit.from;
            if del > 0 || edit.insert_len > 0 {
                push_section(
                    &mut sections,
                    ChangeSection {
                        old_len: del,
                        inserted: Some(edit.insert_len),
                    },
                )?;
                new_len = new_len
                    .checked_add(edit.insert_len)
                    .ok_or(ChangeError::LengthOverflow)?;
            }
            cursor = edit.to;
        }
        if cursor < doc_len {
            let tail = doc_len - cursor;
            push_section(
                &mut sections,
                ChangeSection {
                    old_len: tail,
                    inserted: None,
                },
            )?;
            new_len = new_len
                .checked_add(tail)
                .ok_or(ChangeError::LengthOverflow)?;
        }
        Ok(Self {
            sections,
            old_len: doc_len,
            new_len,
        })
    }

    /// Returns whether no bytes are inserted or deleted by this change.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(|s| !s.is_replace())
    }

    /// Original document length in bytes before this change.
    #[inline]
    #[must_use]
    pub const fn length(&self) -> usize {
        self.old_len
    }

    /// Document length in bytes after this change.
    #[inline]
    #[must_use]
    pub const fn new_length(&self) -> usize {
        self.new_len
    }

    /// Returns the length-only inverse descriptor (`self.length() == inv.new_length()`).
    #[must_use]
    pub fn invert(&self) -> Self {
        let mut sections = Vec::with_capacity(self.sections.len());
        for &sec in &self.sections {
            let swapped = match sec.inserted {
                None => sec,
                Some(ins) => ChangeSection {
                    old_len: ins,
                    inserted: Some(sec.old_len),
                },
            };
            // Section sums are already bounded by `self.old_len` and `self.new_len`.
            let _ = push_section(&mut sections, swapped);
        }
        Self {
            sections,
            old_len: self.new_len,
            new_len: self.old_len,
        }
    }

    /// Maps `pos` from the pre-change document to the post-change document, clamping out-of-range
    /// inputs to the document end.
    #[must_use]
    pub fn map_pos(&self, pos: usize, assoc: MapAssoc) -> usize {
        self.map_position(pos, assoc, false).unwrap_or(self.new_len)
    }

    /// Maps a position, dropping anchors whose associated side was deleted.
    ///
    /// Satisfies exact pointwise homomorphism
    /// `c2.map_pos(c1.map_pos(p, a), a) == c1.compose(&c2).unwrap().map_pos(p, a)` for every
    /// surviving (non-deleted) position and for all positions under pure insertions. When
    /// adjacent replacements coalesce into one canonical merged replacement section (for example
    /// `c1: 1..2 -> 1` followed by `c2: 0..1 -> 1` merging into `0..2 -> 2`), any stepped position
    /// touched by the merged replacement stays within the canonical envelope
    /// `c12.map_pos(p, Before) <= c2.map_pos(c1.map_pos(p, a), a) <= c12.map_pos(p, After)`.
    #[must_use]
    pub fn map_pos_opt(&self, pos: usize, assoc: MapAssoc) -> Option<usize> {
        self.map_position(pos, assoc, true)
    }

    fn map_position(&self, pos: usize, assoc: MapAssoc, reset: bool) -> Option<usize> {
        let before = assoc == MapAssoc::Before;
        let mut off_a = 0usize;
        let mut off_b = 0usize;

        for (idx, &sec) in self.sections.iter().enumerate() {
            #[cfg(test)]
            SECTION_VISITS.with(|n| n.set(n.get() + 1));
            let end_a = off_a + sec.old_len;
            match sec.inserted {
                None => {
                    // If `pos` sits right on the end boundary of a Retain followed by a Replace,
                    // delegate to the following Replace section so boundary bias applies consistently.
                    let has_next_replace = self
                        .sections
                        .get(idx + 1)
                        .is_some_and(|next| next.is_replace());
                    if pos < end_a || (pos == end_a && !has_next_replace) {
                        return Some(off_b + (pos - off_a));
                    }
                    off_a = end_a;
                    off_b += sec.old_len;
                }
                Some(ins) => {
                    let end_b = off_b + ins;
                    if pos <= end_a {
                        if sec.old_len == 0 {
                            // Pure insertion at `off_a == end_a == pos`: never a deletion.
                            return Some(if before { off_b } else { end_b });
                        }
                        if pos == off_a && before {
                            return Some(off_b);
                        }
                        if pos == end_a && !before {
                            return Some(end_b);
                        }
                        if reset {
                            return None;
                        }
                        return Some(if before { off_b } else { end_b });
                    }
                    off_a = end_a;
                    off_b = end_b;
                }
            }
        }
        Some(self.new_len)
    }

    /// Maps a non-empty half-open byte range `from..to`, dropping it (`None`) if it collapses.
    #[must_use]
    pub fn map_range(
        &self,
        from: usize,
        to: usize,
        inclusive_start: bool,
        inclusive_end: bool,
    ) -> Option<(usize, usize)> {
        let start_assoc = if inclusive_start {
            MapAssoc::Before
        } else {
            MapAssoc::After
        };
        let end_assoc = if inclusive_end {
            MapAssoc::After
        } else {
            MapAssoc::Before
        };
        let new_from = self.map_pos(from, start_assoc);
        let new_to = self.map_pos(to, end_assoc);
        (new_from < new_to).then_some((new_from, new_to))
    }

    /// Composes `self` followed sequentially by `other` (`A -> B` then `B -> C` yields `A -> C`).
    ///
    /// Adjacent replacements coalesce into canonical alternating retain/replace sections,
    /// preserving strict monoid associativity `(c1 ∘ c2) ∘ c3 == c1 ∘ (c2 ∘ c3)` and the
    /// merged-replace position mapping envelope described on [`Self::map_pos_opt`].
    pub fn compose(&self, other: &Self) -> Result<Self, ChangeError> {
        if self.new_len != other.old_len {
            return Err(ChangeError::LengthMismatch {
                expected: self.new_len,
                actual: other.old_len,
            });
        }
        let mut out = Vec::with_capacity(self.sections.len() + other.sections.len());
        let mut i = 0usize;
        let mut j = 0usize;

        let mut a = self.sections.first().copied();
        let mut b = other.sections.first().copied();
        if a.is_some() {
            i = 1;
        }
        if b.is_some() {
            j = 1;
        }

        let advance =
            |slot: &mut Option<ChangeSection>, idx: &mut usize, list: &[ChangeSection]| {
                *slot = list.get(*idx).copied();
                if slot.is_some() {
                    *idx += 1;
                }
            };

        while a.is_some() || b.is_some() {
            // Pure deletion from `self` produces 0 bytes in intermediate B: emit immediately.
            if let Some(sa) = a
                && sa.inserted == Some(0)
            {
                push_section(&mut out, sa)?;
                advance(&mut a, &mut i, &self.sections);
                continue;
            }
            // Pure insertion in `other` consumes 0 bytes from intermediate B: emit immediately.
            if let Some(sb) = b
                && sb.old_len == 0
                && sb.inserted.is_some()
            {
                push_section(&mut out, sb)?;
                advance(&mut b, &mut j, &other.sections);
                continue;
            }
            let (Some(mut sa), Some(mut sb)) = (a, b) else {
                break;
            };
            match (sa.inserted, sb.inserted) {
                (None, None) => {
                    let take = sa.old_len.min(sb.old_len);
                    push_section(
                        &mut out,
                        ChangeSection {
                            old_len: take,
                            inserted: None,
                        },
                    )?;
                    sa.old_len -= take;
                    sb.old_len -= take;
                    a = (sa.old_len > 0).then_some(sa);
                    b = (sb.old_len > 0).then_some(sb);
                    if a.is_none() {
                        advance(&mut a, &mut i, &self.sections);
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, &other.sections);
                    }
                }
                (Some(ins_a), None) => {
                    let take = ins_a.min(sb.old_len);
                    push_section(
                        &mut out,
                        ChangeSection {
                            old_len: sa.old_len,
                            inserted: Some(take),
                        },
                    )?;
                    let rem_a = ins_a - take;
                    sb.old_len -= take;
                    a = (rem_a > 0).then_some(ChangeSection {
                        old_len: 0,
                        inserted: Some(rem_a),
                    });
                    b = (sb.old_len > 0).then_some(sb);
                    if a.is_none() {
                        advance(&mut a, &mut i, &self.sections);
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, &other.sections);
                    }
                }
                (None, Some(ins_b)) => {
                    let take = sa.old_len.min(sb.old_len);
                    let emit_ins = if take == sb.old_len { ins_b } else { 0 };
                    push_section(
                        &mut out,
                        ChangeSection {
                            old_len: take,
                            inserted: Some(emit_ins),
                        },
                    )?;
                    sa.old_len -= take;
                    sb.old_len -= take;
                    a = (sa.old_len > 0).then_some(sa);
                    b = (sb.old_len > 0).then_some(ChangeSection {
                        old_len: sb.old_len,
                        inserted: Some(ins_b - emit_ins),
                    });
                    if a.is_none() {
                        advance(&mut a, &mut i, &self.sections);
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, &other.sections);
                    }
                }
                (Some(ins_a), Some(ins_b)) => {
                    let take = ins_a.min(sb.old_len);
                    let emit_ins = if take == sb.old_len { ins_b } else { 0 };
                    push_section(
                        &mut out,
                        ChangeSection {
                            old_len: sa.old_len,
                            inserted: Some(emit_ins),
                        },
                    )?;
                    let rem_a = ins_a - take;
                    sb.old_len -= take;
                    a = (rem_a > 0).then_some(ChangeSection {
                        old_len: 0,
                        inserted: Some(rem_a),
                    });
                    b = (sb.old_len > 0).then_some(ChangeSection {
                        old_len: sb.old_len,
                        inserted: Some(ins_b - emit_ins),
                    });
                    if a.is_none() {
                        advance(&mut a, &mut i, &self.sections);
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, &other.sections);
                    }
                }
            }
        }
        Ok(Self {
            sections: out,
            old_len: self.old_len,
            new_len: other.new_len,
        })
    }

    /// Iterates every replaced range `(old_from..old_to) -> (new_from..new_to)` in document order.
    pub fn iter_changed_ranges(&self) -> impl Iterator<Item = ChangedRange> + '_ {
        let mut old_off = 0usize;
        let mut new_off = 0usize;
        self.sections.iter().filter_map(move |&sec| {
            let old_from = old_off;
            let new_from = new_off;
            old_off += sec.old_len;
            new_off += sec.new_len();
            sec.is_replace().then_some(ChangedRange {
                old_from,
                old_to: old_off,
                new_from,
                new_to: new_off,
            })
        })
    }

    /// Iterates every replaced range in reverse document order with zero heap allocation.
    pub fn iter_changed_ranges_rev(&self) -> impl Iterator<Item = ChangedRange> + '_ {
        let mut old_off = self.old_len;
        let mut new_off = self.new_len;
        self.sections.iter().rev().filter_map(move |&sec| {
            let old_to = old_off;
            let new_to = new_off;
            old_off -= sec.old_len;
            new_off -= sec.new_len();
            sec.is_replace().then_some(ChangedRange {
                old_from: old_off,
                old_to,
                new_from: new_off,
                new_to,
            })
        })
    }

    /// Aligned line runs. Only reuse gaps with identical line and byte lengths.
    pub fn line_runs(
        &self,
        old: &crate::Rope,
        new: &crate::Rope,
        keep_whole: bool,
    ) -> Option<Vec<(Range<usize>, Range<usize>)>> {
        self.line_runs_inline(old, new, keep_whole)
            .map(SmallLineRuns::into_vec)
    }

    pub(crate) fn line_runs_inline(
        &self,
        old: &crate::Rope,
        new: &crate::Rope,
        keep_whole: bool,
    ) -> Option<SmallLineRuns> {
        self.line_runs_inline_budgeted(old, new, keep_whole, &mut || true)
            .ok()
            .flatten()
    }

    pub(crate) fn line_runs_inline_budgeted(
        &self,
        old: &crate::Rope,
        new: &crate::Rope,
        keep_whole: bool,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Result<Option<SmallLineRuns>, ()> {
        let mut runs = SmallLineRuns::new();
        for (i, r) in self.iter_changed_ranges().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return Err(());
            }
            // A CR/LF join can move the line start before the first changed byte.
            let seam = !old.is_valid_cursor_boundary(r.old_from)
                || !new.is_valid_cursor_boundary(r.new_from);
            let start = |rope: &crate::Rope, at: usize| {
                rope.byte_to_line(at.saturating_sub(usize::from(seam)))
            };
            let a = start(old, r.old_from);
            let b = start(new, r.new_from);
            let x = old.byte_to_line(r.old_to);
            let y = new.byte_to_line(r.new_to);
            let whole = keep_whole
                && old.line_start_byte(a) == Some(r.old_from)
                && new.line_start_byte(b) == Some(r.new_from)
                && old.line_start_byte(x) == Some(r.old_to)
                && new.line_start_byte(y) == Some(r.new_to);
            let end = usize::from(!whole);
            if let Some((o, n)) = runs.last_mut()
                && (a < o.end || b < n.end)
            {
                o.end = o.end.max(x + end);
                n.end = n.end.max(y + end);
            } else {
                runs.push((a..x + end, b..y + end));
            }
        }
        let gap = |rope: &crate::Rope, from, to| {
            let at = |i| rope.line_start_byte(i).unwrap_or(rope.len_bytes());
            (to - from, at(to) - at(from))
        };
        let (mut a, mut b) = (0, 0);
        for (i, (o, n)) in runs.as_slice().iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return Err(());
            }
            if gap(old, a, o.start) != gap(new, b, n.start) {
                return Ok(None);
            }
            (a, b) = (o.end, n.end);
        }
        Ok((gap(old, a, old.line_count()) == gap(new, b, new.line_count())).then_some(runs))
    }

    /// Returns whether any changed section intersects `[from, to]` (inclusive of boundary insertions).
    #[must_use]
    pub fn touches_range(&self, from: usize, to: usize) -> bool {
        let mut old_off = 0usize;
        for &sec in &self.sections {
            let old_end = old_off + sec.old_len;
            if sec.is_replace() && old_end >= from && old_off <= to {
                return true;
            }
            if old_off > to {
                break;
            }
            old_off = old_end;
        }
        false
    }

    pub(crate) fn sections(&self) -> &[ChangeSection] {
        &self.sections
    }

    /// Creates a monotone `O(K + S)` cursor for mapping sorted non-decreasing byte offsets.
    pub fn map_cursor(&self) -> ChangeMapCursor<'_> {
        ChangeMapCursor {
            sections: &self.sections,
            new_len: self.new_len,
            idx: 0,
            off_a: 0,
            off_b: 0,
        }
    }

    /// Builds an `O(log E)` binary-searchable index over this descriptor's changed ranges.
    #[must_use]
    pub fn map_index(&self) -> ChangeMapIndex {
        ChangeMapIndex::from_desc(self)
    }
}

/// Binary-searchable `O(log E)` index over a [`ChangeDesc`]'s coalesced changed ranges.
///
/// Shares one sorted range table across arbitrary unsorted lookups (brackets, folds,
/// hunks, and decorations) without rescanning `ChangeDesc` sections per query.
#[derive(Debug, Clone, Default)]
pub struct ChangeMapIndex {
    ranges: Vec<ChangedRange>,
    old_len: usize,
    new_len: usize,
}

impl ChangeMapIndex {
    /// Builds an index from every changed range in `desc`.
    #[must_use]
    pub fn from_desc(desc: &ChangeDesc) -> Self {
        Self::from_desc_budgeted(desc, || true).expect("unlimited index build cannot cancel")
    }

    /// Cooperatively builds an index, yielding via `checkpoint` every 64 sections.
    /// Returns `None` if `checkpoint` requests cancellation.
    pub fn from_desc_budgeted(
        desc: &ChangeDesc,
        mut checkpoint: impl FnMut() -> bool,
    ) -> Option<Self> {
        let mut ranges = Vec::new();
        let mut old_off = 0usize;
        let mut new_off = 0usize;
        for (i, &sec) in desc.sections.iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return None;
            }
            let old_from = old_off;
            let new_from = new_off;
            old_off += sec.old_len;
            new_off += sec.new_len();
            if sec.is_replace() {
                ranges.push(ChangedRange {
                    old_from,
                    old_to: old_off,
                    new_from,
                    new_to: new_off,
                });
            }
        }
        Some(Self {
            ranges,
            old_len: desc.old_len,
            new_len: desc.new_len,
        })
    }

    /// Sorted, non-overlapping coalesced changed ranges.
    #[must_use]
    pub fn ranges(&self) -> &[ChangedRange] {
        &self.ranges
    }

    /// Pre-change document byte length.
    #[must_use]
    pub const fn old_len(&self) -> usize {
        self.old_len
    }

    /// Post-change document byte length.
    #[must_use]
    pub const fn new_len(&self) -> usize {
        self.new_len
    }

    /// Returns whether any changed range intersects closed `[from, to]`.
    #[must_use]
    pub fn touches_range(&self, from: usize, to: usize) -> bool {
        let i = self.ranges.partition_point(|r| r.old_to < from);
        self.ranges.get(i).is_some_and(|r| r.old_from <= to)
    }

    /// Returns the first changed range intersecting closed `[from, to]`, if any.
    #[must_use]
    pub fn first_touching(&self, from: usize, to: usize) -> Option<ChangedRange> {
        let i = self.ranges.partition_point(|r| r.old_to < from);
        self.ranges.get(i).copied().filter(|r| r.old_from <= to)
    }

    /// Maps `pos` across the change descriptor in `O(log E)` time, clamping out-of-range
    /// inputs to `new_len`.
    #[must_use]
    pub fn map_pos(&self, pos: usize, assoc: MapAssoc) -> usize {
        if pos > self.old_len {
            return self.new_len;
        }
        match assoc {
            MapAssoc::Before => {
                let i = self.ranges.partition_point(|r| r.old_to < pos);
                if let Some(r) = self.ranges.get(i)
                    && r.old_from <= pos
                {
                    return r.new_from;
                }
                if i == 0 {
                    pos
                } else {
                    let prev = self.ranges[i - 1];
                    prev.new_to + (pos - prev.old_to)
                }
            }
            MapAssoc::After => {
                let i = self.ranges.partition_point(|r| r.old_to <= pos);
                if let Some(r) = self.ranges.get(i)
                    && r.old_from <= pos
                {
                    return r.new_to;
                }
                if i == 0 {
                    pos
                } else {
                    let prev = self.ranges[i - 1];
                    prev.new_to + (pos - prev.old_to)
                }
            }
        }
    }

    /// Maps `pos` in `O(log E)` time, returning `None` if its associated side was deleted.
    #[must_use]
    pub fn map_pos_opt(&self, pos: usize, assoc: MapAssoc) -> Option<usize> {
        if pos > self.old_len {
            return Some(self.new_len);
        }
        match assoc {
            MapAssoc::Before => {
                let i = self.ranges.partition_point(|r| r.old_to < pos);
                if let Some(r) = self.ranges.get(i)
                    && r.old_from <= pos
                {
                    return (r.old_from == r.old_to || pos == r.old_from).then_some(r.new_from);
                }
                Some(if i == 0 {
                    pos
                } else {
                    let prev = self.ranges[i - 1];
                    prev.new_to + (pos - prev.old_to)
                })
            }
            MapAssoc::After => {
                let i = self.ranges.partition_point(|r| r.old_to <= pos);
                if let Some(r) = self.ranges.get(i)
                    && r.old_from <= pos
                {
                    return None;
                }
                Some(if i == 0 {
                    pos
                } else {
                    let prev = self.ranges[i - 1];
                    prev.new_to + (pos - prev.old_to)
                })
            }
        }
    }
}

/// Monotone `O(K + S)` cursor over change sections for mapping sorted positions without
/// `O(K^2)` rescans.
#[derive(Debug)]
pub struct ChangeMapCursor<'a> {
    sections: &'a [ChangeSection],
    new_len: usize,
    idx: usize,
    off_a: usize,
    off_b: usize,
}

impl ChangeMapCursor<'_> {
    /// Maps a non-decreasing `pos` across the change descriptor with `assoc` bias.
    pub fn map_pos(&mut self, pos: usize, assoc: MapAssoc) -> usize {
        self.map_position(pos, assoc, false).unwrap_or(self.new_len)
    }

    /// Maps a non-decreasing `pos`, returning `None` if its associated side was deleted.
    pub fn map_pos_opt(&mut self, pos: usize, assoc: MapAssoc) -> Option<usize> {
        self.map_position(pos, assoc, true)
    }

    fn map_position(&mut self, pos: usize, assoc: MapAssoc, reset: bool) -> Option<usize> {
        let before = assoc == MapAssoc::Before;
        while let Some(&sec) = self.sections.get(self.idx) {
            #[cfg(test)]
            SECTION_VISITS.with(|n| n.set(n.get() + 1));
            let end_a = self.off_a + sec.old_len;
            match sec.inserted {
                None => {
                    let has_next_replace = self
                        .sections
                        .get(self.idx + 1)
                        .is_some_and(|next| next.is_replace());
                    if pos < end_a || (pos == end_a && !has_next_replace) {
                        return Some(self.off_b + (pos - self.off_a));
                    }
                    self.off_a = end_a;
                    self.off_b += sec.old_len;
                    self.idx += 1;
                }
                Some(ins) => {
                    let end_b = self.off_b + ins;
                    if pos <= end_a {
                        if sec.old_len == 0 {
                            return Some(if before { self.off_b } else { end_b });
                        }
                        if pos == self.off_a && before {
                            return Some(self.off_b);
                        }
                        if pos == end_a && !before {
                            return Some(end_b);
                        }
                        if reset {
                            return None;
                        }
                        return Some(if before { self.off_b } else { end_b });
                    }
                    self.off_a = end_a;
                    self.off_b = end_b;
                    self.idx += 1;
                }
            }
        }
        Some(self.new_len)
    }
}

pub(crate) struct SmallLineRuns {
    inline: [(Range<usize>, Range<usize>); 16],
    len: usize,
    spill: Option<Vec<(Range<usize>, Range<usize>)>>,
}

impl SmallLineRuns {
    fn new() -> Self {
        Self {
            inline: std::array::from_fn(|_| (0..0, 0..0)),
            len: 0,
            spill: None,
        }
    }

    fn as_slice(&self) -> &[(Range<usize>, Range<usize>)] {
        match &self.spill {
            Some(v) => v.as_slice(),
            None => &self.inline[..self.len],
        }
    }

    fn last_mut(&mut self) -> Option<&mut (Range<usize>, Range<usize>)> {
        match &mut self.spill {
            Some(v) => v.last_mut(),
            None => (self.len > 0).then(|| &mut self.inline[self.len - 1]),
        }
    }

    fn push(&mut self, item: (Range<usize>, Range<usize>)) {
        if let Some(v) = &mut self.spill {
            v.push(item);
        } else if self.len < self.inline.len() {
            self.inline[self.len] = item;
            self.len += 1;
        } else {
            let mut v = Vec::with_capacity(self.inline.len() * 2);
            v.extend(self.inline.iter().cloned());
            v.push(item);
            self.spill = Some(v);
        }
    }

    fn into_vec(self) -> Vec<(Range<usize>, Range<usize>)> {
        match self.spill {
            Some(v) => v,
            None => self.inline[..self.len].to_vec(),
        }
    }
}

impl std::ops::Deref for SmallLineRuns {
    type Target = [(Range<usize>, Range<usize>)];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

/// One text replacement applied to a UTF-8 document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextEdit<'a> {
    /// Start byte offset in the original document.
    pub from: usize,
    /// End byte offset in the original document.
    pub to: usize,
    /// Replacement UTF-8 text.
    pub insert: &'a str,
}

impl<'a> TextEdit<'a> {
    /// Creates a replacement of `from..to` with `insert`.
    #[must_use]
    pub const fn replace(from: usize, to: usize, insert: &'a str) -> Self {
        Self { from, to, insert }
    }

    /// Creates a pure insertion of `insert` at `pos`.
    #[must_use]
    pub const fn insert(pos: usize, insert: &'a str) -> Self {
        Self {
            from: pos,
            to: pos,
            insert,
        }
    }

    /// Creates a pure deletion of `from..to`.
    #[must_use]
    pub const fn delete(from: usize, to: usize) -> Self {
        Self {
            from,
            to,
            insert: "",
        }
    }
}

/// Complete document change pairing a [`ChangeDesc`] with its inserted UTF-8 text payload.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangeSet {
    desc: ChangeDesc,
    inserted: String,
    /// Sorted raw edit boundaries hidden by adjacent-replace coalescing or no-op dropping,
    /// preserved so `apply` and `invert` reject illegal UTF-8 split boundaries (e.g.
    /// `[delete(0, 1), delete(1, 3)]` on a 3-byte CJK character).
    split_boundaries: Vec<usize>,
}

impl fmt::Debug for ChangeSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangeSet")
            .field("desc", &self.desc)
            .field("inserted_bytes", &self.inserted.len())
            .field("split_boundaries", &self.split_boundaries)
            .finish()
    }
}

fn sorted_edits<T>(
    doc_len: usize,
    mut sorted: Vec<T>,
    bounds: fn(&T) -> (usize, usize),
) -> Result<Vec<T>, ChangeError> {
    for edit in &sorted {
        let (from, to) = bounds(edit);
        validate_range(doc_len, from, to)?;
    }
    sorted.sort_by_key(bounds);
    Ok(sorted)
}
fn validate_range(doc_len: usize, from: usize, to: usize) -> Result<(), ChangeError> {
    if from > to {
        return Err(ChangeError::InvalidRange { from, to });
    }
    if to > doc_len {
        return Err(ChangeError::OutOfBounds {
            offset: to,
            doc_len,
        });
    }
    Ok(())
}
fn check_overlap(prev_to: usize, next_from: usize) -> Result<(), ChangeError> {
    if next_from < prev_to {
        Err(ChangeError::OverlappingEdits { prev_to, next_from })
    } else {
        Ok(())
    }
}

fn push_split_boundary(boundaries: &mut Vec<usize>, offset: usize) {
    if boundaries.last().copied() != Some(offset) {
        boundaries.push(offset);
    }
}

impl ChangeSet {
    /// Creates an empty (no-op) change set for a document of `doc_len` bytes.
    #[must_use]
    pub fn empty(doc_len: usize) -> Self {
        Self {
            desc: ChangeDesc::empty(doc_len),
            inserted: String::new(),
            split_boundaries: Vec::new(),
        }
    }

    /// Builds a [`ChangeSet`] from non-overlapping UTF-8 text edits.
    pub fn from_edits<'a>(
        doc_len: usize,
        edits: impl IntoIterator<Item = TextEdit<'a>>,
    ) -> Result<Self, ChangeError> {
        Self::from_edits_vec(doc_len, edits.into_iter().collect())
    }

    fn from_edits_vec(doc_len: usize, edits: Vec<TextEdit<'_>>) -> Result<Self, ChangeError> {
        let mut sorted = sorted_edits(doc_len, edits, |e| (e.from, e.to))?;
        let mut total_inserted = 0usize;
        for edit in &sorted {
            total_inserted = total_inserted
                .checked_add(edit.insert.len())
                .ok_or(ChangeError::LengthOverflow)?;
        }

        let mut inserted = String::with_capacity(total_inserted);
        let mut split_boundaries = Vec::new();
        let mut cursor = 0usize;
        let mut prev_was_replace = false;
        for edit in &sorted {
            check_overlap(cursor, edit.from)?;
            if edit.from > cursor {
                prev_was_replace = false;
            }
            let is_noop = edit.from == edit.to && edit.insert.is_empty();
            if is_noop {
                push_split_boundary(&mut split_boundaries, edit.from);
            } else {
                if prev_was_replace && edit.from == cursor {
                    push_split_boundary(&mut split_boundaries, edit.from);
                }
                inserted.push_str(edit.insert);
                prev_was_replace = true;
            }
            cursor = edit.to;
        }
        // Empty edits still validate split points, but require no retained section.
        sorted.retain(|edit| edit.from != edit.to || !edit.insert.is_empty());
        let desc = ChangeDesc::from_sorted(
            doc_len,
            sorted
                .into_iter()
                .map(|edit| Ok(ChangeSpec::replace(edit.from, edit.to, edit.insert.len()))),
        )?;
        Ok(Self {
            desc,
            inserted,
            split_boundaries,
        })
    }

    /// Rebase disjoint edits, including validation points hidden by normalization.
    /// `shared_gap` orders coincident insertions, or rejects them when absent.
    pub fn remap_over(
        &self,
        other: &ChangeDesc,
        shared_gap: Option<MapAssoc>,
    ) -> Result<Self, ChangeError> {
        if self.length() != other.length() {
            return Err(ChangeError::LengthMismatch {
                expected: self.length(),
                actual: other.length(),
            });
        }
        if other.is_empty() {
            return Ok(self.clone());
        }
        let edits = self
            .edits()
            .map(|e| {
                let r = other.map_disjoint(e.from..e.to, shared_gap)?;
                Ok(TextEdit::replace(r.start, r.end, e.insert))
            })
            .collect::<Result<Vec<_>, ChangeError>>()?;
        let mut mapped = Self::from_edits(other.new_length(), edits)?;
        for &split in &self.split_boundaries {
            mapped
                .split_boundaries
                .push(other.map_disjoint(split..split, shared_gap)?.start);
        }
        mapped.split_boundaries.sort_unstable();
        mapped.split_boundaries.dedup();
        Ok(mapped)
    }

    /// Borrows the underlying length-only [`ChangeDesc`].
    #[inline]
    #[must_use]
    pub fn desc(&self) -> &ChangeDesc {
        &self.desc
    }

    /// Returns whether this change set makes no edits.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.desc.is_empty()
    }

    /// Original document length in bytes.
    #[inline]
    #[must_use]
    pub const fn length(&self) -> usize {
        self.desc.length()
    }

    /// Post-change document length in bytes.
    #[inline]
    #[must_use]
    pub const fn new_length(&self) -> usize {
        self.desc.new_length()
    }

    #[inline]
    /// Concatenated replacement payload in edit order.
    pub fn inserted_text(&self) -> &str {
        &self.inserted
    }

    #[inline]
    pub(crate) fn split_boundaries(&self) -> &[usize] {
        &self.split_boundaries
    }

    #[inline]
    pub(crate) fn from_verified_parts(desc: ChangeDesc, inserted: String) -> Self {
        Self {
            desc,
            inserted,
            split_boundaries: Vec::new(),
        }
    }

    /// Drops redundant internal split boundaries after every boundary has already been verified
    /// against a live UTF-8 [`crate::Rope`], preventing quadratic growth during coalesced typing.
    #[inline]
    pub(crate) fn clear_verified_split_boundaries(&mut self) {
        self.split_boundaries.clear();
        self.split_boundaries.shrink_to_fit();
    }

    /// Estimates heap bytes retained by this change set (text, section table, and hidden splits).
    #[inline]
    pub fn retained_bytes(&self) -> usize {
        self.inserted.capacity()
            + self.desc.retained_bytes()
            + self.split_boundaries.capacity() * std::mem::size_of::<usize>()
    }

    fn validate_split_boundaries(
        &self,
        doc: &str,
        start: usize,
        end: usize,
    ) -> Result<(), ChangeError> {
        let first = self
            .split_boundaries
            .partition_point(|&offset| offset < start);
        for &offset in &self.split_boundaries[first..] {
            if offset > end {
                break;
            }
            if !doc.is_char_boundary(offset) {
                return Err(ChangeError::InvalidUtf8Boundary { offset });
            }
        }
        Ok(())
    }

    /// Applies this change set to `doc`, returning the updated UTF-8 string.
    pub fn apply(&self, doc: &str) -> Result<String, ChangeError> {
        if doc.len() != self.desc.old_len {
            return Err(ChangeError::LengthMismatch {
                expected: self.desc.old_len,
                actual: doc.len(),
            });
        }
        if self.desc.sections().is_empty() {
            self.validate_split_boundaries(doc, 0, doc.len())?;
        }
        let mut out = String::with_capacity(self.desc.new_len);
        let mut doc_off = 0usize;
        let mut ins_off = 0usize;
        for &sec in self.desc.sections() {
            let next_doc = doc_off + sec.old_len;
            if !doc.is_char_boundary(doc_off) {
                return Err(ChangeError::InvalidUtf8Boundary { offset: doc_off });
            }
            self.validate_split_boundaries(doc, doc_off, next_doc)?;
            if !doc.is_char_boundary(next_doc) {
                return Err(ChangeError::InvalidUtf8Boundary { offset: next_doc });
            }
            match sec.inserted {
                None => out.push_str(&doc[doc_off..next_doc]),
                Some(ins) => {
                    let slice = self
                        .inserted
                        .get(ins_off..ins_off + ins)
                        .ok_or(ChangeError::InvalidUtf8Boundary { offset: doc_off })?;
                    out.push_str(slice);
                    ins_off += ins;
                }
            }
            doc_off = next_doc;
        }
        Ok(out)
    }

    /// Computes the exact inverse change set given the original `doc` prior to applying `self`.
    pub fn invert(&self, original_doc: &str) -> Result<Self, ChangeError> {
        if original_doc.len() != self.desc.old_len {
            return Err(ChangeError::LengthMismatch {
                expected: self.desc.old_len,
                actual: original_doc.len(),
            });
        }
        if self.desc.sections().is_empty() {
            self.validate_split_boundaries(original_doc, 0, original_doc.len())?;
        }
        let mut restored = String::new();
        let mut doc_off = 0usize;
        for &sec in self.desc.sections() {
            let next_doc = doc_off + sec.old_len;
            self.validate_split_boundaries(original_doc, doc_off, next_doc)?;
            if sec.is_replace() {
                if !original_doc.is_char_boundary(doc_off) {
                    return Err(ChangeError::InvalidUtf8Boundary { offset: doc_off });
                }
                if !original_doc.is_char_boundary(next_doc) {
                    return Err(ChangeError::InvalidUtf8Boundary { offset: next_doc });
                }
                restored.push_str(&original_doc[doc_off..next_doc]);
            }
            doc_off = next_doc;
        }
        Ok(Self {
            desc: self.desc.invert(),
            inserted: restored,
            split_boundaries: Vec::new(),
        })
    }

    /// Composes `self` followed by `other` into one equivalent [`ChangeSet`].
    ///
    /// Validates UTF-8 character boundaries whenever `other` slices or deletes bytes inserted by
    /// `self` (returning `Err(ChangeError::InvalidUtf8Boundary)` at intermediate-document
    /// coordinates instead of panicking).
    pub fn compose(&self, other: &Self) -> Result<Self, ChangeError> {
        let desc = self.desc.compose(&other.desc)?;
        let cap = self.inserted.len().saturating_add(other.inserted.len());
        let mut inserted = String::with_capacity(cap);
        let mut composed_splits = self.split_boundaries.clone();
        // Preserve any original-doc section boundaries from `self` that get coalesced in `desc`.
        let mut self_a = 0usize;
        for &sec in self.desc.sections() {
            if sec.is_replace() {
                if self_a > 0 && self_a < self.desc.old_len {
                    composed_splits.push(self_a);
                }
                let end = self_a + sec.old_len;
                if end > 0 && end < self.desc.old_len {
                    composed_splits.push(end);
                }
            }
            self_a += sec.old_len;
        }

        let check_self_slice =
            |off_a: usize, take: usize, pos_b: usize| -> Result<&str, ChangeError> {
                if !self.inserted.is_char_boundary(off_a) {
                    return Err(ChangeError::InvalidUtf8Boundary { offset: pos_b });
                }
                let end = off_a.checked_add(take).ok_or(ChangeError::LengthOverflow)?;
                if !self.inserted.is_char_boundary(end) {
                    return Err(ChangeError::InvalidUtf8Boundary {
                        offset: pos_b + take,
                    });
                }
                self.inserted
                    .get(off_a..end)
                    .ok_or(ChangeError::InvalidUtf8Boundary {
                        offset: pos_b + take,
                    })
            };

        // Replay inserted bytes along the exact same two-pointer walk as ChangeDesc::compose.
        let mut i = 0usize;
        let mut j = 0usize;
        let mut off_a = 0usize;
        let mut off_b = 0usize;
        let mut pos_a = 0usize;
        let mut pos_b = 0usize;
        let mut other_split_idx = 0usize;
        let mut a = self.desc.sections().first().copied();
        let mut b = other.desc.sections().first().copied();
        if a.is_some() {
            i = 1;
        }
        if b.is_some() {
            j = 1;
        }
        let advance =
            |slot: &mut Option<ChangeSection>, idx: &mut usize, list: &[ChangeSection]| {
                *slot = list.get(*idx).copied();
                if slot.is_some() {
                    *idx += 1;
                }
            };

        while a.is_some() || b.is_some() {
            if let Some(sa) = a
                && sa.inserted == Some(0)
            {
                pos_a += sa.old_len;
                advance(&mut a, &mut i, self.desc.sections());
                continue;
            }
            if let Some(sb) = b
                && sb.old_len == 0
                && let Some(ins_b) = sb.inserted
            {
                if a.is_some_and(|sa| sa.inserted.is_some())
                    && !self.inserted.is_char_boundary(off_a)
                {
                    return Err(ChangeError::InvalidUtf8Boundary { offset: pos_b });
                }
                let slice = other
                    .inserted
                    .get(off_b..off_b + ins_b)
                    .ok_or(ChangeError::InvalidUtf8Boundary { offset: pos_b })?;
                inserted.push_str(slice);
                off_b += ins_b;
                advance(&mut b, &mut j, other.desc.sections());
                continue;
            }
            let (Some(mut sa), Some(mut sb)) = (a, b) else {
                break;
            };
            match (sa.inserted, sb.inserted) {
                (None, None) => {
                    let take = sa.old_len.min(sb.old_len);
                    let end_b = pos_b + take;
                    while let Some(&split) = other.split_boundaries.get(other_split_idx) {
                        if split > end_b {
                            break;
                        }
                        if split >= pos_b {
                            composed_splits.push(pos_a + (split - pos_b));
                        }
                        other_split_idx += 1;
                    }
                    pos_a += take;
                    pos_b = end_b;
                    sa.old_len -= take;
                    sb.old_len -= take;
                    a = (sa.old_len > 0).then_some(sa);
                    b = (sb.old_len > 0).then_some(sb);
                    if a.is_none() {
                        advance(&mut a, &mut i, self.desc.sections());
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, other.desc.sections());
                    }
                }
                (Some(ins_a), None) => {
                    let take = ins_a.min(sb.old_len);
                    let slice = check_self_slice(off_a, take, pos_b)?;
                    let end_b = pos_b + take;
                    while let Some(&split) = other.split_boundaries.get(other_split_idx) {
                        if split > end_b {
                            break;
                        }
                        if split >= pos_b {
                            let rel = off_a + (split - pos_b);
                            if !self.inserted.is_char_boundary(rel) {
                                return Err(ChangeError::InvalidUtf8Boundary { offset: split });
                            }
                        }
                        other_split_idx += 1;
                    }
                    inserted.push_str(slice);
                    off_a += take;
                    pos_a += sa.old_len;
                    pos_b = end_b;
                    let rem_a = ins_a - take;
                    sb.old_len -= take;
                    a = (rem_a > 0).then_some(ChangeSection {
                        old_len: 0,
                        inserted: Some(rem_a),
                    });
                    b = (sb.old_len > 0).then_some(sb);
                    if a.is_none() {
                        advance(&mut a, &mut i, self.desc.sections());
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, other.desc.sections());
                    }
                }
                (None, Some(ins_b)) => {
                    let take = sa.old_len.min(sb.old_len);
                    let end_b = pos_b + take;
                    while let Some(&split) = other.split_boundaries.get(other_split_idx) {
                        if split > end_b {
                            break;
                        }
                        if split >= pos_b {
                            composed_splits.push(pos_a + (split - pos_b));
                        }
                        other_split_idx += 1;
                    }
                    let emit_ins = if take == sb.old_len { ins_b } else { 0 };
                    if emit_ins > 0 {
                        let slice = other
                            .inserted
                            .get(off_b..off_b + emit_ins)
                            .ok_or(ChangeError::InvalidUtf8Boundary { offset: pos_b })?;
                        inserted.push_str(slice);
                        off_b += emit_ins;
                    }
                    pos_a += take;
                    pos_b = end_b;
                    sa.old_len -= take;
                    sb.old_len -= take;
                    a = (sa.old_len > 0).then_some(sa);
                    b = (sb.old_len > 0).then_some(ChangeSection {
                        old_len: sb.old_len,
                        inserted: Some(ins_b - emit_ins),
                    });
                    if a.is_none() {
                        advance(&mut a, &mut i, self.desc.sections());
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, other.desc.sections());
                    }
                }
                (Some(ins_a), Some(ins_b)) => {
                    let take = ins_a.min(sb.old_len);
                    let _ = check_self_slice(off_a, take, pos_b)?;
                    let end_b = pos_b + take;
                    while let Some(&split) = other.split_boundaries.get(other_split_idx) {
                        if split > end_b {
                            break;
                        }
                        if split >= pos_b {
                            let rel = off_a + (split - pos_b);
                            if !self.inserted.is_char_boundary(rel) {
                                return Err(ChangeError::InvalidUtf8Boundary { offset: split });
                            }
                        }
                        other_split_idx += 1;
                    }
                    off_a += take;
                    pos_a += sa.old_len;
                    pos_b = end_b;
                    let emit_ins = if take == sb.old_len { ins_b } else { 0 };
                    if emit_ins > 0 {
                        let slice = other
                            .inserted
                            .get(off_b..off_b + emit_ins)
                            .ok_or(ChangeError::InvalidUtf8Boundary { offset: pos_b })?;
                        inserted.push_str(slice);
                        off_b += emit_ins;
                    }
                    let rem_a = ins_a - take;
                    sb.old_len -= take;
                    a = (rem_a > 0).then_some(ChangeSection {
                        old_len: 0,
                        inserted: Some(rem_a),
                    });
                    b = (sb.old_len > 0).then_some(ChangeSection {
                        old_len: sb.old_len,
                        inserted: Some(ins_b - emit_ins),
                    });
                    if a.is_none() {
                        advance(&mut a, &mut i, self.desc.sections());
                    }
                    if b.is_none() {
                        advance(&mut b, &mut j, other.desc.sections());
                    }
                }
            }
        }
        // Keep only split boundaries that fall strictly inside a composed section (not already
        // validated by `desc.sections()` boundary checks) to keep `split_boundaries` canonical.
        composed_splits.sort_unstable();
        composed_splits.dedup();
        let mut retained_splits = Vec::new();
        let mut sec_off = 0usize;
        let mut sp_idx = 0usize;
        for &sec in desc.sections() {
            let sec_end = sec_off + sec.old_len;
            while let Some(&split) = composed_splits.get(sp_idx) {
                if split >= sec_end {
                    break;
                }
                if split > sec_off {
                    retained_splits.push(split);
                }
                sp_idx += 1;
            }
            sec_off = sec_end;
        }
        Ok(Self {
            desc,
            inserted,
            split_boundaries: retained_splits,
        })
    }
}

impl ChangeDesc {
    /// Heap storage retained by the mapping sections.
    pub fn retained_bytes(&self) -> usize {
        self.sections.capacity() * std::mem::size_of::<ChangeSection>()
    }
}
impl ChangeSet {
    /// Reposition verified history edits while retaining their original insert payload.
    pub(crate) fn replace_desc(&mut self, desc: ChangeDesc) {
        self.desc = desc;
        self.split_boundaries.clear();
    }
}
impl ChangeSet {
    /// Borrow the canonical text edits in ascending order.
    pub fn edits(&self) -> impl Iterator<Item = TextEdit<'_>> {
        let mut at = 0;
        self.desc.iter_changed_ranges().map(move |r| {
            let start = at;
            at += r.new_to - r.new_from;
            TextEdit::replace(r.old_from, r.old_to, &self.inserted[start..at])
        })
    }
}

#[cfg(test)]
thread_local! {pub(crate) static SECTION_VISITS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

#[test]
fn sorted_nested_endpoints_visit_each_section_at_most_once_plus_one_per_endpoint() {
    // Mirror the provider sweep with the kernel's actual section counter enabled.
    let n = 8192;
    let changes =
        ChangeSet::from_edits(2 * n, (0..n).map(|i| TextEdit::insert(2 * i, "x"))).unwrap();
    let mut endpoints: Vec<_> = (0..n)
        .rev()
        .flat_map(|i| [(n + i, true), (2 * n, false)])
        .collect();
    endpoints.sort_unstable();
    let mut cursor = changes.desc().map_cursor();
    SECTION_VISITS.with(|v| v.set(0));
    for (pos, start) in endpoints {
        let mapped = cursor.map_pos(
            pos,
            if start {
                MapAssoc::After
            } else {
                MapAssoc::Before
            },
        );
        assert_eq!(mapped, if start { pos + pos / 2 + 1 } else { 3 * n });
    }
    let visits = SECTION_VISITS.with(|v| v.get());
    assert!(
        visits <= changes.desc().sections().len() + 2 * n,
        "{visits}"
    );
}

#[test]
fn remap_preserves_validation_points_inside_normalized_deletes() {
    for (source, valid) in [("你", false), ("aé", true)] {
        let edits = ChangeSet::from_edits(
            3,
            [TextEdit::replace(0, 1, ""), TextEdit::replace(1, 3, "")],
        )
        .unwrap();
        for prefix in ["", "left"] {
            let over =
                ChangeDesc::from_edits(3, [ChangeSpec::replace(0, 0, prefix.len())]).unwrap();
            let mapped = edits.remap_over(&over, Some(MapAssoc::After)).unwrap();
            assert_eq!(mapped.split_boundaries(), &[1 + prefix.len()]);
            let result = mapped.apply(&format!("{prefix}{source}"));
            if valid {
                assert_eq!(result.unwrap(), prefix);
            } else {
                assert!(matches!(
                    result,
                    Err(ChangeError::InvalidUtf8Boundary { .. })
                ));
            }
        }
    }
}
