use super::*;
use fret_editor_core::{ChangeSet, TextEdit};
use std::fmt::Write;

impl DiffDocument {
    fn plan(
        &self,
        ids: &[HunkId],
        base: &Rope,
        target: &Rope,
        revert: bool,
    ) -> Result<ChangeSet, DiffError> {
        if base != &self.base || target != &self.target {
            return Err(DiffError::StaleSnapshot);
        }
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        let mut previous = None;
        let mut edits = Vec::with_capacity(ids.len());
        for id in ids {
            let h = self.hunks.get(id.0).ok_or(DiffError::UnknownHunk(id))?;
            if previous == Some(id) {
                return Err(DiffError::DuplicateHunk(id));
            }
            previous = Some(id);
            edits.push(h);
        }
        changes(
            base,
            target,
            edits.into_iter(),
            revert,
            self.max_output_bytes,
        )
    }
    /// Apply a single target hunk to the base.
    pub fn plan_accept_hunk(
        &self,
        id: HunkId,
        base: &Rope,
        target: &Rope,
    ) -> Result<ChangeSet, DiffError> {
        self.plan_accept_hunks(&[id], base, target)
    }
    /// Restore base bytes on the target.
    pub fn plan_reject_hunk(
        &self,
        id: HunkId,
        base: &Rope,
        target: &Rope,
    ) -> Result<ChangeSet, DiffError> {
        self.plan(&[id], base, target, true)
    }
    /// Plan one transaction for distinct hunks supplied in any order.
    pub fn plan_accept_hunks(
        &self,
        ids: &[HunkId],
        base: &Rope,
        target: &Rope,
    ) -> Result<ChangeSet, DiffError> {
        self.plan(ids, base, target, false)
    }
    /// Replay all edits with recoverable snapshot and output budget errors.
    pub fn try_to_change_set(&self, base: &Rope, target: &Rope) -> Result<ChangeSet, DiffError> {
        if base != &self.base || target != &self.target {
            return Err(DiffError::StaleSnapshot);
        }
        changes(
            base,
            target,
            self.hunks.iter(),
            false,
            self.max_output_bytes,
        )
    }
    /// Replay all edits. Panics on stale inputs or an exceeded output budget.
    pub fn to_change_set(&self, base: &Rope, target: &Rope) -> ChangeSet {
        self.try_to_change_set(base, target)
            .expect("invalid diff replay")
    }
    /// Format unified hunks without file headers, merging touching context windows.
    pub fn format_unified_diff(&self, base: &Rope, target: &Rope, context_lines: usize) -> String {
        assert!(base == &self.base && target == &self.target, "stale diff");
        let mut out = String::new();
        let old = PhysicalLines::new(base);
        let new = PhysicalLines::new(target);
        // Only complete LF records in unchanged gaps can be context. A
        // logical splice after a bare CR can start inside such a record.
        let mut edits = Vec::new();
        let (mut x, mut y, mut j, mut k) = (0, 0, 0, 0);
        for (i, r) in old.records.iter().enumerate() {
            while j < self.hunks.len() && self.hunks[j].base_bytes.end <= r.start {
                j += 1;
            }
            if self
                .hunks
                .get(j)
                .is_some_and(|h| h.base_bytes.start < r.end)
            {
                continue;
            }
            let start = if j == 0 {
                r.start
            } else {
                let h = &self.hunks[j - 1];
                h.target_bytes.end + (r.start - h.base_bytes.end)
            };
            while k < new.records.len() && new.records[k].start < start {
                k += 1;
            }
            if new
                .records
                .get(k)
                .is_some_and(|line| line.start == start && line.len() == r.len())
            {
                if x < i || y < k {
                    edits.push((x..i, y..k));
                }
                x = i + 1;
                y = k + 1;
            }
        }
        if x < old.records.len() || y < new.records.len() {
            edits.push((x..old.records.len(), y..new.records.len()));
        }
        let mut rest = edits.as_slice();
        while let Some(first) = rest.first() {
            let mut n = 1;
            while n < rest.len()
                && rest[n].0.start - rest[n - 1].0.end <= context_lines.saturating_mul(2)
            {
                n += 1
            }
            let last = &rest[n - 1];
            let window = |r: &PhysicalLines, start: usize, end: usize| {
                start.saturating_sub(context_lines)
                    ..end.saturating_add(context_lines).min(r.records.len())
            };
            let a = window(&old, first.0.start, last.0.end);
            let c = window(&new, first.1.start, last.1.end);
            let number = |r: &Range<usize>| r.start + usize::from(!r.is_empty());
            writeln!(
                out,
                "@@ -{},{} +{},{} @@",
                number(&a),
                a.len(),
                number(&c),
                c.len()
            )
            .unwrap();
            let mut pos = a.start;
            for h in &rest[..n] {
                emit(&mut out, ' ', &old, pos..h.0.start);
                emit(&mut out, '-', &old, h.0.clone());
                emit(&mut out, '+', &new, h.1.clone());
                pos = h.0.end;
            }
            emit(&mut out, ' ', &old, pos..a.end);
            rest = &rest[n..];
        }
        out
    }
}
fn changes<'a>(
    base: &Rope,
    target: &Rope,
    hunks: impl Iterator<Item = &'a DiffHunk> + Clone,
    revert: bool,
    limit: usize,
) -> Result<ChangeSet, DiffError> {
    let required = hunks
        .clone()
        .map(|h| {
            if revert {
                h.base_bytes.len()
            } else {
                h.target_bytes.len()
            }
        })
        .sum();
    check_output(required, limit)?;
    let (from, to) = if revert {
        (target, base)
    } else {
        (base, target)
    };
    let edits: Vec<_> = hunks
        .map(|h| {
            let (old, new) = if revert {
                (&h.target_bytes, &h.base_bytes)
            } else {
                (&h.base_bytes, &h.target_bytes)
            };
            (old, to.slice(new.clone()).unwrap().to_cow())
        })
        .collect();
    Ok(ChangeSet::from_edits(
        from.len_bytes(),
        edits
            .iter()
            .map(|(r, text)| TextEdit::replace(r.start, r.end, text)),
    )
    .expect("ordered diff ranges"))
}
struct PhysicalLines<'a> {
    rope: &'a Rope,
    records: Vec<Range<usize>>,
}
impl<'a> PhysicalLines<'a> {
    fn new(rope: &'a Rope) -> Self {
        let mut records = Vec::new();
        let mut start = 0;
        for (i, b) in rope.chunks().flat_map(str::bytes).enumerate() {
            if b == b'\n' {
                records.push(start..i + 1);
                start = i + 1;
            }
        }
        if start < rope.len_bytes() {
            records.push(start..rope.len_bytes());
        }
        Self { rope, records }
    }
}
fn emit(out: &mut String, prefix: char, r: &PhysicalLines<'_>, lines: Range<usize>) {
    for range in &r.records[lines] {
        out.push(prefix);
        r.rope.write_range_to(range.clone(), out).unwrap();
        if !out.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n")
        }
    }
}
