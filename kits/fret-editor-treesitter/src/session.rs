//! Per-document parsing and budgeted capture extraction.
use super::{
    HighlightSpan, IncrementalSyntaxSession, Rope, StepBudget, StepResult, TreeSitterLanguageConfig,
};
use fret_editor_core::{
    ChangeDesc, ChangeMapIndex, ChangedRange, DocumentSyntaxBuilder, FoldKind, MapAssoc, RopeId,
    SelectionExpansion, StructuralFold, SyntaxPassResult, SyntaxSpliceOutcome,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt,
    ops::{ControlFlow, Range},
    sync::Arc,
    sync::mpsc::{self, Receiver, Sender, SyncSender},
};
use streaming_iterator::StreamingIterator;
use tree_sitter::{
    InputEdit, Node, ParseOptions, ParseState, Parser, Point, QueryCursor, QueryCursorOptions,
    QueryCursorState, Tree,
};

fn point(rope: &Rope, byte: usize) -> Point {
    let (row, column) = rope.byte_to_lf_point(byte);
    Point::new(row, column)
}

// Apply left to right. The prefix already belongs to the new snapshot, while
// the replaced extent still belongs to the old one. Only its first row shifts
// horizontally. Each of the four lookups descends the rope once.
fn input_edit(old: &Rope, new: &Rope, r: ChangedRange) -> InputEdit {
    let from = point(old, r.old_from);
    let to = point(old, r.old_to);
    let start = point(new, r.new_from);
    let rows = to.row - from.row;
    InputEdit {
        start_byte: r.new_from,
        old_end_byte: r.new_from + (r.old_to - r.old_from),
        new_end_byte: r.new_to,
        start_position: start,
        old_end_position: Point::new(
            start.row + rows,
            if rows == 0 {
                start.column + (to.column - from.column)
            } else {
                to.column
            },
        ),
        new_end_position: point(new, r.new_to),
    }
}

// QueryMatches borrows a native cursor and is !Send. A finite pass keeps its
// entire call stack on one worker. Only owned data crosses the channel. The
// worker parks inside callbacks, so resuming never restarts a predicate or
// traverses an ancestor twice. Unlimited passes run inline on the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Parse,
    Highlights,
    Folds,
    Scopes,
    Brackets,
    Publish,
}
#[derive(Debug, Default, Clone, Copy)]
struct Progress {
    stage: Stage,
    high_water: usize,
    predicate_bytes: usize,
    bytes: usize,
    lines: usize,
    operations: usize,
}
struct Completed {
    parser: Parser,
    tree: Tree,
    publication: Arc<Publication>,
    #[cfg(test)]
    spliced: bool,
    #[cfg(test)]
    splice_fallback: Option<&'static str>,
}
struct Publication {
    pass: SyntaxPassResult,
    pairs: Arc<BTreeMap<usize, usize>>,
    root_matched: bool,
}
#[derive(Clone)]
struct IncrementalBase {
    rope: Rope,
    publication: Arc<Publication>,
    composed: Arc<ChangeDesc>,
}
#[derive(Default)]
struct RetiredGarbage {
    publications: Vec<Arc<Publication>>,
    tree: Option<Tree>,
    parser: Option<Parser>,
}
impl RetiredGarbage {
    fn is_empty(&self) -> bool {
        self.publications.is_empty() && self.tree.is_none() && self.parser.is_none()
    }
}
enum WorkerMsg {
    Grant(StepBudget),
    Retire(RetiredGarbage),
}
enum Reply {
    Yielded(Progress),
    Done(Box<Completed>, Progress),
}
struct Worker {
    grants: Sender<WorkerMsg>,
    replies: Receiver<Reply>,
    running: bool,
    #[cfg(test)]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    retired_on: Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>,
}
struct Port {
    grants: Receiver<WorkerMsg>,
    replies: SyncSender<Reply>,
}
struct Meter {
    port: Option<Port>,
    remaining: StepBudget,
    progress: Progress,
    line: Option<usize>,
    cancelled: bool,
}
impl Meter {
    fn new(port: Option<Port>) -> Self {
        Self {
            port,
            remaining: StepBudget::new(0, 0, 0),
            progress: Progress::default(),
            line: None,
            cancelled: false,
        }
    }
    fn refill(&mut self) -> bool {
        let Some(port) = &self.port else { return true };
        let budget = match port.grants.recv() {
            Ok(WorkerMsg::Grant(budget)) => budget,
            Ok(WorkerMsg::Retire(more)) => {
                drop(more);
                self.cancelled = true;
                return false;
            }
            Err(_) => {
                self.cancelled = true;
                return false;
            }
        };
        // A byte-only or line-only grant must also bound CPU-only stages.
        self.remaining = StepBudget::new(
            budget.max_lines,
            budget.max_bytes,
            budget
                .max_steps
                .min(budget.max_bytes)
                .min(budget.max_lines.saturating_mul(256)),
        );
        self.line = None;
        self.progress.operations = 0;
        self.progress.predicate_bytes = 0;
        self.progress.bytes = 0;
        self.progress.lines = 0;
        true
    }
    fn charge(&mut self, line: Option<usize>, reading: bool) -> bool {
        let Some(port) = &self.port else {
            return true;
        };
        if self.cancelled {
            return false;
        }
        let exhausted = self.remaining.max_steps == 0
            || (reading && self.remaining.max_bytes == 0)
            || (line.is_some() && line != self.line && self.remaining.max_lines == 0);
        if exhausted
            && (port.replies.send(Reply::Yielded(self.progress)).is_err() || !self.refill())
        {
            self.cancelled = true;
            return false;
        }
        self.remaining.max_steps -= 1;
        self.progress.operations += 1;
        if line.is_some() && line != self.line {
            self.remaining.max_lines -= 1;
            self.progress.lines += 1;
            self.line = line;
        }
        true
    }
    // A parser refill must include at least one complete scalar. Charge a
    // split scalar over successive grants before exposing it to the decoder.
    fn read<'a>(&mut self, rope: &'a Rope, at: usize, end: usize) -> &'a [u8] {
        if at >= end {
            return &[];
        }
        let chunk = rope.byte_chunk_at(at);
        let limit = chunk.len().min(end - at);
        if self.port.is_none() {
            return &chunk[..limit];
        }
        let line = rope.byte_to_line(at);
        if !self.charge(Some(line), true) {
            return &[];
        }
        let mut len = limit.min(self.remaining.max_bytes);
        if let Some(next) = rope.line_start_byte(line + 1) {
            len = len.min(next - at);
        }
        if self.progress.stage == Stage::Parse {
            while len > 0 && chunk.get(len).is_some_and(|b| b & 0xc0 == 0x80) {
                len -= 1;
            }
            if len == 0 {
                len = rope.char_at(at).map_or(1, char::len_utf8).min(limit);
            }
        }
        let mut charged = 0;
        loop {
            let n = (len - charged).min(self.remaining.max_bytes);
            self.remaining.max_bytes -= n;
            self.progress.bytes += n;
            charged += n;
            if self.progress.stage == Stage::Parse {
                self.progress.high_water = self.progress.high_water.max(at + charged);
            } else {
                self.progress.predicate_bytes += n;
            }
            if charged == len {
                return &chunk[..len];
            }
            if !self.charge(Some(line), true) {
                return &[];
            }
        }
    }
}
struct Job {
    config: Arc<TreeSitterLanguageConfig>,
    parser: Parser,
    rope: Rope,
}
enum ExtractOutcome {
    Cancelled,
    BoundaryCrossed,
    Ready(SyntaxPassResult, BTreeMap<usize, usize>),
}

struct DirtySpan {
    bytes: Range<usize>,
    lines: Range<usize>,
}

/// Maximum same-line top-level sibling hops before conservatively falling back
/// to a metered full-document query (prevents O(N^2) work on flat extra-node roots).
const MAX_SAME_LINE_SIBLING_HOPS: usize = 64;

/// Advances `byte` across ASCII trivia (`' '`, `'\t'`, `'\r'`, `'\n'`) up to `limit`
/// so `TreeCursor::goto_first_child_for_byte` skips trailing hidden trivia tokens
/// sitting at the right edge of a hidden balanced repeat subtree.
fn skip_ascii_trivia(rope: &Rope, mut byte: usize, limit: usize) -> usize {
    let mut skipped = 0usize;
    while byte < limit && skipped < 128 {
        match rope.byte_at(byte) {
            Some(b' ' | b'\t' | b'\r' | b'\n') => {
                byte += 1;
                skipped += 1;
            }
            _ => break,
        }
    }
    byte
}

fn goto_child_for_byte_skipping_trivia(
    cursor: &mut tree_sitter::TreeCursor<'_>,
    rope: &Rope,
    byte: usize,
    root_end: usize,
) -> bool {
    if cursor.goto_first_child_for_byte(byte).is_some() {
        return true;
    }
    if byte < root_end {
        let next = skip_ascii_trivia(rope, byte, root_end);
        if next > byte && next < root_end && cursor.goto_first_child_for_byte(next).is_some() {
            return true;
        }
    }
    false
}

/// Computes a conservative top-level AST child `(byte_range, line_range)` enclosing every
/// changed range between `old_tree` and `new_tree` plus `composed`. Boundaries are expanded
/// across any top-level sibling sharing a line so line-indexed folds and scope headers remain
/// strictly disjoint. Returns `Err(())` when cancelled by `meter`, or `Ok(None)` when a
/// full-document query is safer or cheaper.
fn dirty_top_level_span(
    rope: &Rope,
    old_tree: &Tree,
    new_tree: &Tree,
    composed: &ChangeDesc,
    meter: &RefCell<Meter>,
) -> Result<Option<DirtySpan>, ()> {
    if !meter.borrow_mut().charge(None, false) {
        return Err(());
    }
    let root = new_tree.root_node();
    let n = root.child_count() as usize;
    if n < 4 || rope.len_bytes() == 0 {
        return Ok(None);
    }
    let mut min_b = usize::MAX;
    let mut max_b = 0usize;
    for (i, r) in old_tree.changed_ranges(new_tree).enumerate() {
        if i & 63 == 63 && !meter.borrow_mut().charge(None, false) {
            return Err(());
        }
        min_b = min_b.min(r.start_byte);
        max_b = max_b.max(r.end_byte);
    }
    for (i, c) in composed.iter_changed_ranges().enumerate() {
        if i & 63 == 63 && !meter.borrow_mut().charge(None, false) {
            return Err(());
        }
        min_b = min_b.min(c.new_from);
        max_b = max_b.max(c.new_to);
    }
    if min_b == usize::MAX {
        return Ok(None);
    }
    let total_bytes = rope.len_bytes();
    let root_end = root.end_byte();
    min_b = min_b.min(total_bytes);
    max_b = max_b.min(total_bytes);

    // Left boundary: locate the first child reaching `min_b` via `TreeCursor` (O(log N) on
    // balanced repeat trees, single-pass on flat extra-node roots) and walk back at most
    // `MAX_SAME_LINE_SIBLING_HOPS` siblings sharing the anchor line.
    let mut left_cursor = root.walk();
    let (d_start, d_start_line) =
        if goto_child_for_byte_skipping_trivia(&mut left_cursor, rope, min_b, root_end) {
            let mut anchor = min_b.min(left_cursor.node().start_byte());
            let mut prev_ok = left_cursor.goto_previous_sibling();
            let mut hops = 0usize;
            while prev_ok {
                if hops >= MAX_SAME_LINE_SIBLING_HOPS {
                    return Ok(None);
                }
                if hops & 15 == 15 && !meter.borrow_mut().charge(None, false) {
                    return Err(());
                }
                hops += 1;
                let prev = left_cursor.node();
                let touches = prev.end_byte() >= min_b;
                let same_line = prev.end_byte() > 0
                    && rope.byte_to_line(prev.end_byte() - 1) == rope.byte_to_line(anchor);
                if touches || same_line {
                    anchor = anchor.min(prev.start_byte());
                    prev_ok = left_cursor.goto_previous_sibling();
                } else {
                    break;
                }
            }
            if prev_ok {
                let end = left_cursor.node().end_byte();
                let line = if end == 0 {
                    0
                } else {
                    rope.byte_to_line(end - 1) + 1
                };
                (end, line)
            } else {
                (0, 0)
            }
        } else if min_b < root_end {
            // Hidden non-whitespace trivia prevented cursor positioning; fall back safely.
            return Ok(None);
        } else {
            // `min_b` lies at or past the last AST child (e.g. EOF deletion or trailing comment).
            let probe = root_end.saturating_sub(1);
            if left_cursor.goto_first_child_for_byte(probe).is_some() {
                let mut hops = 0usize;
                while left_cursor.goto_next_sibling() {
                    if hops >= MAX_SAME_LINE_SIBLING_HOPS {
                        return Ok(None);
                    }
                    hops += 1;
                }
                let mut anchor = min_b;
                let mut ok = true;
                let mut back_hops = 0usize;
                while ok {
                    if back_hops >= MAX_SAME_LINE_SIBLING_HOPS {
                        return Ok(None);
                    }
                    if back_hops & 15 == 15 && !meter.borrow_mut().charge(None, false) {
                        return Err(());
                    }
                    back_hops += 1;
                    let prev = left_cursor.node();
                    let touches = prev.end_byte() >= min_b;
                    let same_line = prev.end_byte() > 0
                        && rope.byte_to_line(prev.end_byte() - 1) == rope.byte_to_line(anchor);
                    if touches || same_line {
                        anchor = anchor.min(prev.start_byte());
                        ok = left_cursor.goto_previous_sibling();
                    } else {
                        break;
                    }
                }
                if ok {
                    let end = left_cursor.node().end_byte();
                    let line = if end == 0 {
                        0
                    } else {
                        rope.byte_to_line(end - 1) + 1
                    };
                    (end, line)
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            }
        };

    // Right boundary: find the first untouched top-level child strictly after `max_b`
    // and strictly on a later line than the last dirty child.
    let mut right_cursor = root.walk();
    let (d_end, d_end_line) =
        if goto_child_for_byte_skipping_trivia(&mut right_cursor, rope, max_b, root_end) {
            let mut anchor_end = max_b;
            let mut has_cur = true;
            let mut hops = 0usize;
            while has_cur && right_cursor.node().start_byte() <= max_b {
                if hops >= MAX_SAME_LINE_SIBLING_HOPS {
                    return Ok(None);
                }
                if hops & 15 == 15 && !meter.borrow_mut().charge(None, false) {
                    return Err(());
                }
                hops += 1;
                anchor_end = anchor_end.max(right_cursor.node().end_byte());
                has_cur = right_cursor.goto_next_sibling();
            }
            while has_cur {
                if hops >= MAX_SAME_LINE_SIBLING_HOPS {
                    return Ok(None);
                }
                if hops & 15 == 15 && !meter.borrow_mut().charge(None, false) {
                    return Err(());
                }
                hops += 1;
                let cur = right_cursor.node();
                let same_line = anchor_end > 0
                    && rope.byte_to_line(cur.start_byte()) == rope.byte_to_line(anchor_end - 1);
                if same_line {
                    anchor_end = anchor_end.max(cur.end_byte());
                    has_cur = right_cursor.goto_next_sibling();
                } else {
                    break;
                }
            }
            if has_cur {
                let start = right_cursor.node().start_byte();
                (start, rope.byte_to_line(start))
            } else {
                (total_bytes, rope.line_count())
            }
        } else if max_b < root_end {
            return Ok(None);
        } else {
            (total_bytes, rope.line_count())
        };

    if d_start > d_end || d_start_line > d_end_line || d_end - d_start > total_bytes / 2 {
        return Ok(None);
    }
    Ok(Some(DirtySpan {
        bytes: d_start..d_end,
        lines: d_start_line..d_end_line,
    }))
}

fn splice_pairs(
    old_pairs: &BTreeMap<usize, usize>,
    desc: &ChangeDesc,
    byte_range: &Range<usize>,
    patch: BTreeMap<usize, usize>,
    meter: &RefCell<Meter>,
) -> Result<Option<Arc<BTreeMap<usize, usize>>>, ()> {
    if !meter.borrow_mut().charge(None, false) {
        return Err(());
    }
    if old_pairs.is_empty() && patch.is_empty() {
        return Ok(Some(Arc::default()));
    }
    let new_len = desc.new_length();
    for (i, (&a, &b)) in patch.iter().enumerate() {
        if i & 63 == 63 && !meter.borrow_mut().charge(None, false) {
            return Err(());
        }
        if a < byte_range.start
            || a >= byte_range.end
            || b < byte_range.start
            || b >= byte_range.end
            || a >= new_len
            || b >= new_len
            || a == b
            || patch.get(&b) != Some(&a)
        {
            return Ok(None);
        }
    }
    let Some(index) =
        ChangeMapIndex::from_desc_budgeted(desc, || meter.borrow_mut().charge(None, false))
    else {
        return Err(());
    };
    let mut out = BTreeMap::new();
    for (i, (&a, &b)) in old_pairs.iter().enumerate() {
        if i & 63 == 63 && !meter.borrow_mut().charge(None, false) {
            return Err(());
        }
        if a == b || old_pairs.get(&b) != Some(&a) {
            return Ok(None);
        }
        let ma = index.map_pos_opt(a, MapAssoc::After);
        let mb = index.map_pos_opt(b, MapAssoc::After);
        let a_recomputed = ma.is_none_or(|p| p >= byte_range.start && p < byte_range.end);
        let b_recomputed = mb.is_none_or(|p| p >= byte_range.start && p < byte_range.end);
        if a_recomputed != b_recomputed {
            return Ok(None);
        }
        if !a_recomputed
            && let (Some(ma), Some(mb)) = (ma, mb)
            && (ma >= new_len || mb >= new_len || ma == mb || out.insert(ma, mb).is_some())
        {
            return Ok(None);
        }
    }
    for (i, (a, b)) in patch.into_iter().enumerate() {
        if i & 63 == 63 && !meter.borrow_mut().charge(None, false) {
            return Err(());
        }
        if out.insert(a, b).is_some() {
            return Ok(None);
        }
    }
    Ok(Some(Arc::new(out)))
}

impl Job {
    /// Returns `None` when cancelled by `meter`, `Some(true)` if any query matched or
    /// inspected the root node, or `Some(false)` if proven root-free.
    fn queries_match_root(&self, tree: &Tree, meter: &RefCell<Meter>) -> Option<bool> {
        let rope = &self.rope;
        let mut cursor = QueryCursor::new();
        cursor.set_max_start_depth(Some(0));
        for query in [
            Some(&self.config.highlights),
            self.config.folds.as_ref(),
            self.config.scopes.as_ref(),
            self.config.brackets.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !meter.borrow_mut().charge(None, false) {
                return None;
            }
            let mut touched_root = false;
            let mut progress = |state: &QueryCursorState| {
                let line = rope.byte_to_line(state.current_byte_offset().min(rope.len_bytes()));
                if meter.borrow_mut().charge(Some(line), false) {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            };
            let mut matches = cursor.matches_with_options(
                query,
                tree.root_node(),
                |_: Node| {
                    touched_root = true;
                    std::iter::empty::<&[u8]>()
                },
                QueryCursorOptions::new().progress_callback(&mut progress),
            );
            let matched = matches.next().is_some();
            if meter.borrow().cancelled {
                return None;
            }
            if matched || touched_root {
                return Some(true);
            }
        }
        Some(false)
    }

    fn extract_queries(
        &self,
        tree: &Tree,
        meter: &RefCell<Meter>,
        byte_range: Option<Range<usize>>,
    ) -> ExtractOutcome {
        let rope = &self.rope;
        let mut builder = DocumentSyntaxBuilder::new(rope.clone(), self.config.id);
        if self.config.scopes.is_some() {
            builder.use_explicit_scopes();
        }
        let mut pairs = BTreeMap::new();
        let mut cursor = QueryCursor::new();
        if let Some(ref range) = byte_range {
            cursor.set_byte_range(range.clone());
        }
        for (stage, query) in [
            (Stage::Highlights, Some(&self.config.highlights)),
            (Stage::Folds, self.config.folds.as_ref()),
            (Stage::Scopes, self.config.scopes.as_ref()),
            (Stage::Brackets, self.config.brackets.as_ref()),
        ] {
            let Some(query) = query else { continue };
            meter.borrow_mut().progress.stage = stage;
            let mut progress = |state: &QueryCursorState| {
                let line = rope.byte_to_line(state.current_byte_offset().min(rope.len_bytes()));
                if meter.borrow_mut().charge(Some(line), false) {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            };
            let mut matches = cursor.matches_with_options(
                query,
                tree.root_node(),
                |node: Node| {
                    let mut at = node.start_byte();
                    let end = node.end_byte();
                    std::iter::from_fn(move || {
                        let bytes = meter.borrow_mut().read(rope, at, end);
                        at += bytes.len();
                        (!bytes.is_empty()).then_some(bytes)
                    })
                },
                QueryCursorOptions::new().progress_callback(&mut progress),
            );
            while let Some(m) = matches.next() {
                let (mut open, mut close) = (None, None);
                for cap in m.captures() {
                    let node = cap.node;
                    let start = node.start_byte();
                    let end = node.end_byte();
                    let first = rope.byte_to_line(start);
                    if !meter.borrow_mut().charge(Some(first), false) {
                        return ExtractOutcome::Cancelled;
                    }
                    if node.is_missing() || start >= end {
                        continue;
                    }
                    if let Some(ref limit) = byte_range
                        && (start < limit.start || end > limit.end)
                    {
                        return ExtractOutcome::BoundaryCrossed;
                    }
                    let name = query.capture_names()[cap.index as usize];
                    match stage {
                        Stage::Highlights => {
                            if let Some(style) = self.config.styles[cap.index as usize] {
                                let mut span = HighlightSpan::new(start, end, style.kind);
                                span.style = style.style;
                                builder.highlight_with_priority(span, m.pattern_index);
                            }
                        }
                        Stage::Folds if name == "fold" || name.starts_with("fold.") => {
                            let last = rope.byte_to_line(end - 1);
                            use fret_editor_core::ScopeHeaderKind as K;
                            let fold = fold_kind(name, node);
                            let kind = match name.strip_prefix("fold.").unwrap_or(node.kind()) {
                                "module"
                                | "mod_item"
                                | "module_declaration"
                                | "mod_override"
                                | "namespace_definition" => K::Module,
                                "type" | "struct_item" | "enum_item" | "impl_item"
                                | "class_declaration" | "struct_declaration"
                                | "enum_declaration" | "struct_body" | "enum_body" => K::Type,
                                "component"
                                | "component_declaration"
                                | "skin_declaration"
                                | "theme_declaration"
                                | "tokens_declaration"
                                | "component_body"
                                | "skin_body" => K::Component,
                                "function_item"
                                | "function_definition"
                                | "function_declaration"
                                | "method_declaration" => K::Function,
                                _ if fold == FoldKind::Function => K::Function,
                                _ => K::Block,
                            };
                            builder.scoped_fold(StructuralFold::new(first, last, fold), kind);
                        }
                        Stage::Scopes => {
                            use fret_editor_core::{ScopeHeader, ScopeHeaderKind as K};
                            let kind = match name {
                                "scope.module" => K::Module,
                                "scope.type" => K::Type,
                                "scope.function" => K::Function,
                                "scope.component" => K::Component,
                                "scope" | "scope.block" => K::Block,
                                _ => continue,
                            };
                            builder.scope_header(ScopeHeader::new(
                                first,
                                rope.byte_to_line(end - 1),
                                kind,
                            ));
                        }
                        Stage::Brackets
                            if rope
                                .char_at(start)
                                .is_some_and(|ch| ch.len_utf8() == node.byte_range().len()) =>
                        {
                            match name {
                                "open" => open = Some(start),
                                "close" => close = Some(start),
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                if let (Some(a), Some(b)) = (open, close)
                    && a != b
                    && !pairs.contains_key(&a)
                    && !pairs.contains_key(&b)
                    && let (Some(left), Some(right)) = (rope.char_at(a), rope.char_at(b))
                    && self.config.pairs.contains(&(left, right))
                {
                    pairs.insert(a, b);
                    pairs.insert(b, a);
                }
            }
            if meter.borrow().cancelled {
                return ExtractOutcome::Cancelled;
            }
        }
        meter.borrow_mut().progress.stage = Stage::Publish;
        let Some(pass) = builder.finish(|| meter.borrow_mut().charge(None, false)) else {
            return ExtractOutcome::Cancelled;
        };
        ExtractOutcome::Ready(pass, pairs)
    }

    fn run(
        mut self,
        meter: &RefCell<Meter>,
        old: Option<&Tree>,
        base: Option<IncrementalBase>,
    ) -> Option<Completed> {
        let rope = &self.rope;
        let mut progress = |_: &ParseState| {
            if meter.borrow_mut().charge(None, false) {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        };
        let tree = self.parser.parse_with_options(
            &mut |byte, _| meter.borrow_mut().read(rope, byte, rope.len_bytes()),
            old,
            Some(ParseOptions::new().progress_callback(&mut progress)),
        )?;
        meter.borrow_mut().progress.high_water = rope.len_bytes();

        let local_queries = self.config.supports_incremental_splice();
        let root_matched = if local_queries {
            self.queries_match_root(&tree, meter)?
        } else {
            true
        };
        #[cfg(test)]
        let mut splice_fallback: Option<&'static str> = None;
        if local_queries
            && !root_matched
            && let (Some(old_tree), Some(base)) = (old, base)
            && !base.publication.root_matched
            && base.composed.length() == base.rope.len_bytes()
            && base.composed.new_length() == rope.len_bytes()
        {
            let dirty = match dirty_top_level_span(rope, old_tree, &tree, &base.composed, meter) {
                Ok(span) => span,
                Err(()) => return None,
            };
            if let Some(DirtySpan {
                bytes: byte_range,
                lines: line_range,
            }) = dirty
            {
                match self.extract_queries(&tree, meter, Some(byte_range.clone())) {
                    ExtractOutcome::Cancelled => return None,
                    ExtractOutcome::BoundaryCrossed => {
                        #[cfg(test)]
                        {
                            splice_fallback = Some("boundary_crossed");
                        }
                    }
                    ExtractOutcome::Ready(patch_pass, patch_pairs) => {
                        meter.borrow_mut().progress.stage = Stage::Publish;
                        let mut mapped = base.publication.pass.clone();
                        if !mapped.map_budgeted(rope, &base.composed, || {
                            meter.borrow_mut().charge(None, false)
                        }) {
                            return None;
                        }
                        let pass = match mapped.splice_range_budgeted(
                            byte_range.clone(),
                            line_range,
                            patch_pass,
                            || meter.borrow_mut().charge(None, false),
                        ) {
                            SyntaxSpliceOutcome::Spliced(pass) => Some(pass),
                            SyntaxSpliceOutcome::BoundaryCrossed => None,
                            SyntaxSpliceOutcome::Cancelled => return None,
                        };
                        if let Some(pass) = pass {
                            match splice_pairs(
                                &base.publication.pairs,
                                &base.composed,
                                &byte_range,
                                patch_pairs,
                                meter,
                            ) {
                                Ok(Some(pairs)) => {
                                    return Some(Completed {
                                        parser: self.parser,
                                        tree,
                                        publication: Arc::new(Publication {
                                            pass,
                                            pairs,
                                            root_matched: false,
                                        }),
                                        #[cfg(test)]
                                        spliced: true,
                                        #[cfg(test)]
                                        splice_fallback: None,
                                    });
                                }
                                Ok(None) => {
                                    #[cfg(test)]
                                    {
                                        splice_fallback = Some("splice_pairs");
                                    }
                                }
                                Err(()) => return None,
                            }
                        } else {
                            #[cfg(test)]
                            {
                                splice_fallback = Some("splice_range");
                            }
                        }
                    }
                }
            } else {
                #[cfg(test)]
                {
                    splice_fallback = Some("dirty_span_none");
                }
            }
        }

        let (pass, pairs) = match self.extract_queries(&tree, meter, None) {
            ExtractOutcome::Ready(pass, pairs) => (pass, pairs),
            ExtractOutcome::Cancelled | ExtractOutcome::BoundaryCrossed => return None,
        };
        Some(Completed {
            parser: self.parser,
            tree,
            publication: Arc::new(Publication {
                pass,
                pairs: Arc::new(pairs),
                root_matched,
            }),
            #[cfg(test)]
            spliced: false,
            #[cfg(test)]
            splice_fallback,
        })
    }
}
impl Worker {
    fn start(
        job: Job,
        old: Option<Tree>,
        base: Option<IncrementalBase>,
        retired: Vec<Arc<Publication>>,
        reuse: bool,
    ) -> Self {
        let (send, grants) = mpsc::channel();
        // Keep ownership on the worker even if a completed job is cancelled
        // before the host collects it. No large queued result to drop on cancel.
        let (replies, receive) = mpsc::sync_channel(0);
        #[cfg(test)]
        let retired_on = Arc::new(std::sync::Mutex::new(None));
        #[cfg(test)]
        let retired_on_worker = retired_on.clone();
        let _thread = std::thread::spawn(move || {
            drop(retired);
            let meter = RefCell::new(Meter::new(Some(Port { grants, replies })));
            if meter.borrow_mut().refill()
                && let Some(done) = job.run(&meter, old.as_ref().filter(|_| reuse), base)
            {
                let meter = meter.into_inner();
                let port = meter.port.unwrap();
                if port
                    .replies
                    .send(Reply::Done(Box::new(done), meter.progress))
                    .is_ok()
                {
                    // Release the last old tree and superseded publications off the
                    // host thread as soon as the host swaps in the new publication.
                    if let Ok(WorkerMsg::Retire(more)) = port.grants.recv() {
                        drop(more);
                        #[cfg(test)]
                        {
                            *retired_on_worker.lock().unwrap() = Some(std::thread::current().id());
                        }
                    }
                }
            }
        });
        Self {
            grants: send,
            replies: receive,
            running: false,
            #[cfg(test)]
            thread: Some(_thread),
            #[cfg(test)]
            retired_on,
        }
    }
    fn step(&mut self, budget: StepBudget, wait_for_grant: bool) -> (Option<Reply>, bool) {
        let granted = !self.running;
        if granted {
            self.grants
                .send(WorkerMsg::Grant(budget))
                .expect("syntax worker stopped");
            self.running = true;
        }
        // A native scan or predicate can run between callbacks. Never make the
        // host wait for that opaque operation or issue a second grant over it,
        // unless the caller opted into deterministic per-grant waiting.
        let reply = if budget == StepBudget::UNLIMITED || wait_for_grant {
            self.replies.recv().expect("syntax worker stopped")
        } else {
            match self
                .replies
                .recv_timeout(std::time::Duration::from_millis(1))
            {
                Ok(reply) => reply,
                Err(mpsc::RecvTimeoutError::Timeout) => return (None, granted),
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("syntax worker stopped"),
            }
        };
        self.running = false;
        (Some(reply), granted)
    }
    fn retire(self, retired: RetiredGarbage) -> Option<std::thread::JoinHandle<()>> {
        if !retired.is_empty()
            && let Err(mpsc::SendError(WorkerMsg::Retire(leftover))) =
                self.grants.send(WorkerMsg::Retire(retired))
        {
            retire_off_thread(leftover);
        }
        drop(self.grants);
        #[cfg(test)]
        {
            self.thread
        }
        #[cfg(not(test))]
        {
            None
        }
    }
}

fn retire_off_thread(garbage: RetiredGarbage) {
    if garbage.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("fret-ts-retire".into())
        .spawn(move || drop(garbage));
}

/// One parser and incremental concrete syntax tree for a single document.
pub struct TreeSitterSession {
    config: Arc<TreeSitterLanguageConfig>,
    parser: Option<Parser>,
    tree: Option<Tree>,
    snapshot: Option<RopeId>,
    publication: Option<Arc<Publication>>,
    base: Option<IncrementalBase>,
    retired: Vec<Arc<Publication>>,
    worker: Option<Worker>,
    used_worker: bool,
    progress: Progress,
    wait_for_grant: bool,
    last_timed_out: bool,
    last_granted: bool,
    #[cfg(test)]
    splice_hits: usize,
    #[cfg(test)]
    last_splice_fallback: Option<&'static str>,
    #[cfg(test)]
    last_worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    last_retired_on: Option<Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>>,
}
impl Drop for TreeSitterSession {
    fn drop(&mut self) {
        let mut publications = std::mem::take(&mut self.retired);
        if let Some(publication) = self.publication.take() {
            publications.push(publication);
        }
        if let Some(base) = self.base.take() {
            publications.push(base.publication);
        }
        let garbage = RetiredGarbage {
            publications,
            tree: self.tree.take(),
            parser: self.parser.take(),
        };
        if let Some(worker) = self.worker.take() {
            let _ = worker.retire(garbage);
        } else if self.used_worker && !garbage.is_empty() {
            retire_off_thread(garbage);
        }
    }
}
impl fmt::Debug for TreeSitterSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeSitterSession")
            .field("snapshot", &self.snapshot)
            .field("ready", &self.publication.is_some())
            .finish_non_exhaustive()
    }
}
impl TreeSitterSession {
    /// Create an independent parser for a previously validated configuration.
    pub fn new(config: Arc<TreeSitterLanguageConfig>) -> Self {
        Self {
            config,
            parser: None,
            tree: None,
            snapshot: None,
            publication: None,
            base: None,
            retired: Vec::new(),
            worker: None,
            used_worker: false,
            progress: Progress::default(),
            wait_for_grant: false,
            last_timed_out: false,
            last_granted: false,
            #[cfg(test)]
            splice_hits: 0,
            #[cfg(test)]
            last_splice_fallback: None,
            #[cfg(test)]
            last_worker: None,
            #[cfg(test)]
            last_retired_on: None,
        }
    }
    /// Controls whether each finite [`IncrementalSyntaxSession::step`] waits for the worker to
    /// finish that exact budget grant instead of returning after the host's non-blocking timeout.
    pub fn set_wait_for_grant(&mut self, wait: bool) {
        self.wait_for_grant = wait;
    }
    /// Returns whether the most recent [`IncrementalSyntaxSession::step`] returned early because
    /// the background worker did not complete its active grant within the non-blocking poll window.
    pub fn last_step_timed_out(&self) -> bool {
        self.last_timed_out
    }
    /// Returns whether the most recent [`IncrementalSyntaxSession::step`] issued a new budget
    /// grant (or ran an unlimited inline pass).
    pub fn last_step_granted(&self) -> bool {
        self.last_granted
    }
    /// The parsed tree for this exact snapshot. Edited and interrupted trees stay private.
    pub fn tree(&self, rope: &Rope) -> Option<&Tree> {
        self.tree
            .as_ref()
            .filter(|_| self.publication.is_some() && self.snapshot == Some(rope.id()))
    }
    fn cancel(&mut self, rope: &Rope) {
        if let Some(publication) = self.publication.take() {
            // The next pass or retiring worker owns destruction of the old index and token chunks.
            self.retired.push(publication);
        }
        if let Some(base) = self.base.take() {
            self.retired.push(base.publication);
        }
        if let Some(worker) = self.worker.take() {
            let retired = RetiredGarbage {
                publications: std::mem::take(&mut self.retired),
                tree: None,
                parser: None,
            };
            let _ = worker.retire(retired);
        }
        self.progress = Progress::default();
        self.snapshot = Some(rope.id());
    }
    fn yielded(&self, rope: &Rope) -> StepResult<SyntaxPassResult> {
        let scanned_bytes = self.progress.high_water;
        StepResult::Yielded {
            processed_lines: rope.byte_to_line(scanned_bytes),
            total_lines: rope.line_count(),
            scanned_bytes,
        }
    }
}
fn fold_kind(name: &str, node: Node<'_>) -> FoldKind {
    match name.strip_prefix("fold.").unwrap_or(node.kind()) {
        "function" | "function_body" | "component_body" | "skin_body" | "struct_body"
        | "enum_body" => FoldKind::Function,
        "pure_block"
            if node
                .parent()
                .is_some_and(|p| p.kind() == "function_declaration") =>
        {
            FoldKind::Function
        }
        "imports" | "import_list" | "import_declaration" => FoldKind::Imports,
        "array" | "list_expression" | "array_expression" => FoldKind::Array,
        kind if kind.contains("comment") => FoldKind::Comment,
        _ => FoldKind::Block,
    }
}
impl IncrementalSyntaxSession for TreeSitterSession {
    fn notify_edit(&mut self, old: &Rope, new: &Rope, changes: &ChangeDesc) {
        if self.snapshot != Some(old.id())
            || changes.length() != old.len_bytes()
            || changes.new_length() != new.len_bytes()
            || new.len_bytes() > u32::MAX as usize
        {
            self.tree = None;
            self.cancel(new);
            return;
        }
        if let Some(tree) = &mut self.tree {
            for range in changes.iter_changed_ranges() {
                // A large insertion before a deletion can overflow Tree-sitter's
                // intermediate tree even when both final snapshots fit.
                if range.new_to as u64 + (old.len_bytes() - range.old_to) as u64
                    > u64::from(u32::MAX)
                {
                    self.tree = None;
                    break;
                }
                tree.edit(&input_edit(old, new, range));
            }
        }
        if self.tree.is_some() {
            if let Some(publication) = self.publication.take() {
                if let Some(prev) = self.base.take() {
                    self.retired.push(prev.publication);
                }
                self.base = Some(IncrementalBase {
                    rope: old.clone(),
                    publication,
                    composed: Arc::new(changes.clone()),
                });
            } else if let Some(base) = &mut self.base {
                match base.composed.compose(changes) {
                    Ok(composed) => base.composed = Arc::new(composed),
                    Err(_) => {
                        if let Some(prev) = self.base.take() {
                            self.retired.push(prev.publication);
                        }
                    }
                }
            }
            if let Some(worker) = self.worker.take() {
                let retired = RetiredGarbage {
                    publications: std::mem::take(&mut self.retired),
                    tree: None,
                    parser: None,
                };
                let _ = worker.retire(retired);
            }
            self.progress = Progress::default();
            self.snapshot = Some(new.id());
        } else {
            self.cancel(new);
        }
    }
    fn step(&mut self, rope: &Rope, budget: StepBudget) -> StepResult<SyntaxPassResult> {
        self.last_timed_out = false;
        self.last_granted = false;
        let reuse = self.snapshot == Some(rope.id());
        if budget.max_bytes == 0 || budget.max_lines == 0 || budget.max_steps == 0 {
            if reuse {
                return self.yielded(rope);
            }
            return StepResult::Yielded {
                processed_lines: 0,
                total_lines: rope.line_count(),
                scanned_bytes: 0,
            };
        }
        if !reuse {
            self.cancel(rope);
        }
        // Re-scheduling the same snapshot must not rebuild or retire an
        // entire tree, bracket index and token set on the final host step.
        if let Some(current) = &self.publication {
            return StepResult::Done(current.pass.clone());
        }
        // Tree-sitter's input offsets are unsigned 32-bit values.
        if rope.len_bytes() > u32::MAX as usize {
            return StepResult::Done(SyntaxPassResult::from_document_spans(
                rope.clone(),
                self.config.id,
                [],
                Vec::new(),
            ));
        }
        let done = loop {
            if let Some(worker) = &mut self.worker {
                let (reply, granted) = worker.step(budget, self.wait_for_grant);
                self.last_granted |= granted;
                match reply {
                    Some(Reply::Done(done, progress)) => {
                        self.progress = progress;
                        break *done;
                    }
                    Some(Reply::Yielded(progress)) => {
                        self.progress = progress;
                        if budget == StepBudget::UNLIMITED {
                            continue;
                        }
                    }
                    None => {
                        self.last_timed_out = true;
                    }
                }
                return self.yielded(rope);
            }
            let parser = self.parser.take().unwrap_or_else(|| {
                let mut parser = Parser::new();
                parser
                    .set_language(&self.config.language)
                    .expect("validated language");
                parser
            });
            let job = Job {
                config: self.config.clone(),
                parser,
                rope: rope.clone(),
            };
            if budget == StepBudget::UNLIMITED {
                self.last_granted = true;
                self.retired.clear();
                let base = if reuse { self.base.clone() } else { None };
                break job
                    .run(
                        &RefCell::new(Meter::new(None)),
                        self.tree.as_ref().filter(|_| reuse),
                        base,
                    )
                    .expect("uninterrupted syntax pass");
            }
            let old = if reuse {
                self.tree.clone()
            } else {
                self.tree.take()
            };
            let base = if reuse { self.base.clone() } else { None };
            self.used_worker = true;
            self.worker = Some(Worker::start(
                job,
                old,
                base,
                std::mem::take(&mut self.retired),
                reuse,
            ));
        };
        if let Some(old_base) = self.base.take() {
            self.retired.push(old_base.publication);
        }
        self.tree = Some(done.tree);
        if let Some(worker) = self.worker.take() {
            let retired = RetiredGarbage {
                publications: std::mem::take(&mut self.retired),
                tree: None,
                parser: None,
            };
            #[cfg(test)]
            {
                self.last_retired_on = Some(worker.retired_on.clone());
                self.last_worker = worker.retire(retired);
            }
            #[cfg(not(test))]
            let _ = worker.retire(retired);
        } else if budget == StepBudget::UNLIMITED {
            self.retired.clear();
        }
        #[cfg(test)]
        {
            if done.spliced {
                self.splice_hits += 1;
            }
            self.last_splice_fallback = done.splice_fallback;
        }
        self.parser = Some(done.parser);
        let pass = done.publication.pass.clone();
        self.publication = Some(done.publication);
        StepResult::Done(pass)
    }
    fn matching_bracket(&self, rope: &Rope, byte: usize, radius: usize) -> Option<usize> {
        let tree = self.tree(rope)?;
        if self.config.brackets.is_some() {
            return self
                .publication
                .as_ref()?
                .pairs
                .get(&byte)
                .copied()
                .filter(|&other| byte.abs_diff(other) <= radius);
        }
        let ch = rope.char_at(byte)?;
        let &(open, close) = self
            .config
            .pairs
            .iter()
            .find(|&&(a, b)| a == ch || b == ch)?;
        let token = tree
            .root_node()
            .descendant_for_byte_range(byte, byte + ch.len_utf8())?;
        if token.byte_range() != (byte..byte + ch.len_utf8()) || token.is_missing() {
            return None;
        }
        let mut sibling = token;
        loop {
            sibling = if ch == open {
                sibling.next_sibling()?
            } else {
                sibling.prev_sibling()?
            };
            let at = sibling.start_byte();
            if byte.abs_diff(at) > radius {
                return None;
            }
            let other = if ch == open { close } else { open };
            if sibling.end_byte() == at + other.len_utf8() && rope.char_at(at) == Some(other) {
                return Some(at);
            }
        }
    }
    fn selection_expansion(&self, rope: &Rope, range: Range<usize>) -> SelectionExpansion {
        if self.tree(rope).is_none() {
            return SelectionExpansion::Pending;
        }
        self.expand_selection(rope, range)
            .map_or(SelectionExpansion::Exhausted, SelectionExpansion::Expanded)
    }
    fn expand_selection(&self, rope: &Rope, range: Range<usize>) -> Option<Range<usize>> {
        if range.start > range.end || range.end > rope.len_bytes() {
            return None;
        }
        let mut node = self
            .tree(rope)?
            .root_node()
            .descendant_for_byte_range(range.start, range.end)?;
        loop {
            let r = node.byte_range();
            if r.start <= range.start && range.end <= r.end && r != range {
                return Some(r);
            }
            node = node.parent()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_editor_core::{ChangeSet, TextEdit};

    #[test]
    fn edits_match_intermediate_utf8_snapshots() {
        fn exact(text: &str, at: usize) -> Point {
            let prefix = &text.as_bytes()[..at];
            Point::new(
                prefix.iter().filter(|&&b| b == b'\n').count(),
                prefix.iter().rev().take_while(|&&b| b != b'\n').count(),
            )
        }
        let mut text = "一🙂\r\nab\rcd\nef\r\nghi".repeat(600);
        let old = Rope::from_text(&text);
        let changes = ChangeSet::from_edits(
            text.len(),
            [
                TextEdit::insert(0, "😀\n"),
                TextEdit::replace(3, 7, "abc"),
                TextEdit::replace(9, 14, "é\r\n中"),
                TextEdit::delete(15, 19),
                TextEdit::insert(text.len() - 1, "\r\n😸"),
            ],
        )
        .unwrap();
        let mut new = old.clone();
        new.apply_change_set(&changes).unwrap();
        let mut shift = 0isize;
        for (change, edit) in changes.desc().iter_changed_ranges().zip(changes.edits()) {
            let input = input_edit(&old, &new, change);
            let start = edit.from.checked_add_signed(shift).unwrap();
            let end = edit.to.checked_add_signed(shift).unwrap();
            assert_eq!(input.start_byte, start);
            assert_eq!(input.old_end_byte, end);
            assert_eq!(input.start_position, exact(&text, start));
            assert_eq!(input.old_end_position, exact(&text, end));
            text.replace_range(start..end, edit.insert);
            let after = start + edit.insert.len();
            assert_eq!(input.new_end_byte, after);
            assert_eq!(input.new_end_position, exact(&text, after));
            shift += after as isize - end as isize;
        }
        assert_eq!(Rope::from_text(&text), new);
    }
}

#[cfg(all(test, feature = "lang-fret"))]
mod budget_tests {
    use super::*;
    #[test]
    fn switching_snapshots_retires_the_index_on_the_worker() {
        let mut s = TreeSitterSession::new(crate::TreeSitterGrammar::fret().config().clone());
        let first = Rope::from_text(&format!(
            "@fret(1)\n{}",
            "component Demo() {}\n".repeat(1024)
        ));
        let next = Rope::from_text("@fret(1)\ncomponent Next() {}");
        assert!(matches!(
            s.step(&first, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        assert!(s.publication.as_ref().unwrap().pairs.len() >= 2048);
        assert!(matches!(
            s.step(&next, StepBudget::new(1, 1, 1)),
            StepResult::Yielded { .. }
        ));
        assert!(s.tree.is_none() && s.publication.is_none() && s.retired.is_empty());
        assert!(matches!(
            s.step(&next, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        assert!(s.tree(&first).is_none());
        assert!(!s.tree(&next).unwrap().root_node().has_error());
    }

    #[test]
    fn finite_grants_bound_leaf_reads_predicates_captures_and_publication() {
        for (body, query, whole) in [
            (
                "let x = 1\n".repeat(4096),
                "((source_file) @string (#match? @string \"x\"))",
                true,
            ),
            (
                format!("let x = \"{}\"", "🙂".repeat(16384)),
                "(string) @string",
                false,
            ),
            (
                format!("let x = [{}]", "1,".repeat(8192)),
                "(number) @number",
                false,
            ),
        ] {
            let rope = Rope::from_text(&format!("@fret(1)\n{body}"));
            let config = Arc::new(
                TreeSitterLanguageConfig::new(
                    "test",
                    "Test",
                    tree_sitter_fret::LANGUAGE.into(),
                    query,
                )
                .unwrap(),
            );
            let mut s = TreeSitterSession::new(config.clone());
            s.set_wait_for_grant(true);
            let mut full = TreeSitterSession::new(config);
            let expected = full.step(&rope, StepBudget::UNLIMITED);
            let budget = StepBudget::new(8, 127, 29);
            let (mut total, mut publications) = (0, 0);
            let mut ticks = 0;
            loop {
                ticks += 1;
                assert!(ticks < 20000);
                let result = s.step(&rope, budget);
                let work = s.progress;
                assert!(work.operations <= budget.max_steps);
                assert!(work.lines <= budget.max_lines);
                assert!(work.bytes <= budget.max_bytes);
                total += work.predicate_bytes;
                publications += usize::from(work.stage == Stage::Publish);
                if matches!(result, StepResult::Done(_)) {
                    assert_eq!(result, expected);
                    break;
                }
            }
            assert!(ticks >= rope.len_bytes() / budget.max_bytes);
            if whole {
                assert_eq!(total, rope.len_bytes());
            } else if query.contains("number") {
                assert!(publications >= 8192 / budget.max_steps);
            }
        }
    }

    #[test]
    fn incremental_splice_matches_full_reparse_bit_for_bit() {
        use fret_editor_core::{ChangeSet, TextEdit};
        let config = crate::TreeSitterGrammar::fret().config().clone();
        let mut text = String::from("@fret(1)\n");
        for i in 0..40 {
            text.push_str(&format!(
                "component Card{i:02}() {{\n  box {{\n    text(\"item_{i}\")\n  }}\n}}\n"
            ));
        }
        let mut rope = Rope::from_text(&text);
        let mut inc = TreeSitterSession::new(config.clone());
        let StepResult::Done(initial) = inc.step(&rope, StepBudget::UNLIMITED) else {
            panic!("initial pass must finish");
        };
        assert!(!initial.iter_spans().next().is_none());

        let apply_and_verify =
            |inc: &mut TreeSitterSession, rope: &mut Rope, edits: Vec<TextEdit>, finite: bool| {
                let old = rope.clone();
                let cs = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
                rope.apply_change_set(&cs).unwrap();
                inc.notify_edit(&old, rope, cs.desc());
                if !finite {
                    let StepResult::Done(got) = inc.step(rope, StepBudget::UNLIMITED) else {
                        panic!("incremental pass must finish");
                    };
                    let mut full = TreeSitterSession::new(config.clone());
                    let StepResult::Done(expected) = full.step(rope, StepBudget::UNLIMITED) else {
                        panic!("full pass must finish");
                    };
                    assert_eq!(got, expected);
                    assert_eq!(
                        inc.publication.as_ref().unwrap().pairs,
                        full.publication.as_ref().unwrap().pairs
                    );
                }
            };

        // 1) Single-character interior edit inside component Card20
        let pos = text.find("item_20").unwrap() + 4;
        apply_and_verify(
            &mut inc,
            &mut rope,
            vec![TextEdit::insert(pos, "_v2")],
            false,
        );

        // 2) Multi-edit burst without settling between edits (accumulates composed ChangeDesc)
        for ch in ["a", "b", "c", "\n  // comment\n"] {
            let cur = rope.to_string();
            let at = cur.find("item_10").unwrap() + 7;
            apply_and_verify(&mut inc, &mut rope, vec![TextEdit::insert(at, ch)], true);
        }
        inc.set_wait_for_grant(true);
        let budget = StepBudget::new(64, 8 * 1024, 2048);
        let mut steps = 0;
        let got = loop {
            steps += 1;
            assert!(
                steps < 200,
                "incremental splice took too many steps ({steps})"
            );
            if let StepResult::Done(pass) = inc.step(&rope, budget) {
                break pass;
            }
        };
        let mut full = TreeSitterSession::new(config.clone());
        let StepResult::Done(expected) = full.step(&rope, StepBudget::UNLIMITED) else {
            panic!();
        };
        assert_eq!(got, expected);
        assert_eq!(
            inc.publication.as_ref().unwrap().pairs,
            full.publication.as_ref().unwrap().pairs
        );

        // 3) Delete an entire top-level component (Card05)
        let cur = rope.to_string();
        let start = cur.find("component Card05").unwrap();
        let end = cur.find("component Card06").unwrap();
        apply_and_verify(
            &mut inc,
            &mut rope,
            vec![TextEdit::delete(start, end)],
            false,
        );

        // 4) Unclosed block comment near start -> forces full-document fallback cleanly
        let cur = rope.to_string();
        let start = cur.find("component Card01").unwrap();
        apply_and_verify(
            &mut inc,
            &mut rope,
            vec![TextEdit::insert(start, "/* ")],
            false,
        );
    }

    #[test]
    fn rooted_local_incremental_splice_handles_eof_brackets_and_budgets() {
        use fret_editor_core::{ChangeSet, TextEdit};
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-local",
                "Fret Local",
                tree_sitter_fret::LANGUAGE.into(),
                "(identifier) @variable",
            )
            .unwrap()
            .with_folds_query("(component_body) @fold")
            .unwrap()
            .with_brackets_query("(component_body \"{\" @open \"}\" @close)")
            .unwrap(),
        );
        assert!(
            config.supports_incremental_splice(),
            "rooted local queries must enable incremental splice"
        );

        // Build 12 components with NO trailing newline so deleting the last component
        // leaves the document ending directly at the previous component's `}`.
        let mut text = String::from("@fret(1)\n");
        for i in 0..12 {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&format!("component C{i:02}() {{}}"));
        }
        let mut rope = Rope::from_text(&text);
        let mut inc = TreeSitterSession::new(config.clone());
        inc.set_wait_for_grant(true);
        assert!(matches!(
            inc.step(&rope, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        assert_eq!(inc.publication.as_ref().unwrap().pairs.len(), 24);

        let verify_edit = |label: &str,
                           inc: &mut TreeSitterSession,
                           rope: &mut Rope,
                           edits: Vec<TextEdit>,
                           budget: StepBudget| {
            let old = rope.clone();
            let cs = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
            rope.apply_change_set(&cs).unwrap();
            inc.notify_edit(&old, rope, cs.desc());
            let hits_before = inc.splice_hits;
            let got = loop {
                match inc.step(rope, budget) {
                    StepResult::Done(pass) => break pass,
                    StepResult::Yielded { .. } => {
                        if budget != StepBudget::UNLIMITED {
                            assert!(inc.progress.operations <= budget.max_steps);
                        }
                    }
                }
            };
            assert!(
                inc.splice_hits > hits_before,
                "expected incremental splice hit on {label} (fallback={:?})",
                inc.last_splice_fallback
            );
            let mut full = TreeSitterSession::new(config.clone());
            let StepResult::Done(expected) = full.step(rope, StepBudget::UNLIMITED) else {
                panic!();
            };
            assert_eq!(got, expected);
            assert_eq!(
                inc.publication.as_ref().unwrap().pairs,
                full.publication.as_ref().unwrap().pairs
            );
            assert_eq!(inc.matching_bracket(rope, rope.len_bytes(), 100), None);
        };

        // 1) Delete the entire last component and its leading newline (exact EOF bracket regression).
        let cur = rope.to_string();
        let cut = cur.find("\ncomponent C11").unwrap();
        verify_edit(
            "eof-delete",
            &mut inc,
            &mut rope,
            vec![TextEdit::delete(cut, cur.len())],
            StepBudget::UNLIMITED,
        );
        assert_eq!(inc.publication.as_ref().unwrap().pairs.len(), 22);

        // 2) Re-insert a component at EOF and replace one in the middle.
        let end = rope.len_bytes();
        verify_edit(
            "eof-reinsert",
            &mut inc,
            &mut rope,
            vec![TextEdit::insert(end, "\ncomponent C11() {}")],
            StepBudget::UNLIMITED,
        );
        let cur = rope.to_string();
        let mid_start = cur.find("component C05").unwrap();
        let mid_end = cur.find("\ncomponent C06").unwrap();
        verify_edit(
            "mid-replace",
            &mut inc,
            &mut rope,
            vec![TextEdit::replace(mid_start, mid_end, "component M05() {}")],
            StepBudget::UNLIMITED,
        );

        // 3) Large document under tiny cooperative StepBudget: every grant stays bounded.
        let mut large = String::from("@fret(1)\n");
        for i in 0..256 {
            large.push_str(&format!("component Big{i:03}() {{}}\n"));
        }
        let mut large_rope = Rope::from_text(&large);
        let mut budgeted = TreeSitterSession::new(config.clone());
        budgeted.set_wait_for_grant(true);
        assert!(matches!(
            budgeted.step(&large_rope, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        let pos = large.find("Big128").unwrap() + 6;
        verify_edit(
            "budgeted-large",
            &mut budgeted,
            &mut large_rope,
            vec![TextEdit::insert(pos, "_edited")],
            StepBudget::new(4, 256, 16),
        );
    }

    #[test]
    fn finite_incremental_refresh_retires_superseded_publication_immediately_off_thread() {
        use fret_editor_core::{ChangeSet, TextEdit};
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-retire",
                "Fret Retire",
                tree_sitter_fret::LANGUAGE.into(),
                "(identifier) @variable",
            )
            .unwrap()
            .with_brackets_query("(component_body \"{\" @open \"}\" @close)")
            .unwrap(),
        );
        let mut text = String::from("@fret(1)\n");
        for i in 0..256 {
            text.push_str(&format!("component Demo{i:03}() {{}}\n"));
        }
        let old = Rope::from_text(&text);
        let mut s = TreeSitterSession::new(config);
        s.set_wait_for_grant(true);
        assert!(matches!(
            s.step(&old, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        let weak = Arc::downgrade(s.publication.as_ref().unwrap());
        assert_eq!(weak.strong_count(), 1);

        let pos = text.find("Demo128").unwrap() + 7;
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(pos, "_next")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        s.notify_edit(&old, &new, cs.desc());
        let budget = StepBudget::new(64, 4096, 512);
        while !matches!(s.step(&new, budget), StepResult::Done(_)) {}

        // Session must NOT hoard the superseded publication while idle.
        assert!(s.retired.is_empty());
        assert!(s.base.is_none());
        let handle = s.last_worker.take().expect("worker join handle");
        handle.join().expect("worker exited cleanly");
        assert_eq!(weak.strong_count(), 0);
        let retired_thread = *s.last_retired_on.as_ref().unwrap().lock().unwrap();
        assert!(retired_thread.is_some());
        assert_ne!(retired_thread, Some(std::thread::current().id()));
    }

    #[test]
    fn limited_step_budget_bounds_splice_work_and_cancels_mid_table() {
        use fret_editor_core::{ChangeSet, TextEdit};
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-tiny-budget",
                "Fret Tiny Budget",
                tree_sitter_fret::LANGUAGE.into(),
                "(identifier) @variable",
            )
            .unwrap()
            .with_folds_query("(component_body) @fold")
            .unwrap()
            .with_brackets_query("(component_body \"{\" @open \"}\" @close)")
            .unwrap(),
        );
        let mut text = String::from("@fret(1)\n");
        for i in 0..320 {
            text.push_str(&format!(
                "component Row{i:03}() {{\n  box {{\n    text(\"v{i}\")\n  }}\n}}\n"
            ));
        }
        let old = Rope::from_text(&text);
        let mut s = TreeSitterSession::new(config.clone());
        s.set_wait_for_grant(true);
        assert!(matches!(
            s.step(&old, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));

        // Insert a newline at the top, shifting all 320 folds and 640 brackets.
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(0, "\n")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        s.notify_edit(&old, &new, cs.desc());

        // Under max_steps=1, the first grant must yield cooperatively with <= 1 charged op
        // rather than silently remapping/cloning the entire fold/span/bracket table in one grant.
        let tiny = StepBudget::new(1, 1, 1);
        let first = s.step(&new, tiny);
        assert!(
            matches!(first, StepResult::Yielded { .. }),
            "max_steps=1 must yield before completing 320-fold splice"
        );
        assert!(s.progress.operations <= tiny.max_steps);

        // Dropping mid-flight must cancel cleanly without deadlocking or panicking.
        drop(s);

        // Running to completion with a small budget must still match full reparse bit-for-bit.
        let mut s2 = TreeSitterSession::new(config.clone());
        s2.set_wait_for_grant(true);
        assert!(matches!(
            s2.step(&old, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        s2.notify_edit(&old, &new, cs.desc());
        let small = StepBudget::new(8, 256, 4);
        let mut yields = 0usize;
        let got = loop {
            match s2.step(&new, small) {
                StepResult::Done(pass) => break pass,
                StepResult::Yielded { .. } => {
                    assert!(s2.progress.operations <= small.max_steps);
                    yields += 1;
                    assert!(yields < 20_000);
                }
            }
        };
        assert!(
            yields >= 5,
            "expected multiple cooperative yields, got {yields}"
        );
        let mut full = TreeSitterSession::new(config);
        let StepResult::Done(expected) = full.step(&new, StepBudget::UNLIMITED) else {
            panic!();
        };
        assert_eq!(got, expected);
    }

    #[test]
    fn flat_same_line_extra_comments_cap_sibling_hops_and_match_full_parse() {
        use fret_editor_core::{ChangeSet, TextEdit};
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-flat-comments",
                "Fret Flat Comments",
                tree_sitter_fret::LANGUAGE.into(),
                "(block_comment) @comment (identifier) @variable",
            )
            .unwrap()
            .with_folds_query("(component_body) @fold")
            .unwrap(),
        );
        let mut text = String::from("@fret(1)\n");
        for i in 0..96 {
            text.push_str(&format!("/* c{i:03} */ "));
        }
        text.push_str("\ncomponent Tail() {\n  text(\"ok\")\n}\n");
        let old = Rope::from_text(&text);
        let mut s = TreeSitterSession::new(config.clone());
        s.set_wait_for_grant(true);
        assert!(matches!(
            s.step(&old, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));

        let pos = text.find("c048").unwrap() + 4;
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(pos, "x")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        s.notify_edit(&old, &new, cs.desc());
        let StepResult::Done(got) = s.step(&new, StepBudget::UNLIMITED) else {
            panic!();
        };
        let mut full = TreeSitterSession::new(config);
        let StepResult::Done(expected) = full.step(&new, StepBudget::UNLIMITED) else {
            panic!();
        };
        assert_eq!(got, expected);
    }

    #[test]
    fn duplicate_bracket_captures_preserve_strict_involution() {
        use fret_editor_core::{ChangeSet, TextEdit};
        // Two overlapping bracket patterns matching the same outer `{` in nested blocks.
        let brackets_query = r#"
            (component_body "{" @open "}" @close)
            (component_body "{" @open (_ (node_body "}" @close)))
        "#;
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-dup-brackets",
                "Fret Dup Brackets",
                tree_sitter_fret::LANGUAGE.into(),
                "(identifier) @variable",
            )
            .unwrap()
            .with_brackets_query(brackets_query)
            .unwrap(),
        );
        let text = "@fret(1)\ncomponent A() {\n  box {\n    text(\"a\")\n  }\n}\ncomponent B() {\n  text(\"b\")\n}\n";
        let old = Rope::from_text(text);
        let mut s = TreeSitterSession::new(config.clone());
        assert!(matches!(
            s.step(&old, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        let assert_involution = |pairs: &BTreeMap<usize, usize>| {
            assert!(!pairs.is_empty());
            for (&a, &b) in pairs {
                assert_ne!(a, b);
                assert_eq!(
                    pairs.get(&b),
                    Some(&a),
                    "non-symmetric bracket pair {a} -> {b} in {pairs:?}"
                );
            }
        };
        assert_involution(&s.publication.as_ref().unwrap().pairs);

        // Edit component B and verify incremental splice preserves exact involution too.
        let pos = text.find("\"b\"").unwrap() + 1;
        let cs = ChangeSet::from_edits(old.len_bytes(), [TextEdit::insert(pos, "2")]).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&cs).unwrap();
        s.notify_edit(&old, &new, cs.desc());
        assert!(matches!(
            s.step(&new, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        assert_involution(&s.publication.as_ref().unwrap().pairs);

        let mut full = TreeSitterSession::new(config);
        assert!(matches!(
            full.step(&new, StepBudget::UNLIMITED),
            StepResult::Done(_)
        ));
        assert_eq!(
            s.publication.as_ref().unwrap().pairs,
            full.publication.as_ref().unwrap().pairs
        );
    }

    #[test]
    fn standalone_finite_session_drop_releases_publication_cleanly() {
        let config = Arc::new(
            TreeSitterLanguageConfig::new(
                "fret-drop-retire",
                "Fret Drop Retire",
                tree_sitter_fret::LANGUAGE.into(),
                "(identifier) @variable",
            )
            .unwrap()
            .with_brackets_query("(component_body \"{\" @open \"}\" @close)")
            .unwrap(),
        );
        let mut text = String::from("@fret(1)\n");
        for i in 0..128 {
            text.push_str(&format!("component Drop{i:03}() {{}}\n"));
        }
        let rope = Rope::from_text(&text);
        let mut s = TreeSitterSession::new(config);
        s.set_wait_for_grant(true);
        let budget = StepBudget::new(64, 4096, 512);
        while !matches!(s.step(&rope, budget), StepResult::Done(_)) {}
        let weak = Arc::downgrade(s.publication.as_ref().unwrap());
        drop(s);
        // Wait briefly for the detached retirement thread to release the last Arc.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while weak.strong_count() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(weak.strong_count(), 0);
    }
}
