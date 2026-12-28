//! Nested line intervals with prefix counts for both coordinate systems.
use crate::{ChangeDesc, MapAssoc, Rope};

/// Zero-based inclusive fold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FoldRange {
    /// Visible header.
    pub start_line: usize,
    /// Last hidden line.
    pub end_line: usize,
}

impl FoldRange {
    /// Creates an inclusive interval with a visible header.
    pub const fn new(start_line: usize, end_line: usize) -> Self {
        Self {
            start_line,
            end_line,
        }
    }
}

#[derive(Debug, Clone)]
struct Fold {
    range: FoldRange,
    header: usize,
}

/// Fold index with logarithmic queries and linear ordered remapping.
#[derive(Debug, Clone, Default)]
pub struct FoldTree {
    folds: Vec<Fold>,
    all: Vec<FoldRange>,
}

impl FoldTree {
    /// Whether all lines are visible.
    pub fn is_empty(&self) -> bool {
        self.folds.is_empty()
    }

    /// Lists normalized ranges in document order.
    pub fn ranges(&self) -> impl ExactSizeIterator<Item = FoldRange> + '_ {
        self.folds.iter().map(|f| f.range)
    }

    /// Outermost collapsed intervals.
    pub fn collapsed_ranges(&self) -> impl ExactSizeIterator<Item = FoldRange> + '_ {
        self.ranges()
    }
    /// All collapsed intervals in preorder, including hidden children.
    pub fn all_collapsed_ranges_including_nested(
        &self,
    ) -> impl ExactSizeIterator<Item = FoldRange> + '_ {
        self.all.iter().copied()
    }
    fn project(&mut self) {
        self.folds.clear();
        let mut hidden = 0;
        for &range in &self.all {
            if self
                .folds
                .last()
                .is_some_and(|f| f.range.end_line >= range.start_line)
            {
                continue;
            }
            self.folds.push(Fold {
                range,
                header: range.start_line - hidden,
            });
            hidden += range.end_line - range.start_line;
        }
    }
    fn normalize(&mut self) {
        self.all
            .sort_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
        self.all.dedup();
        let mut ends = Vec::new();
        self.all.retain(|r| {
            while ends.last().is_some_and(|&e| e < r.start_line) {
                ends.pop();
            }
            if r.start_line >= r.end_line || ends.last().is_some_and(|&e| e < r.end_line) {
                return false;
            }
            ends.push(r.end_line);
            true
        });
        self.project();
    }
    /// Replaces all folds. In preorder, earlier intervals win crossing conflicts.
    pub fn fold_all(&mut self, ranges: impl IntoIterator<Item = FoldRange>) {
        self.all.clear();
        self.all.extend(ranges);
        self.normalize();
    }
    /// Inserts a disjoint or contained interval or a new parent. Rejects crossings and duplicates.
    pub fn collapse(&mut self, r: FoldRange) -> bool {
        if r.start_line >= r.end_line
            || self.all.iter().any(|f| {
                *f == r
                    || f.start_line < r.start_line
                        && r.start_line <= f.end_line
                        && f.end_line < r.end_line
                    || r.start_line < f.start_line
                        && f.start_line <= r.end_line
                        && r.end_line < f.end_line
            })
        {
            return false;
        }
        let i = self.all.partition_point(|f| {
            f.start_line < r.start_line || f.start_line == r.start_line && f.end_line > r.end_line
        });
        self.all.insert(i, r);
        self.project();
        true
    }
    /// Opens only the specified interval.
    pub fn unfold(&mut self, r: FoldRange) -> bool {
        let Some(i) = self.all.iter().position(|f| *f == r) else {
            return false;
        };
        self.all.remove(i);
        self.project();
        true
    }
    /// Toggles an exact interval without losing nested children.
    pub fn toggle_fold(&mut self, r: FoldRange) {
        if !self.unfold(r) {
            self.collapse(r);
        }
    }
    /// Opens every interval.
    pub fn unfold_all(&mut self) {
        self.folds.clear();
        self.all.clear();
    }
    /// Reveals a byte by opening only its hidden ancestor chain.
    pub fn unfold_containing(&mut self, rope: &Rope, byte: usize) -> bool {
        byte <= rope.len_bytes()
            && self.reveal_lines(rope.byte_to_line(byte), rope.byte_to_line(byte))
    }
    pub(crate) fn reveal_lines(&mut self, start: usize, end: usize) -> bool {
        let n = self.all.len();
        self.all
            .retain(|f| f.start_line >= end || f.end_line < start);
        if self.all.len() == n {
            return false;
        }
        self.project();
        true
    }

    fn preceding(&self, line: usize) -> Option<&Fold> {
        let i = self.folds.partition_point(|f| f.range.start_line < line);
        self.folds[..i].last()
    }

    /// Projects hidden lines onto their header.
    pub fn doc_line_to_visible(&self, line: usize) -> usize {
        self.preceding(line)
            .map_or(line, |f| f.header + line.saturating_sub(f.range.end_line))
    }

    /// Inverse for visible lines.
    pub fn visible_line_to_doc(&self, line: usize) -> usize {
        let i = self.folds.partition_point(|f| f.header < line);
        self.folds[..i]
            .last()
            .map_or(line, |f| f.range.end_line.saturating_add(line - f.header))
    }

    /// Counts visible rows with folds clipped to EOF.
    pub fn visible_line_count(&self, lines: usize) -> usize {
        if lines == 0 {
            0
        } else {
            self.doc_line_to_visible(lines - 1) + 1
        }
    }

    /// Tests membership in a hidden body.
    pub fn is_line_hidden(&self, line: usize) -> bool {
        self.preceding(line)
            .is_some_and(|f| line <= f.range.end_line)
    }

    /// Maps ordered byte anchors through edits, removing collapsed intervals.
    pub fn apply_change_desc(&mut self, old: &Rope, new: &Rope, changes: &ChangeDesc) {
        self.apply_edits(old, new, changes, false);
    }
    pub(crate) fn apply_edits(
        &mut self,
        old: &Rope,
        new: &Rope,
        changes: &ChangeDesc,
        reveal: bool,
    ) {
        if changes.is_empty() || self.all.is_empty() {
            return;
        }
        if reveal {
            self.reveal_changes(old, changes);
        }
        remap_folds(&mut self.all, old, new, changes, |r| r);
        self.normalize();
    }

    // Both edits and headers are ordered. The first edit ending after a
    // header is the only candidate needed to decide intersection.
    fn reveal_changes(&mut self, old: &Rope, changes: &ChangeDesc) {
        let mut lines = changes
            .iter_changed_ranges()
            .map(|r| {
                (
                    old.byte_to_line(r.old_from),
                    old.byte_to_line(r.old_to.saturating_sub(1).max(r.old_from)),
                )
            })
            .peekable();
        self.all.retain(|f| {
            while lines.peek().is_some_and(|&(_, end)| end <= f.start_line) {
                lines.next();
            }
            lines.peek().is_none_or(|&(start, _)| start > f.end_line)
        });
    }
}

// Both endpoints identify logical lines. Anchor the last line before its
// content so a replacement (even at EOF) cannot erase the line itself.
pub(crate) fn remap_folds<T>(
    folds: &mut Vec<T>,
    old: &Rope,
    new: &Rope,
    changes: &ChangeDesc,
    range: impl Fn(&mut T) -> &mut FoldRange,
) {
    let mut headers = changes.map_cursor();
    let mut ends = Vec::with_capacity(folds.len());
    for (i, item) in folds.iter_mut().enumerate() {
        let r = range(item);
        let Some(start) = old.line_start_byte(r.start_line) else {
            r.end_line = 0;
            continue;
        };
        r.start_line = new.byte_to_line(headers.map_pos(start, MapAssoc::After));
        ends.push((r.end_line, i));
    }
    ends.sort_unstable();
    let mut cursor = changes.map_cursor();
    for (line, i) in ends {
        let end = old.line_start_byte(line).unwrap_or(old.len_bytes());
        range(&mut folds[i]).end_line = new.byte_to_line(cursor.map_pos(end, MapAssoc::Before));
    }
    folds.retain_mut(|item| {
        let r = range(item);
        r.start_line < r.end_line
    });
}
