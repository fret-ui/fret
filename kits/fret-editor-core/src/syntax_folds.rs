//! Provider-owned structural state. Both the direct and cooperative paths send
//! the same ordered events, including a final event for a trailing empty line.
use super::{FoldKind, HighlightSpan, Kind, StructuralFold, SyntaxProvider, classify_block_header};
use std::collections::BTreeMap;

/// One resumable pass. Callbacks should do bounded work per token or line.
pub trait FoldScanner: Send {
    /// Whether the scanner is at a fresh structural boundary. Opt in only if
    /// skipping a single line bracketed by two fresh boundaries cannot affect
    /// any later event or produce a fold. Stateful providers replay by default.
    fn at_boundary(&self) -> bool {
        false
    }
    /// Starts a logical line with its incoming lexical state and bounded header preview.
    fn begin(
        &mut self,
        line: usize,
        state: u64,
        header: &str,
        comment: Option<&str>,
        brackets: bool,
    );
    /// Consumes one token. `first` is its leading scalar.
    fn token(&mut self, line: usize, span: HighlightSpan, first: char);
    /// Completes a logical line with the outgoing lexical state.
    fn end(&mut self, line: usize, state: u64);
    /// Flushes outstanding runs and transfers the ordered output without sorting.
    fn finish(self: Box<Self>) -> FoldOutput;
}

/// Structural ranges ordered by header. The widest interval wins ties.
#[derive(Default, Debug)]
pub struct FoldOutput(pub(super) BTreeMap<usize, (StructuralFold, ScopeHeaderKind)>);
impl FoldOutput {
    /// Records a completed range, ignoring empty and inverted spans.
    pub fn push(&mut self, fold: StructuralFold) {
        self.push_scoped(
            fold,
            if fold.kind == FoldKind::Function {
                ScopeHeaderKind::Function
            } else {
                ScopeHeaderKind::Block
            },
        );
    }
    pub(super) fn push_scoped(&mut self, fold: StructuralFold, scope: ScopeHeaderKind) {
        let r = fold.range;
        if r.start_line < r.end_line {
            let entry = self.0.entry(r.start_line).or_insert((fold, scope));
            // Prefer a specific semantic kind over a generic block on equal ranges.
            let priority = |kind| match kind {
                FoldKind::Function => 0,
                FoldKind::Imports => 1,
                FoldKind::Comment => 2,
                FoldKind::Array => 3,
                FoldKind::Block => 4,
            };
            if r.end_line > entry.0.range.end_line
                || (r.end_line == entry.0.range.end_line
                    && priority(fold.kind) < priority(entry.0.kind))
            {
                *entry = (fold, scope);
            }
        }
    }
}
#[derive(Debug)]
struct Opener {
    line: usize,
    kind: FoldKind,
    previous: [Option<usize>; 2],
    scope: ScopeHeaderKind,
}
/// Persistent lexical and structural state across logical lines of a syntax pass.
#[derive(Debug, Default)]
pub struct LineGrammar {
    state: u64,
    folds: FoldOutput,
    stack: Vec<Opener>,
    tops: [Option<usize>; 2],
    header: FoldKind,
    scope: ScopeHeaderKind,
    saw_comment: bool,
    block_comment_start: Option<usize>,
    line_comment_run: Option<(usize, usize)>,
    import_run: Option<(usize, usize)>,
}
impl LineGrammar {
    /// Processes a complete line for synchronous consumers.
    pub fn scan<G: SyntaxProvider + ?Sized>(
        &mut self,
        grammar: &G,
        line: usize,
        text: &str,
        emit: &mut dyn FnMut(HighlightSpan),
    ) {
        self.begin(
            line,
            self.state,
            text.trim_start_matches([' ', '\t']),
            grammar.line_comment(),
            !grammar.bracket_pairs().is_empty(),
        );
        let state = grammar.tokenize_line(text, self.state, &mut |span| {
            emit(span);
            if let Some(first) = text.get(span.range()).and_then(|s| s.chars().next()) {
                self.token(line, span, first);
            }
        });
        self.end(line, state);
    }
    /// Flushes outstanding runs in document order.
    pub fn finish(self) -> Vec<StructuralFold> {
        FoldScanner::finish(Box::new(self))
            .0
            .into_values()
            .map(|(fold, _)| fold)
            .collect()
    }
    fn flush_comments(&mut self) {
        if let Some((a, b)) = self.line_comment_run.take()
            && b - a >= 2
        {
            self.folds
                .push(StructuralFold::new(a, b, FoldKind::Comment));
        }
    }
    fn flush_imports(&mut self) {
        if let Some((a, b)) = self.import_run.take() {
            self.folds
                .push(StructuralFold::new(a, b, FoldKind::Imports));
        }
    }
}
impl FoldScanner for LineGrammar {
    fn at_boundary(&self) -> bool {
        self.stack.is_empty()
            && self.block_comment_start.is_none()
            && self.line_comment_run.is_none()
            && self.import_run.is_none()
    }
    fn begin(
        &mut self,
        line: usize,
        state: u64,
        header: &str,
        comment: Option<&str>,
        brackets: bool,
    ) {
        self.state = state;
        self.saw_comment = false;
        self.header = classify_block_header(header);
        self.scope = ScopeHeaderKind::classify(header, self.header);
        if state == 0 && comment.is_some_and(|prefix| header.starts_with(prefix)) {
            self.line_comment_run.get_or_insert((line, line)).1 = line;
        } else {
            self.flush_comments();
        }
        if brackets
            && state == 0
            && self.stack.is_empty()
            && ["import ", "use ", "pub use ", "from "]
                .iter()
                .any(|p| header.starts_with(p))
        {
            self.import_run.get_or_insert((line, line)).1 = line;
        } else if !header.is_empty() {
            self.flush_imports();
        }
    }
    fn token(&mut self, line: usize, span: HighlightSpan, first: char) {
        self.saw_comment |= span.kind == Kind::Comment;
        if !matches!(span.kind, Kind::Punctuation | Kind::Operator) {
            return;
        }
        let slot = usize::from(matches!(first, '[' | ']'));
        match first {
            '{' | '[' => {
                let kind = if slot == 0 {
                    self.header
                } else {
                    FoldKind::Array
                };
                self.stack.push(Opener {
                    line,
                    kind,
                    previous: self.tops,
                    scope: self.scope,
                });
                self.tops[slot] = Some(self.stack.len() - 1);
            }
            '}' | ']' => {
                if let Some(i) = self.tops[slot] {
                    // Restore both top links, discarding crossing inner structures in O(1).
                    let opener = &self.stack[i];
                    self.tops = opener.previous;
                    self.folds.push_scoped(
                        StructuralFold::new(opener.line, line, opener.kind),
                        opener.scope,
                    );
                    self.stack.truncate(i);
                }
            }
            _ => {}
        }
    }
    fn end(&mut self, line: usize, next: u64) {
        if self.state == 0 && next != 0 && self.saw_comment {
            self.block_comment_start = Some(line);
        } else if self.state != 0
            && next == 0
            && let Some(start) = self.block_comment_start.take()
        {
            self.folds
                .push(StructuralFold::new(start, line, FoldKind::Comment));
        }
        self.state = next;
    }
    fn finish(mut self: Box<Self>) -> FoldOutput {
        self.flush_comments();
        self.flush_imports();
        self.folds
    }
}

/// Semantic kind of a multiline declaration, in tie-breaking order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[non_exhaustive]
pub enum ScopeHeaderKind {
    /// Module or namespace.
    Module,
    /// Type or implementation.
    Type,
    /// Function or method.
    Function,
    /// Component or design system declaration.
    Component,
    /// Other structural block.
    #[default]
    Block,
}
/// Inclusive line interval in a syntax snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScopeHeader {
    /// Line to pin.
    pub header_line: usize,
    /// Last line belonging to the scope.
    pub end_line: usize,
    /// Declaration category.
    pub kind: ScopeHeaderKind,
}
impl ScopeHeader {
    /// Constructs an inclusive line interval.
    pub const fn new(header_line: usize, end_line: usize, kind: ScopeHeaderKind) -> Self {
        Self {
            header_line,
            end_line,
            kind,
        }
    }
    pub(super) fn from_fold(fold: StructuralFold, kind: ScopeHeaderKind) -> Option<Self> {
        (!matches!(fold.kind, FoldKind::Comment | FoldKind::Imports)).then_some(Self::new(
            fold.range.start_line,
            fold.range.end_line,
            kind,
        ))
    }
}
impl ScopeHeaderKind {
    fn classify(text: &str, fold: FoldKind) -> Self {
        let keyword = text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .find(|s| {
                !matches!(
                    *s,
                    "" | "pub"
                        | "public"
                        | "private"
                        | "export"
                        | "async"
                        | "unsafe"
                        | "crate"
                        | "static"
                        | "final"
                )
            });
        use ScopeHeaderKind::*;
        match keyword {
            Some("mod" | "namespace") => Module,
            Some("struct" | "enum" | "trait" | "impl" | "class" | "interface") => Type,
            Some("fn" | "def" | "func" | "function") => Function,
            Some("component" | "skin" | "theme" | "tokens") => Component,
            _ if fold == FoldKind::Function => Function,
            _ => Block,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopeEntry {
    header: ScopeHeader,
    parent: Option<u32>,
    depth: u16,
    line_depth: u16,
}
/// Immutable preorder index shared by all views of one syntax publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeHeaderIndex {
    rope_id: crate::RopeId,
    entries: std::sync::Arc<Vec<ScopeEntry>>,
    max_end_line: usize,
}
impl ScopeHeaderIndex {
    /// Canonicalize arbitrary provider order, dropping duplicates and crossings.
    pub fn from_headers(
        rope_id: crate::RopeId,
        headers: impl IntoIterator<Item = ScopeHeader>,
    ) -> Self {
        let mut headers: Vec<_> = headers
            .into_iter()
            .filter(|h| h.header_line < h.end_line)
            .collect();
        headers.sort_unstable_by_key(|h| (h.header_line, std::cmp::Reverse(h.end_line), h.kind));
        headers.dedup_by_key(|h| (h.header_line, h.end_line));
        let mut stack = ScopeStack::default();
        for header in headers {
            stack.push(header);
        }
        stack.finish(rope_id)
    }
    /// Snapshot identity.
    pub fn rope_id(&self) -> crate::RopeId {
        self.rope_id
    }
    /// Canonical preorder.
    pub fn headers(&self) -> impl ExactSizeIterator<Item = ScopeHeader> + '_ {
        self.entries.iter().map(|e| e.header)
    }
    /// Return the outermost `max_depth` scopes containing the given line.
    pub fn enclosing_scopes(&self, line: usize, max_depth: usize, out: &mut Vec<ScopeHeader>) {
        out.clear();
        let mut at = self
            .entries
            .partition_point(|s| s.header.header_line <= line)
            .checked_sub(1);
        while let Some(i) = at {
            let e = &self.entries[i];
            if line <= e.header.end_line && usize::from(e.depth) < max_depth {
                out.push(e.header);
            }
            at = e.parent.map(|i| i as usize);
        }
        out.reverse();
    }
    /// Collect distinct header lines in outermost-first order. Repeated
    /// declarations on one line consume just one projection slot.
    pub fn enclosing_header_lines(&self, line: usize, limit: usize, out: &mut Vec<ScopeHeader>) {
        out.clear();
        let mut at = self
            .entries
            .partition_point(|e| e.header.header_line <= line)
            .checked_sub(1);
        while let Some(i) = at {
            let e = &self.entries[i];
            if line <= e.header.end_line && usize::from(e.line_depth) < limit {
                if out
                    .last()
                    .is_some_and(|s| s.header_line == e.header.header_line)
                {
                    out.pop();
                }
                out.push(e.header);
            }
            at = e.parent.map(|j| j as usize);
        }
        out.reverse();
    }
    /// Rebase line anchors and discard deleted declarations and collapsed intervals.
    pub fn map(&self, old: &crate::Rope, new: &crate::Rope, desc: &crate::ChangeDesc) -> Self {
        let runs = desc.line_runs_inline(old, new, false);
        self.map_with_runs(old, new, desc, runs.as_deref())
    }
    pub(crate) fn map_with_runs(
        &self,
        old: &crate::Rope,
        new: &crate::Rope,
        desc: &crate::ChangeDesc,
        runs: Option<&[(std::ops::Range<usize>, std::ops::Range<usize>)]>,
    ) -> Self {
        self.map_with_runs_budgeted(old, new, desc, runs, &mut || true)
            .expect("unlimited scope remap cannot cancel")
    }
    pub(crate) fn map_with_runs_budgeted(
        &self,
        old: &crate::Rope,
        new: &crate::Rope,
        desc: &crate::ChangeDesc,
        runs: Option<&[(std::ops::Range<usize>, std::ops::Range<usize>)]>,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<Self> {
        use crate::MapAssoc::{After, Before};
        if !checkpoint() {
            return None;
        }
        if self.rope_id != old.id()
            || desc.length() != old.len_bytes()
            || desc.new_length() != new.len_bytes()
        {
            return Some(Self::from_headers(new.id(), []));
        }
        if self.entries.is_empty() {
            return Some(Self {
                rope_id: new.id(),
                entries: self.entries.clone(),
                max_end_line: 0,
            });
        }
        let old_lines = old.line_count();
        // Zero-line-delta fast path: when every changed run preserves its exact
        // line interval and covers only a few lines, check only the O(log N + depth)
        // scopes whose header or closing line falls inside a changed run.
        if let Some(runs) = runs
            && self.max_end_line < old_lines
            && desc.sections().len() <= 64
            && runs.len() <= 16
            && runs.iter().all(|(o, n)| o == n)
            && runs.iter().map(|(o, _)| o.len()).sum::<usize>() <= 16
        {
            let mut unchanged = true;
            'check: for (o, _) in runs {
                if !checkpoint() {
                    return None;
                }
                let first_idx = self
                    .entries
                    .partition_point(|e| e.header.header_line < o.start);
                for (i, e) in self.entries[first_idx..].iter().enumerate() {
                    if i & 63 == 63 && !checkpoint() {
                        return None;
                    }
                    if e.header.header_line >= o.end {
                        break;
                    }
                    let Some(header) = old.line_range(e.header.header_line) else {
                        unchanged = false;
                        break 'check;
                    };
                    let mut c_iter = desc.iter_changed_ranges();
                    let covering = c_iter.find(|c| c.old_to > header.start);
                    let mapped_first = if let Some(c) =
                        covering.filter(|c| c.old_from <= header.start && c.old_to >= header.end)
                    {
                        let line = new.byte_to_line(c.new_from)
                            + (e.header.header_line - old.byte_to_line(c.old_from));
                        let Some(content) = new.line_content_range(line) else {
                            unchanged = false;
                            break 'check;
                        };
                        if content.start.max(c.new_from) >= content.end.min(c.new_to) {
                            unchanged = false;
                            break 'check;
                        }
                        line
                    } else {
                        new.byte_to_line(desc.map_pos(header.start, After))
                    };
                    if mapped_first != e.header.header_line {
                        unchanged = false;
                        break 'check;
                    }
                }
                for line in o.clone() {
                    let mut at = self
                        .entries
                        .partition_point(|e| e.header.header_line <= line)
                        .checked_sub(1);
                    let mut depth_steps = 0usize;
                    while let Some(i) = at {
                        if depth_steps & 63 == 63 && !checkpoint() {
                            return None;
                        }
                        depth_steps += 1;
                        let e = &self.entries[i];
                        if e.header.end_line == line {
                            let Some(content) = old.line_content_range(line) else {
                                unchanged = false;
                                break 'check;
                            };
                            let before = desc.map_pos(content.end, Before);
                            let after = desc.map_pos(content.end, After);
                            let last = new.byte_to_line(after);
                            let covering =
                                desc.iter_changed_ranges().find(|c| c.old_to > content.end);
                            let ending = before < after
                                && new.line_start_byte(last) == Some(after)
                                && covering.is_some_and(|c| {
                                    c.old_from <= content.end
                                        && old.line_start_byte(line + 1) == Some(c.old_to)
                                });
                            if last - usize::from(ending) != line {
                                unchanged = false;
                                break 'check;
                            }
                        }
                        at = e.parent.map(|j| j as usize);
                    }
                }
            }
            if unchanged {
                return Some(Self {
                    rope_id: new.id(),
                    entries: self.entries.clone(),
                    max_end_line: self.max_end_line,
                });
            }
        }
        let index = crate::ChangeMapIndex::from_desc_budgeted(desc, &mut *checkpoint)?;
        let mut run_deltas: Vec<(usize, usize, isize)> = Vec::new();
        if let Some(runs) = runs {
            run_deltas.reserve(runs.len());
            let mut delta = 0isize;
            for (i, (o, n)) in runs.iter().enumerate() {
                if i & 63 == 63 && !checkpoint() {
                    return None;
                }
                delta += n.len() as isize - o.len() as isize;
                run_deltas.push((o.start, o.end, delta));
            }
        }
        let lookup_untouched_line = |line: usize| -> Option<usize> {
            if run_deltas.is_empty() {
                return None;
            }
            let i = run_deltas.partition_point(|&(_, end, _)| end <= line);
            run_deltas
                .get(i)
                .is_none_or(|&(start, _, _)| line < start)
                .then(|| {
                    let delta = if i == 0 { 0 } else { run_deltas[i - 1].2 };
                    line.wrapping_add_signed(delta)
                })
        };
        // Canonical intervals never cross. Popping in postorder sorts closing
        // anchors in linear time even for deeply nested declarations.
        let mut mapped = Vec::with_capacity(self.entries.len());
        let mut open: Vec<(usize, usize)> = Vec::new();
        let close = |(line, header_idx): (usize, usize), headers: &mut Vec<ScopeHeader>| {
            if line >= old_lines {
                return;
            }
            if let Some(shifted) = lookup_untouched_line(line) {
                headers[header_idx].end_line = shifted;
                return;
            }
            let Some(content) = old.line_content_range(line) else {
                return;
            };
            let before = index.map_pos(content.end, Before);
            let after = index.map_pos(content.end, After);
            let last = new.byte_to_line(after);
            // A replacement ending in a line break may include the closing
            // content too. Keep the inclusive anchor on its last replaced line.
            let ci = index.ranges().partition_point(|c| c.old_to <= content.end);
            let ending = before < after
                && new.line_start_byte(last) == Some(after)
                && index.ranges().get(ci).is_some_and(|c| {
                    c.old_from <= content.end && old.line_start_byte(line + 1) == Some(c.old_to)
                });
            headers[header_idx].end_line = last - usize::from(ending);
        };
        let mut pop_ops = 0usize;
        for (idx, h) in self.headers().enumerate() {
            if idx & 63 == 63 && !checkpoint() {
                return None;
            }
            while open.last().is_some_and(|&(end, _)| end < h.header_line) {
                pop_ops += 1;
                if pop_ops & 63 == 0 && !checkpoint() {
                    return None;
                }
                close(open.pop().unwrap(), &mut mapped);
            }
            if h.header_line >= old_lines {
                continue;
            }
            let first = if let Some(line) = lookup_untouched_line(h.header_line) {
                line
            } else {
                let Some(header) = old.line_range(h.header_line) else {
                    continue;
                };
                let ci = index.ranges().partition_point(|c| c.old_to <= header.start);
                if let Some(c) = index
                    .ranges()
                    .get(ci)
                    .filter(|c| c.old_from <= header.start && c.old_to >= header.end)
                {
                    // Adjacent replacements may coalesce a preceding terminator
                    // into the same section. Preserve the declaration's relative line.
                    let line = new.byte_to_line(c.new_from)
                        + (h.header_line - old.byte_to_line(c.old_from));
                    let Some(content) = new.line_content_range(line) else {
                        continue;
                    };
                    if content.start.max(c.new_from) >= content.end.min(c.new_to) {
                        continue;
                    }
                    line
                } else {
                    new.byte_to_line(index.map_pos(header.start, After))
                }
            };
            open.push((h.end_line, mapped.len()));
            mapped.push(ScopeHeader::new(first, 0, h.kind));
        }
        for (idx, entry) in open.into_iter().rev().enumerate() {
            if idx & 63 == 63 && !checkpoint() {
                return None;
            }
            close(entry, &mut mapped);
        }
        // Monotone rebasing preserves preorder for surviving intervals. Resolve
        // ties created by collapsed lines without sorting all headers again.
        let mut stack = ScopeStack::default();
        for (idx, header) in mapped.into_iter().enumerate() {
            if idx & 63 == 63 && !checkpoint() {
                return None;
            }
            if header.header_line >= header.end_line {
                continue;
            }
            if let Some(last) = stack.entries.last_mut()
                && last.header.header_line == header.header_line
                && last.header.end_line == header.end_line
            {
                last.header.kind = last.header.kind.min(header.kind);
            } else {
                stack.push(header);
            }
        }
        Some(stack.finish(new.id()))
    }
    pub(super) fn with_endings(&self, new: &crate::Rope) -> Self {
        Self {
            rope_id: new.id(),
            entries: self.entries.clone(),
            max_end_line: self.max_end_line,
        }
    }
    /// Splices `patch` (strictly inside `line_range`) into `self` in linear entry copy time
    /// without re-sorting. Returns `None` if any existing scope crosses `line_range` boundaries
    /// or any patch scope escapes `line_range`.
    pub(crate) fn splice_budgeted(
        &self,
        line_range: std::ops::Range<usize>,
        patch: &Self,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Self>, ()> {
        if !checkpoint() {
            return Err(());
        }
        if self.rope_id != patch.rope_id || line_range.start > line_range.end {
            return Ok(None);
        }
        for (i, e) in patch.entries.iter().enumerate() {
            if i & 255 == 255 && !checkpoint() {
                return Err(());
            }
            if e.header.header_line < line_range.start || e.header.end_line >= line_range.end {
                return Ok(None);
            }
        }
        let prefix_len = self
            .entries
            .partition_point(|e| e.header.header_line < line_range.start);
        // Any prefix scope crossing `line_range.start` must lie on the ancestor chain
        // of the last entry before `line_range.start`.
        let mut at = prefix_len.checked_sub(1);
        let mut steps = 0usize;
        while let Some(i) = at {
            if steps & 255 == 255 && !checkpoint() {
                return Err(());
            }
            steps += 1;
            let e = &self.entries[i];
            if e.header.end_line >= line_range.start {
                return Ok(None);
            }
            at = e.parent.map(|p| p as usize);
        }
        let suffix_start = self
            .entries
            .partition_point(|e| e.header.header_line < line_range.end);
        let mut at = suffix_start.checked_sub(1);
        let mut steps = 0usize;
        while let Some(i) = at {
            if steps & 255 == 255 && !checkpoint() {
                return Err(());
            }
            steps += 1;
            let e = &self.entries[i];
            if e.header.end_line >= line_range.end {
                return Ok(None);
            }
            at = e.parent.map(|p| p as usize);
        }
        let total = prefix_len + patch.entries.len() + (self.entries.len() - suffix_start);
        if u32::try_from(total).is_err() {
            return Ok(None);
        }
        let mut entries = Vec::with_capacity(total);
        let mut max_end_line = 0usize;
        for (i, e) in self.entries[..prefix_len].iter().enumerate() {
            if i & 255 == 255 && !checkpoint() {
                return Err(());
            }
            max_end_line = max_end_line.max(e.header.end_line);
            entries.push(e.clone());
        }
        let prefix_u32 = prefix_len as u32;
        for (i, e) in patch.entries.iter().enumerate() {
            if i & 255 == 255 && !checkpoint() {
                return Err(());
            }
            max_end_line = max_end_line.max(e.header.end_line);
            entries.push(ScopeEntry {
                header: e.header,
                parent: e.parent.map(|p| p + prefix_u32),
                depth: e.depth,
                line_depth: e.line_depth,
            });
        }
        let shift = (prefix_len + patch.entries.len()) as isize - suffix_start as isize;
        for (i, e) in self.entries[suffix_start..].iter().enumerate() {
            if i & 255 == 255 && !checkpoint() {
                return Err(());
            }
            max_end_line = max_end_line.max(e.header.end_line);
            entries.push(ScopeEntry {
                header: e.header,
                parent: e.parent.map(|p| (p as isize + shift) as u32),
                depth: e.depth,
                line_depth: e.line_depth,
            });
        }
        Ok(Some(Self {
            rope_id: self.rope_id,
            entries: std::sync::Arc::new(entries),
            max_end_line,
        }))
    }
}

// The parent chain itself is the stack. Sorted grammar output can be consumed
// one charged interval at a time, without sorting at publication.
#[derive(Default)]
pub(super) struct ScopeStack {
    entries: Vec<ScopeEntry>,
    parent: Option<u32>,
    max_end_line: usize,
}
impl ScopeStack {
    pub(super) fn push(&mut self, header: ScopeHeader) {
        let mut depth = 0;
        let mut line_depth = 0;
        while let Some(i) = self.parent {
            let p = &self.entries[i as usize];
            if p.header.end_line >= header.header_line {
                if header.end_line > p.header.end_line || p.depth == u16::MAX {
                    return;
                }
                depth = p.depth + 1;
                line_depth = p.line_depth + u16::from(p.header.header_line != header.header_line);
                break;
            }
            self.parent = p.parent;
        }
        if let Ok(id) = u32::try_from(self.entries.len()) {
            self.max_end_line = self.max_end_line.max(header.end_line);
            self.entries.push(ScopeEntry {
                header,
                parent: self.parent,
                depth,
                line_depth,
            });
            self.parent = Some(id);
        }
    }
    pub(super) fn finish(self, rope_id: crate::RopeId) -> ScopeHeaderIndex {
        ScopeHeaderIndex {
            rope_id,
            entries: std::sync::Arc::new(self.entries),
            max_end_line: self.max_end_line,
        }
    }
}

#[cfg(test)]
#[test]
fn nested_scope_mapping_sweeps_sections_once_per_endpoint_stream() {
    use crate::{ChangeSet, Rope, TextEdit, change::SECTION_VISITS};
    let n = 2048;
    let old = Rope::from_text(&"x\n".repeat(n * 2));
    let index = ScopeHeaderIndex::from_headers(
        old.id(),
        (0..n).map(|i| ScopeHeader::new(i, 2 * n - 1 - i, ScopeHeaderKind::Block)),
    );
    let changes = ChangeSet::from_edits(
        old.len_bytes(),
        (0..n).map(|i| TextEdit::insert(i * 2, "y")),
    )
    .unwrap();
    let mut new = old.clone();
    new.apply_change_set(&changes).unwrap();
    SECTION_VISITS.with(|v| v.set(0));
    assert!(
        index
            .map(&old, &new, changes.desc())
            .headers()
            .eq(index.headers())
    );
    assert!(SECTION_VISITS.with(|v| v.get()) <= 8 * n);
}

#[cfg(test)]
#[test]
fn scope_map_fast_paths_match_unaccelerated_reference() {
    use crate::{ChangeSet, Rope, TextEdit};
    let text = "mod a {\n    fn f() {\n        let x = 1;\n    }\n    fn g() {\n        let y = 2;\n    }\n}\n";
    let old = Rope::from_text(text);
    let headers = [
        ScopeHeader::new(0, 7, ScopeHeaderKind::Module),
        ScopeHeader::new(1, 3, ScopeHeaderKind::Function),
        ScopeHeader::new(4, 6, ScopeHeaderKind::Function),
    ];
    let index = ScopeHeaderIndex::from_headers(old.id(), headers);
    let cases = [
        // Same-line interior edit -> zero-alloc Arc reuse fast path
        vec![TextEdit::insert(text.find("let x").unwrap() + 5, "_v2")],
        // Same-line edit on scope header line (content survives)
        vec![TextEdit::insert(text.find("fn f").unwrap() + 4, "_renamed")],
        // Same-line edit on closing brace line
        vec![TextEdit::insert(
            text.find("    }\n    fn g").unwrap() + 5,
            " // end",
        )],
        // Full header line content wiped -> drops that scope
        vec![TextEdit::replace(
            old.line_range(1).unwrap().start,
            old.line_range(1).unwrap().end,
            "\n",
        )],
        // Multi-line insert before both functions -> shifts via line_runs cursor
        vec![TextEdit::insert(
            old.line_start_byte(1).unwrap(),
            "// a\n// b\n",
        )],
        // Multi-line deletion collapsing first function
        vec![TextEdit::delete(
            old.line_start_byte(1).unwrap(),
            old.line_start_byte(4).unwrap(),
        )],
        // Disjoint multi-edit across header and body
        vec![
            TextEdit::insert(old.line_start_byte(2).unwrap(), "    "),
            TextEdit::insert(old.line_start_byte(5).unwrap(), "// note\n"),
        ],
    ];
    for (idx, edits) in cases.into_iter().enumerate() {
        let cs = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        let fast = index.map(&old, &new, cs.desc());
        let reference = index.map_with_runs(&old, &new, cs.desc(), None);
        assert_eq!(fast, reference, "case {idx} diverged from reference");
        if idx <= 2 {
            assert!(
                std::sync::Arc::ptr_eq(&index.entries, &fast.entries),
                "case {idx} should reuse ScopeEntry Arc on unchanged same-line edit"
            );
            let alloc = allocation_counter::measure(|| {
                let mapped = index.map(&old, &new, cs.desc());
                assert!(std::sync::Arc::ptr_eq(&index.entries, &mapped.entries));
            });
            assert_eq!(
                alloc.bytes_total, 0,
                "public ScopeHeaderIndex::map fast path case {idx} must allocate 0 bytes"
            );
        }
    }
    // Up to 16 disjoint same-line runs stay inline with zero heap allocation on ScopeHeaderIndex::map.
    let mut wide = String::new();
    for i in 0..40 {
        wide.push_str(&format!("line_{i:02}_body\n"));
    }
    let wide_old = Rope::from_text(&wide);
    let wide_index = ScopeHeaderIndex::from_headers(
        wide_old.id(),
        [ScopeHeader::new(0, 39, ScopeHeaderKind::Module)],
    );
    for run_count in [8usize, 9, 16] {
        let edits: Vec<_> = (0..run_count)
            .map(|i| {
                let line = i * 2 + 1;
                TextEdit::insert(wide_old.line_start_byte(line).unwrap() + 4, "X")
            })
            .collect();
        let cs = ChangeSet::from_edits(wide_old.len_bytes(), edits).unwrap();
        let mut wide_new = wide_old.clone();
        wide_new.apply_change_set(&cs).unwrap();
        let alloc = allocation_counter::measure(|| {
            let mapped = wide_index.map(&wide_old, &wide_new, cs.desc());
            assert!(std::sync::Arc::ptr_eq(&wide_index.entries, &mapped.entries));
        });
        assert_eq!(
            alloc.bytes_total, 0,
            "public ScopeHeaderIndex::map with {run_count} disjoint unchanged runs must allocate 0 bytes"
        );
    }
}
