//! Zero-steady-state-allocation viewport projection from [`RangeSet<Decoration>`]
//! into `fret-core`'s sparse [`fret_core::TextDecorationOverlay`] seam.

use std::ops::Range;

use fret_core::{NodeId, UiTree};

use crate::{decoration::Decoration, range_set::RangeSet};

/// Compact newline offset index for `O(log L)` byte-to-line lookup with reusable storage.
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
        for (idx, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                self.line_starts.push(idx + 1);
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
///
/// Point decorations (`Line`, `Widget`) fall strictly inside half-open `[start, end)`, with an
/// explicit EOF exception (`pos == end`) enabled ONLY when the last logical line of the document
/// is visible (including an empty trailing line at EOF where `start == end`).
#[inline]
fn point_in_window(pos: usize, window: &Range<usize>, include_eof_end: bool) -> bool {
    if pos < window.start {
        return false;
    }
    pos < window.end || (include_eof_end && pos == window.end)
}

fn project_sets_impl(
    tree: &mut UiTree,
    node: NodeId,
    sets: &[&RangeSet<Decoration>],
    visible_bytes: Range<usize>,
    include_eof_end: bool,
    line_index: Option<&LineIndex>,
) -> bool {
    tree.update_text_decorations(node, |overlay| {
        overlay.clear();
        if visible_bytes.start > visible_bytes.end
            || (visible_bytes.start == visible_bytes.end && !include_eof_end)
        {
            return;
        }
        for &set in sets {
            set.between(
                visible_bytes.start,
                visible_bytes.end,
                |from, to, dec| match dec {
                    Decoration::Mark(spec) => {
                        let clamped_from = from.max(visible_bytes.start);
                        let clamped_to = to.min(visible_bytes.end);
                        if clamped_from < clamped_to {
                            overlay.push_mark(spec.to_core_mark(clamped_from, clamped_to));
                        }
                    }
                    Decoration::Line(spec) => {
                        if point_in_window(from, &visible_bytes, include_eof_end) {
                            let core_line = match line_index {
                                Some(index) if index.line_count() > 0 => {
                                    spec.to_core_line_range(index.line_byte_range_of(from))
                                }
                                _ => spec.to_core_line(from),
                            };
                            overlay.push_line(core_line);
                        }
                    }
                    Decoration::Widget(spec) => {
                        if point_in_window(from, &visible_bytes, include_eof_end) {
                            overlay.push_inlay(spec.to_core_inlay(from));
                        }
                    }
                },
            );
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
    ///
    /// Line decorations carry source byte offsets (resolved across soft wraps by `fret-core`).
    /// Preserves `UiTree`'s overlay vector capacities and emits only [`fret_core::DirtyFlags::PAINT`]
    /// when decorations change (never reshapes text or runs layout).
    pub fn project_into_tree(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        decorations: &RangeSet<Decoration>,
        visible_bytes: Range<usize>,
    ) -> bool {
        self.project_sets_into_tree(tree, node, &[decorations], visible_bytes)
    }

    /// Composes multiple independent [`RangeSet<Decoration>`] layers (e.g. syntax, diagnostics,
    /// inlay hints) for half-open `visible_bytes` into `node`'s paint overlay in one zero-allocation
    /// pass.
    ///
    /// Point decorations (`Line`, `Widget`) are filtered strictly by half-open `[start, end)`,
    /// allowing an EOF anchor at `end` only when [`Self::sync_text`] has been synced and
    /// `visible_bytes.end == line_index.doc_len()`.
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
            synced.then_some(&self.line_index),
        )
    }

    /// Projects `sets` over logical `visible_lines` using the internal [`LineIndex`] synced to
    /// `text` (call [`Self::sync_text`] when the document changes, then reuse this method with
    /// `0 B` steady-state allocation across scrolls).
    ///
    /// Clears the overlay and returns early when `visible_lines` is empty or starts at/beyond the
    /// document's logical line count. Point decorations (`Line`, `Widget`) are filtered strictly by
    /// half-open `[start, end)`, including an EOF anchor at `end` only when the last logical line
    /// of the document is visible.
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
            Some(&self.line_index),
        )
    }
}
