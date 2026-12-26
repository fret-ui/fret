//! Multi-cursor [`SelectionSet`] with inline 4-cursor stack storage (`0 B` heap allocation for
//! 1–4 cursors including normalization), strict UTF-8 / CRLF / extended-grapheme boundary
//! snapping, overlap normalization, and `O(K + S)` atomic parallel editing.

use std::{fmt, ops::Range};

use fret_core::text::{
    grapheme_ceil as core_grapheme_ceil, grapheme_floor as core_grapheme_floor,
    next_grapheme_boundary as core_next_grapheme_boundary,
    prev_grapheme_boundary as core_prev_grapheme_boundary,
};

use crate::{
    change::{ChangeDesc, ChangeError, ChangeSet, MapAssoc, TextEdit},
    rope::Rope,
};

/// Number of cursors stored inline on the stack before spilling to a heap `Vec`.
const INLINE_CURSORS: usize = 4;

/// Normalizes `goal_x` so non-finite floats become `None` and `-0.0` becomes `+0.0`.
#[inline]
fn normalize_goal_x(goal_x: Option<f32>) -> Option<f32> {
    goal_x.and_then(|x| {
        if x.is_finite() {
            Some(if x == 0.0 { 0.0 } else { x })
        } else {
            None
        }
    })
}

/// Directed byte selection range with optional sticky horizontal target (`goal_x`).
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct SelectionRange {
    /// Fixed starting endpoint (UTF-8 byte offset).
    pub anchor: usize,
    /// Active caret endpoint (UTF-8 byte offset).
    pub head: usize,
    /// Optional sticky horizontal column/pixel target preserved across vertical cursor moves.
    pub goal_x: Option<f32>,
}

impl SelectionRange {
    /// Creates a collapsed caret at `pos` with no `goal_x`.
    #[inline]
    #[must_use]
    pub const fn caret(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
            goal_x: None,
        }
    }

    /// Creates a directed selection from `anchor` to `head` with no `goal_x`.
    #[inline]
    #[must_use]
    pub const fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal_x: None,
        }
    }

    /// Attaches a sticky horizontal `goal_x` (non-finite values normalize to `None`).
    #[inline]
    #[must_use]
    pub fn with_goal_x(mut self, goal_x: Option<f32>) -> Self {
        self.goal_x = normalize_goal_x(goal_x);
        self
    }

    /// Smaller (leading) byte offset of the range.
    #[inline]
    #[must_use]
    pub const fn from(self) -> usize {
        if self.anchor <= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    /// Larger (trailing) byte offset of the range.
    #[inline]
    #[must_use]
    pub const fn to(self) -> usize {
        if self.anchor >= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    /// Half-open ordered byte range `from()..to()`.
    #[inline]
    #[must_use]
    pub const fn range(self) -> Range<usize> {
        self.from()..self.to()
    }

    /// Whether `anchor == head` (zero-width caret).
    #[inline]
    #[must_use]
    pub const fn is_collapsed(self) -> bool {
        self.anchor == self.head
    }

    /// Whether `head < anchor` (backward / inverted selection direction).
    #[inline]
    #[must_use]
    pub const fn is_reversed(self) -> bool {
        self.head < self.anchor
    }

    /// Rebuilds this range over `from..to` preserving `reversed` direction and `goal_x`.
    #[inline]
    #[must_use]
    fn from_ordered(from: usize, to: usize, reversed: bool, goal_x: Option<f32>) -> Self {
        if reversed {
            Self {
                anchor: to,
                head: from,
                goal_x: normalize_goal_x(goal_x),
            }
        } else {
            Self {
                anchor: from,
                head: to,
                goal_x: normalize_goal_x(goal_x),
            }
        }
    }

    #[inline]
    fn snapped(self, rope: &Rope) -> Self {
        Self {
            anchor: rope.snap_boundary_floor(self.anchor),
            head: rope.snap_boundary_floor(self.head),
            goal_x: normalize_goal_x(self.goal_x),
        }
    }
}

impl PartialEq for SelectionRange {
    fn eq(&self, other: &Self) -> bool {
        self.anchor == other.anchor
            && self.head == other.head
            && normalize_goal_x(self.goal_x).map(f32::to_bits)
                == normalize_goal_x(other.goal_x).map(f32::to_bits)
    }
}

impl Eq for SelectionRange {}

/// Inline 4-slot storage avoiding heap allocations for common 1–4 cursor editing (`forbid(unsafe)`).
#[derive(Clone)]
enum SelectionStorage {
    Inline {
        items: [SelectionRange; INLINE_CURSORS],
        len: u8,
    },
    Heap(Vec<SelectionRange>),
}

impl SelectionStorage {
    fn single(range: SelectionRange) -> Self {
        let mut items = [SelectionRange::default(); INLINE_CURSORS];
        items[0] = range;
        Self::Inline { items, len: 1 }
    }

    fn from_vec(vec: Vec<SelectionRange>) -> Self {
        if vec.len() <= INLINE_CURSORS {
            let mut items = [SelectionRange::default(); INLINE_CURSORS];
            for (slot, range) in items.iter_mut().zip(vec.iter().copied()) {
                *slot = range;
            }
            Self::Inline {
                items,
                len: vec.len() as u8,
            }
        } else {
            Self::Heap(vec)
        }
    }

    #[inline]
    fn as_slice(&self) -> &[SelectionRange] {
        match self {
            Self::Inline { items, len } => &items[..usize::from(*len)],
            Self::Heap(vec) => vec.as_slice(),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => usize::from(*len),
            Self::Heap(vec) => vec.len(),
        }
    }
}

impl PartialEq for SelectionStorage {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for SelectionStorage {}

impl fmt::Debug for SelectionStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Returns whether two sorted ranges (`a.from() <= b.from()`) must merge during normalization.
///
/// Touching non-empty half-open selections (`[0..3)` and `[3..6)`) stay distinct so adjacent
/// occurrences (e.g. `Ctrl+D` on `"foofoo"`) remain independently editable, whereas coincident
/// carets and carets touching or inside a selection merge.
#[inline]
fn ranges_should_merge(a: SelectionRange, b: SelectionRange) -> bool {
    debug_assert!(a.from() <= b.from());
    if a.is_collapsed() {
        a.from() == b.from()
    } else if b.is_collapsed() {
        b.from() <= a.to()
    } else {
        b.from() < a.to()
    }
}

/// Checks in `O(log K)` whether non-empty `cand` overlaps (partially or fully) or contains any
/// existing selection/caret in sorted `ranges`.
fn candidate_conflicts_with_existing(ranges: &[SelectionRange], cand: &Range<usize>) -> bool {
    let cand_sel = SelectionRange::new(cand.start, cand.end);
    // Start at the first range whose `to() >= cand.start` (could be a caret at `cand.start` or
    // a selection overlapping `cand.start`).
    let start_idx = ranges.partition_point(|r| r.to() < cand.start);
    for &existing in &ranges[start_idx..] {
        if existing.from() > cand.end {
            break;
        }
        let (a, b) = if (existing.from(), existing.to()) <= (cand_sel.from(), cand_sel.to()) {
            (existing, cand_sel)
        } else {
            (cand_sel, existing)
        };
        if ranges_should_merge(a, b) {
            return true;
        }
    }
    false
}

/// Outcome of a parallel multi-cursor editing command: one atomic [`ChangeSet`] paired with
/// the resulting normalized [`SelectionSet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiCursorEdit {
    pub(crate) changes: ChangeSet,
    pub(crate) selection: SelectionSet,
}

impl MultiCursorEdit {
    /// Borrows the single atomic [`ChangeSet`] covering every cursor's edit.
    #[inline]
    #[must_use]
    pub fn changes(&self) -> &ChangeSet {
        &self.changes
    }

    /// Borrows the post-edit normalized multi-cursor [`SelectionSet`].
    #[inline]
    #[must_use]
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }

    /// Consumes the edit, returning `(changes, selection)`.
    #[inline]
    #[must_use]
    pub fn into_parts(self) -> (ChangeSet, SelectionSet) {
        (self.changes, self.selection)
    }
}

/// Non-empty, sorted, disjoint set of directed [`SelectionRange`]s with a designated primary
/// cursor and inline 4-cursor stack capacity (`0 B` heap allocation for 1–4 cursors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSet {
    storage: SelectionStorage,
    primary_index: usize,
}

impl Default for SelectionSet {
    fn default() -> Self {
        Self::caret(0)
    }
}

impl SelectionSet {
    /// Creates a single-cursor selection from `range`.
    #[must_use]
    pub fn single(range: SelectionRange) -> Self {
        Self {
            storage: SelectionStorage::single(SelectionRange {
                goal_x: normalize_goal_x(range.goal_x),
                ..range
            }),
            primary_index: 0,
        }
    }

    /// Creates a single collapsed caret at `pos`.
    #[must_use]
    pub fn caret(pos: usize) -> Self {
        Self::single(SelectionRange::caret(pos))
    }

    /// Builds a normalized, sorted, disjoint [`SelectionSet`] snapped cleanly against `rope`.
    ///
    /// Uses a zero-allocation stack path for 1–4 cursors, spilling to a heap `Vec` only above 4.
    /// - Empty inputs fall back to a single caret at byte `0`.
    /// - Every endpoint snaps downward to a valid UTF-8 boundary that never splits `\r\n`.
    /// - Overlapping ranges merge, preserving the primary cursor's direction and `goal_x` whenever
    ///   the primary participates in a merge.
    #[must_use]
    pub fn from_ranges(
        ranges: impl IntoIterator<Item = SelectionRange>,
        primary_index: usize,
        rope: &Rope,
    ) -> Self {
        let mut inline_buf = [(SelectionRange::default(), false); INLINE_CURSORS];
        let mut count = 0usize;
        let mut heap_buf: Option<Vec<(SelectionRange, bool)>> = None;

        for (i, r) in ranges.into_iter().enumerate() {
            let entry = (r.snapped(rope), i == primary_index);
            if let Some(vec) = &mut heap_buf {
                vec.push(entry);
            } else if count < INLINE_CURSORS {
                inline_buf[count] = entry;
                count += 1;
            } else {
                let mut vec = Vec::with_capacity(INLINE_CURSORS * 2);
                vec.extend_from_slice(&inline_buf);
                vec.push(entry);
                heap_buf = Some(vec);
            }
        }

        if let Some(mut tagged) = heap_buf {
            if !tagged.iter().any(|&(_, is_primary)| is_primary)
                && let Some(last) = tagged.last_mut()
            {
                last.1 = true;
            }
            return Self::normalize_tagged_heap(tagged);
        }

        if count == 0 {
            return Self::caret(0);
        }
        if !inline_buf[..count]
            .iter()
            .any(|&(_, is_primary)| is_primary)
        {
            inline_buf[count - 1].1 = true;
        }
        Self::normalize_tagged_inline(&mut inline_buf, count)
    }

    /// Zero-allocation stack-only sort + overlap merge for 1..=4 cursors.
    fn normalize_tagged_inline(
        buf: &mut [(SelectionRange, bool); INLINE_CURSORS],
        count: usize,
    ) -> Self {
        debug_assert!((1..=INLINE_CURSORS).contains(&count));
        // Insertion sort on <= 4 items (stable, 0 B).
        for i in 1..count {
            let mut j = i;
            while j > 0 {
                let left = (buf[j - 1].0.from(), buf[j - 1].0.to());
                let right = (buf[j].0.from(), buf[j].0.to());
                if left > right {
                    buf.swap(j - 1, j);
                    j -= 1;
                } else {
                    break;
                }
            }
        }

        // In-place merge of overlapping ranges.
        let mut write = 0usize;
        for read in 0..count {
            let (curr, curr_primary) = buf[read];
            if write > 0 {
                let (prev, prev_primary) = buf[write - 1];
                if ranges_should_merge(prev, curr) {
                    let union_from = prev.from().min(curr.from());
                    let union_to = prev.to().max(curr.to());
                    let (reversed, goal_x) = if prev_primary {
                        (prev.is_reversed(), prev.goal_x)
                    } else if curr_primary {
                        (curr.is_reversed(), curr.goal_x)
                    } else {
                        (prev.is_reversed(), prev.goal_x)
                    };
                    buf[write - 1] = (
                        SelectionRange::from_ordered(union_from, union_to, reversed, goal_x),
                        prev_primary || curr_primary,
                    );
                    continue;
                }
            }
            buf[write] = (curr, curr_primary);
            write += 1;
        }

        let mut items = [SelectionRange::default(); INLINE_CURSORS];
        let mut primary_index = 0usize;
        for i in 0..write {
            items[i] = buf[i].0;
            if buf[i].1 {
                primary_index = i;
            }
        }
        Self {
            storage: SelectionStorage::Inline {
                items,
                len: write as u8,
            },
            primary_index,
        }
    }

    pub(crate) fn normalize_tagged_heap(mut tagged: Vec<(SelectionRange, bool)>) -> Self {
        if tagged.is_empty() {
            return Self::caret(0);
        }
        tagged.sort_by_key(|(r, _)| (r.from(), r.to()));

        let mut merged: Vec<(SelectionRange, bool)> = Vec::with_capacity(tagged.len());
        for (curr, curr_primary) in tagged {
            if let Some((prev, prev_primary)) = merged.last_mut()
                && ranges_should_merge(*prev, curr)
            {
                let union_from = prev.from().min(curr.from());
                let union_to = prev.to().max(curr.to());
                let (reversed, goal_x) = if *prev_primary {
                    (prev.is_reversed(), prev.goal_x)
                } else if curr_primary {
                    (curr.is_reversed(), curr.goal_x)
                } else {
                    (prev.is_reversed(), prev.goal_x)
                };
                *prev = SelectionRange::from_ordered(union_from, union_to, reversed, goal_x);
                *prev_primary |= curr_primary;
                continue;
            }
            merged.push((curr, curr_primary));
        }

        let primary_index = merged
            .iter()
            .position(|&(_, is_primary)| is_primary)
            .unwrap_or(0);
        let ranges: Vec<SelectionRange> = merged.into_iter().map(|(r, _)| r).collect();
        Self {
            storage: SelectionStorage::from_vec(ranges),
            primary_index,
        }
    }

    /// Normalizes `tagged` in place and replaces `self`'s contents without allocating when `self`
    /// already holds a `Heap(Vec)` with sufficient capacity (`0 B` steady-state for 5+ cursors!).
    /// Returns `true` when the selection changed.
    pub(crate) fn replace_from_tagged_in_place(
        &mut self,
        tagged: &mut Vec<(SelectionRange, bool)>,
        rope: &Rope,
    ) -> bool {
        if tagged.is_empty() {
            let changed = self.len() != 1 || self.primary() != SelectionRange::caret(0);
            *self = Self::caret(0);
            return changed;
        }
        let mut has_primary = false;
        for (r, is_primary) in tagged.iter_mut() {
            *r = r.snapped(rope);
            has_primary |= *is_primary;
        }
        if !has_primary && let Some(last) = tagged.last_mut() {
            last.1 = true;
        }
        // In-place insertion sort (`0 B` even for large cursor counts, already near-sorted on moves).
        for i in 1..tagged.len() {
            let mut j = i;
            while j > 0 {
                let left = (tagged[j - 1].0.from(), tagged[j - 1].0.to());
                let right = (tagged[j].0.from(), tagged[j].0.to());
                if left > right {
                    tagged.swap(j - 1, j);
                    j -= 1;
                } else {
                    break;
                }
            }
        }
        // In-place overlap merge.
        let mut write = 0usize;
        for read in 0..tagged.len() {
            let (curr, curr_primary) = tagged[read];
            if write > 0 {
                let (prev, prev_primary) = tagged[write - 1];
                if ranges_should_merge(prev, curr) {
                    let union_from = prev.from().min(curr.from());
                    let union_to = prev.to().max(curr.to());
                    let (reversed, goal_x) = if prev_primary {
                        (prev.is_reversed(), prev.goal_x)
                    } else if curr_primary {
                        (curr.is_reversed(), curr.goal_x)
                    } else {
                        (prev.is_reversed(), prev.goal_x)
                    };
                    tagged[write - 1] = (
                        SelectionRange::from_ordered(union_from, union_to, reversed, goal_x),
                        prev_primary || curr_primary,
                    );
                    continue;
                }
            }
            tagged[write] = (curr, curr_primary);
            write += 1;
        }
        tagged.truncate(write);

        let new_primary = tagged
            .iter()
            .position(|&(_, is_primary)| is_primary)
            .unwrap_or(0);
        let unchanged = self.primary_index == new_primary
            && self.ranges().len() == write
            && self
                .ranges()
                .iter()
                .zip(tagged.iter())
                .all(|(a, (b, _))| *a == *b);
        if unchanged {
            return false;
        }

        self.primary_index = new_primary;
        if write <= INLINE_CURSORS {
            let mut items = [SelectionRange::default(); INLINE_CURSORS];
            for (slot, &(r, _)) in items.iter_mut().zip(tagged.iter()) {
                *slot = r;
            }
            self.storage = SelectionStorage::Inline {
                items,
                len: write as u8,
            };
        } else if let SelectionStorage::Heap(ref mut vec) = self.storage {
            vec.clear();
            vec.extend(tagged.iter().map(|&(r, _)| r));
        } else {
            let vec: Vec<SelectionRange> = tagged.iter().map(|&(r, _)| r).collect();
            self.storage = SelectionStorage::Heap(vec);
        }
        true
    }

    /// Re-normalizes this selection against `rope` (`0 B` allocation for 1–4 cursors).
    #[must_use]
    pub fn normalize(&self, rope: &Rope) -> Self {
        Self::from_ranges(self.ranges().iter().copied(), self.primary_index, rope)
    }

    /// Maps every selection endpoint through `changes` in `O(K + S)` linear time and
    /// re-normalizes against post-edit `rope` (`0 B` allocation for 1–4 cursors).
    #[must_use]
    pub fn map(&self, changes: &ChangeDesc, assoc: MapAssoc, rope: &Rope) -> Self {
        let mut cursor = changes.map_cursor();
        let mapped = self.ranges().iter().map(|r| {
            let new_from = cursor.map_pos(r.from(), assoc);
            let new_to = if r.is_collapsed() {
                new_from
            } else {
                cursor.map_pos(r.to(), assoc)
            };
            SelectionRange::from_ordered(new_from, new_to, r.is_reversed(), r.goal_x)
        });
        Self::from_ranges(mapped, self.primary_index, rope)
    }

    /// Borrows the sorted, disjoint selection ranges (guaranteed non-empty).
    #[inline]
    #[must_use]
    pub fn ranges(&self) -> &[SelectionRange] {
        self.storage.as_slice()
    }

    /// Number of active cursors (`>= 1`).
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.storage.len()
    }

    /// Always returns `false` because a [`SelectionSet`] is guaranteed non-empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Returns whether there is exactly one active cursor.
    #[inline]
    #[must_use]
    pub fn is_single(&self) -> bool {
        self.len() == 1
    }

    /// Zero-based index of the primary cursor within [`Self::ranges`].
    #[inline]
    #[must_use]
    pub const fn primary_index(&self) -> usize {
        self.primary_index
    }

    /// Returns the primary [`SelectionRange`].
    #[inline]
    #[must_use]
    pub fn primary(&self) -> SelectionRange {
        self.ranges()[self.primary_index]
    }

    /// Iterates over every [`SelectionRange`] in ascending document order.
    #[inline]
    pub fn iter(&self) -> std::slice::Iter<'_, SelectionRange> {
        self.ranges().iter()
    }

    /// Collapses a multi-cursor set down to only its primary cursor.
    #[must_use]
    pub fn collapse_to_primary(&self) -> Self {
        Self::single(self.primary())
    }

    /// Adds a collapsed cursor at `byte` (`Alt+Click`), snapping to an extended grapheme boundary,
    /// making it the primary cursor, and normalizing overlaps cleanly against `rope`.
    #[must_use]
    pub fn add_cursor_at(&self, rope: &Rope, byte: usize, goal_x: Option<f32>) -> Self {
        let snapped = snap_grapheme_floor_rope(rope, byte);
        let new_range = SelectionRange::caret(snapped).with_goal_x(goal_x);
        Self::from_ranges(
            self.ranges()
                .iter()
                .copied()
                .chain(std::iter::once(new_range)),
            self.len(),
            rope,
        )
    }

    /// Toggles a cursor at `byte`: removes an existing cursor matching `byte` if `len() > 1`,
    /// otherwise inserts a new cursor at `byte`.
    #[must_use]
    pub fn toggle_cursor_at(&self, rope: &Rope, byte: usize, goal_x: Option<f32>) -> Self {
        let snapped = snap_grapheme_floor_rope(rope, byte);
        if self.len() > 1
            && let Some(idx) = self.ranges().iter().position(|r| {
                if r.is_collapsed() {
                    r.head == snapped
                } else {
                    snapped >= r.from() && snapped <= r.to()
                }
            })
        {
            let new_primary = if idx < self.primary_index {
                self.primary_index - 1
            } else {
                self.primary_index.min(self.len() - 2)
            };
            return Self::from_ranges(
                self.ranges()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &r)| (i != idx).then_some(r)),
                new_primary,
                rope,
            );
        }
        self.add_cursor_at(rope, snapped, goal_x)
    }

    /// Adds a cursor one logical line above each existing cursor (`Ctrl+Alt+Up` / `Opt+Cmd+Up`),
    /// preserving each cursor's sticky `goal_x` across shorter or empty lines and snapping to
    /// extended grapheme boundaries.
    #[must_use]
    pub fn add_cursor_above(&self, rope: &Rope) -> Self {
        self.add_cursor_vertical(rope, -1)
    }

    /// Adds a cursor one logical line below each existing cursor (`Ctrl+Alt+Down` / `Opt+Cmd+Down`),
    /// preserving each cursor's sticky `goal_x` across shorter or empty lines and snapping to
    /// extended grapheme boundaries.
    #[must_use]
    pub fn add_cursor_below(&self, rope: &Rope) -> Self {
        self.add_cursor_vertical(rope, 1)
    }

    fn add_cursor_vertical(&self, rope: &Rope, delta_line: isize) -> Self {
        let total_lines = rope.line_count();
        let mut tagged: Vec<(SelectionRange, bool)> = Vec::with_capacity(self.len() * 2);
        let mut added_any = false;
        let mut new_primary_pos: Option<usize> = None;

        for (idx, &range) in self.ranges().iter().enumerate() {
            let Ok(lc) = rope.byte_to_line_col(range.head) else {
                tagged.push((range, idx == self.primary_index));
                continue;
            };
            let goal_x = range.goal_x.unwrap_or(lc.col as f32);
            let updated_existing = range.with_goal_x(Some(goal_x));
            tagged.push((updated_existing, false));

            let target_line = if delta_line < 0 {
                lc.line.checked_sub(1)
            } else if lc.line + 1 < total_lines {
                Some(lc.line + 1)
            } else {
                None
            };
            if let Some(target_line) = target_line {
                let target_col = goal_x.max(0.0).round() as usize;
                if let Ok(raw_byte) = rope.line_col_to_byte(target_line, target_col) {
                    let target_byte = snap_grapheme_floor_rope(rope, raw_byte);
                    let spawned = SelectionRange::caret(target_byte).with_goal_x(Some(goal_x));
                    let slot = tagged.len();
                    tagged.push((spawned, false));
                    added_any = true;
                    if delta_line < 0 {
                        if new_primary_pos.is_none() {
                            new_primary_pos = Some(slot);
                        }
                    } else {
                        new_primary_pos = Some(slot);
                    }
                }
            }
        }

        if let Some(slot) = new_primary_pos
            && added_any
        {
            tagged[slot].1 = true;
        } else if let Some(existing) = tagged
            .iter_mut()
            .find(|(r, _)| r.from() == self.primary().from() && r.to() == self.primary().to())
        {
            existing.1 = true;
        } else if let Some(first) = tagged.first_mut() {
            first.1 = true;
        }

        Self::normalize_tagged_heap(tagged)
    }

    /// Selects the next occurrence of the primary selection (`Ctrl+D` / `Cmd+D`).
    ///
    /// - When the primary selection is collapsed, seeds it with the grapheme-aligned word
    ///   surrounding the caret (without adding a second cursor yet).
    /// - When non-empty, searches forward from `primary.to()`, wrapping around EOF to byte `0`,
    ///   rejecting candidates that partially overlap any existing cursor or land mid-CRLF, and
    ///   adds the match as the new primary cursor preserving primary direction.
    #[must_use]
    pub fn select_next_occurrence(&self, rope: &Rope) -> Self {
        let primary = self.primary();
        if primary.is_collapsed() {
            let Some(word) = word_range_at(rope, primary.head) else {
                return self.clone();
            };
            return Self::from_ranges(
                self.ranges().iter().enumerate().map(|(i, &r)| {
                    if i == self.primary_index {
                        SelectionRange::new(word.start, word.end)
                    } else {
                        r
                    }
                }),
                self.primary_index,
                rope,
            );
        }

        let needle_range = primary.range();
        let Ok(needle_slice) = rope.slice(needle_range) else {
            return self.clone();
        };
        let needle = needle_slice.to_cow();
        if needle.is_empty() {
            return self.clone();
        }
        let reversed = primary.is_reversed();
        let total = rope.len_bytes();

        let is_valid_candidate = |cand: &Range<usize>| {
            rope.is_valid_cursor_boundary(cand.start)
                && rope.is_valid_cursor_boundary(cand.end)
                && !candidate_conflicts_with_existing(self.ranges(), cand)
        };

        // Phase 1: Search forward from `primary.to()` to EOF.
        let mut cursor = primary.to();
        while cursor < total
            && let Some(found) = rope.find_from(&needle, cursor)
        {
            if is_valid_candidate(&found) {
                let added = SelectionRange::from_ordered(found.start, found.end, reversed, None);
                return Self::from_ranges(
                    self.ranges().iter().copied().chain(std::iter::once(added)),
                    self.len(),
                    rope,
                );
            }
            let next_step = rope.snap_boundary_ceil(found.start.saturating_add(1));
            if next_step <= cursor {
                break;
            }
            cursor = next_step;
        }

        // Phase 2: Wrap around from `0` up to `primary.from()`.
        let mut wrap_cursor = 0usize;
        while wrap_cursor < primary.from()
            && let Some(found) = rope.find_in_range(&needle, wrap_cursor..primary.from())
        {
            if is_valid_candidate(&found) {
                let added = SelectionRange::from_ordered(found.start, found.end, reversed, None);
                return Self::from_ranges(
                    self.ranges().iter().copied().chain(std::iter::once(added)),
                    self.len(),
                    rope,
                );
            }
            let next_step = rope.snap_boundary_ceil(found.start.saturating_add(1));
            if next_step <= wrap_cursor {
                break;
            }
            wrap_cursor = next_step;
        }

        self.clone()
    }

    /// Selects every non-overlapping occurrence of the primary selection across the entire
    /// document (`Ctrl+Shift+L` / `Cmd+Ctrl+G`), preserving the original primary selection's
    /// exact bounds, direction, and `goal_x`, and skipping mid-CRLF matches.
    #[must_use]
    pub fn select_all_occurrences(&self, rope: &Rope) -> Self {
        let seeded = if self.primary().is_collapsed() {
            let seeded = self.select_next_occurrence(rope);
            if seeded.primary().is_collapsed() {
                return self.clone();
            }
            seeded
        } else {
            self.clone()
        };

        let primary = seeded.primary();
        let Ok(needle_slice) = rope.slice(primary.range()) else {
            return seeded;
        };
        let needle = needle_slice.to_cow();
        if needle.is_empty() {
            return seeded;
        }
        let reversed = primary.is_reversed();

        let mut ranges = Vec::new();
        // 1. Collect non-overlapping valid occurrences strictly before `primary.from()`.
        let mut cursor = 0usize;
        while cursor < primary.from()
            && let Some(found) = rope.find_in_range(&needle, cursor..primary.from())
        {
            if rope.is_valid_cursor_boundary(found.start)
                && rope.is_valid_cursor_boundary(found.end)
            {
                ranges.push(SelectionRange::from_ordered(
                    found.start,
                    found.end,
                    reversed,
                    None,
                ));
                cursor = found.end;
            } else {
                let next_step = rope.snap_boundary_ceil(found.start.saturating_add(1));
                if next_step <= cursor {
                    break;
                }
                cursor = next_step;
            }
        }

        // 2. Preserve the original primary selection untouched (exact bounds, direction, goal_x).
        let primary_idx = ranges.len();
        ranges.push(primary);

        // 3. Collect non-overlapping valid occurrences strictly after `primary.to()`.
        let total = rope.len_bytes();
        let mut after_cursor = primary.to();
        while after_cursor < total
            && let Some(found) = rope.find_from(&needle, after_cursor)
        {
            if rope.is_valid_cursor_boundary(found.start)
                && rope.is_valid_cursor_boundary(found.end)
            {
                ranges.push(SelectionRange::from_ordered(
                    found.start,
                    found.end,
                    reversed,
                    None,
                ));
                after_cursor = found.end;
            } else {
                let next_step = rope.snap_boundary_ceil(found.start.saturating_add(1));
                if next_step <= after_cursor {
                    break;
                }
                after_cursor = next_step;
            }
        }

        Self::from_ranges(ranges, primary_idx, rope)
    }

    /// Builds one atomic [`ChangeSet`] inserting `text` at every cursor (replacing each selection)
    /// and computes the normalized post-edit multi-cursor positions (deduplicating collapsed
    /// adjacent edits and snapping away from newly formed `\r\n` seams).
    pub fn build_insert_text(
        &self,
        rope: &Rope,
        text: &str,
    ) -> Result<MultiCursorEdit, ChangeError> {
        let normalized = self.normalize(rope);
        let mut edits = Vec::with_capacity(normalized.len());
        let mut raw_carets = Vec::with_capacity(normalized.len());
        let mut shift: isize = 0;

        for &range in normalized.ranges() {
            let from = range.from();
            let to = range.to();
            edits.push(TextEdit::replace(from, to, text));
            let new_start = (from as isize + shift) as usize;
            let new_caret = new_start + text.len();
            raw_carets.push(new_caret);
            shift += text.len() as isize - (to - from) as isize;
        }

        let selection =
            finalize_post_edit_carets(rope, &edits, &raw_carets, normalized.primary_index);
        let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
        Ok(MultiCursorEdit { changes, selection })
    }

    /// Builds one atomic [`ChangeSet`] for clipboard paste with multi-line distribution:
    /// when `self.len() > 1` and `clipboard` splits into `self.len()` logical lines
    /// (respecting LF, CR, and CRLF, and ignoring a single trailing empty line after a final
    /// line terminator), distributes 1 line per cursor; otherwise inserts the full
    /// `clipboard` text at every cursor.
    pub fn build_paste(
        &self,
        rope: &Rope,
        clipboard: &str,
    ) -> Result<MultiCursorEdit, ChangeError> {
        let normalized = self.normalize(rope);
        let distributed = distribute_paste_lines(clipboard, normalized.len());

        let mut edits = Vec::with_capacity(normalized.len());
        let mut raw_carets = Vec::with_capacity(normalized.len());
        let mut shift: isize = 0;

        for (idx, &range) in normalized.ranges().iter().enumerate() {
            let piece = distributed.as_deref().map_or(clipboard, |lines| lines[idx]);
            let from = range.from();
            let to = range.to();
            edits.push(TextEdit::replace(from, to, piece));
            let new_start = (from as isize + shift) as usize;
            let new_caret = new_start + piece.len();
            raw_carets.push(new_caret);
            shift += piece.len() as isize - (to - from) as isize;
        }

        let selection =
            finalize_post_edit_carets(rope, &edits, &raw_carets, normalized.primary_index);
        let changes = ChangeSet::from_edits(rope.len_bytes(), edits)?;
        Ok(MultiCursorEdit { changes, selection })
    }

    /// Builds one atomic [`ChangeSet`] performing parallel backspace across every cursor.
    ///
    /// Non-empty selections delete their range; collapsed carets delete `\r\n` atomically or
    /// the preceding extended grapheme cluster (even for clusters `> 64 B`).
    pub fn build_backspace(&self, rope: &Rope) -> Result<MultiCursorEdit, ChangeError> {
        self.build_delete_direction(rope, true, false)
    }

    /// Builds one atomic [`ChangeSet`] performing parallel forward delete across every cursor.
    ///
    /// Non-empty selections delete their range; collapsed carets delete `\r\n` atomically or
    /// the following extended grapheme cluster (even for clusters `> 64 B`).
    pub fn build_delete_forward(&self, rope: &Rope) -> Result<MultiCursorEdit, ChangeError> {
        self.build_delete_direction(rope, false, false)
    }

    pub(crate) fn build_delete_direction(
        &self,
        rope: &Rope,
        backward: bool,
        pairs: bool,
    ) -> Result<MultiCursorEdit, ChangeError> {
        let normalized = self.normalize(rope);
        let mut raw_deletes: Vec<(usize, usize, bool)> = Vec::with_capacity(normalized.len());

        for (idx, &range) in normalized.ranges().iter().enumerate() {
            let is_primary = idx == normalized.primary_index;
            let (from, to) = if !range.is_collapsed() {
                (range.from(), range.to())
            } else {
                let snapped_head = snap_grapheme_floor_rope(rope, range.head);
                if backward {
                    let start = prev_grapheme_boundary_rope(rope, snapped_head);
                    let paired = pairs
                        && start + 1 == snapped_head
                        && rope
                            .char_at(start)
                            .is_some_and(|c| !crate::ergonomics::escaped_quote(rope, start, c))
                        && rope
                            .char_before(snapped_head)
                            .and_then(crate::ergonomics::closing)
                            .is_some_and(|c| crate::ergonomics::standalone(rope, snapped_head, c));
                    (start, snapped_head + usize::from(paired))
                } else {
                    let end = next_grapheme_boundary_rope(rope, snapped_head);
                    (snapped_head, end)
                }
            };
            raw_deletes.push((from, to, is_primary));
        }

        // Merge any overlapping delete ranges before constructing `ChangeSet`.
        let mut merged: Vec<(usize, usize, bool)> = Vec::with_capacity(raw_deletes.len());
        for (from, to, is_primary) in raw_deletes {
            if let Some(prev) = merged.last_mut()
                && from < prev.1
            {
                prev.1 = prev.1.max(to);
                prev.2 |= is_primary;
                continue;
            }
            merged.push((from, to, is_primary));
        }

        let mut edits = Vec::with_capacity(merged.len());
        let mut raw_carets = Vec::with_capacity(merged.len());
        let mut primary_idx = 0usize;
        let mut shift: isize = 0;

        for (idx, (from, to, is_primary)) in merged.into_iter().enumerate() {
            edits.push(TextEdit::delete(from, to));
            let new_caret = (from as isize + shift) as usize;
            raw_carets.push(new_caret);
            if is_primary {
                primary_idx = idx;
            }
            shift -= (to - from) as isize;
        }

        let selection = finalize_post_edit_carets(rope, &edits, &raw_carets, primary_idx);
        let non_empty_edits: Vec<TextEdit<'_>> =
            edits.into_iter().filter(|e| e.from < e.to).collect();
        let changes = ChangeSet::from_edits(rope.len_bytes(), non_empty_edits)?;
        Ok(MultiCursorEdit { changes, selection })
    }

    /// Builds one atomic [`ChangeSet`] indenting every unique logical line touched by any cursor
    /// in `self` by prepending `indent` at each line's start, mapping all cursors in `O(K + S)`.
    pub fn build_indent(&self, rope: &Rope, indent: &str) -> Result<MultiCursorEdit, ChangeError> {
        let normalized = self.normalize(rope);
        if indent.is_empty() {
            return Ok(MultiCursorEdit {
                changes: ChangeSet::empty(rope.len_bytes()),
                selection: normalized,
            });
        }
        let touched = touched_lines(rope, &normalized);
        let mut edits = Vec::with_capacity(touched.len());
        for &line in &touched {
            if let Some(start) = rope.line_start_byte(line) {
                edits.push(TextEdit::insert(start, indent));
            }
        }
        let changes = ChangeSet::from_edits(rope.len_bytes(), edits.iter().copied())?;
        let selection =
            map_post_edit_selections(rope, &edits, changes.desc(), &normalized, MapAssoc::After);
        Ok(MultiCursorEdit { changes, selection })
    }

    /// Builds one atomic [`ChangeSet`] outdenting every unique logical line touched by any cursor
    /// in `self` (removing one leading `\t` or up to `tab_width` leading spaces per line),
    /// mapping all cursors in `O(K + S)`.
    pub fn build_outdent(
        &self,
        rope: &Rope,
        tab_width: usize,
    ) -> Result<MultiCursorEdit, ChangeError> {
        let normalized = self.normalize(rope);
        let touched = touched_lines(rope, &normalized);
        let mut edits = Vec::new();

        for &line in &touched {
            let Some(range) = rope.line_content_range(line) else {
                continue;
            };
            let Some(first) = rope.byte_at(range.start) else {
                continue;
            };
            let remove_len = if first == b'\t' {
                1
            } else if first == b' ' {
                let limit = tab_width.min(range.len());
                let mut count = 0usize;
                while count < limit && rope.byte_at(range.start + count) == Some(b' ') {
                    count += 1;
                }
                count
            } else {
                0
            };
            if remove_len > 0 {
                edits.push(TextEdit::delete(range.start, range.start + remove_len));
            }
        }

        let changes = ChangeSet::from_edits(rope.len_bytes(), edits.iter().copied())?;
        let selection =
            map_post_edit_selections(rope, &edits, changes.desc(), &normalized, MapAssoc::Before);
        Ok(MultiCursorEdit { changes, selection })
    }
}

/// Resolve contiguous deletions once in each direction. Every edit in a
/// deleted run shares the same surviving neighbors, including CR/LF joins.
fn crlf_seams(rope: &Rope, edits: &[TextEdit<'_>]) -> Vec<bool> {
    let mut seams = Vec::with_capacity(edits.len());
    let mut left = false;
    for (i, e) in edits.iter().enumerate() {
        if let Some(b) = e.insert.as_bytes().last() {
            left = *b == b'\r';
        } else if i == 0 || edits[i - 1].to != e.from {
            left = e.from > 0 && rope.byte_at(e.from - 1) == Some(b'\r');
        }
        seams.push(left);
    }
    let mut right = false;
    for (i, e) in edits.iter().enumerate().rev() {
        if edits.get(i + 1).is_none_or(|next| next.from != e.to) {
            right = rope.byte_at(e.to) == Some(b'\n');
        }
        seams[i] &= right;
        if let Some(b) = e.insert.as_bytes().first() {
            right = *b == b'\n';
        }
    }
    seams
}

/// Snaps post-edit carets away from any newly formed `\r\n` seam and normalizes/deduplicates.
pub(crate) fn finalize_post_edit_carets(
    rope: &Rope,
    edits: &[TextEdit<'_>],
    raw_carets: &[usize],
    primary_index: usize,
) -> SelectionSet {
    let seams = crlf_seams(rope, edits);
    debug_assert_eq!(edits.len(), raw_carets.len());
    let mut tagged = Vec::with_capacity(raw_carets.len());
    for (idx, &pos) in raw_carets.iter().enumerate() {
        let mut caret = pos;
        if caret > 0 && seams[idx] {
            caret -= 1;
        }
        tagged.push((SelectionRange::caret(caret), idx == primary_index));
    }
    SelectionSet::normalize_tagged_heap(tagged)
}

/// Maps sorted selections through `desc` in `O(K + S)` linear time, snapping any endpoint that
/// lands inside a newly formed `\r\n` seam (e.g., indent inserting `"\r"` before `"\n"`).
pub(crate) fn map_post_edit_selections(
    rope: &Rope,
    edits: &[TextEdit<'_>],
    desc: &ChangeDesc,
    normalized: &SelectionSet,
    assoc: MapAssoc,
) -> SelectionSet {
    let seams = crlf_seams(rope, edits);
    let mut cursor = desc.map_cursor();
    let mut edit_idx = 0usize;
    let snap_mapped_pos = |orig_pos: usize, mapped_pos: usize, edit_idx: &mut usize| -> usize {
        if mapped_pos == 0 {
            return 0;
        }
        while *edit_idx < edits.len() && edits[*edit_idx].to < orig_pos {
            *edit_idx += 1;
        }
        if let Some(e) = edits.get(*edit_idx)
            && orig_pos >= e.from
            && orig_pos <= e.to
            && seams[*edit_idx]
        {
            // Check whether `mapped_pos` sits right at the end of this edit's insertion.
            return mapped_pos - 1;
        }
        mapped_pos
    };

    let mut tagged = Vec::with_capacity(normalized.len());
    for (i, &r) in normalized.ranges().iter().enumerate() {
        let raw_from = cursor.map_pos(r.from(), assoc);
        let new_from = snap_mapped_pos(r.from(), raw_from, &mut edit_idx);
        let new_to = if r.is_collapsed() {
            new_from
        } else {
            let raw_to = cursor.map_pos(r.to(), assoc);
            snap_mapped_pos(r.to(), raw_to, &mut edit_idx)
        };
        tagged.push((
            SelectionRange::from_ordered(new_from, new_to, r.is_reversed(), None),
            i == normalized.primary_index,
        ));
    }
    SelectionSet::normalize_tagged_heap(tagged)
}

/// Splits clipboard text into logical lines recognizing `\r\n`, `\n`, and standalone `\r`.
fn split_clipboard_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&text[start..i]);
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    lines.push(&text[start..]);
    lines
}

/// Resolves per-cursor clipboard slices when `cursor_count > 1` and `clipboard` contains
/// `cursor_count` logical lines (recognizing LF, CRLF, and CR, and allowing one trailing
/// line terminator after the final line). Returns `None` when the full clipboard text should
/// be inserted verbatim at every cursor.
pub(crate) fn distribute_paste_lines(clipboard: &str, cursor_count: usize) -> Option<Vec<&str>> {
    if cursor_count <= 1 {
        return None;
    }
    let mut lines = split_clipboard_lines(clipboard);
    if lines.len() == cursor_count + 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    (lines.len() == cursor_count).then_some(lines)
}

/// Returns sorted, deduplicated logical line indices touched by any range in `selection`.
pub(crate) fn touched_lines(rope: &Rope, selection: &SelectionSet) -> Vec<usize> {
    let mut lines = Vec::with_capacity(selection.len());
    for &range in selection.ranges() {
        let start_line = rope.byte_to_line(range.from());
        let mut end_line = rope.byte_to_line(range.to());
        // If a non-empty selection ends cleanly at column 0 of `end_line`, do not touch `end_line`.
        if !range.is_collapsed()
            && end_line > start_line
            && rope.line_start_byte(end_line) == Some(range.to())
        {
            end_line -= 1;
        }
        for line in start_line..=end_line {
            if lines.last().copied() != Some(line) {
                lines.push(line);
            }
        }
    }
    lines
}

#[inline]
pub(crate) fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[inline]
fn is_regional_indicator(ch: char) -> bool {
    matches!(ch, '🇦'..='🇿')
}

/// Walks backward from `start` over any contiguous Regional Indicator scalars so a grapheme
/// window never splits an RI flag parity run in half.
fn extend_left_past_ri(rope: &Rope, mut start: usize) -> usize {
    while start > 0
        && let Some(ch) = rope.char_before(start)
        && is_regional_indicator(ch)
    {
        start = start.saturating_sub(ch.len_utf8());
    }
    start
}

/// Finds the contiguous, extended-grapheme-aligned word range around `offset` inside `rope` for
/// `Ctrl+D` collapsed seeding (never splitting combining marks like `e\u{0301}`).
fn word_range_at(rope: &Rope, offset: usize) -> Option<Range<usize>> {
    let offset = snap_grapheme_floor_rope(rope, offset);
    let line = rope.byte_to_line(offset);
    let content = rope.line_content_range(line)?;
    if content.is_empty() {
        return None;
    }
    let slice = rope.slice(content.clone()).ok()?.to_cow();
    let local = core_grapheme_floor(
        &slice,
        offset.saturating_sub(content.start).min(slice.len()),
    );

    let right_char = slice[local..].chars().next();
    let left_char = slice[..local].chars().next_back();
    if !right_char.is_some_and(is_word_char) && !left_char.is_some_and(is_word_char) {
        return None;
    }

    let mut start_local = local;
    for (idx, ch) in slice[..local].char_indices().rev() {
        if is_word_char(ch) || !is_word_boundary_break(&slice, idx) {
            start_local = idx;
        } else {
            break;
        }
    }
    let mut end_local = local;
    for (idx, ch) in slice[local..].char_indices() {
        let abs = local + idx;
        if is_word_char(ch) || (abs > local && !is_word_boundary_break(&slice, abs)) {
            end_local = abs + ch.len_utf8();
        } else {
            break;
        }
    }
    start_local = core_grapheme_floor(&slice, start_local);
    end_local = core_grapheme_ceil(&slice, end_local);
    (start_local < end_local).then_some(content.start + start_local..content.start + end_local)
}

#[inline]
fn is_word_boundary_break(line: &str, idx: usize) -> bool {
    core_grapheme_floor(line, idx) == idx
}

/// Snaps `offset` downward to a true extended grapheme boundary in `rope` (handling arbitrarily
/// long combining sequences, ZWJ emoji, `\r\n`, and regional indicator runs).
pub(crate) fn snap_grapheme_floor_rope(rope: &Rope, offset: usize) -> usize {
    let total = rope.len_bytes();
    let offset = rope.snap_boundary_floor(offset);
    if offset == 0 || offset == total {
        return offset;
    }
    if let (Some(prev), Some(curr)) = (rope.byte_at(offset - 1), rope.byte_at(offset))
        && prev < 0x80
        && curr < 0x80
    {
        return if prev == b'\r' && curr == b'\n' {
            offset - 1
        } else {
            offset
        };
    }
    let mut radius = 64usize;
    loop {
        let raw_start = rope.snap_boundary_floor(offset.saturating_sub(radius));
        let win_start = extend_left_past_ri(rope, raw_start);
        let win_end = rope.snap_boundary_ceil(offset.saturating_add(radius).min(total));
        let Ok(slice) = rope.slice(win_start..win_end) else {
            return offset;
        };
        let text = slice.to_cow();
        let local = offset - win_start;
        let floored = core_grapheme_floor(&text, local);
        // The first apparent break can depend on missing left context
        // (GB9c Indic conjuncts, GB11 Extend* ZWJ). Require a prior break.
        if win_start == 0 || floored > 0 && core_prev_grapheme_boundary(&text, floored) > 0 {
            return win_start + floored;
        }
        radius = radius.saturating_mul(2);
    }
}

/// Snaps `offset` upward to a true extended grapheme boundary in `rope` (never splitting `\r\n`
/// or extended grapheme clusters).
pub(crate) fn snap_grapheme_ceil_rope(rope: &Rope, offset: usize) -> usize {
    let total = rope.len_bytes();
    let clamped = offset.min(total);
    if clamped == 0 || clamped == total {
        return clamped;
    }
    let floored = snap_grapheme_floor_rope(rope, clamped);
    if floored < clamped {
        next_grapheme_boundary_rope(rope, floored)
    } else {
        floored
    }
}

/// Computes the preceding extended grapheme boundary before `offset` (handling `\r\n` atomically
/// and clusters of arbitrary length `> 64 B`, ZWJ emoji, and RI runs).
pub(crate) fn prev_grapheme_boundary_rope(rope: &Rope, offset: usize) -> usize {
    let total = rope.len_bytes();
    let offset = snap_grapheme_floor_rope(rope, offset);
    if offset == 0 {
        return 0;
    }
    if offset >= 2
        && rope.byte_at(offset - 1) == Some(b'\n')
        && rope.byte_at(offset - 2) == Some(b'\r')
    {
        return offset - 2;
    }
    if rope.byte_at(offset - 1).is_some_and(|b| b < 0x80)
        && (offset == 1 || rope.byte_at(offset - 2).is_some_and(|b| b < 0x80))
    {
        return offset - 1;
    }
    let mut radius = 64usize;
    loop {
        let raw_start = rope.snap_boundary_floor(offset.saturating_sub(radius));
        let win_start = extend_left_past_ri(rope, raw_start);
        let win_end = rope.snap_boundary_ceil(offset.saturating_add(16).min(total));
        let Ok(slice) = rope.slice(win_start..win_end) else {
            return offset.saturating_sub(1);
        };
        let text = slice.to_cow();
        let local = offset - win_start;
        let prev = core_prev_grapheme_boundary(&text, local);
        // The first apparent break can depend on missing left context
        // (GB9c Indic conjuncts, GB11 Extend* ZWJ). Require a prior break.
        if win_start == 0 || prev > 0 && core_prev_grapheme_boundary(&text, prev) > 0 {
            return win_start + prev;
        }
        radius = radius.saturating_mul(2);
    }
}

/// Computes the next extended grapheme boundary after `offset` (handling `\r\n` atomically and
/// clusters of arbitrary length `> 64 B`, ZWJ emoji, and RI runs).
pub(crate) fn next_grapheme_boundary_rope(rope: &Rope, offset: usize) -> usize {
    let total = rope.len_bytes();
    let offset = snap_grapheme_floor_rope(rope, offset);
    if offset >= total {
        return total;
    }
    if offset + 2 <= total
        && rope.byte_at(offset) == Some(b'\r')
        && rope.byte_at(offset + 1) == Some(b'\n')
    {
        return offset + 2;
    }
    if rope.byte_at(offset).is_some_and(|b| b < 0x80)
        && (offset + 1 == total || rope.byte_at(offset + 1).is_some_and(|b| b < 0x80))
    {
        return offset + 1;
    }
    let mut radius = 64usize;
    loop {
        let win_start = extend_left_past_ri(rope, offset);
        let win_end = rope.snap_boundary_ceil(offset.saturating_add(radius).min(total));
        let Ok(slice) = rope.slice(win_start..win_end) else {
            return (offset + 1).min(total);
        };
        let text = slice.to_cow();
        let local = offset - win_start;
        let next = core_next_grapheme_boundary(&text, local);
        if next < text.len() || win_end == total {
            return win_start + next;
        }
        radius = radius.saturating_mul(2);
    }
}
