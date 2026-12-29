use super::*;
use fret_editor_core::{ChangeSet, RopeSlice, TextEdit};
use std::{borrow::Cow, fmt::Write};

/// Conflict ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConflictId(usize);
impl ConflictId {
    /// Wrap a zero-based ordinal. The planner validates membership.
    pub const fn new(index: usize) -> Self {
        Self(index)
    }
    /// Zero-based ordinal in this comparison.
    pub const fn get(self) -> usize {
        self.0
    }
}

/// Options for both comparisons against the common ancestor.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct MergeOptions {
    /// Matching policy and budgets per comparison.
    pub diff: DiffOptions,
}
impl MergeOptions {
    /// Apply a common policy to both comparisons.
    pub fn with_diff(mut self, diff: DiffOptions) -> Self {
        self.diff = diff;
        self
    }
}
/// Source selected by a clean region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeSource {
    /// Unchanged ancestor bytes.
    Base,
    /// Local or convergent edit.
    Ours,
    /// Incoming edit.
    Theirs,
}
/// One ordered piece of a three-way merge, with half-open source coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeRegion {
    /// Unchanged, one-sided or byte-identical change.
    Clean {
        /// Chosen version.
        source: MergeSource,
        /// Ancestor bytes.
        base_bytes: Range<usize>,
        /// Local bytes.
        ours_bytes: Range<usize>,
        /// Incoming bytes.
        theirs_bytes: Range<usize>,
    },
    /// Overlapping, divergent edits.
    Conflict {
        /// Ordinal for resolution planning.
        id: ConflictId,
        /// Ancestor lines.
        base_lines: Range<usize>,
        /// Local lines.
        ours_lines: Range<usize>,
        /// Incoming lines.
        theirs_lines: Range<usize>,
        /// Ancestor bytes.
        base_bytes: Range<usize>,
        /// Local bytes.
        ours_bytes: Range<usize>,
        /// Incoming bytes.
        theirs_bytes: Range<usize>,
    },
}
impl MergeRegion {
    fn outputs(&self) -> ([bool; 3], [&Range<usize>; 3]) {
        match self {
            Self::Clean {
                source,
                base_bytes,
                ours_bytes,
                theirs_bytes,
            } => (
                [MergeSource::Base, MergeSource::Ours, MergeSource::Theirs].map(|s| s == *source),
                [base_bytes, ours_bytes, theirs_bytes],
            ),
            Self::Conflict {
                base_bytes,
                ours_bytes,
                theirs_bytes,
                ..
            } => ([false, true, true], [base_bytes, ours_bytes, theirs_bytes]),
        }
    }
}
/// Explicit choice for one conflict. Concatenations never introduce separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeResolution {
    /// Keep the local version.
    Ours,
    /// Keep the incoming version.
    Theirs,
    /// Local bytes followed by incoming bytes.
    BothOursFirst,
    /// Incoming bytes followed by local bytes.
    BothTheirsFirst,
    /// Host-provided replacement text.
    Custom(String),
}
/// A merge retaining all three input snapshots for deferred resolution.
#[derive(Clone, Debug)]
pub struct MergeDocument {
    base: Rope,
    ours: Rope,
    theirs: Rope,
    regions: Vec<MergeRegion>,
    conflicts: usize,
    truncated: bool,
    max_output_bytes: usize,
}
fn text<'a>(r: &'a Rope, range: &Range<usize>) -> Cow<'a, str> {
    r.slice(range.clone()).unwrap().to_cow()
}
fn choose(base: RopeSlice<'_>, ours: RopeSlice<'_>, theirs: RopeSlice<'_>) -> Option<MergeSource> {
    if ours == base {
        Some(if theirs == base {
            MergeSource::Base
        } else {
            MergeSource::Theirs
        })
    } else if theirs == base || ours == theirs {
        Some(MergeSource::Ours)
    } else {
        None
    }
}
impl MergeDocument {
    /// Regions in reading order, including unchanged text.
    pub fn regions(&self) -> &[MergeRegion] {
        &self.regions
    }
    /// Number of required decisions.
    pub fn conflict_count(&self) -> usize {
        self.conflicts
    }
    /// At least one comparison exceeded its budget.
    pub fn was_truncated(&self) -> bool {
        self.truncated
    }
    /// Plan a single isolated transaction on the ancestor.
    pub fn plan_against_base(
        &self,
        choices: &[(ConflictId, MergeResolution)],
    ) -> Result<ChangeSet, DiffError> {
        self.plan(choices, false)
    }
    /// Plan a single isolated transaction on the local document.
    pub fn plan_against_ours(
        &self,
        choices: &[(ConflictId, MergeResolution)],
    ) -> Result<ChangeSet, DiffError> {
        self.plan(choices, true)
    }
    fn plan(
        &self,
        choices: &[(ConflictId, MergeResolution)],
        local: bool,
    ) -> Result<ChangeSet, DiffError> {
        let mut decisions = vec![None; self.conflicts];
        for &(id, ref resolution) in choices {
            let entry = decisions
                .get_mut(id.0)
                .ok_or(DiffError::UnknownConflict(id))?;
            if entry.replace(resolution).is_some() {
                return Err(DiffError::DuplicateConflict(id));
            }
        }
        enum Replacement<'a> {
            One(RopeSlice<'a>),
            Both(RopeSlice<'a>, RopeSlice<'a>),
            Custom(&'a str),
        }
        let mut plan = Vec::new();
        let mut required = 0usize;
        let doc = if local { &self.ours } else { &self.base };
        for region in &self.regions {
            let (base, ours, theirs, choice) = match region {
                MergeRegion::Clean {
                    source,
                    base_bytes,
                    ours_bytes,
                    theirs_bytes,
                } => {
                    let choice = match source {
                        MergeSource::Base => continue,
                        MergeSource::Ours => &MergeResolution::Ours,
                        MergeSource::Theirs => &MergeResolution::Theirs,
                    };
                    (base_bytes, ours_bytes, theirs_bytes, choice)
                }
                MergeRegion::Conflict {
                    id,
                    base_bytes,
                    ours_bytes,
                    theirs_bytes,
                    ..
                } => (
                    base_bytes,
                    ours_bytes,
                    theirs_bytes,
                    decisions[id.0].ok_or(DiffError::UnresolvedConflict(*id))?,
                ),
            };
            let left = || self.ours.slice(ours.clone()).unwrap();
            let right = || self.theirs.slice(theirs.clone()).unwrap();
            let output = match choice {
                MergeResolution::Ours if local => continue,
                MergeResolution::Ours => Replacement::One(left()),
                MergeResolution::Theirs => Replacement::One(right()),
                MergeResolution::BothOursFirst => Replacement::Both(left(), right()),
                MergeResolution::BothTheirsFirst => Replacement::Both(right(), left()),
                MergeResolution::Custom(s) => Replacement::Custom(s),
            };
            let len = match &output {
                Replacement::One(a) => a.len_bytes(),
                Replacement::Both(a, b) => a.len_bytes().saturating_add(b.len_bytes()),
                Replacement::Custom(s) => s.len(),
            };
            required = required.saturating_add(len);
            plan.push((if local { ours } else { base }, output));
        }
        check_output(required, self.max_output_bytes)?;
        let mut edits = Vec::with_capacity(plan.len());
        for (range, replacement) in plan {
            let output = match replacement {
                Replacement::One(a) => a.to_cow(),
                Replacement::Both(a, b) => Cow::Owned(a.chunks().chain(b.chunks()).collect()),
                Replacement::Custom(s) => Cow::Borrowed(s),
            };
            if doc.slice(range.clone()).unwrap() != output.as_ref() {
                edits.push((range, output));
            }
        }
        Ok(ChangeSet::from_edits(
            doc.len_bytes(),
            edits
                .iter()
                .map(|(r, s)| TextEdit::replace(r.start, r.end, s)),
        )
        .expect("ordered merge regions"))
    }
    fn clean<'a>(
        &'a self,
        source: MergeSource,
        base: &Range<usize>,
        ours: &Range<usize>,
        theirs: &Range<usize>,
    ) -> Cow<'a, str> {
        match source {
            MergeSource::Base => text(&self.base, base),
            MergeSource::Ours => text(&self.ours, ours),
            MergeSource::Theirs => text(&self.theirs, theirs),
        }
    }
    /// Render diff3 markers with `[ours, base, theirs]` labels.
    pub fn render_with_conflict_markers(&self, [ours, base, theirs]: [&str; 3]) -> String {
        let mut out = String::new();
        for region in &self.regions {
            match region {
                MergeRegion::Clean {
                    source,
                    base_bytes,
                    ours_bytes,
                    theirs_bytes,
                } => out.push_str(&self.clean(*source, base_bytes, ours_bytes, theirs_bytes)),
                MergeRegion::Conflict {
                    base_bytes,
                    ours_bytes,
                    theirs_bytes,
                    ..
                } => {
                    for (marker, label, r, range) in [
                        ("<<<<<<< ", ours, &self.ours, ours_bytes),
                        ("||||||| ", base, &self.base, base_bytes),
                        ("=======", "", &self.theirs, theirs_bytes),
                    ] {
                        writeln!(out, "{marker}{label}").unwrap();
                        r.write_range_to(range.clone(), &mut out).unwrap();
                        if !out.ends_with(['\n', '\r']) {
                            out.push('\n')
                        }
                    }
                    writeln!(out, ">>>>>>> {theirs}").unwrap();
                }
            }
        }
        out
    }
    // Track every possible trailing CR through zero-byte decisions. A later
    // leading LF must be resolved together with the edit that produced it,
    // re-checking newly exposed leading LFs against earlier prefix boundaries
    // until the entire prefix reaches a safe fixpoint.
    fn protect_splices(&mut self) {
        let ropes = [&self.base, &self.ours, &self.theirs];
        let lines = |r: &Rope, b: &Range<usize>| {
            let line = |at| {
                if at == r.len_bytes() {
                    count(r)
                } else {
                    r.byte_to_line(at)
                }
            };
            line(b.start)..line(b.end)
        };
        let mut tails: Vec<Option<(usize, usize)>> = Vec::with_capacity(self.regions.len());
        let mut written = 0usize;
        self.conflicts = 0;
        for i in 0..self.regions.len() {
            let mut cur = self.regions[i].clone();
            loop {
                let (choices, ranges) = cur.outputs();
                let mut empty = false;
                let mut cr = false;
                let mut lf = false;
                for (side, (rope, r)) in ropes.iter().zip(ranges).enumerate() {
                    if !choices[side] {
                        continue;
                    }
                    if r.is_empty() {
                        empty = true;
                        continue;
                    }
                    cr |= rope.byte_at(r.end - 1) == Some(b'\r');
                    lf |= rope.byte_at(r.start) == Some(b'\n');
                }
                let prev_tail = written.checked_sub(1).and_then(|k| tails[k]);
                if lf && let Some((first, ordinal)) = prev_tail {
                    let (_, start) = self.regions[first].outputs();
                    let [base_bytes, ours_bytes, theirs_bytes] =
                        std::array::from_fn(|j| start[j].start..ranges[j].end);
                    written = first;
                    tails.truncate(first);
                    self.conflicts = ordinal;
                    cur = MergeRegion::Conflict {
                        id: ConflictId(ordinal),
                        base_lines: lines(&self.base, &base_bytes),
                        ours_lines: lines(&self.ours, &ours_bytes),
                        theirs_lines: lines(&self.theirs, &theirs_bytes),
                        base_bytes,
                        ours_bytes,
                        theirs_bytes,
                    };
                    continue;
                }
                let next_tail = if cr {
                    if empty { prev_tail } else { None }.or(Some((written, self.conflicts)))
                } else if empty {
                    prev_tail
                } else {
                    None
                };
                if let MergeRegion::Conflict { id, .. } = &mut cur {
                    *id = ConflictId(self.conflicts);
                    self.conflicts += 1;
                }
                self.regions[written] = cur;
                tails.push(next_tail);
                written += 1;
                break;
            }
        }
        self.regions.truncate(written);
    }
    fn push_aligned(&mut self, cursor: [usize; 3], len: usize) {
        fn line(r: &Rope, n: usize) -> RopeSlice<'_> {
            r.slice(r.line_range(n).unwrap()).unwrap()
        }
        let mut first = 0;
        let mut previous = None;
        let mut joined = false;
        for i in 0..len {
            let relation = choose(
                line(&self.base, cursor[0] + i),
                line(&self.ours, cursor[1] + i),
                line(&self.theirs, cursor[2] + i),
            );
            if i == 0 {
                previous = relation;
                continue;
            }
            let boundary = ending(&self.base, offset(&self.base, cursor[0] + i));
            let versions = [(&self.ours, cursor[1]), (&self.theirs, cursor[2])];
            // A resolution may splice either version onto the next row.
            // Keep the connected run atomic if a splice changes its delimiter.
            let dependent = versions.iter().any(|(r, n)| {
                let delimiter = ending(r, offset(r, n + i));
                delimiter != boundary
                    || delimiter == "\r"
                        && versions
                            .iter()
                            .any(|(next, j)| next.byte_at(offset(next, j + i)) == Some(b'\n'))
            });
            if dependent {
                if previous.is_some() && first < i - 1 {
                    self.emit(cursor.map(|n| n + first..n + i - 1), previous);
                    first = i - 1;
                }
                joined = true;
                previous = None;
            } else if joined || previous != relation {
                joined = false;
                self.emit_aligned(cursor.map(|n| n + first..n + i), previous);
                first = i;
                previous = relation;
            }
        }
        self.emit_aligned(cursor.map(|n| n + first..n + len), previous);
    }
    fn emit_aligned(&mut self, lines: [Range<usize>; 3], source: Option<MergeSource>) {
        if source.is_some() {
            self.emit(lines, source);
        } else {
            // A forced join may be byte-identical on both sides.
            self.push(lines);
        }
    }
    fn push(&mut self, lines: [Range<usize>; 3]) {
        let source = choose(
            self.base.slice(bytes(&self.base, &lines[0])).unwrap(),
            self.ours.slice(bytes(&self.ours, &lines[1])).unwrap(),
            self.theirs.slice(bytes(&self.theirs, &lines[2])).unwrap(),
        );
        self.emit(lines, source);
    }
    fn emit(&mut self, lines: [Range<usize>; 3], source: Option<MergeSource>) {
        let [base_lines, ours_lines, theirs_lines] = lines;
        let base_bytes = bytes(&self.base, &base_lines);
        let ours_bytes = bytes(&self.ours, &ours_lines);
        let theirs_bytes = bytes(&self.theirs, &theirs_lines);
        let Some(source) = source else {
            let id = ConflictId(self.conflicts);
            self.conflicts += 1;
            self.regions.push(MergeRegion::Conflict {
                id,
                base_lines,
                ours_lines,
                theirs_lines,
                base_bytes,
                ours_bytes,
                theirs_bytes,
            });
            return;
        };
        self.regions.push(MergeRegion::Clean {
            source,
            base_bytes,
            ours_bytes,
            theirs_bytes,
        });
    }
}
fn ending(r: &Rope, end: usize) -> &'static str {
    match end.checked_sub(1).and_then(|i| r.byte_at(i)) {
        Some(b'\n') if end >= 2 && r.byte_at(end - 2) == Some(b'\r') => "\r\n",
        Some(b'\n') => "\n",
        Some(b'\r') => "\r",
        _ => "",
    }
}
// Adjacent edits commute only if their boundary remains a line boundary
// and neither script already contains the other side's inserted edge.
fn dependent(base: &Rope, left: (&Rope, &DiffHunk), right: (&Rope, &DiffHunk)) -> bool {
    let ((a, x), (b, y)) = (left, right);
    if x.base_lines.end != y.base_lines.start {
        return false;
    }
    let eol = ending(a, x.target_bytes.end);
    if eol == "\r" && b.byte_at(y.target_bytes.start) == Some(b'\n') {
        return true;
    }
    if !x.target_bytes.is_empty()
        && !x.base_bytes.is_empty()
        && eol != ending(base, x.base_bytes.end)
    {
        return true;
    }
    if x.target_lines.is_empty() || y.target_lines.is_empty() {
        return false;
    }
    // A replacement has no canonical inserted edge. Check its entire added
    // span, ignoring delimiters, and index only the smaller side.
    let (small, large) = if x.target_lines.len() <= y.target_lines.len() {
        (left, right)
    } else {
        (right, left)
    };
    fn content(r: &Rope, i: usize) -> Cow<'_, str> {
        text(r, &r.line_content_range(i).unwrap())
    }
    let added: std::collections::HashSet<_> = small
        .1
        .target_lines
        .clone()
        .map(|i| content(small.0, i))
        .collect();
    large
        .1
        .target_lines
        .clone()
        .any(|i| added.contains(&content(large.0, i)))
}
/// Sweep both scripts in ancestor order. Insertions at an edit boundary are
/// adjacent. Insertions at the same gap form one comparison region.
pub fn merge_three_way(
    base: &Rope,
    ours: &Rope,
    theirs: &Rope,
    options: MergeOptions,
) -> MergeDocument {
    // No highlight payload is needed for structural merging.
    let policy = options.diff.with_intraline_limits(0, 0);
    let a = diff(base, ours, policy);
    let c = diff(base, theirs, policy);
    let mut result = MergeDocument {
        base: base.clone(),
        ours: ours.clone(),
        theirs: theirs.clone(),
        regions: Vec::new(),
        conflicts: 0,
        truncated: a.truncated || c.truncated,
        max_output_bytes: policy.max_output_bytes,
    };
    if result.truncated {
        // Whole-rope comparisons can reject by summary or accept shared roots.
        let source = if ours == base {
            Some(if theirs == base {
                MergeSource::Base
            } else {
                MergeSource::Theirs
            })
        } else if theirs == base || ours == theirs {
            Some(MergeSource::Ours)
        } else {
            None
        };
        result.emit([0..count(base), 0..count(ours), 0..count(theirs)], source);
        return result;
    }
    let versions = [ours, theirs];
    let mut pending = [a.hunks(), c.hunks()];
    let mut cursor = [0; 3];
    while let Some(first) = pending
        .iter()
        .filter_map(|p| p.first())
        .min_by_key(|h| (h.base_lines.start, h.base_lines.end))
    {
        let start = first.base_lines.start;
        if cursor[0] < start {
            let gap = start - cursor[0];
            result.emit(cursor.map(|i| i..i + gap), Some(MergeSource::Base));
            cursor = cursor.map(|i| i + gap);
        }
        let mut end = first.base_lines.end;
        let mut last = [None; 2];
        let mut aligned = true;
        loop {
            let mut advanced = false;
            for (side, script) in pending.iter_mut().enumerate() {
                if let Some((h, tail)) = script.split_first() {
                    let touches = h.base_lines.start == end
                        && last[1 - side].is_some_and(|prev| {
                            dependent(base, (versions[1 - side], prev), (versions[side], h))
                        });
                    if !(h.base_lines.start < end
                        || start == end && h.base_lines == (start..end)
                        || touches)
                    {
                        continue;
                    }
                    aligned &= !touches && h.base_lines.len() == h.target_lines.len();
                    end = end.max(h.base_lines.end);
                    last[side] = Some(h);
                    *script = tail;
                    advanced = true;
                }
            }
            if !advanced {
                break;
            }
        }
        let mut next = [end, 0, 0];
        for (side, h) in last.into_iter().enumerate() {
            next[side + 1] = h.map_or(cursor[side + 1] + (end - start), |h| {
                h.target_lines.end + (end - h.base_lines.end)
            });
        }
        // Contiguous replacements can overlap on only some lines. Refine
        // those runs when every edit preserves the row correspondence. Keep
        // structural shifts atomic: ordinal pairing there would be ambiguous.
        if aligned && last.iter().all(Option::is_some) && end - start > 1 {
            result.push_aligned(cursor, end - start);
        } else {
            result.push(std::array::from_fn(|i| cursor[i]..next[i]));
        }
        cursor = next;
    }
    if cursor[0] < count(base) {
        let gap = count(base) - cursor[0];
        result.emit(cursor.map(|i| i..i + gap), Some(MergeSource::Base))
    }
    result.protect_splices();
    result
}
