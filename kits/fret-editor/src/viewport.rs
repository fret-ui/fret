//! Zero-steady-state-allocation viewport projection for both flat text (Plan 85) and
//! large `Rope`-backed documents (Plan 89, 100k–1M+ lines).
//!
//! Includes:
//! - [`LineIndex`] & [`ViewportProjection`]: bridges [`RangeSet<Decoration>`] layers directly into
//!   `fret-core`'s sparse [`fret_core::TextDecorationOverlay`] (supporting both flat strings and
//!   `O(log N)` [`Rope`] queries).
//! - [`LineExtentIndex`]: two-level chunked Fenwick prefix-sum index (Plan 79 `ExtentIndex`
//!   discipline) with `O(1)` uniform fast-path, `O(log M)` point updates, `O(log M)` prefix
//!   offsets, and `O(log M)` Fenwick binary-lifting offset-to-line lookup independent of `N`.
//! - [`VirtualLineViewport`]: reusable sliding-window buffer keyed by document identity & Rope
//!   root, clamping effective `scroll_y`, validating UTF-8 char boundaries on projected marks and
//!   inlays, supporting edit-aware height override shifting + reading-anchor compensation, and
//!   guaranteeing **`0 B` steady-state heap allocations** during continuous scrolling and jumps.

use std::{collections::VecDeque, ops::Range};

use fret_core::{NodeId, UiTree};

use crate::{ChangeDesc, Decoration, LineEnding, RangeSet, Rope, SelectionSet, ink};

/// Compact newline offset index for `O(log L)` byte-to-line lookup with reusable storage.
///
/// Strictly recognizes LF (`\n`), CRLF (`\r\n`), and standalone CR (`\r`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineIndex {
    line_starts: Vec<usize>,
    len: usize,
}

impl LineIndex {
    /// Builds an index from `text`.
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        let mut index = Self::default();
        index.rebuild(text);
        index
    }

    /// Rebuilds the index from `text` in place, preserving vector capacity.
    pub fn rebuild(&mut self, text: &str) {
        self.line_starts.clear();
        self.line_starts.push(0);
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    self.line_starts.push(i + 1);
                    i += 1;
                }
                b'\r' => {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        self.line_starts.push(i + 2);
                        i += 2;
                    } else {
                        self.line_starts.push(i + 1);
                        i += 1;
                    }
                }
                _ => i += 1,
            }
        }
        self.len = text.len();
    }

    /// Total document length in bytes recorded by the last [`Self::rebuild`].
    #[inline]
    #[must_use]
    pub const fn doc_len(&self) -> usize {
        self.len
    }

    /// Number of logical lines (`>= 1` after [`Self::rebuild`], `0` before first sync).
    #[inline]
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Zero-based line index containing `byte` in `O(log L)` with `0 B` allocation.
    #[inline]
    #[must_use]
    pub fn line_of_byte(&self, byte: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let pos = self.line_starts.partition_point(|&start| start <= byte);
        pos.saturating_sub(1)
    }

    /// Half-open UTF-8 byte range covering logical `lines`.
    ///
    /// Returns `0..0` when `lines` is empty or starts at/beyond [`Self::line_count`].
    #[must_use]
    pub fn visible_byte_range(&self, lines: Range<usize>) -> Range<usize> {
        if self.line_starts.is_empty() || lines.is_empty() || lines.start >= self.line_starts.len()
        {
            return 0..0;
        }
        let start = self.line_starts[lines.start];
        let end = self.line_starts.get(lines.end).copied().unwrap_or(self.len);
        start..end
    }

    /// Half-open UTF-8 byte range of the single logical line containing `byte`.
    #[inline]
    #[must_use]
    pub fn line_byte_range_of(&self, byte: usize) -> Range<usize> {
        let line = self.line_of_byte(byte);
        self.visible_byte_range(line..line + 1)
    }
}

/// Shared point-in-window predicate used by both byte-range and line-window projection paths.
#[inline]
fn point_in_window(pos: usize, window: &Range<usize>, include_eof_end: bool) -> bool {
    if pos < window.start {
        return false;
    }
    pos < window.end || (include_eof_end && pos == window.end)
}

enum LineRangeSource<'a> {
    None,
    Index(&'a LineIndex),
    Rope(&'a Rope),
}

impl LineRangeSource<'_> {
    fn line_range_of(&self, byte: usize) -> Option<Range<usize>> {
        match self {
            Self::None => None,
            Self::Index(index) if index.line_count() > 0 => Some(index.line_byte_range_of(byte)),
            Self::Index(_) => None,
            Self::Rope(rope) => {
                let line = rope.byte_to_line(byte);
                rope.line_range(line)
            }
        }
    }
}

fn project_sets_impl(
    tree: &mut UiTree,
    node: NodeId,
    sets: &[&RangeSet<Decoration>],
    visible_bytes: Range<usize>,
    include_eof_end: bool,
    line_source: LineRangeSource<'_>,
) -> bool {
    tree.update_text_decorations(node, |overlay| {
        overlay.clear();
        if visible_bytes.start > visible_bytes.end
            || (visible_bytes.start == visible_bytes.end && !include_eof_end)
        {
            return;
        }
        for &set in sets {
            set.between(visible_bytes.start, visible_bytes.end, |from, to, dec| {
                if !point_in_window(from, &visible_bytes, include_eof_end) && from == to {
                    return;
                }
                if let Some(label) = &dec.label {
                    overlay.push_inlay(
                        fret_core::text::InlayDecoration::new(from, label.clone()).with(|d| {
                            if let Some(color) = dec.paint.foreground {
                                d.ink = ink(color);
                            }
                            if let Some(color) = dec.paint.background {
                                d.fill = ink(color);
                            }
                        }),
                    );
                } else if from == to {
                    overlay.push_line(fret_core::text::LineDecoration::new(from).with(|line| {
                        line.background = dec.paint.background.map(ink);
                        line.gutter_accent = dec.paint.foreground.map(ink);
                        if let Some(r) = line_source.line_range_of(from) {
                            line.byte_offset = r.start;
                            line.byte_end = Some(r.end);
                        }
                    }));
                } else {
                    let r = from.max(visible_bytes.start)..to.min(visible_bytes.end);
                    if !r.is_empty() {
                        overlay.push_mark(fret_core::text::MarkDecoration::new(r).with(|m| {
                            m.foreground = dec.paint.foreground.map(ink);
                            m.background = dec.paint.background.map(ink);
                            m.underline = dec.paint.underline.map(crate::layers::underline);
                        }));
                    }
                }
            });
        }
    })
}

/// Reusable viewport projector bridging one or more [`RangeSet<Decoration>`] layers into
/// [`UiTree::update_text_decorations`] with `0 B` steady-state allocations.
#[derive(Debug, Default)]
pub struct ViewportProjection {
    line_index: LineIndex,
}

impl ViewportProjection {
    /// Creates an empty projector with zero initial allocations.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrows the internal [`LineIndex`] populated by [`Self::sync_text`].
    #[must_use]
    pub fn line_index(&self) -> &LineIndex {
        &self.line_index
    }

    /// Rebuilds the internal newline index for `text`, retaining capacity (`0 B` when warmed).
    pub fn sync_text(&mut self, text: &str) {
        self.line_index.rebuild(text);
    }

    /// Projects all visible decorations in half-open `visible_bytes` from `decorations` onto `node`.
    pub fn project_into_tree(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        decorations: &RangeSet<Decoration>,
        visible_bytes: Range<usize>,
    ) -> bool {
        self.project_sets_into_tree(tree, node, &[decorations], visible_bytes)
    }

    /// Composes multiple independent [`RangeSet<Decoration>`] layers for half-open `visible_bytes`
    /// into `node`'s paint overlay in one zero-allocation pass.
    pub fn project_sets_into_tree(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        sets: &[&RangeSet<Decoration>],
        visible_bytes: Range<usize>,
    ) -> bool {
        let synced = self.line_index.line_count() > 0;
        let include_eof_end = synced
            && visible_bytes.start <= visible_bytes.end
            && visible_bytes.end == self.line_index.doc_len();
        project_sets_impl(
            tree,
            node,
            sets,
            visible_bytes,
            include_eof_end,
            if synced {
                LineRangeSource::Index(&self.line_index)
            } else {
                LineRangeSource::None
            },
        )
    }

    /// Projects `sets` over logical `visible_lines` using the internal [`LineIndex`] synced to
    /// `text` (`0 B` steady-state allocation across scrolls).
    pub fn project_visible_lines(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        sets: &[&RangeSet<Decoration>],
        visible_lines: Range<usize>,
    ) -> bool {
        let total_lines = self.line_index.line_count();
        if total_lines == 0 || visible_lines.is_empty() || visible_lines.start >= total_lines {
            return tree.update_text_decorations(node, |overlay| {
                overlay.clear();
            });
        }
        let is_last_line_visible = visible_lines.end >= total_lines;
        let visible_bytes = self.line_index.visible_byte_range(visible_lines);
        project_sets_impl(
            tree,
            node,
            sets,
            visible_bytes,
            is_last_line_visible,
            LineRangeSource::Index(&self.line_index),
        )
    }

    /// Projects `sets` over logical `visible_lines` directly from a [`Rope`] in `O(log N + v)`
    /// without building or maintaining a flat [`LineIndex`], incurring `0 B` steady-state
    /// allocations.
    pub fn project_rope_lines(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        rope: &Rope,
        sets: &[&RangeSet<Decoration>],
        visible_lines: Range<usize>,
    ) -> bool {
        let total_lines = rope.line_count();
        if visible_lines.is_empty() || visible_lines.start >= total_lines {
            return tree.update_text_decorations(node, |overlay| {
                overlay.clear();
            });
        }
        let clamped_end = visible_lines.end.min(total_lines);
        let is_last_line_visible = clamped_end >= total_lines;
        let start_byte = rope.line_start_byte(visible_lines.start).unwrap_or(0);
        let end_byte = if clamped_end < total_lines {
            rope.line_start_byte(clamped_end)
                .unwrap_or_else(|| rope.len_bytes())
        } else {
            rope.len_bytes()
        };
        project_sets_impl(
            tree,
            node,
            sets,
            start_byte..end_byte,
            is_last_line_visible,
            LineRangeSource::Rope(rope),
        )
    }
}

/// Configuration for [`VirtualLineViewport`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ViewportConfig {
    /// Default logical height in pixels for unmeasured lines (`> 0.0`, defaults to `20.0`).
    pub default_line_height: f32,
    /// Number of extra lines projected above and below the visible viewport bounds (defaults to `4`).
    pub overscan_lines: usize,
}

impl Default for ViewportConfig {
    fn default() -> Self {
        Self {
            default_line_height: 20.0,
            overscan_lines: 4,
        }
    }
}

impl ViewportConfig {
    /// Configures viewport parameters via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    #[inline]
    fn sanitized_line_height(self) -> f32 {
        if self.default_line_height.is_finite() && self.default_line_height > 0.0 {
            self.default_line_height
        } else {
            20.0
        }
    }
}

const EXTENT_BLOCK_CAP: usize = 64;
const EXTENT_SPLIT_AT: usize = EXTENT_BLOCK_CAP / 2;

#[derive(Debug, Clone, Copy, PartialEq)]
struct MeasuredLineHeight {
    line: usize,
    height: f32,
    delta: f64,
}

#[derive(Debug, Clone)]
struct ExtentBlock {
    entries: Vec<MeasuredLineHeight>,
    min_line: usize,
    max_line: usize,
    sum_delta: f64,
}

impl ExtentBlock {
    fn from_entries(entries: Vec<MeasuredLineHeight>) -> Self {
        let min_line = entries.first().map_or(0, |e| e.line);
        let max_line = entries.last().map_or(0, |e| e.line);
        let sum_delta = entries.iter().map(|e| e.delta).sum();
        Self {
            entries,
            min_line,
            max_line,
            sum_delta,
        }
    }

    fn refresh(&mut self) {
        self.min_line = self.entries.first().map_or(0, |e| e.line);
        self.max_line = self.entries.last().map_or(0, |e| e.line);
        self.sum_delta = self.entries.iter().map(|e| e.delta).sum();
    }
}

/// Two-level chunked sparse Fenwick prefix-sum index (Plan 79 `ExtentIndex` discipline):
/// - `O(1)` uniform-height fast-path when no line overrides are installed.
/// - `O(log M)` point updates (Fenwick point add — no `O(M)` suffix rebuild).
/// - `O(log M)` [`Self::line_offset`] and `O(log M)` [`Self::line_at_offset`] independent of
///   document line count `N`, with `0 B` allocation on queries.
#[derive(Debug, Clone)]
pub struct LineExtentIndex {
    default_line_height: f32,
    blocks: Vec<ExtentBlock>,
    // Retain the last empty block when a transient multi-row preview moves between lines.
    spare_entries: Vec<MeasuredLineHeight>,
    /// 1-indexed Fenwick tree over `blocks[i].sum_delta`.
    fenwick: Vec<f64>,
    len: usize,
}

impl Default for LineExtentIndex {
    fn default() -> Self {
        Self::new(20.0)
    }
}

impl LineExtentIndex {
    /// Creates an index with uniform `default_line_height` (sanitized to `> 0.0`).
    #[must_use]
    pub fn new(default_line_height: f32) -> Self {
        let h = if default_line_height.is_finite() && default_line_height > 0.0 {
            default_line_height
        } else {
            20.0
        };
        Self {
            default_line_height: h,
            blocks: Vec::new(),
            spare_entries: Vec::new(),
            fenwick: Vec::new(),
            len: 0,
        }
    }

    /// Returns the baseline height for lines without a measured override.
    #[inline]
    #[must_use]
    pub const fn default_line_height(&self) -> f32 {
        self.default_line_height
    }

    /// Number of stored non-default measured line height overrides.
    #[inline]
    #[must_use]
    pub const fn override_count(&self) -> usize {
        self.len
    }

    /// Updates the default line height and refreshes block deltas & Fenwick tree in place.
    pub fn set_default_line_height(&mut self, height: f32) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        self.default_line_height = height;
        let base = f64::from(self.default_line_height);
        for block in &mut self.blocks {
            for entry in &mut block.entries {
                entry.delta = f64::from(entry.height) - base;
            }
            block.refresh();
        }
        self.rebuild_fenwick();
    }

    /// Records or updates a measured height for `line`, returning the height change `(new - old)`.
    pub fn set_line_height(&mut self, line: usize, height: f32) -> f64 {
        if !height.is_finite() || height <= 0.0 {
            return 0.0;
        }
        let old_height = self.line_height(line);
        if (height - self.default_line_height).abs() <= f32::EPSILON {
            self.clear_line_height(line);
            return f64::from(self.default_line_height) - f64::from(old_height);
        }
        let new_delta = f64::from(height) - f64::from(self.default_line_height);
        if self.blocks.is_empty() {
            let mut entries = std::mem::take(&mut self.spare_entries);
            entries.reserve(EXTENT_BLOCK_CAP);
            entries.push(MeasuredLineHeight {
                line,
                height,
                delta: new_delta,
            });
            self.blocks.push(ExtentBlock::from_entries(entries));
            self.len = 1;
            self.rebuild_fenwick();
            return f64::from(height) - f64::from(old_height);
        }

        let mut block_idx = self.blocks.partition_point(|b| b.max_line < line);
        if block_idx == self.blocks.len() {
            block_idx -= 1;
        }
        match self.blocks[block_idx]
            .entries
            .binary_search_by_key(&line, |e| e.line)
        {
            Ok(pos) => {
                let block = &mut self.blocks[block_idx];
                let old_sum = block.sum_delta;
                block.entries[pos].height = height;
                block.entries[pos].delta = new_delta;
                block.sum_delta = block.entries.iter().map(|e| e.delta).sum();
                let diff = block.sum_delta - old_sum;
                self.fenwick_add(block_idx, diff);
            }
            Err(pos) => {
                let entry = MeasuredLineHeight {
                    line,
                    height,
                    delta: new_delta,
                };
                if self.blocks[block_idx].entries.len() < EXTENT_BLOCK_CAP {
                    let block = &mut self.blocks[block_idx];
                    let old_sum = block.sum_delta;
                    block.entries.insert(pos, entry);
                    block.refresh();
                    let diff = block.sum_delta - old_sum;
                    self.fenwick_add(block_idx, diff);
                } else {
                    let mut entries = std::mem::take(&mut self.blocks[block_idx].entries);
                    entries.insert(pos, entry);
                    let right_entries = entries.split_off(EXTENT_SPLIT_AT);
                    self.blocks[block_idx] = ExtentBlock::from_entries(entries);
                    self.blocks
                        .insert(block_idx + 1, ExtentBlock::from_entries(right_entries));
                    self.rebuild_fenwick();
                }
                self.len += 1;
            }
        }
        f64::from(height) - f64::from(old_height)
    }

    /// Removes any measured height override for `line`.
    pub fn clear_line_height(&mut self, line: usize) {
        let block_idx = self.blocks.partition_point(|b| b.max_line < line);
        let Some(block) = self.blocks.get_mut(block_idx) else {
            return;
        };
        if line < block.min_line {
            return;
        }
        let Ok(pos) = block.entries.binary_search_by_key(&line, |e| e.line) else {
            return;
        };
        let old_sum = block.sum_delta;
        block.entries.remove(pos);
        self.len = self.len.saturating_sub(1);
        if block.entries.is_empty() {
            self.spare_entries = self.blocks.remove(block_idx).entries;
            self.rebuild_fenwick();
        } else {
            block.refresh();
            let diff = block.sum_delta - old_sum;
            self.fenwick_add(block_idx, diff);
        }
    }

    /// Clears all measured overrides while retaining allocated block/Fenwick vector capacities.
    pub fn clear_overrides(&mut self) {
        self.blocks.clear();
        self.fenwick.clear();
        self.len = 0;
    }

    /// Adjusts stored overrides after replacing `deleted_lines` starting at `start_line` with
    /// `inserted_lines`, removing overrides on edited lines, shifting downstream line indices, and
    /// returning the vertical scroll compensation delta for lines strictly above `anchor_line`.
    pub fn apply_line_delta(
        &mut self,
        start_line: usize,
        deleted_lines: usize,
        inserted_lines: usize,
        anchor_line: usize,
    ) -> f64 {
        let old_anchor_y = self.line_offset(anchor_line);
        let edit_end = start_line.saturating_add(deleted_lines);
        let line_shift = inserted_lines as isize - deleted_lines as isize;

        self.remap_rows(|line| {
            if line < start_line {
                Some(line)
            } else if line >= edit_end {
                Some(line.saturating_add_signed(line_shift))
            } else {
                None
            }
        });
        let new_anchor_line = if anchor_line < start_line {
            anchor_line
        } else if anchor_line >= edit_end {
            (anchor_line as isize + line_shift).max(0) as usize
        } else {
            start_line
        };
        let new_anchor_y = self.line_offset(new_anchor_line);
        new_anchor_y - old_anchor_y
    }

    fn remap_rows(&mut self, mut map: impl FnMut(usize) -> Option<usize>) {
        if !self.blocks.is_empty() {
            let mut surviving = Vec::with_capacity(self.len);
            for block in self.blocks.drain(..) {
                for mut entry in block.entries {
                    if let Some(line) = map(entry.line) {
                        entry.line = line;
                        surviving.push(entry);
                    }
                }
            }
            self.len = surviving.len();
            let mut iter = surviving.into_iter();
            while iter.len() > 0 {
                let chunk: Vec<_> = iter.by_ref().take(EXTENT_BLOCK_CAP).collect();
                self.blocks.push(ExtentBlock::from_entries(chunk));
            }
            self.rebuild_fenwick();
        }
    }

    /// Returns the logical pixel height of `line` in `O(1)` (uniform) or `O(log M)` (measured).
    #[inline]
    #[must_use]
    pub fn line_height(&self, line: usize) -> f32 {
        if self.blocks.is_empty() {
            return self.default_line_height;
        }
        let block_idx = self.blocks.partition_point(|b| b.max_line < line);
        let Some(block) = self.blocks.get(block_idx) else {
            return self.default_line_height;
        };
        if line < block.min_line {
            return self.default_line_height;
        }
        block
            .entries
            .binary_search_by_key(&line, |e| e.line)
            .map_or(self.default_line_height, |idx| block.entries[idx].height)
    }

    /// Returns the cumulative vertical pixel offset of the top of `line` in `O(1)` (uniform) or
    /// `O(log M)` (Fenwick prefix sum) with `0 B` allocation.
    #[inline]
    #[must_use]
    pub fn line_offset(&self, line: usize) -> f64 {
        let base = line as f64 * f64::from(self.default_line_height);
        if self.blocks.is_empty() {
            return base;
        }
        let block_idx = self.blocks.partition_point(|b| b.max_line < line);
        let mut delta = self.fenwick_prefix(block_idx);
        if let Some(block) = self.blocks.get(block_idx)
            && line > block.min_line
        {
            for entry in &block.entries {
                if entry.line >= line {
                    break;
                }
                delta += entry.delta;
            }
        }
        (base + delta).max(0.0)
    }

    /// Returns the total scrollable content height across `line_count` lines.
    #[inline]
    #[must_use]
    pub fn total_height(&self, line_count: usize) -> f64 {
        self.line_offset(line_count)
    }

    /// Maps a vertical scroll offset `y` to the logical line covering `y` in `O(1)` (uniform) or
    /// `O(log M)` (independent of `line_count` `N`) via direct Fenwick binary search, with `0 B`
    /// allocation.
    #[must_use]
    pub fn line_at_offset(&self, y: f64, line_count: usize) -> usize {
        if line_count == 0 || !y.is_finite() || y <= 0.0 {
            return 0;
        }
        let default_h = f64::from(self.default_line_height);
        if self.blocks.is_empty() {
            let approx = (y / default_h).floor();
            if approx >= line_count as f64 {
                return line_count - 1;
            }
            return approx.max(0.0) as usize;
        }

        // Binary search blocks by top offset of each block's first entry: `O(log B * log B)` ->
        // even faster: Fenwick binary lifting finds the last block whose `max_line` top offset <= y
        // in strictly `O(log B)` without calling `fenwick_prefix` inside a loop!
        let num_blocks = self.blocks.len();
        let mut idx = 0usize; // 1-based Fenwick cursor (number of complete blocks strictly before candidate)
        let mut acc_delta = 0.0_f64;
        let mut bit = num_blocks.next_power_of_two();
        while bit > 0 {
            let next = idx + bit;
            if next <= num_blocks {
                let candidate_delta = acc_delta + self.fenwick[next];
                let block = &self.blocks[next - 1];
                // Offset right AFTER the last entry in `block` (`block.max_line + 1`).
                let end_after_block =
                    ((block.max_line + 1) as f64 * default_h + candidate_delta).max(0.0);
                if end_after_block <= y {
                    idx = next;
                    acc_delta = candidate_delta;
                }
            }
            bit >>= 1;
        }

        // Now all overrides in blocks `0..idx` end at or before `y`, and their cumulative delta is
        // `acc_delta`. Any line after `prev_end_line` up to `blocks[idx].min_line` has uniform height.
        let mut prev_end_line = if idx > 0 {
            self.blocks[idx - 1].max_line + 1
        } else {
            0
        };
        let mut prev_end_y = (prev_end_line as f64 * default_h + acc_delta).max(0.0);

        if let Some(block) = self.blocks.get(idx) {
            let mut running_delta = acc_delta;
            for entry in &block.entries {
                let entry_top = (entry.line as f64 * default_h + running_delta).max(0.0);
                if y < entry_top {
                    // `y` falls in the uniform gap `[prev_end_line, entry.line)`.
                    let gap_lines = ((y - prev_end_y).max(0.0) / default_h).floor() as usize;
                    return (prev_end_line + gap_lines)
                        .min(entry.line.saturating_sub(1))
                        .min(line_count - 1);
                }
                let entry_bottom = entry_top + f64::from(entry.height);
                if y < entry_bottom {
                    return entry.line.min(line_count - 1);
                }
                running_delta += entry.delta;
                prev_end_line = entry.line + 1;
                prev_end_y = entry_bottom;
            }
        }

        // `y` lies in the uniform tail at or after `prev_end_line`.
        let tail_lines = ((y - prev_end_y).max(0.0) / default_h).floor() as usize;
        (prev_end_line.saturating_add(tail_lines)).min(line_count - 1)
    }

    fn rebuild_fenwick(&mut self) {
        let n = self.blocks.len();
        self.fenwick.clear();
        self.fenwick.resize(n + 1, 0.0);
        for (i, block) in self.blocks.iter().enumerate() {
            let mut k = i + 1;
            while k <= n {
                self.fenwick[k] += block.sum_delta;
                k += k.isolate_lowest_one();
            }
        }
    }

    fn fenwick_add(&mut self, block_idx: usize, diff: f64) {
        let n = self.blocks.len();
        let mut k = block_idx + 1;
        while k <= n {
            self.fenwick[k] += diff;
            k += k.isolate_lowest_one();
        }
    }

    /// Sum of `blocks[0..count].sum_delta` in `O(log B)`.
    #[inline]
    fn fenwick_prefix(&self, count: usize) -> f64 {
        let mut k = count.min(self.blocks.len());
        let mut sum = 0.0;
        while k > 0 {
            sum += self.fenwick[k];
            k &= k - 1;
        }
        sum
    }
}

/// One retained visible-line slot owned by [`VirtualLineViewport`].
///
/// Its internal `String` text buffer is cleared and refilled in place across scroll frames so
/// steady-state scrolling allocates `0 B`.
#[derive(Clone, PartialEq)]
pub struct VisibleLineSlot {
    line_index: usize,
    byte_range: Range<usize>,
    content_range: Range<usize>,
    line_ending: LineEnding,
    y_offset: f64,
    height: f32,
    text: String,
}

impl std::fmt::Debug for VisibleLineSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VisibleLineSlot")
            .field("line_index", &self.line_index)
            .field("byte_range", &self.byte_range)
            .finish_non_exhaustive()
    }
}
impl VisibleLineSlot {
    fn with_text_capacity(cap: usize) -> Self {
        Self {
            line_index: 0,
            byte_range: 0..0,
            content_range: 0..0,
            line_ending: LineEnding::None,
            y_offset: 0.0,
            height: 0.0,
            text: String::with_capacity(cap),
        }
    }

    /// Zero-based logical line index in the [`Rope`].
    #[inline]
    #[must_use]
    pub const fn line_index(&self) -> usize {
        self.line_index
    }

    /// Full document byte range including the line terminator.
    #[inline]
    #[must_use]
    pub fn byte_range(&self) -> Range<usize> {
        self.byte_range.clone()
    }

    /// Document byte range excluding the line terminator.
    #[inline]
    #[must_use]
    pub fn content_range(&self) -> Range<usize> {
        self.content_range.clone()
    }

    /// Line terminator style at the end of this line.
    #[inline]
    #[must_use]
    pub const fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Top vertical pixel coordinate of this line in document space.
    #[inline]
    #[must_use]
    pub const fn y_offset(&self) -> f64 {
        self.y_offset
    }

    /// Logical pixel height of this line.
    #[inline]
    #[must_use]
    pub const fn height(&self) -> f32 {
        self.height
    }

    /// Borrowed line text (excluding line terminator) stored in the recycled slot buffer.
    #[inline]
    #[must_use]
    /// Slots exposed by `EditorView::viewport` contain only structural data. Use
    /// `DisplayMap::paragraphs` for the text of a shaped slice.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// One mark decoration clipped to a single visible line inside [`VirtualLineViewport`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct ProjectedMark {
    /// Zero-based logical line index.
    pub line_index: usize,
    /// Line-local UTF-8 byte range guaranteed on valid UTF-8 char boundaries of [`VisibleLineSlot::text`].
    pub local_range: Range<usize>,
    /// Document-absolute UTF-8 byte range clipped to this line.
    pub doc_range: Range<usize>,
    /// Mark visual specification.
    pub spec: Decoration,
}

/// One full-width line decoration intersecting the visible window.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct ProjectedLineDecoration {
    /// Zero-based logical line index.
    pub line_index: usize,
    /// Document-absolute anchor byte offset.
    pub doc_byte: usize,
    /// Line decoration visual specification.
    pub spec: Decoration,
}

/// One inline widget/inlay decoration anchored inside a visible line.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct ProjectedInlay {
    /// Zero-based logical line index.
    pub line_index: usize,
    /// Line-local UTF-8 byte offset guaranteed on a valid UTF-8 char boundary of [`VisibleLineSlot::text`].
    pub local_byte: usize,
    /// Document-absolute byte offset.
    pub doc_byte: usize,
    /// Widget/inlay visual specification (`Arc<str>` label clones in `0 B`).
    pub spec: Decoration,
}

/// One visible cursor caret projected onto a visible line.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ProjectedCaret {
    /// Zero-based logical line index.
    pub line_index: usize,
    /// Line-local UTF-8 byte offset guaranteed on a valid UTF-8 char boundary of [`VisibleLineSlot::text`].
    pub local_byte: usize,
    /// Document-absolute byte offset of `head`.
    pub doc_byte: usize,
    /// Index inside [`SelectionSet::ranges`].
    pub cursor_index: usize,
    /// Whether this caret is the primary cursor.
    pub is_primary: bool,
    /// Preserved sticky horizontal `goal_x` if set.
    pub goal_x: Option<f32>,
}

/// One selection highlight span clipped to a single visible line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProjectedSelectionSpan {
    /// Zero-based logical line index.
    pub line_index: usize,
    /// Line-local UTF-8 byte range guaranteed on valid UTF-8 char boundaries of [`VisibleLineSlot::text`].
    pub local_range: Range<usize>,
    /// Document-absolute byte range clipped to this line.
    pub doc_range: Range<usize>,
    /// Index inside [`SelectionSet::ranges`].
    pub cursor_index: usize,
    /// Whether this span belongs to the primary selection.
    pub is_primary: bool,
}

/// Virtualized, sliding-window viewport projector over a [`Rope`], [`RangeSet<Decoration>`]
/// layers, and multi-cursor [`SelectionSet`].
///
/// Designed for 100k–1M+ line documents:
/// - `O(log N)` line lookup via [`Rope`] and `O(log M)` variable-height lookup via [`LineExtentIndex`].
/// - Keyed by document identity + ABA-proof `Arc`-retained [`Rope`] root so switching documents
///   never serves stale slots or stale height overrides.
/// - Retains and slides [`VisibleLineSlot`]s in place so scrolling by any delta (1 line, page,
///   reverse scroll, shrink-to-0 & restore, or 100k-line thumb jump) incurs **`0 B` steady-state
///   heap allocations** once warmed.
#[derive(Clone)]
pub struct VirtualLineViewport {
    // EditorView projects marks directly against pinned paragraphs. Avoid
    // duplicating line strings, especially on multi-megabyte logical lines.
    structural_only: bool,
    config: ViewportConfig,
    folds: crate::FoldTree,
    extents: LineExtentIndex,
    slots: VecDeque<VisibleLineSlot>,
    spare_slots: Vec<VisibleLineSlot>,
    visible_lines: Range<usize>,
    window_lines: Range<usize>,
    window_bytes: Range<usize>,
    total_lines: usize,
    total_height: f64,
    effective_scroll_y: f64,
    last_doc_id: Option<u64>,
    slots_dirty: bool,
    last_rope: Option<Rope>,
    last_rope_revision: Option<u64>,
    marks: Vec<ProjectedMark>,
    line_decorations: Vec<ProjectedLineDecoration>,
    inlays: Vec<ProjectedInlay>,
    carets: Vec<ProjectedCaret>,
    selection_spans: Vec<ProjectedSelectionSpan>,
}

impl std::fmt::Debug for VirtualLineViewport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualLineViewport")
            .field("visible_lines", &self.visible_lines)
            .field("window_bytes", &self.window_bytes)
            .finish_non_exhaustive()
    }
}
struct FoldEdit<'a> {
    old: crate::FoldTree,
    view: &'a mut VirtualLineViewport,
}
impl std::ops::Deref for FoldEdit<'_> {
    type Target = crate::FoldTree;
    fn deref(&self) -> &Self::Target {
        &self.view.folds
    }
}
impl std::ops::DerefMut for FoldEdit<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.view.folds
    }
}
impl Drop for FoldEdit<'_> {
    fn drop(&mut self) {
        self.view.finish_fold_edit(&self.old);
    }
}

impl Default for VirtualLineViewport {
    fn default() -> Self {
        Self::new(ViewportConfig::default())
    }
}

/// Vertical viewport in document-space logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportWindow {
    scroll_y: f64,
    height: f64,
}
impl ViewportWindow {
    /// Pairs the scroll origin with the visible height.
    pub const fn new(scroll_y: f64, height: f64) -> Self {
        Self { scroll_y, height }
    }
}

impl VirtualLineViewport {
    /// Creates an empty virtual viewport with `config`.
    #[must_use]
    pub fn new(config: ViewportConfig) -> Self {
        let line_height = config.sanitized_line_height();
        Self {
            config: ViewportConfig {
                default_line_height: line_height,
                ..config
            },
            structural_only: false,
            folds: crate::FoldTree::default(),
            extents: LineExtentIndex::new(line_height),
            slots: VecDeque::new(),
            spare_slots: Vec::new(),
            visible_lines: 0..0,
            window_lines: 0..0,
            window_bytes: 0..0,
            total_lines: 0,
            total_height: 0.0,
            effective_scroll_y: 0.0,
            last_doc_id: None,
            slots_dirty: true,
            last_rope: None,
            last_rope_revision: None,
            marks: Vec::new(),
            line_decorations: Vec::new(),
            inlays: Vec::new(),
            carets: Vec::new(),
            selection_spans: Vec::new(),
        }
    }

    /// Pre-warms reusable slot and overlay buffer capacities (including full `max_window_lines`
    /// capacity on `spare_slots` even when active slots already exist) so scrolling, shrinking to
    /// zero height, restoring, and jumping operate with `0 B` heap allocations.
    pub fn prewarm(
        &mut self,
        max_window_lines: usize,
        line_byte_capacity: usize,
        overlay_capacity: usize,
    ) {
        if self.slots.capacity() < max_window_lines {
            self.slots
                .reserve(max_window_lines.saturating_sub(self.slots.len()));
        }
        // Always reserve full `max_window_lines` capacity on `spare_slots` so shrinking to 0
        // height after active projection never reallocates `spare_slots`.
        if self.spare_slots.capacity() < max_window_lines {
            self.spare_slots
                .reserve(max_window_lines.saturating_sub(self.spare_slots.len()));
        }
        let target_spare = max_window_lines.saturating_sub(self.slots.len());
        while self.spare_slots.len() < target_spare {
            self.spare_slots
                .push(VisibleLineSlot::with_text_capacity(line_byte_capacity));
        }
        for slot in &mut self.slots {
            if slot.text.capacity() < line_byte_capacity {
                slot.text
                    .reserve(line_byte_capacity.saturating_sub(slot.text.len()));
            }
        }
        for slot in &mut self.spare_slots {
            if slot.text.capacity() < line_byte_capacity {
                slot.text
                    .reserve(line_byte_capacity.saturating_sub(slot.text.len()));
            }
        }
        if self.marks.capacity() < overlay_capacity {
            self.marks.reserve(overlay_capacity - self.marks.len());
        }
        if self.line_decorations.capacity() < overlay_capacity {
            self.line_decorations
                .reserve(overlay_capacity - self.line_decorations.len());
        }
        if self.inlays.capacity() < overlay_capacity {
            self.inlays.reserve(overlay_capacity - self.inlays.len());
        }
        if self.carets.capacity() < overlay_capacity {
            self.carets.reserve(overlay_capacity - self.carets.len());
        }
        if self.selection_spans.capacity() < overlay_capacity {
            self.selection_spans
                .reserve(overlay_capacity - self.selection_spans.len());
        }
    }

    // Edits can arrive before the first projection. Bind the key at mount so
    // that projecting this same document preserves freshly collapsed folds.
    pub(crate) fn attach_editor(&mut self, doc_id: u64) {
        self.last_doc_id = Some(doc_id);
        self.structural_only = true;
    }

    /// Fold index for this view. Extents and window ranges use visible rows.
    /// Slot indices, byte ranges and projected overlays retain document coordinates.
    pub fn folds(&self) -> &crate::FoldTree {
        &self.folds
    }

    /// Remaps surviving measurements and returns the scroll delta that keeps
    /// the same document line (or its new header) and intra-line pixel offset.
    pub fn update_folds_anchored(&mut self, edit: impl FnOnce(&mut crate::FoldTree)) -> f64 {
        let old = self.folds.clone();
        edit(&mut self.folds);
        self.finish_fold_edit(&old)
    }

    fn finish_fold_edit(&mut self, old: &crate::FoldTree) -> f64 {
        if old.ranges().eq(self.folds.ranges()) {
            return 0.;
        }
        self.slots_dirty = true;
        let row = self.visible_lines.start;
        let before = self.extents.line_offset(row);
        let anchor = self.folds.doc_line_to_visible(old.visible_line_to_doc(row));
        self.extents.remap_rows(|i| {
            let doc = old.visible_line_to_doc(i);
            (!self.folds.is_line_hidden(doc)).then(|| self.folds.doc_line_to_visible(doc))
        });
        self.extents.line_offset(anchor) - before
    }

    /// Edits folds without scroll compensation. No-op edits preserve measurements.
    pub fn folds_mut(&mut self) -> impl std::ops::DerefMut<Target = crate::FoldTree> + '_ {
        FoldEdit {
            old: self.folds.clone(),
            view: self,
        }
    }

    /// Changes the number of extra rows projected above and below the visible window.
    pub fn set_overscan_lines(&mut self, overscan: usize) {
        if self.config.overscan_lines != overscan {
            self.config.overscan_lines = overscan;
            self.slots_dirty = true;
        }
    }

    pub(crate) fn set_default_line_height(&mut self, height: f32) {
        self.config.default_line_height = height;
        self.extents_mut().set_default_line_height(height);
    }

    /// Borrows the viewport configuration.
    #[inline]
    #[must_use]
    pub const fn config(&self) -> ViewportConfig {
        self.config
    }

    /// Borrows the variable-height [`LineExtentIndex`].
    #[inline]
    #[must_use]
    pub fn extents(&self) -> &LineExtentIndex {
        &self.extents
    }

    /// Mutably borrows the [`LineExtentIndex`] for recording measured wrapped line heights.
    ///
    /// Invalidates cached line y-offsets so the next [`Self::project`] refreshes geometry.
    #[inline]
    pub fn extents_mut(&mut self) -> &mut LineExtentIndex {
        self.slots_dirty = true;
        &mut self.extents
    }

    /// Records a measured height for `line` and returns the scroll compensation delta (`new - old`
    /// when `line` sits strictly above [`Self::visible_lines`], else `0.0`) so callers can adjust
    /// `scroll_y` to keep the visible reading anchor rock-steady at `0.0 px` drift.
    pub fn set_line_height_anchored(&mut self, line: usize, height: f32) -> f64 {
        let delta = self.extents.set_line_height(line, height);
        self.slots_dirty = true;
        if line < self.visible_lines.start {
            delta
        } else {
            0.0
        }
    }

    /// Synchronizes variable line-height overrides across a document edit described by `changes`
    /// (transitioning `old_rope -> new_rope`), invalidating affected line heights, shifting
    /// downstream line overrides, and returning the vertical scroll compensation delta needed to
    /// hold the current top visible line steady.
    pub fn apply_change_desc(
        &mut self,
        old_rope: &Rope,
        new_rope: &Rope,
        changes: &ChangeDesc,
        new_revision: u64,
    ) -> f64 {
        if changes.is_empty() {
            self.last_rope = Some(new_rope.clone());
            self.last_rope_revision = Some(new_revision);
            return 0.0;
        }
        let mut runs = changes
            .line_runs(old_rope, new_rope, true)
            .unwrap_or_else(|| vec![(0..old_rope.line_count(), 0..new_rope.line_count())]);
        let old = self.folds.clone();
        self.folds.apply_change_desc(old_rope, new_rope, changes);
        let old_count = old.visible_line_count(old_rope.line_count());
        let new_count = self.folds.visible_line_count(new_rope.line_count());
        // Include any newly revealed (or newly hidden) prefix of each unchanged
        // gap in the preceding edit. The remaining visible suffix shifts intact.
        let (mut old_next, mut new_next) = (old_count, new_count);
        let mut delta = 0isize;
        for (o, n) in runs.iter_mut().rev() {
            *o = old.visible_line_count(o.start)..old.visible_line_count(o.end);
            *n = self.folds.visible_line_count(n.start)..self.folds.visible_line_count(n.end);
            let common = (old_next - o.end).min(new_next - n.end);
            o.end = old_next - common;
            n.end = new_next - common;
            delta += n.len() as isize - o.len() as isize;
            (old_next, new_next) = (o.start, n.start);
        }
        debug_assert_eq!(delta, new_count as isize - old_count as isize);
        let anchor = self.visible_lines.start;
        let before = self.extents.line_offset(anchor);
        let mut shift = 0;
        let mut edits = runs.iter().peekable();
        self.extents.remap_rows(|line| {
            while let Some((o, n)) = edits.peek() {
                if line < o.start {
                    break;
                }
                if line < o.end {
                    return None;
                }
                shift = n.end as isize - o.end as isize;
                edits.next();
            }
            Some(line.saturating_add_signed(shift))
        });
        let mapped = runs
            .iter()
            .rev()
            .find(|(o, _)| o.start <= anchor)
            .map_or(anchor, |(o, n)| {
                if anchor < o.end {
                    n.start
                } else {
                    n.end + (anchor - o.end)
                }
            });
        self.slots_dirty = true;
        self.last_rope = Some(new_rope.clone());
        self.last_rope_revision = Some(new_revision);
        self.extents.line_offset(mapped) - before
    }

    /// Forces the next [`Self::project`] to refresh all visible line slots from the [`Rope`].
    #[inline]
    pub fn invalidate(&mut self) {
        self.slots_dirty = true;
        self.last_rope = None;
    }

    /// Strictly visible row range after folding `[first_visible..last_visible]` (excluding overscan).
    #[inline]
    #[must_use]
    pub fn visible_lines(&self) -> Range<usize> {
        self.visible_lines.clone()
    }

    /// Full projected row range after folding including overscan (`slots().len() == window_lines().len()`).
    #[inline]
    #[must_use]
    pub fn window_lines(&self) -> Range<usize> {
        self.window_lines.clone()
    }

    /// Document byte range spanned by [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn window_bytes(&self) -> Range<usize> {
        self.window_bytes.clone()
    }

    /// Total row count after folding observed at the last [`Self::project`].
    #[inline]
    #[must_use]
    pub const fn total_lines(&self) -> usize {
        self.total_lines
    }

    /// Total scrollable logical height in pixels observed at the last [`Self::project`].
    #[inline]
    #[must_use]
    pub const fn total_height(&self) -> f64 {
        self.total_height
    }

    /// Effective clamped vertical scroll offset in `0.0..=max(total_height - viewport_height, 0.0)`
    /// actually used during the last [`Self::project`].
    #[inline]
    #[must_use]
    pub const fn effective_scroll_y(&self) -> f64 {
        self.effective_scroll_y
    }

    /// Iterates over the projected [`VisibleLineSlot`]s in ascending line order (`0 B`).
    #[inline]
    pub fn slots(&self) -> std::collections::vec_deque::Iter<'_, VisibleLineSlot> {
        self.slots.iter()
    }

    /// Looks up a projected slot by document line in logarithmic time in the number of folds.
    #[inline]
    #[must_use]
    pub fn slot_for_line(&self, line_index: usize) -> Option<&VisibleLineSlot> {
        let row = self.folds.doc_line_to_visible(line_index);
        self.slots
            .get(row.checked_sub(self.window_lines.start)?)
            .filter(|s| s.line_index == line_index)
    }

    /// Projected mark decorations clipped strictly to [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn marks(&self) -> &[ProjectedMark] {
        &self.marks
    }

    /// Projected line decorations inside [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn line_decorations(&self) -> &[ProjectedLineDecoration] {
        &self.line_decorations
    }

    /// Projected inline inlay/widget decorations inside [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn inlays(&self) -> &[ProjectedInlay] {
        &self.inlays
    }

    /// Projected multi-cursor carets inside [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn carets(&self) -> &[ProjectedCaret] {
        &self.carets
    }

    /// Projected multi-cursor selection spans clipped strictly to [`Self::window_lines`].
    #[inline]
    #[must_use]
    pub fn selection_spans(&self) -> &[ProjectedSelectionSpan] {
        &self.selection_spans
    }

    /// Computes `[first_visible..last_visible]` + overscan for `(scroll_y, viewport_height)`,
    /// slides and reuses visible line slots from `rope`, and projects visible decorations and
    /// multi-cursor carets/selections with `0 B` steady-state heap allocations.
    pub fn project(
        &mut self,
        rope: &Rope,
        rope_revision: u64,
        scroll_y: f64,
        viewport_height: f64,
        decorations: &[RangeSet<Decoration>],
        selection: &SelectionSet,
    ) {
        self.project_internal(
            None,
            rope,
            rope_revision,
            ViewportWindow::new(scroll_y, viewport_height),
            decorations,
            selection,
        );
    }

    /// Like [`Self::project`], additionally keying cached slots and height overrides by a globally
    /// unique `doc_id`.
    pub fn project_with_doc_id(
        &mut self,
        doc_id: u64,
        rope: &Rope,
        rope_revision: u64,
        window: ViewportWindow,
        decorations: &[RangeSet<Decoration>],
        selection: &SelectionSet,
    ) {
        self.project_internal(
            Some(doc_id),
            rope,
            rope_revision,
            window,
            decorations,
            selection,
        );
    }

    fn project_internal(
        &mut self,
        doc_id: Option<u64>,
        rope: &Rope,
        rope_revision: u64,
        window: ViewportWindow,
        decorations: &[RangeSet<Decoration>],
        selection: &SelectionSet,
    ) {
        let ViewportWindow {
            scroll_y,
            height: viewport_height,
        } = window;
        // Detect cross-document switches cleanly (preventing stale slot reuse AND stale line
        // height overrides when switching between documents that share `revision == 1`).
        let switched_doc_id = match (self.last_doc_id, doc_id) {
            (Some(prev), Some(curr)) => prev != curr,
            (Some(_), None) | (None, Some(_)) if self.last_rope.is_some() => true,
            _ => false,
        };
        let same_rope_root = self
            .last_rope
            .as_ref()
            .is_some_and(|prev| prev.ptr_eq(rope));
        let switched_unkeyed_doc = doc_id.is_none()
            && self.last_rope.is_some()
            && !same_rope_root
            && self
                .last_rope_revision
                .is_some_and(|prev_rev| rope_revision <= prev_rev);

        if switched_doc_id || switched_unkeyed_doc {
            self.folds.unfold_all();
            self.extents.clear_overrides();
        }

        let same_content = !self.slots_dirty
            && !switched_doc_id
            && same_rope_root
            && self.last_rope_revision == Some(rope_revision);

        let total_lines = self.folds.visible_line_count(rope.line_count());
        self.total_lines = total_lines;
        self.total_height = self.extents.total_height(total_lines);

        let raw_scroll = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let clamped_height = if viewport_height.is_finite() {
            viewport_height.max(0.0)
        } else {
            0.0
        };
        let max_scroll = (self.total_height - clamped_height).max(0.0);
        let effective_scroll = raw_scroll.min(max_scroll);
        self.effective_scroll_y = effective_scroll;

        if total_lines == 0 || clamped_height <= 0.0 {
            self.recycle_all_slots();
            self.visible_lines = 0..0;
            self.window_lines = 0..0;
            self.window_bytes = 0..0;
            self.marks.clear();
            self.line_decorations.clear();
            self.inlays.clear();
            self.carets.clear();
            self.selection_spans.clear();
            self.last_doc_id = doc_id;
            if !same_rope_root {
                self.last_rope = Some(rope.clone());
            }
            self.last_rope_revision = Some(rope_revision);
            return;
        }

        let first_visible = self.extents.line_at_offset(effective_scroll, total_lines);
        let bottom_y = effective_scroll + clamped_height;
        let bottom_hit = self.extents.line_at_offset(bottom_y, total_lines);
        let last_visible = if self.extents.line_offset(bottom_hit) < bottom_y {
            bottom_hit + 1
        } else {
            bottom_hit
        }
        .max(first_visible + 1)
        .min(total_lines);
        self.visible_lines = first_visible..last_visible;

        let win_start = first_visible.saturating_sub(self.config.overscan_lines);
        let win_end = last_visible
            .saturating_add(self.config.overscan_lines)
            .min(total_lines);
        let new_window = win_start..win_end;

        self.sync_slots(rope, new_window.clone(), same_content);
        self.slots_dirty = false;
        self.window_lines = new_window;
        self.last_doc_id = doc_id;
        if !same_rope_root {
            self.last_rope = Some(rope.clone());
        }
        self.last_rope_revision = Some(rope_revision);

        let window_bytes = match (self.slots.front(), self.slots.back()) {
            (Some(first), Some(last)) => first.byte_range.start..last.byte_range.end,
            _ => 0..0,
        };
        self.window_bytes = window_bytes.clone();

        self.marks.clear();
        self.line_decorations.clear();
        self.inlays.clear();
        self.carets.clear();
        self.selection_spans.clear();
        if self.structural_only {
            return;
        }
        // Query disjoint byte runs so even dense syntax layers skip hidden lines.
        let mut first = 0;
        while first < self.slots.len() {
            let mut last = first;
            while last + 1 < self.slots.len()
                && self.slots[last + 1].line_index == self.slots[last].line_index + 1
            {
                last += 1;
            }
            let bytes = self.slots[first].byte_range.start..self.slots[last].byte_range.end;
            let eof = self.slots[last].line_index + 1 == rope.line_count();
            self.project_decorations(decorations, &bytes, eof);
            self.project_selections(selection, &bytes, eof);
            first = last + 1;
        }
    }

    fn recycle_all_slots(&mut self) {
        while let Some(slot) = self.slots.pop_back() {
            self.spare_slots.push(slot);
        }
    }

    fn pop_spare_or_alloc(&mut self) -> VisibleLineSlot {
        self.spare_slots
            .pop()
            .unwrap_or_else(|| VisibleLineSlot::with_text_capacity(128))
    }

    fn populate_slot(
        structural_only: bool,
        folds: &crate::FoldTree,
        extents: &LineExtentIndex,
        rope: &Rope,
        slot: &mut VisibleLineSlot,
        line: usize,
    ) {
        let row = line;
        let line = folds.visible_line_to_doc(row);
        let byte_range = rope.line_range(line).unwrap_or(0..0);
        let ending = rope.line_ending(line).unwrap_or(LineEnding::None);
        let content_end = byte_range.end.saturating_sub(ending.len_bytes());
        slot.line_index = line;
        slot.byte_range = byte_range.clone();
        slot.content_range = byte_range.start..content_end;
        slot.line_ending = ending;
        slot.y_offset = extents.line_offset(row);
        slot.height = extents.line_height(row);
        if !structural_only {
            let _ = rope.write_line_to(line, false, &mut slot.text);
        }
    }

    /// Slides or refills `self.slots` to cover `new_window` while recycling existing buffers
    /// in place (`0 B` allocation for any scroll delta or jump once warmed).
    fn sync_slots(&mut self, rope: &Rope, new_window: Range<usize>, same_content: bool) {
        let old_window = self.window_lines.clone();
        let new_len = new_window.len();

        if same_content && old_window == new_window && self.slots.len() == new_len {
            return;
        }

        let overlaps = same_content
            && !old_window.is_empty()
            && !new_window.is_empty()
            && self.slots.len() == old_window.len()
            && new_window.start < old_window.end
            && old_window.start < new_window.end;

        if overlaps {
            let mut cur_start = old_window.start;
            let mut cur_end = old_window.end;

            while cur_start < new_window.start && cur_end < new_window.end {
                if let Some(mut slot) = self.slots.pop_front() {
                    Self::populate_slot(
                        self.structural_only,
                        &self.folds,
                        &self.extents,
                        rope,
                        &mut slot,
                        cur_end,
                    );
                    self.slots.push_back(slot);
                }
                cur_start += 1;
                cur_end += 1;
            }
            while cur_end > new_window.end && cur_start > new_window.start {
                cur_start -= 1;
                cur_end -= 1;
                if let Some(mut slot) = self.slots.pop_back() {
                    Self::populate_slot(
                        self.structural_only,
                        &self.folds,
                        &self.extents,
                        rope,
                        &mut slot,
                        cur_start,
                    );
                    self.slots.push_front(slot);
                }
            }
            while cur_start < new_window.start {
                if let Some(slot) = self.slots.pop_front() {
                    self.spare_slots.push(slot);
                }
                cur_start += 1;
            }
            while cur_end > new_window.end {
                if let Some(slot) = self.slots.pop_back() {
                    self.spare_slots.push(slot);
                }
                cur_end -= 1;
            }
            while cur_start > new_window.start {
                cur_start -= 1;
                let mut slot = self.pop_spare_or_alloc();
                Self::populate_slot(
                    self.structural_only,
                    &self.folds,
                    &self.extents,
                    rope,
                    &mut slot,
                    cur_start,
                );
                self.slots.push_front(slot);
            }
            while cur_end < new_window.end {
                let mut slot = self.pop_spare_or_alloc();
                Self::populate_slot(
                    self.structural_only,
                    &self.folds,
                    &self.extents,
                    rope,
                    &mut slot,
                    cur_end,
                );
                self.slots.push_back(slot);
                cur_end += 1;
            }
            return;
        }

        // Disjoint jump or document edit/switch: mutate existing slots IN PLACE.
        while self.slots.len() > new_len {
            if let Some(slot) = self.slots.pop_back() {
                self.spare_slots.push(slot);
            }
        }
        while self.slots.len() < new_len {
            let slot = self.pop_spare_or_alloc();
            self.slots.push_back(slot);
        }
        for (slot, line) in self.slots.iter_mut().zip(new_window) {
            Self::populate_slot(
                self.structural_only,
                &self.folds,
                &self.extents,
                rope,
                slot,
                line,
            );
        }
    }

    /// Finds the index into `self.slots` containing `doc_byte` in `O(log V)` (`0 B`).
    fn slot_index_for_byte(&self, doc_byte: usize, include_eof_end: bool) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let len = self.slots.len();
        let mut lo = 0usize;
        let mut hi = len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let slot = &self.slots[mid];
            if doc_byte < slot.byte_range.start {
                hi = mid;
            } else if doc_byte > slot.byte_range.end
                || (doc_byte == slot.byte_range.end && (mid + 1 < len || !include_eof_end))
            {
                lo = mid + 1;
            } else {
                return Some(mid);
            }
        }
        None
    }

    fn project_decorations(
        &mut self,
        decorations: &[RangeSet<Decoration>],
        window_bytes: &Range<usize>,
        include_eof_end: bool,
    ) {
        if self.slots.is_empty()
            || window_bytes.start > window_bytes.end
            || (window_bytes.start == window_bytes.end && !include_eof_end)
        {
            return;
        }

        for set in decorations {
            set.between(
                window_bytes.start,
                window_bytes.end,
                |from, to, spec| match () {
                    _ if from != to => {
                        let clamped_from = from.max(window_bytes.start);
                        let clamped_to = to.min(window_bytes.end);
                        if clamped_from >= clamped_to {
                            return;
                        }
                        let Some(mut slot_idx) = self.slot_index_for_byte(clamped_from, false)
                        else {
                            return;
                        };
                        while slot_idx < self.slots.len() {
                            let slot = &self.slots[slot_idx];
                            if slot.byte_range.start >= clamped_to {
                                break;
                            }
                            let seg_from = clamped_from.max(slot.content_range.start);
                            let seg_to = clamped_to.min(slot.content_range.end);
                            if seg_from < seg_to {
                                let raw_start = seg_from - slot.content_range.start;
                                let raw_end =
                                    (seg_to - slot.content_range.start).min(slot.text.len());
                                let local_start = slot.text.floor_char_boundary(raw_start);
                                let local_end = slot.text.ceil_char_boundary(raw_end);
                                if local_start < local_end {
                                    self.marks.push(ProjectedMark {
                                        line_index: slot.line_index,
                                        local_range: local_start..local_end,
                                        doc_range: (slot.content_range.start + local_start)
                                            ..(slot.content_range.start + local_end),
                                        spec: spec.clone(),
                                    });
                                }
                            }
                            slot_idx += 1;
                        }
                    }
                    _ if spec.label.is_none() => {
                        if point_in_window(from, window_bytes, include_eof_end)
                            && let Some(slot_idx) = self.slot_index_for_byte(from, include_eof_end)
                        {
                            let slot = &self.slots[slot_idx];
                            self.line_decorations.push(ProjectedLineDecoration {
                                line_index: slot.line_index,
                                doc_byte: from,
                                spec: spec.clone(),
                            });
                        }
                    }
                    _ => {
                        if point_in_window(from, window_bytes, include_eof_end)
                            && let Some(slot_idx) = self.slot_index_for_byte(from, include_eof_end)
                        {
                            let slot = &self.slots[slot_idx];
                            let clamped =
                                from.clamp(slot.content_range.start, slot.content_range.end);
                            let raw_local =
                                (clamped - slot.content_range.start).min(slot.text.len());
                            let local_byte = slot.text.floor_char_boundary(raw_local);
                            self.inlays.push(ProjectedInlay {
                                line_index: slot.line_index,
                                local_byte,
                                doc_byte: slot.content_range.start + local_byte,
                                spec: spec.clone(),
                            });
                        }
                    }
                },
            );
        }
    }

    fn project_selections(
        &mut self,
        selection: &SelectionSet,
        window_bytes: &Range<usize>,
        include_eof_end: bool,
    ) {
        if self.slots.is_empty() {
            return;
        }

        let ranges = selection.ranges();
        let primary_idx = selection.primary_index();
        let start_cursor = ranges.partition_point(|r| r.to() < window_bytes.start);

        for (cursor_index, &range) in ranges.iter().enumerate().skip(start_cursor) {
            if range.from() > window_bytes.end {
                break;
            }
            let is_primary = cursor_index == primary_idx;

            if point_in_window(range.head, window_bytes, include_eof_end)
                && let Some(slot_idx) = self.slot_index_for_byte(range.head, include_eof_end)
            {
                let slot = &self.slots[slot_idx];
                let clamped = range
                    .head
                    .clamp(slot.content_range.start, slot.content_range.end);
                let raw_local = (clamped - slot.content_range.start).min(slot.text.len());
                let local_byte = slot.text.floor_char_boundary(raw_local);
                self.carets.push(ProjectedCaret {
                    line_index: slot.line_index,
                    local_byte,
                    doc_byte: slot.content_range.start + local_byte,
                    cursor_index,
                    is_primary,
                    goal_x: range.goal_x,
                });
            }

            if !range.is_collapsed() {
                let sel_from = range.from().max(window_bytes.start);
                let sel_to = range.to().min(window_bytes.end);
                if sel_from < sel_to
                    && let Some(mut slot_idx) = self.slot_index_for_byte(sel_from, false)
                {
                    while slot_idx < self.slots.len() {
                        let slot = &self.slots[slot_idx];
                        if slot.byte_range.start >= sel_to {
                            break;
                        }
                        let seg_from = sel_from.max(slot.content_range.start);
                        let seg_to = sel_to.min(slot.content_range.end);
                        if seg_from < seg_to
                            || (sel_from <= slot.content_range.end
                                && sel_to > slot.content_range.end)
                        {
                            let raw_start =
                                (seg_from - slot.content_range.start).min(slot.text.len());
                            let raw_end = (seg_to.max(seg_from) - slot.content_range.start)
                                .min(slot.text.len());
                            let local_start = slot.text.floor_char_boundary(raw_start);
                            let local_end = slot.text.ceil_char_boundary(raw_end);
                            self.selection_spans.push(ProjectedSelectionSpan {
                                line_index: slot.line_index,
                                local_range: local_start..local_end,
                                doc_range: (slot.content_range.start + local_start)
                                    ..(slot.content_range.start + local_end),
                                cursor_index,
                                is_primary,
                            });
                        }
                        slot_idx += 1;
                    }
                }
            }
        }
    }
}
