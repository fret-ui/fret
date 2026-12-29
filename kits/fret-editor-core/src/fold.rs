//! Nested line intervals with prefix counts for both coordinate systems.
use crate::{ChangeDesc, MapAssoc, Rope};
use std::ops::Range;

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
    let runs = changes.line_runs_inline(old, new, false);
    remap_folds_with_runs(folds, old, new, changes, runs.as_deref(), range);
}

#[derive(Default)]
struct LineRunCursor {
    idx: usize,
    delta: isize,
}
impl LineRunCursor {
    /// Returns `Some(mapped_line)` without touching the ropes when `line` lies
    /// strictly outside every changed run; returns `None` when inside a run.
    fn map_untouched(
        &mut self,
        runs: &[(Range<usize>, Range<usize>)],
        line: usize,
    ) -> Option<usize> {
        while let Some((o, n)) = runs.get(self.idx) {
            if o.end <= line {
                self.delta += n.len() as isize - o.len() as isize;
                self.idx += 1;
            } else {
                break;
            }
        }
        if let Some((o, _)) = runs.get(self.idx)
            && line >= o.start
        {
            return None;
        }
        Some(line.wrapping_add_signed(self.delta))
    }
}

/// Checks in pure integer arithmetic (with Rope lookups only for endpoints
/// inside changed runs) whether `remap_folds_with_runs` would leave `folds`
/// completely unchanged, allowing callers to skip `Arc::make_mut`.
pub(crate) fn folds_unchanged_for_runs<T>(
    folds: &[T],
    old: &Rope,
    new: &Rope,
    changes: &ChangeDesc,
    runs: &[(Range<usize>, Range<usize>)],
    range: impl Fn(&T) -> FoldRange,
) -> bool {
    folds_unchanged_for_runs_budgeted(folds, old, new, changes, runs, range, &mut || true)
        .unwrap_or(false)
}

pub(crate) fn folds_unchanged_for_runs_budgeted<T>(
    folds: &[T],
    old: &Rope,
    new: &Rope,
    changes: &ChangeDesc,
    runs: &[(Range<usize>, Range<usize>)],
    range: impl Fn(&T) -> FoldRange,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Result<bool, ()> {
    if !checkpoint() {
        return Err(());
    }
    for (idx, (o, n)) in runs.iter().enumerate() {
        if idx & 63 == 63 && !checkpoint() {
            return Err(());
        }
        if o != n {
            return Ok(false);
        }
    }
    let Some(index) = crate::ChangeMapIndex::from_desc_budgeted(changes, &mut *checkpoint) else {
        return Err(());
    };
    let old_lines = old.line_count();
    for (idx, item) in folds.iter().enumerate() {
        if idx & 63 == 63 && !checkpoint() {
            return Err(());
        }
        let r = range(item);
        if r.start_line >= old_lines || r.end_line >= old_lines || r.start_line >= r.end_line {
            return Ok(false);
        }
        let start_idx = runs.partition_point(|(o, _)| o.end <= r.start_line);
        if runs
            .get(start_idx)
            .is_some_and(|(o, _)| r.start_line >= o.start)
        {
            let Some(start) = old.line_start_byte(r.start_line) else {
                return Ok(false);
            };
            if new.byte_to_line(index.map_pos(start, MapAssoc::After)) != r.start_line {
                return Ok(false);
            }
        }
        let end_idx = runs.partition_point(|(o, _)| o.end <= r.end_line);
        if runs
            .get(end_idx)
            .is_some_and(|(o, _)| r.end_line >= o.start)
        {
            let end = old.line_start_byte(r.end_line).unwrap_or(old.len_bytes());
            if new.byte_to_line(index.map_pos(end, MapAssoc::Before)) != r.end_line {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(crate) fn remap_folds_with_runs<T>(
    folds: &mut Vec<T>,
    old: &Rope,
    new: &Rope,
    changes: &ChangeDesc,
    runs: Option<&[(Range<usize>, Range<usize>)]>,
    range: impl Fn(&mut T) -> &mut FoldRange,
) {
    let old_lines = old.line_count();
    let index = changes.map_index();
    let run_deltas: Vec<(usize, usize, isize)> = runs
        .map(|rs| {
            let mut delta = 0isize;
            rs.iter()
                .map(|(o, n)| {
                    delta += n.len() as isize - o.len() as isize;
                    (o.start, o.end, delta)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut start_runs = LineRunCursor::default();
    let mut write = 0usize;
    for read in 0..folds.len() {
        let r = *range(&mut folds[read]);
        if r.start_line >= old_lines {
            continue;
        }
        let mapped_start = runs
            .and_then(|rs| start_runs.map_untouched(rs, r.start_line))
            .unwrap_or_else(|| {
                let start = old.line_start_byte(r.start_line).unwrap();
                new.byte_to_line(index.map_pos(start, MapAssoc::After))
            });
        let mapped_end = map_end_line(r.end_line, old_lines, old, new, &index, &run_deltas);
        if mapped_start < mapped_end {
            let slot = range(&mut folds[read]);
            slot.start_line = mapped_start;
            slot.end_line = mapped_end;
            if write != read {
                folds.swap(write, read);
            }
            write += 1;
        }
    }
    folds.truncate(write);
}

fn map_end_line(
    line: usize,
    old_lines: usize,
    old: &Rope,
    new: &Rope,
    index: &crate::ChangeMapIndex,
    run_deltas: &[(usize, usize, isize)],
) -> usize {
    if !run_deltas.is_empty() && line < old_lines {
        let i = run_deltas.partition_point(|&(_, end, _)| end <= line);
        if run_deltas.get(i).is_none_or(|&(start, _, _)| line < start) {
            let delta = if i == 0 { 0 } else { run_deltas[i - 1].2 };
            return line.wrapping_add_signed(delta);
        }
    }
    let end = old.line_start_byte(line).unwrap_or(old.len_bytes());
    new.byte_to_line(index.map_pos(end, MapAssoc::Before))
}

/// Cooperatively remaps `folds` into a newly built vector without unbudgeted whole-table
/// clones, sorts, or retain passes. Returns `None` if cancelled by `checkpoint`.
pub(crate) fn remap_folds_to_vec_budgeted<T: Clone>(
    folds: &[T],
    old: &Rope,
    new: &Rope,
    changes: &ChangeDesc,
    runs: Option<&[(Range<usize>, Range<usize>)]>,
    range: impl Fn(&mut T) -> &mut FoldRange,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Option<Vec<T>> {
    if !checkpoint() {
        return None;
    }
    let index = crate::ChangeMapIndex::from_desc_budgeted(changes, &mut *checkpoint)?;
    let mut run_deltas = Vec::new();
    if let Some(rs) = runs {
        run_deltas.reserve(rs.len());
        let mut delta = 0isize;
        for (i, (o, n)) in rs.iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return None;
            }
            delta += n.len() as isize - o.len() as isize;
            run_deltas.push((o.start, o.end, delta));
        }
    }
    let old_lines = old.line_count();
    let mut out = Vec::with_capacity(folds.len().min(1024));
    for (i, item) in folds.iter().enumerate() {
        if i & 63 == 63 && !checkpoint() {
            return None;
        }
        let mut next = item.clone();
        let r = *range(&mut next);
        if r.start_line >= old_lines {
            continue;
        }
        let mapped_start = if !run_deltas.is_empty() {
            let ri = run_deltas.partition_point(|&(_, end, _)| end <= r.start_line);
            if run_deltas
                .get(ri)
                .is_none_or(|&(start, _, _)| r.start_line < start)
            {
                let delta = if ri == 0 { 0 } else { run_deltas[ri - 1].2 };
                r.start_line.wrapping_add_signed(delta)
            } else {
                let start = old.line_start_byte(r.start_line).unwrap();
                new.byte_to_line(index.map_pos(start, MapAssoc::After))
            }
        } else {
            let start = old.line_start_byte(r.start_line).unwrap();
            new.byte_to_line(index.map_pos(start, MapAssoc::After))
        };
        let mapped_end = map_end_line(r.end_line, old_lines, old, new, &index, &run_deltas);
        if mapped_start < mapped_end {
            let slot = range(&mut next);
            slot.start_line = mapped_start;
            slot.end_line = mapped_end;
            out.push(next);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChangeSet, FoldKind, StructuralFold, TextEdit};

    #[test]
    fn folds_unchanged_fast_path_rejects_out_of_bounds_endpoints() {
        let old = Rope::from_text("a\nb\nc");
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(2, "x")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        let runs = cs.desc().line_runs(&old, &new, false).unwrap();

        let oob_end = [StructuralFold::new(0, 99, FoldKind::Block)];
        assert!(
            !folds_unchanged_for_runs(&oob_end, &old, &new, cs.desc(), &runs, |f| f.range),
            "out-of-bounds end_line must not bypass remapping"
        );
        let mut remapped = oob_end.to_vec();
        remap_folds_with_runs(&mut remapped, &old, &new, cs.desc(), Some(&runs), |f| {
            &mut f.range
        });
        assert_eq!(remapped, [StructuralFold::new(0, 2, FoldKind::Block)]);

        let oob_start = [StructuralFold::new(10, 20, FoldKind::Block)];
        assert!(!folds_unchanged_for_runs(
            &oob_start,
            &old,
            &new,
            cs.desc(),
            &runs,
            |f| f.range
        ));

        let valid = [StructuralFold::new(0, 2, FoldKind::Block)];
        assert!(folds_unchanged_for_runs(
            &valid,
            &old,
            &new,
            cs.desc(),
            &runs,
            |f| f.range
        ));
    }
}
