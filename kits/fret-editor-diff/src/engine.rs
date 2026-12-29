use super::*;
use std::{
    cell::Cell,
    future::{Future, poll_fn},
    hash::{DefaultHasher, Hasher},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};
use unicode_segmentation::UnicodeSegmentation;

/// Result of one cooperative grant.
#[derive(Debug)]
pub enum DiffStepStatus {
    /// The next call continues at the suspended comparison.
    InProgress {
        /// Units actually consumed so far.
        completed_units: usize,
        /// Initial estimate, revised upwards as needed.
        estimated_units: usize,
    },
    /// All edits, including a coarse edit if a hard limit was reached.
    Finished(DiffDocument),
}

// The future is polled only by step. A checkpoint suspends before consuming the
// next unit, even in the middle of a long diagonal or a histogram scan.
#[derive(Default, Debug)]
struct Budget {
    grant: Cell<usize>,
    bytes: Cell<usize>,
}
impl Budget {
    async fn unit(&self) {
        poll_fn(|_| match self.grant.get().checked_sub(1) {
            None => Poll::Pending,
            Some(n) => {
                self.grant.set(n);
                Poll::Ready(())
            }
        })
        .await
    }
    fn reserve(&self, n: usize) -> Option<()> {
        self.bytes.set(self.bytes.get().checked_sub(n)?);
        Some(())
    }
}
type Output = (Vec<DiffHunk>, Highlights);
type Computation = Pin<Box<dyn Future<Output = Option<Output>>>>;
/// A single-threaded comparison over cheap, persistent input snapshots.
/// Drop it to cancel. Stop stepping after the first finished result.
pub struct DiffStepper {
    base: Rope,
    target: Rope,
    budget: Rc<Budget>,
    work: Option<Computation>,
    completed: usize,
    limit: usize,
    max_output_bytes: usize,
    estimate: usize,
}
impl std::fmt::Debug for DiffStepper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiffStepper")
            .field("completed", &self.completed)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}
impl DiffStepper {
    /// Snapshot the ropes without scanning their content.
    pub fn new(base: &Rope, target: &Rope, options: DiffOptions) -> Self {
        let budget = Rc::new(Budget {
            bytes: Cell::new(options.max_bytes),
            ..Budget::default()
        });
        let estimate = base
            .line_count()
            .saturating_add(target.line_count())
            .saturating_mul(4);
        Self {
            base: base.clone(),
            target: target.clone(),
            work: Some(Box::pin(compute(
                base.clone(),
                target.clone(),
                options,
                budget.clone(),
            ))),
            budget,
            completed: 0,
            limit: options.max_ops,
            max_output_bytes: options.max_output_bytes,
            estimate,
        }
    }
    /// Grant up to `work_budget` additional operations. Zero does no work.
    pub fn step(&mut self, work_budget: usize) -> DiffStepStatus {
        let grant = work_budget.min(self.limit - self.completed);
        self.budget.grant.set(grant);
        let result = self
            .work
            .as_mut()
            .expect("diff already finished")
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        self.completed += grant - self.budget.grant.get();
        if result.is_pending() && self.completed < self.limit {
            return DiffStepStatus::InProgress {
                completed_units: self.completed,
                estimated_units: self.estimate.max(self.completed + 1).min(self.limit),
            };
        }
        self.work = None;
        let ((hunks, highlights), truncated) = match result {
            Poll::Ready(Some(hunks)) => (hunks, false),
            _ => {
                let mut hunks = Vec::new();
                if !self.base.ptr_eq(&self.target)
                    && !(self.base.is_empty() && self.target.is_empty())
                {
                    hunks.push(DiffHunk::new(
                        0,
                        0..count(&self.base),
                        0..count(&self.target),
                        0..self.base.len_bytes(),
                        0..self.target.len_bytes(),
                    ));
                }
                ((hunks, Highlights::default()), true)
            }
        };
        DiffStepStatus::Finished(DiffDocument {
            base: self.base.clone(),
            target: self.target.clone(),
            hunks,
            highlights,
            max_output_bytes: self.max_output_bytes,
            truncated,
        })
    }
}
/// Run the same cooperative computation to completion in one grant.
pub fn diff(base: &Rope, target: &Rope, options: DiffOptions) -> DiffDocument {
    let DiffStepStatus::Finished(doc) = DiffStepper::new(base, target, options).step(usize::MAX)
    else {
        unreachable!()
    };
    doc
}

// Conservative admission per line covers keys, two frontiers, the explicit
// subdivision stack, histogram entries, matches and result storage. Intra-line
// scratch is reused across pairs and retained spans are charged separately.
const LINE_COST: usize = 512;
const BLOCK: usize = 4096;
async fn compute(base: Rope, target: Rope, options: DiffOptions, b: Rc<Budget>) -> Option<Output> {
    b.unit().await;
    if base.ptr_eq(&target) {
        return Some(Output::default());
    }
    let size = base.len_bytes().checked_add(target.len_bytes())?;
    let line_count = count(&base).checked_add(count(&target))?;
    // Reject impossibly small grants before allocating contiguous input buffers.
    if line_count.max(size.div_ceil(BLOCK)) > options.max_ops {
        return None;
    }
    b.reserve(size)?;
    b.reserve(line_count.checked_mul(LINE_COST)?)?;
    let old = flatten(&base, &b).await;
    let new = flatten(&target, &b).await;
    let left = lines(&old, count(&base), options.ignore_trailing_whitespace, &b).await;
    let right = lines(&new, count(&target), options.ignore_trailing_whitespace, &b).await;
    let seq = Sequences {
        a: &left,
        c: &right,
        budget: &b,
    };
    let matches = seq.matches(options.algorithm).await;
    let (mut hunks, mut highlights) = Output::default();
    let (mut x, mut y) = (0, 0);
    for (i, j) in matches.into_iter().chain([(left.len(), right.len())]) {
        b.unit().await;
        if i < left.len()
            && options.ignore_trailing_whitespace
            && !same_bytes(left[i].tail(), right[j].tail(), &b).await
        {
            continue;
        }
        if x < i || y < j {
            let mut h = DiffHunk::new(
                hunks.len(),
                x..i,
                y..j,
                range(&left, x..i, old.len()),
                range(&right, y..j, new.len()),
            );
            let start = highlights.pairs.len();
            for (a, c) in left[x..i].iter().zip(&right[y..j]) {
                b.unit().await;
                let pair = highlight(a, c, options, &b, &mut highlights).await?;
                highlights.pairs.push(pair);
            }
            h.intraline = start..highlights.pairs.len();
            hunks.push(h);
        }
        x = i + 1;
        y = j + 1;
    }
    Some((hunks, highlights))
}
async fn flatten(r: &Rope, b: &Budget) -> String {
    let mut text = String::with_capacity(r.len_bytes());
    for chunk in r.chunks() {
        b.unit().await;
        text.push_str(chunk)
    }
    text
}
#[derive(Debug)]
struct Key<'a> {
    start: usize,
    raw: &'a str,
    normalized: &'a str,
    hash: u64,
}
impl Key<'_> {
    fn tail(&self) -> &str {
        &self.raw[self.normalized.len()..]
    }
}
async fn same_bytes(left: &str, right: &str, b: &Budget) -> bool {
    if left.len() != right.len() {
        return false;
    }
    for (index, (x, y)) in left
        .as_bytes()
        .chunks(BLOCK)
        .zip(right.as_bytes().chunks(BLOCK))
        .enumerate()
    {
        if index != 0 {
            b.unit().await
        }
        if x != y {
            return false;
        }
    }
    true
}
fn range(keys: &[Key<'_>], r: Range<usize>, end: usize) -> Range<usize> {
    let at = |i: usize| keys.get(i).map_or(end, |k| k.start);
    at(r.start)..at(r.end)
}
async fn lines<'a>(text: &'a str, n: usize, trim: bool, b: &Budget) -> Vec<Key<'a>> {
    let mut keys = Vec::with_capacity(n);
    let mut start = 0;
    let data = text.as_bytes();
    while start < data.len() {
        let mut end = start;
        let mut trimmed = 0;
        loop {
            b.unit().await;
            let stop = end.saturating_add(BLOCK).min(data.len());
            while end < stop && !matches!(data[end], b'\r' | b'\n') {
                end += 1;
            }
            if end == data.len() || end < stop {
                break;
            }
        }
        if trim {
            let mut remaining = BLOCK;
            for ch in text[start..end].chars().rev() {
                if !ch.is_whitespace() {
                    break;
                }
                if remaining < ch.len_utf8() {
                    b.unit().await;
                    remaining = BLOCK;
                }
                remaining -= ch.len_utf8();
                trimmed += ch.len_utf8();
            }
        }
        let content_end = end - trimmed;
        if data.get(end) == Some(&b'\r') {
            end += 1
        }
        if data.get(end) == Some(&b'\n') {
            end += 1
        }
        let raw = &text[start..end];
        let normalized = if trim { &text[start..content_end] } else { raw };
        let mut hash = DefaultHasher::new();
        for chunk in normalized.as_bytes().chunks(BLOCK) {
            b.unit().await;
            hash.write(chunk)
        }
        keys.push(Key {
            start,
            raw,
            normalized,
            hash: hash.finish(),
        });
        start = end;
    }
    keys
}

// A single flat table per search. Generation stamps retire a subdivision
// in constant time, including cancellation in the middle of a scan.
#[derive(Clone, Copy, Default)]
struct Entry {
    epoch: usize,
    hash: u64,
    n: usize,
    m: usize,
    at: usize,
}
#[derive(Default)]
struct Histogram {
    slots: Vec<Entry>,
    epoch: usize,
}
impl Histogram {
    async fn begin(&mut self, n: usize, b: &Budget) {
        self.epoch += 1;
        if self.slots.is_empty() {
            let size = (2 * n).next_power_of_two();
            self.slots.reserve_exact(size);
            while self.slots.len() < size {
                b.unit().await;
                self.slots
                    .resize((self.slots.len() + 64).min(size), Entry::default());
            }
        }
    }
    async fn slot(&mut self, hash: u64, b: &Budget) -> &mut Entry {
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        loop {
            b.unit().await;
            let e = &self.slots[i];
            if e.epoch != self.epoch || e.hash == hash {
                return &mut self.slots[i];
            }
            i = (i + 1) & mask;
        }
    }
}
struct Sequences<'a> {
    a: &'a [Key<'a>],
    c: &'a [Key<'a>],
    budget: &'a Budget,
}
#[derive(Clone, Copy)]
struct Span {
    x: usize,
    y: usize,
    n: usize,
    m: usize,
}
impl Span {
    fn split(self, i: usize, j: usize) -> (Self, Self) {
        (
            Self { n: i, m: j, ..self },
            Self {
                x: self.x + i,
                y: self.y + j,
                n: self.n - i,
                m: self.m - j,
            },
        )
    }
}
enum Task {
    Search(Span),
    Equal(usize, usize, usize),
}
impl Sequences<'_> {
    async fn equal(&self, i: usize, j: usize) -> bool {
        self.budget.unit().await;
        let (a, c) = (&self.a[i], &self.c[j]);
        a.hash == c.hash && same_bytes(a.normalized, c.normalized, self.budget).await
    }
    async fn matches(&self, algorithm: DiffAlgorithm) -> Vec<(usize, usize)> {
        let mut freq = Histogram::default();
        let mut stack = vec![Task::Search(Span {
            x: 0,
            y: 0,
            n: self.a.len(),
            m: self.c.len(),
        })];
        let mut out = Vec::new();
        while let Some(task) = stack.pop() {
            self.budget.unit().await;
            let mut s = match task {
                Task::Equal(x, y, n) => {
                    for k in 0..n {
                        self.budget.unit().await;
                        out.push((x + k, y + k))
                    }
                    continue;
                }
                Task::Search(s) => s,
            };
            while s.n > 0 && s.m > 0 && self.equal(s.x, s.y).await {
                out.push((s.x, s.y));
                s = s.split(1, 1).1
            }
            let mut suffix = 0;
            while s.n > 0 && s.m > 0 && self.equal(s.x + s.n - 1, s.y + s.m - 1).await {
                s.n -= 1;
                s.m -= 1;
                suffix += 1
            }
            if suffix > 0 {
                stack.push(Task::Equal(s.x + s.n, s.y + s.m, suffix))
            }
            if s.n == 0 || s.m == 0 {
                continue;
            }
            if algorithm == DiffAlgorithm::Histogram
                && s.n + s.m >= 32
                && let Some((i, j)) = self.anchor(s, &mut freq).await
            {
                stack.push(Task::Search(s.split(i + 1, j + 1).1));
                stack.push(Task::Equal(s.x + i, s.y + j, 1));
                stack.push(Task::Search(s.split(i, j).0));
            } else if let Some((i, j)) = self.middle(s).await {
                let (first, last) = s.split(i, j);
                stack.push(Task::Search(last));
                stack.push(Task::Search(first));
            }
        }
        out
    }
    // Resolve frequency ties near the middle to avoid a long chain of skewed splits.
    async fn anchor(&self, s: Span, freq: &mut Histogram) -> Option<(usize, usize)> {
        freq.begin(s.n, self.budget).await;
        let epoch = freq.epoch;
        for i in 0..s.n {
            let hash = self.a[s.x + i].hash;
            let entry = freq.slot(hash, self.budget).await;
            if entry.epoch != epoch {
                *entry = Entry {
                    hash,
                    epoch,
                    at: i,
                    ..Entry::default()
                };
            }
            entry.n += 1;
            if i.abs_diff(s.n / 2) < entry.at.abs_diff(s.n / 2) {
                entry.at = i;
            }
        }
        for key in &self.c[s.y..s.y + s.m] {
            let entry = freq.slot(key.hash, self.budget).await;
            if entry.epoch == epoch {
                entry.m += 1;
            }
        }
        let mut best = None;
        for j in 0..s.m {
            let Entry {
                n,
                m,
                at: i,
                epoch: stamp,
                ..
            } = *freq.slot(self.c[s.y + j].hash, self.budget).await;
            if stamp == epoch && n.max(m) <= 64 {
                let score = (n.max(m), i.abs_diff(s.n / 2) + j.abs_diff(s.m / 2), i, j);
                if best.is_none_or(|v| score < v) && self.equal(s.x + i, s.y + j).await {
                    best = Some(score)
                }
            }
        }
        best.map(|(_, _, i, j)| (i, j))
    }
    // Myers' bidirectional edit graph. Each diagonal retains just its furthest
    // reachable x. Odd distances meet on the forward sweep, even on the reverse.
    async fn middle(&self, s: Span) -> Option<(usize, usize)> {
        let (n, m) = (s.n as isize, s.m as isize);
        let delta = n - m;
        let half = (n + m + 1) / 2;
        let index = |k: isize| (half + 1 + k) as usize;
        let mut front = [Vec::new(), Vec::new()];
        for v in &mut front {
            let len = (2 * half + 3) as usize;
            v.reserve_exact(len);
            while v.len() < len {
                self.budget.unit().await;
                v.resize((v.len() + 512).min(len), -1isize)
            }
            v[index(1)] = 0;
        }
        for d in 0..=half {
            for side in 0..2 {
                let reverse = side == 1;
                for k in ((-d).max(d - 2 * m)..=d.min(2 * n - d)).step_by(2) {
                    self.budget.unit().await;
                    let v = &front[side];
                    let mut x = if k == -d || (k != d && v[index(k - 1)] < v[index(k + 1)]) {
                        v[index(k + 1)]
                    } else {
                        v[index(k - 1)] + 1
                    };
                    let mut y = x - k;
                    while x < n && y < m {
                        let (i, j) = if reverse {
                            (n - x - 1, m - y - 1)
                        } else {
                            (x, y)
                        };
                        if !self.equal(s.x + i as usize, s.y + j as usize).await {
                            break;
                        }
                        x += 1;
                        y += 1;
                    }
                    front[side][index(k)] = x;
                    let other = delta - k;
                    let radius = if reverse { d } else { d - 1 };
                    if (delta % 2 == 0) == reverse
                        && other.abs() <= radius
                        && front[1 - side][index(other)] >= n - x
                    {
                        let (i, j) = if reverse { (n - x, m - y) } else { (x, y) };
                        if (i == 0 && j == 0) || (i == n && j == m) {
                            return None;
                        }
                        return Some((i as usize, j as usize));
                    }
                }
            }
        }
        None
    }
}

async fn token<'a>(line: &Key<'a>, range: Range<usize>, b: &Budget) -> Key<'a> {
    let start = line.start + range.start;
    let raw = &line.raw[range];
    let mut hash = DefaultHasher::new();
    for chunk in raw.as_bytes().chunks(BLOCK) {
        b.unit().await;
        hash.write(chunk);
    }
    Key {
        start,
        raw,
        normalized: raw,
        hash: hash.finish(),
    }
}
async fn highlight(
    a: &Key<'_>,
    c: &Key<'_>,
    options: DiffOptions,
    b: &Budget,
    out: &mut Highlights,
) -> Option<IntraLinePair> {
    let mut pair = IntraLinePair {
        base: out.base.len()..out.base.len(),
        target: out.target.len()..out.target.len(),
    };
    let len = a.raw.len() + c.raw.len();
    if len > options.max_intraline_bytes || len > 64 * 1024 {
        return Some(pair);
    }
    let mut tokens = [Vec::new(), Vec::new()];
    let mut total = 0;
    let available = b.bytes.get();
    for (line, keys) in [a, c].into_iter().zip(&mut tokens) {
        // A code word is a run of identifier graphemes. Punctuation, whitespace
        // and emoji stay individual tokens. Charge every cluster before grouping.
        let mut word = None;
        let mut pos = 0;
        while pos < line.raw.len() {
            b.unit().await;
            total += 1;
            if total > options.max_intraline_tokens || total > available / LINE_COST {
                return Some(pair);
            }
            // Scan from a known cluster boundary. If the first cluster
            // reaches the lookahead fence, decline the pair without guessing.
            let rest = &line.raw[pos..];
            let window = &rest[..rest.floor_char_boundary(BLOCK.min(rest.len()))];
            let raw = window.graphemes(true).next()?;
            if raw.len() == window.len() && window.len() < rest.len() {
                return Some(pair);
            }
            if raw.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_') {
                word.get_or_insert(pos);
            } else {
                if let Some(start) = word.take() {
                    keys.push(token(line, start..pos, b).await)
                }
                keys.push(token(line, pos..pos + raw.len(), b).await);
            }
            pos += raw.len();
        }
        if let Some(start) = word {
            keys.push(token(line, start..line.raw.len(), b).await)
        }
    }
    let [left, right] = tokens;
    let seq = Sequences {
        a: &left,
        c: &right,
        budget: b,
    };
    let matches = seq.matches(DiffAlgorithm::Myers).await;
    let (mut x, mut y) = (0, 0);
    for (i, j) in matches.into_iter().chain([(left.len(), right.len())]) {
        b.unit().await;
        let l = range(&left, x..i, a.start + a.raw.len());
        let r = range(&right, y..j, c.start + c.raw.len());
        push_run(&mut out.base, pair.base.start, l, IntraLineKind::Delete);
        push_run(&mut out.target, pair.target.start, r, IntraLineKind::Insert);
        if i < left.len() {
            for (key, runs, first) in [
                (&left[i], &mut out.base, pair.base.start),
                (&right[j], &mut out.target, pair.target.start),
            ] {
                push_run(
                    runs,
                    first,
                    key.start..key.start + key.raw.len(),
                    IntraLineKind::Equal,
                );
            }
        }
        x = i + 1;
        y = j + 1;
    }
    pair.base.end = out.base.len();
    pair.target.end = out.target.len();
    b.reserve((pair.base.len() + pair.target.len()) * 2 * size_of::<IntraLineSpan>())?;
    Some(pair)
}
fn push_run(out: &mut Vec<IntraLineSpan>, first: usize, range: Range<usize>, kind: IntraLineKind) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = out[first..].last_mut()
        && last.kind == kind
    {
        last.range.end = range.end
    } else {
        out.push(IntraLineSpan { range, kind })
    }
}
