//! Chunked, `Arc`-shared sorted [`RangeSet`] for `O(log N + v)` viewport slicing and
//! structurally shared incremental mapping across document edits.
//!
//! Each leaf chunk holds at most [`CHUNK_SIZE`] (64) entries with offsets stored **relative to
//! the chunk's base position**. Long ranges that span across multiple subsequent chunks are
//! separated into a dedicated spanning tier so a single document-spanning range never degrades
//! `between`, `update`, or `map` on the chunked body. When an edit modifies one region of a
//! large document, every untouched chunk — both before AND after the edit — shares the exact
//! same `Arc<Chunk<D>>` (`0 B` copy), shifting only its outer base offset via an `O(chunks +
//! sections)` monotonic cursor over `ChangeDesc::sections`.

use std::sync::Arc;

use crate::{
    change::{ChangeDesc, ChangeSection},
    decoration::RangeValue,
};

/// Maximum number of entries stored in one immutable `Arc`-shared chunk leaf.
pub const CHUNK_SIZE: usize = 64;

/// A single range entry passed to [`RangeSetBuilder`] or [`RangeSet::update`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct RangeEntry<D> {
    /// Start UTF-8 byte offset.
    pub from: usize,
    /// End UTF-8 byte offset (`>= from`).
    pub to: usize,
    /// Attached decoration or metadata value.
    pub value: D,
}

impl<D> RangeEntry<D> {
    /// Creates a range entry covering `from..to` (or a point entry when `from == to`).
    #[must_use]
    pub const fn new(from: usize, to: usize, value: D) -> Self {
        Self { from, to, value }
    }

    /// Creates a zero-length point entry at `pos`.
    #[must_use]
    pub const fn point(pos: usize, value: D) -> Self {
        Self {
            from: pos,
            to: pos,
            value,
        }
    }
}

/// Shared overlap predicate used identically across `between`, `iter_between`, and `update`.
///
/// - Point entries (`entry_from == entry_to`) match when `from <= entry_from <= to`.
/// - Non-empty entries match when `entry_from <= from <= entry_to` for point queries (`from == to`)
///   and `entry_from < to && entry_to > from` for non-empty queries (`from < to`).
#[inline]
pub(crate) fn overlaps_query(entry_from: usize, entry_to: usize, from: usize, to: usize) -> bool {
    if entry_from == entry_to {
        entry_from >= from && entry_from <= to
    } else if from == to {
        entry_from <= from && from <= entry_to
    } else {
        entry_from < to && entry_to > from
    }
}

/// Shared entry validity filter used identically across `RangeSetBuilder::add` and `RangeSet::update`.
#[inline]
pub(crate) fn is_valid_entry<D: RangeValue>(from: usize, to: usize, value: &D) -> bool {
    from < to || (from == to && value.is_point())
}

#[derive(Debug, Clone, PartialEq)]
struct ChunkEntry<D> {
    rel_from: usize,
    rel_to: usize,
    start_side: i32,
    value: D,
}

#[derive(Debug, Clone, PartialEq)]
struct SpanningEntry<D> {
    from: usize,
    to: usize,
    start_side: i32,
    value: D,
}

#[derive(Debug, Clone, PartialEq)]
struct Chunk<D> {
    entries: Vec<ChunkEntry<D>>,
    /// Maximum `rel_to` across all entries in this chunk.
    end_offset: usize,
    /// Maximum `rel_to - rel_from` across all entries in this chunk.
    max_len: usize,
}

impl<D> Chunk<D> {
    fn from_entries(base: usize, slice: Vec<(usize, usize, i32, D)>) -> Arc<Self> {
        let mut entries = Vec::with_capacity(slice.len());
        let mut end_offset = 0usize;
        let mut max_len = 0usize;
        for (from, to, start_side, value) in slice {
            let rel_from = from - base;
            let rel_to = to - base;
            end_offset = end_offset.max(rel_to);
            max_len = max_len.max(rel_to - rel_from);
            entries.push(ChunkEntry {
                rel_from,
                rel_to,
                start_side,
                value,
            });
        }
        Arc::new(Self {
            entries,
            end_offset,
            max_len,
        })
    }
}

/// Monotonic `O(chunks + sections)` cursor over canonical `ChangeDesc::sections`.
struct SectionCursor<'a> {
    sections: &'a [ChangeSection],
    idx: usize,
    old_off: usize,
    new_off: usize,
}

impl<'a> SectionCursor<'a> {
    fn new(sections: &'a [ChangeSection]) -> Self {
        Self {
            sections,
            idx: 0,
            old_off: 0,
            new_off: 0,
        }
    }

    /// Returns `Some(new_start)` iff `[old_start, old_end]` is untouched by every replace section
    /// (equivalent to `!changes.touches_range(old_start, old_end)`), advancing monotonically.
    fn map_untouched_chunk(&mut self, old_start: usize, old_end: usize) -> Option<usize> {
        while let Some(&sec) = self.sections.get(self.idx) {
            let sec_end = self.old_off + sec.old_len;
            if sec_end < old_start {
                self.old_off = sec_end;
                self.new_off += sec.new_len();
                self.idx += 1;
            } else {
                break;
            }
        }
        let sec = *self.sections.get(self.idx)?;
        if sec.is_replace() {
            // `sec_end >= old_start` and `old_start <= old_end`; check if replace starts <= old_end.
            if self.old_off <= old_end {
                return None;
            }
            // Reachable only if old_end < old_start (never for valid chunks).
            return None;
        }
        let sec_end = self.old_off + sec.old_len;
        // Because canonical sections strictly alternate Retain/Replace, if `old_end < sec_end`
        // (or `old_end == sec_end` at the final section) and `old_start > self.old_off` (or
        // `self.idx == 0`, meaning no preceding Replace touching `old_start`), then the entire
        // chunk sits strictly inside this single Retain section.
        let touches_left = self.idx > 0 && old_start == self.old_off;
        let touches_right =
            old_end > sec_end || (old_end == sec_end && self.idx + 1 < self.sections.len());
        if touches_left || touches_right {
            return None;
        }
        Some(self.new_off + (old_start - self.old_off))
    }
}

/// Immutable, structurally shared set of sorted byte ranges with `O(log N + v)` viewport queries.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeSet<D> {
    chunks: Vec<Arc<Chunk<D>>>,
    chunk_pos: Vec<usize>,
    /// Monotonically non-decreasing prefix max of `chunk_pos[i] + chunks[i].end_offset`.
    chunk_max_end: Vec<usize>,
    /// Long ranges that span past multiple subsequent chunks, sorted by `(from, start_side, to)`.
    spanning: Vec<SpanningEntry<D>>,
    /// Monotonically non-decreasing prefix max of `spanning[i].to`.
    spanning_max_end: Vec<usize>,
    len: usize,
}

impl<D> Default for RangeSet<D> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<D> RangeSet<D> {
    /// Creates an empty [`RangeSet`] with zero allocated capacity.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            chunks: Vec::new(),
            chunk_pos: Vec::new(),
            chunk_max_end: Vec::new(),
            spanning: Vec::new(),
            spanning_max_end: Vec::new(),
            len: 0,
        }
    }

    /// Returns whether the set contains zero ranges.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Total number of stored range entries (chunked + spanning).
    #[inline]
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Number of internal `Arc`-shared chunk leaves.
    #[inline]
    #[must_use]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Counts how many chunks in `self` share the exact same `Arc` allocation with `other`.
    ///
    /// Useful for verifying structural sharing across edits and incremental updates.
    #[must_use]
    pub fn shared_chunk_count(&self, other: &Self) -> usize {
        self.chunks
            .iter()
            .filter(|chunk| other.chunks.iter().any(|rhs| Arc::ptr_eq(chunk, rhs)))
            .count()
    }

    /// Visits every entry intersecting `[from, to]` in sorted document order with **`0 B` allocation**
    /// and `O(log N + v)` time complexity.
    ///
    /// Non-empty ranges (`entry_from < entry_to`) match when `entry_from < to && entry_to > from`
    /// (or `entry_from <= from && from <= entry_to` when `from == to`). Point ranges
    /// (`entry_from == entry_to`) match when `from <= entry_from && entry_from <= to`.
    pub fn between(&self, from: usize, to: usize, mut visitor: impl FnMut(usize, usize, &D)) {
        if self.is_empty() || from > to {
            return;
        }
        if self.spanning.is_empty() {
            let start_chunk = self
                .chunk_max_end
                .partition_point(|&max_end| max_end < from);
            for chunk_idx in start_chunk..self.chunks.len() {
                let base = self.chunk_pos[chunk_idx];
                if base > to {
                    break;
                }
                let chunk = &self.chunks[chunk_idx];
                if base + chunk.end_offset < from {
                    continue;
                }
                for entry in &chunk.entries {
                    let entry_from = base + entry.rel_from;
                    if entry_from > to {
                        break;
                    }
                    let entry_to = base + entry.rel_to;
                    if overlaps_query(entry_from, entry_to, from, to) {
                        visitor(entry_from, entry_to, &entry.value);
                    }
                }
            }
            return;
        }
        // Zero-allocation sorted merge across chunked and spanning tiers.
        for (entry_from, entry_to, value) in self.iter_between(from, to) {
            visitor(entry_from, entry_to, value);
        }
    }

    /// Returns a zero-allocation iterator over every entry intersecting `[from, to]`.
    #[must_use]
    pub fn iter_between(&self, from: usize, to: usize) -> RangeSetIter<'_, D> {
        if self.is_empty() || from > to {
            return RangeSetIter {
                set: self,
                chunk_idx: self.chunks.len(),
                entry_idx: 0,
                span_idx: self.spanning.len(),
                from,
                to,
                next_chunk: None,
                next_span: None,
                #[cfg(test)]
                chunks_visited: 0,
            };
        }
        let start_chunk = self
            .chunk_max_end
            .partition_point(|&max_end| max_end < from);
        let start_span = self
            .spanning_max_end
            .partition_point(|&max_end| max_end < from);
        RangeSetIter {
            set: self,
            chunk_idx: start_chunk,
            entry_idx: 0,
            span_idx: start_span,
            from,
            to,
            next_chunk: None,
            next_span: None,
            #[cfg(test)]
            chunks_visited: 0,
        }
    }

    /// Returns a zero-allocation iterator over all entries in document order.
    #[must_use]
    pub fn iter(&self) -> RangeSetIter<'_, D> {
        self.iter_between(0, usize::MAX)
    }

    fn from_parts(
        chunks: Vec<(usize, Arc<Chunk<D>>)>,
        mut spanning: Vec<SpanningEntry<D>>,
    ) -> Self {
        let mut out_chunks = Vec::with_capacity(chunks.len());
        let mut chunk_pos = Vec::with_capacity(chunks.len());
        let mut chunk_max_end = Vec::with_capacity(chunks.len());
        let mut len = 0usize;
        let mut running_max = 0usize;
        for (pos, chunk) in chunks {
            len += chunk.entries.len();
            running_max = running_max.max(pos + chunk.end_offset);
            chunk_pos.push(pos);
            chunk_max_end.push(running_max);
            out_chunks.push(chunk);
        }
        if !spanning.is_sorted_by_key(|s| (s.from, s.start_side, s.to)) {
            spanning.sort_by_key(|s| (s.from, s.start_side, s.to));
        }
        let mut spanning_max_end = Vec::with_capacity(spanning.len());
        let mut span_running_max = 0usize;
        for entry in &spanning {
            span_running_max = span_running_max.max(entry.to);
            spanning_max_end.push(span_running_max);
        }
        len += spanning.len();
        Self {
            chunks: out_chunks,
            chunk_pos,
            chunk_max_end,
            spanning,
            spanning_max_end,
            len,
        }
    }

    fn is_spanning_against_chunks(&self, from: usize, to: usize) -> bool {
        if self.chunk_pos.len() < 3 || to <= from {
            return false;
        }
        let idx = self
            .chunk_pos
            .partition_point(|&pos| pos <= from)
            .saturating_sub(1);
        idx + 2 < self.chunk_pos.len() && to > self.chunk_pos[idx + 2]
    }
}

fn push_chunked<D>(
    entries: Vec<(usize, usize, i32, D)>,
    out_chunks: &mut Vec<(usize, Arc<Chunk<D>>)>,
) {
    let mut iter = entries.into_iter();
    while iter.len() > 0 {
        let batch: Vec<_> = iter.by_ref().take(CHUNK_SIZE).collect();
        let base = batch[0].0;
        out_chunks.push((base, Chunk::from_entries(base, batch)));
    }
}

impl<D: RangeValue> RangeSet<D> {
    /// Maps every range in `self` through `changes` with structural `Arc` sharing.
    ///
    /// Chunks strictly outside any edited range share their existing `Arc<Chunk<D>>` in `O(1)`
    /// (`0 B` entry copy), updating only their outer base offset via a monotonic `O(chunks +
    /// sections)` cursor over `ChangeDesc::sections`.
    #[must_use]
    pub fn map(&self, changes: &ChangeDesc) -> Self {
        if self.is_empty() || changes.is_empty() {
            return self.clone();
        }
        let mut new_spanning = Vec::with_capacity(self.spanning.len());
        for entry in &self.spanning {
            if let Some((new_from, new_to)) = entry.value.map_range(entry.from, entry.to, changes) {
                new_spanning.push(SpanningEntry {
                    from: new_from,
                    to: new_to,
                    start_side: entry.start_side,
                    value: entry.value.clone(),
                });
            }
        }

        let mut out_chunks: Vec<(usize, Arc<Chunk<D>>)> = Vec::with_capacity(self.chunks.len());
        let mut pending: Vec<(usize, usize, i32, D)> = Vec::new();
        let mut needs_sort = false;
        let mut last_key: Option<(usize, i32, usize)> = None;
        let mut cursor = SectionCursor::new(changes.sections());

        let flush_pending =
            |pending: &mut Vec<(usize, usize, i32, D)>,
             needs_sort: &mut bool,
             out_chunks: &mut Vec<(usize, Arc<Chunk<D>>)>| {
                if pending.is_empty() {
                    return;
                }
                if *needs_sort {
                    pending.sort_by_key(|(from, to, side, _)| (*from, *side, *to));
                    *needs_sort = false;
                }
                push_chunked(std::mem::take(pending), out_chunks);
            };

        for (chunk_idx, chunk) in self.chunks.iter().enumerate() {
            let old_start = self.chunk_pos[chunk_idx];
            let old_end = old_start + chunk.end_offset;
            if let Some(new_start) = cursor.map_untouched_chunk(old_start, old_end) {
                flush_pending(&mut pending, &mut needs_sort, &mut out_chunks);
                let monotonic = out_chunks.last().is_none_or(|(prev_pos, prev)| {
                    let last = prev
                        .entries
                        .last()
                        .map_or(*prev_pos, |e| *prev_pos + e.rel_from);
                    last <= new_start
                });
                if monotonic {
                    out_chunks.push((new_start, Arc::clone(chunk)));
                    last_key = chunk
                        .entries
                        .last()
                        .map(|e| (new_start + e.rel_from, e.start_side, new_start + e.rel_to));
                    continue;
                }
            }
            for entry in &chunk.entries {
                let from = old_start + entry.rel_from;
                let to = old_start + entry.rel_to;
                if let Some((new_from, new_to)) = entry.value.map_range(from, to, changes) {
                    let key = (new_from, entry.start_side, new_to);
                    if last_key.is_some_and(|prev| key < prev) {
                        needs_sort = true;
                    }
                    last_key = Some(key);
                    pending.push((new_from, new_to, entry.start_side, entry.value.clone()));
                }
            }
        }
        flush_pending(&mut pending, &mut needs_sort, &mut out_chunks);
        Self::from_parts(out_chunks, new_spanning)
    }

    /// Incrementally filters ranges intersecting `[filter_from, filter_to]` and merges `add`,
    /// preserving `Arc<Chunk<D>>` sharing independently for every untouched chunk.
    #[must_use]
    pub fn update(
        &self,
        filter_from: usize,
        filter_to: usize,
        mut keep: impl FnMut(usize, usize, &D) -> bool,
        add: &[RangeEntry<D>],
    ) -> Self {
        let mut new_spanning = Vec::with_capacity(self.spanning.len());
        for entry in &self.spanning {
            if !overlaps_query(entry.from, entry.to, filter_from, filter_to)
                || keep(entry.from, entry.to, &entry.value)
            {
                new_spanning.push(entry.clone());
            }
        }

        let mut local_add: Vec<(usize, usize, i32, D)> = Vec::with_capacity(add.len());
        let (mut dirty_from, mut dirty_to) = (filter_from, filter_to);
        for item in add {
            if !is_valid_entry(item.from, item.to, &item.value) {
                continue;
            }
            if self.is_spanning_against_chunks(item.from, item.to) {
                new_spanning.push(SpanningEntry {
                    from: item.from,
                    to: item.to,
                    start_side: item.value.start_side(),
                    value: item.value.clone(),
                });
            } else {
                dirty_from = dirty_from.min(item.from);
                dirty_to = dirty_to.max(item.to);
                local_add.push((
                    item.from,
                    item.to,
                    item.value.start_side(),
                    item.value.clone(),
                ));
            }
        }

        let mut out_chunks: Vec<(usize, Arc<Chunk<D>>)> = Vec::with_capacity(self.chunks.len());
        let mut pending: Vec<(usize, usize, i32, D)> = Vec::new();
        let mut added_inserted = false;

        let flush_sorted =
            |pending: &mut Vec<(usize, usize, i32, D)>,
             out_chunks: &mut Vec<(usize, Arc<Chunk<D>>)>| {
                if pending.is_empty() {
                    return;
                }
                pending.sort_by_key(|(from, to, side, _)| (*from, *side, *to));
                push_chunked(std::mem::take(pending), out_chunks);
            };

        for (idx, chunk) in self.chunks.iter().enumerate() {
            let base = self.chunk_pos[idx];
            let end = base + chunk.end_offset;
            if end < dirty_from {
                // Untouched chunk strictly before dirty window: flush any earlier dirty chunk's
                // surviving entries (which all have `from <= base`) and share this Arc directly.
                flush_sorted(&mut pending, &mut out_chunks);
                out_chunks.push((base, Arc::clone(chunk)));
            } else if base > dirty_to {
                if !added_inserted {
                    pending.append(&mut local_add);
                    added_inserted = true;
                }
                flush_sorted(&mut pending, &mut out_chunks);
                out_chunks.push((base, Arc::clone(chunk)));
            } else {
                for entry in &chunk.entries {
                    let from = base + entry.rel_from;
                    let to = base + entry.rel_to;
                    let in_filter = overlaps_query(from, to, filter_from, filter_to);
                    if !in_filter || keep(from, to, &entry.value) {
                        pending.push((from, to, entry.start_side, entry.value.clone()));
                    }
                }
            }
        }
        if !added_inserted {
            pending.append(&mut local_add);
        }
        flush_sorted(&mut pending, &mut out_chunks);
        Self::from_parts(out_chunks, new_spanning)
    }
}

/// Zero-allocation iterator produced by [`RangeSet::iter_between`] and [`RangeSet::iter`].
#[derive(Debug)]
pub struct RangeSetIter<'a, D> {
    set: &'a RangeSet<D>,
    chunk_idx: usize,
    entry_idx: usize,
    span_idx: usize,
    from: usize,
    to: usize,
    next_chunk: Option<(usize, usize, i32, &'a D)>,
    next_span: Option<(usize, usize, i32, &'a D)>,
    #[cfg(test)]
    chunks_visited: usize,
}

impl<'a, D> RangeSetIter<'a, D> {
    fn pull_chunk(&mut self) -> Option<(usize, usize, i32, &'a D)> {
        while self.chunk_idx < self.set.chunks.len() {
            let base = self.set.chunk_pos[self.chunk_idx];
            if base > self.to {
                self.chunk_idx = self.set.chunks.len();
                return None;
            }
            let chunk = &self.set.chunks[self.chunk_idx];
            if base + chunk.end_offset < self.from {
                self.chunk_idx += 1;
                self.entry_idx = 0;
                continue;
            }
            #[cfg(test)]
            if self.entry_idx == 0 {
                self.chunks_visited += 1;
            }
            while self.entry_idx < chunk.entries.len() {
                let entry = &chunk.entries[self.entry_idx];
                self.entry_idx += 1;
                let entry_from = base + entry.rel_from;
                if entry_from > self.to {
                    self.chunk_idx = self.set.chunks.len();
                    return None;
                }
                let entry_to = base + entry.rel_to;
                if overlaps_query(entry_from, entry_to, self.from, self.to) {
                    return Some((entry_from, entry_to, entry.start_side, &entry.value));
                }
            }
            self.chunk_idx += 1;
            self.entry_idx = 0;
        }
        None
    }

    fn pull_span(&mut self) -> Option<(usize, usize, i32, &'a D)> {
        while self.span_idx < self.set.spanning.len() {
            let entry = &self.set.spanning[self.span_idx];
            self.span_idx += 1;
            if entry.from > self.to {
                self.span_idx = self.set.spanning.len();
                return None;
            }
            if overlaps_query(entry.from, entry.to, self.from, self.to) {
                return Some((entry.from, entry.to, entry.start_side, &entry.value));
            }
        }
        None
    }
}

impl<'a, D> Iterator for RangeSetIter<'a, D> {
    type Item = (usize, usize, &'a D);

    fn next(&mut self) -> Option<Self::Item> {
        if self.next_chunk.is_none() && self.chunk_idx < self.set.chunks.len() {
            self.next_chunk = self.pull_chunk();
        }
        if self.next_span.is_none() && self.span_idx < self.set.spanning.len() {
            self.next_span = self.pull_span();
        }
        match (self.next_chunk, self.next_span) {
            (Some(c), Some(s)) => {
                if (c.0, c.2, c.1) <= (s.0, s.2, s.1) {
                    self.next_chunk = None;
                    Some((c.0, c.1, c.3))
                } else {
                    self.next_span = None;
                    Some((s.0, s.1, s.3))
                }
            }
            (Some(c), None) => {
                self.next_chunk = None;
                Some((c.0, c.1, c.3))
            }
            (None, Some(s)) => {
                self.next_span = None;
                Some((s.0, s.1, s.3))
            }
            (None, None) => None,
        }
    }
}

/// Linear-time builder for constructing a chunked [`RangeSet`].
#[derive(Debug, Clone)]
pub struct RangeSetBuilder<D> {
    entries: Vec<(usize, usize, i32, D)>,
    sorted: bool,
}

impl<D> Default for RangeSetBuilder<D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<D> RangeSetBuilder<D> {
    /// Creates an empty builder.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            sorted: true,
        }
    }

    /// Creates a builder with pre-allocated entry capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            sorted: true,
        }
    }
}

impl<D: RangeValue> RangeSetBuilder<D> {
    /// Appends a range covering `from..to`. Ignored if invalid or empty for non-point values.
    pub fn add(&mut self, from: usize, to: usize, value: D) {
        if !is_valid_entry(from, to, &value) {
            return;
        }
        let side = value.start_side();
        if let Some(&(pf, pt, ps, _)) = self.entries.last()
            && (from, side, to) < (pf, ps, pt)
        {
            self.sorted = false;
        }
        self.entries.push((from, to, side, value));
    }

    /// Appends a zero-length point entry at `pos`.
    pub fn add_point(&mut self, pos: usize, value: D) {
        self.add(pos, pos, value);
    }

    /// Finalizes the sorted, chunked, `Arc`-shared [`RangeSet`].
    #[must_use]
    pub fn build(mut self) -> RangeSet<D> {
        if self.entries.is_empty() {
            return RangeSet::empty();
        }
        if !self.sorted {
            self.entries
                .sort_by_key(|(from, to, side, _)| (*from, *side, *to));
        }
        let total = self.entries.len();
        if total <= CHUNK_SIZE {
            let mut chunks = Vec::with_capacity(1);
            push_chunked(self.entries, &mut chunks);
            return RangeSet::from_parts(chunks, Vec::new());
        }
        // Separate ranges that span strictly past the following chunk so long spanning ranges
        // never poison `chunk_max_end` or degrade `between`/`update`/`map` to linear scans.
        let chunk_count = total.div_ceil(CHUNK_SIZE);
        let tentative_pos: Vec<usize> = (0..chunk_count)
            .map(|k| self.entries[k * CHUNK_SIZE].0)
            .collect();
        let mut local = Vec::with_capacity(total);
        let mut spanning = Vec::new();
        for (idx, (from, to, start_side, value)) in self.entries.into_iter().enumerate() {
            let chunk_k = idx / CHUNK_SIZE;
            if chunk_k + 2 < tentative_pos.len() && to > tentative_pos[chunk_k + 2] {
                spanning.push(SpanningEntry {
                    from,
                    to,
                    start_side,
                    value,
                });
            } else {
                local.push((from, to, start_side, value));
            }
        }
        let mut chunks = Vec::with_capacity(local.len().div_ceil(CHUNK_SIZE));
        push_chunked(local, &mut chunks);
        RangeSet::from_parts(chunks, spanning)
    }
}

impl<D: RangeValue + Clone> RangeSet<D> {
    /// Merge line-local tokens in one ordered pass. The caller retokenizes
    /// entire touched lines, so survivors retain their original byte widths.
    pub(crate) fn replace_token_runs(
        &self,
        changes: &ChangeDesc,
        dirty: &[std::ops::Range<usize>],
        add: Self,
    ) -> Self {
        let mut cursor = changes.map_cursor();
        let mut spans = dirty.iter().peekable();
        let mut incoming = add.iter().peekable();
        let mut result = RangeSetBuilder::with_capacity(self.len() + add.len());
        for (from, to, value) in self.iter() {
            let at = cursor.map_pos(from, crate::MapAssoc::After);
            while spans.next_if(|run| run.end <= at).is_some() {}
            if at == changes.new_length() || spans.peek().is_some_and(|run| run.start <= at) {
                continue;
            }
            while let Some((a, b, v)) = incoming.next_if(|(a, _, _)| *a < at) {
                result.add(a, b, v.clone());
            }
            result.add(at, at + (to - from), value.clone());
        }
        for (a, b, v) in incoming {
            result.add(a, b, v.clone());
        }
        result.build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{change::ChangeSpec, decoration::Decoration};
    use fret_render::Color;

    #[test]
    fn doc_spanning_range_does_not_degrade_chunk_visits_or_arc_sharing() {
        const COUNT: usize = CHUNK_SIZE * 40; // 40 chunks of 64 entries
        let mut builder = RangeSetBuilder::with_capacity(COUNT + 1);
        let doc_end = COUNT * 10 + 100;
        // One document-spanning range starting at byte 0.
        builder.add(0, doc_end, Decoration::syntax(Color::WHITE));
        for i in 0..COUNT {
            let start = i * 10 + 2;
            builder.add(start, start + 6, Decoration::wavy_underline(Color::BLACK));
        }
        let set = builder.build();
        assert_eq!(set.len(), COUNT + 1);
        assert_eq!(set.spanning.len(), 1);
        assert_eq!(set.chunk_count(), 40);

        // Query near the end of the document: must visit only ~1-2 chunks, NOT all 40!
        let mut iter = set.iter_between(COUNT * 10 - 50, COUNT * 10 - 10);
        let items: Vec<_> = iter.by_ref().collect();
        assert!(
            iter.chunks_visited <= 2,
            "doc-spanning range poisoned chunk visits: visited {}",
            iter.chunks_visited
        );
        assert!(items.iter().any(|&(f, t, _)| f == 0 && t == doc_end));
        assert!(items.len() >= 4);

        // `between` must match `iter_between` identically in sorted order.
        let mut via_between = Vec::new();
        set.between(COUNT * 10 - 50, COUNT * 10 - 10, |f, t, d| {
            via_between.push((f, t, d.clone()));
        });
        let via_iter: Vec<_> = set
            .iter_between(COUNT * 10 - 50, COUNT * 10 - 10)
            .map(|(f, t, d)| (f, t, d.clone()))
            .collect();
        assert_eq!(via_between, via_iter);

        // Incremental update in the middle must share >= 38 of 40 Arc chunks!
        let mid = (COUNT / 2) * 10;
        let updated = set.update(mid, mid + 30, |_, _, _| false, &[]);
        assert!(
            set.shared_chunk_count(&updated) >= 38,
            "expected untouched chunks shared via Arc despite doc-spanning range, got {}/{}",
            set.shared_chunk_count(&updated),
            set.chunk_count()
        );

        // Mapping an edit in the middle must also share >= 38 of 40 Arc chunks!
        let edit = ChangeDesc::from_edits(doc_end, [ChangeSpec::insert(mid, 4)]).unwrap();
        let mapped = set.map(&edit);
        assert!(
            set.shared_chunk_count(&mapped) >= 38,
            "expected untouched chunks shared via Arc across map, got {}/{}",
            set.shared_chunk_count(&mapped),
            set.chunk_count()
        );
    }

    #[test]
    fn shared_overlap_and_validity_rules_match_across_builder_between_iter_and_update() {
        let mut builder = RangeSetBuilder::new();
        // Empty non-point mark must be ignored by builder AND update.
        builder.add(5, 5, Decoration::syntax(Color::WHITE));
        builder.add(2, 10, Decoration::syntax(Color::WHITE));
        builder.add_point(10, Decoration::inlay(": i32", Color::BLACK, Color::WHITE));
        let set = builder.build();
        assert_eq!(set.len(), 2);

        // Point query at 5 matches spanning mark 2..10 in between, iter_between, AND update!
        let mut between_hits = Vec::new();
        set.between(5, 5, |f, t, _| between_hits.push((f, t)));
        let iter_hits: Vec<_> = set.iter_between(5, 5).map(|(f, t, _)| (f, t)).collect();
        assert_eq!(between_hits, vec![(2, 10)]);
        assert_eq!(iter_hits, between_hits);

        // Update with point filter 5..5 must invoke `keep` on spanning mark 2..10 AND ignore empty mark in `add`.
        let mut seen = Vec::new();
        let updated = set.update(
            5,
            5,
            |f, t, _| {
                seen.push((f, t));
                false
            },
            &[RangeEntry::new(7, 7, Decoration::syntax(Color::BLACK))],
        );
        assert_eq!(seen, vec![(2, 10)]);
        assert_eq!(updated.len(), 1); // Only the point inlay at 10 survives; empty mark ignored.
    }
}
