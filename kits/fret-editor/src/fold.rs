//! Disjoint line intervals with prefix counts for both coordinate systems.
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
pub struct FoldMap {
    folds: Vec<Fold>,
}

impl FoldMap {
    /// Whether all lines are visible.
    pub fn is_empty(&self) -> bool {
        self.folds.is_empty()
    }

    /// Lists normalized ranges in document order.
    pub fn ranges(&self) -> impl ExactSizeIterator<Item = FoldRange> + '_ {
        self.folds.iter().map(|f| f.range)
    }

    fn normalize(&mut self) {
        self.folds.dedup_by(|b, a| {
            if b.range.start_line > a.range.end_line {
                return false;
            }
            a.range.end_line = a.range.end_line.max(b.range.end_line);
            true
        });
        let mut hidden = 0;
        for f in &mut self.folds {
            f.header = f.range.start_line - hidden;
            hidden += f.range.end_line - f.range.start_line;
        }
    }

    /// Replaces all folds, merging overlaps and ignoring empty intervals.
    pub fn fold_all(&mut self, ranges: impl IntoIterator<Item = FoldRange>) {
        self.unfold_all();
        self.folds.extend(
            ranges
                .into_iter()
                .filter(|r| r.start_line < r.end_line)
                .map(|range| Fold { range, header: 0 }),
        );
        self.folds.sort_unstable_by_key(|f| f.range.start_line);
        self.normalize();
    }

    /// Opens an existing header or folds the given interval.
    pub fn toggle_fold(&mut self, range: FoldRange) {
        match self
            .folds
            .binary_search_by_key(&range.start_line, |f| f.range.start_line)
        {
            Ok(i) => {
                self.folds.remove(i);
            }
            Err(i) if range.start_line < range.end_line => {
                self.folds.insert(i, Fold { range, header: 0 })
            }
            _ => return,
        }
        self.normalize();
    }

    /// Removes all folds, retaining capacity.
    pub fn unfold_all(&mut self) {
        self.folds.clear();
    }

    /// Reveals a hidden byte and reports whether a fold was opened.
    pub fn unfold_containing(&mut self, rope: &Rope, byte: usize) -> bool {
        if byte > rope.len_bytes() {
            return false;
        }
        let line = rope.byte_to_line(byte);
        if !self.is_line_hidden(line) {
            return false;
        }
        let i = self.folds.partition_point(|f| f.range.start_line < line);
        self.folds.remove(i - 1);
        self.normalize();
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
        if changes.is_empty() {
            return;
        }
        let mut cursor = changes.map_cursor();
        self.folds.retain_mut(|f| {
            let Some(start) = old.line_start_byte(f.range.start_line) else {
                return false;
            };
            let after = old.line_start_byte(f.range.end_line.saturating_add(1));
            let end = after.unwrap_or(old.len_bytes());
            let header = cursor.map_pos(start, MapAssoc::After);
            let limit = cursor.map_pos(end, MapAssoc::Before);
            f.range.start_line = new.byte_to_line(header);
            let line = new.byte_to_line(limit);
            // A folded empty final line also starts at EOF.
            let empty_eof = after.is_none()
                && old.line_start_byte(old.line_count() - 1) == Some(end)
                && limit == new.len_bytes()
                && limit > header;
            f.range.end_line = if !empty_eof && new.line_start_byte(line) == Some(limit) {
                line.saturating_sub(1)
            } else {
                line
            };
            f.range.start_line < f.range.end_line
        });
        self.normalize();
    }
}
