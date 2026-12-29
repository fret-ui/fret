//! Per-document parsing and budgeted capture extraction.
use super::{
    HighlightSpan, IncrementalSyntaxSession, Rope, StepBudget, StepResult, TreeSitterLanguageConfig,
};
use fret_editor_core::{
    ChangeDesc, ChangedRange, DocumentSyntaxBuilder, FoldKind, RopeId, SelectionExpansion,
    StructuralFold, SyntaxPassResult,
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
    publication: Publication,
}
struct Publication {
    pass: SyntaxPassResult,
    pairs: BTreeMap<usize, usize>,
}
enum Reply {
    Yielded(Progress),
    Done(Box<Completed>, Progress),
}
struct Worker {
    grants: Sender<StepBudget>,
    replies: Receiver<Reply>,
    running: bool,
}
struct Port {
    grants: Receiver<StepBudget>,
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
        let Ok(budget) = port.grants.recv() else {
            self.cancelled = true;
            return false;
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
impl Job {
    fn run(mut self, meter: &RefCell<Meter>, old: Option<&Tree>) -> Option<Completed> {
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
        let mut builder = DocumentSyntaxBuilder::new(rope.clone(), self.config.id);
        if self.config.scopes.is_some() {
            builder.use_explicit_scopes();
        }
        let mut pairs = BTreeMap::new();
        let mut cursor = QueryCursor::new();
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
                    let first = rope.byte_to_line(start);
                    if !meter.borrow_mut().charge(Some(first), false) {
                        return None;
                    }
                    if node.is_missing() || start >= node.end_byte() {
                        continue;
                    }
                    let name = query.capture_names()[cap.index as usize];
                    match stage {
                        Stage::Highlights => {
                            if let Some(style) = self.config.styles[cap.index as usize] {
                                let mut span =
                                    HighlightSpan::new(start, node.end_byte(), style.kind);
                                span.style = style.style;
                                builder.highlight_with_priority(span, m.pattern_index);
                            }
                        }
                        Stage::Folds if name == "fold" || name.starts_with("fold.") => {
                            let last = rope.byte_to_line(node.end_byte() - 1);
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
                                rope.byte_to_line(node.end_byte() - 1),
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
                    && let (Some(left), Some(right)) = (rope.char_at(a), rope.char_at(b))
                    && self.config.pairs.contains(&(left, right))
                {
                    pairs.insert(a, b);
                    pairs.insert(b, a);
                }
            }
            if meter.borrow().cancelled {
                return None;
            }
        }
        meter.borrow_mut().progress.stage = Stage::Publish;
        let pass = builder.finish(|| meter.borrow_mut().charge(None, false))?;
        Some(Completed {
            parser: self.parser,
            tree,
            publication: Publication { pass, pairs },
        })
    }
}
impl Worker {
    fn start(job: Job, old: Option<Tree>, retired: Option<Publication>, reuse: bool) -> Self {
        let (send, grants) = mpsc::channel();
        // Keep ownership on the worker even if a completed job is cancelled
        // before the host collects it. No large queued result to drop on cancel.
        let (replies, receive) = mpsc::sync_channel(0);
        std::thread::spawn(move || {
            drop(retired);
            let meter = RefCell::new(Meter::new(Some(Port { grants, replies })));
            if meter.borrow_mut().refill()
                && let Some(done) = job.run(&meter, old.as_ref().filter(|_| reuse))
            {
                let meter = meter.into_inner();
                let port = meter.port.unwrap();
                if port
                    .replies
                    .send(Reply::Done(Box::new(done), meter.progress))
                    .is_ok()
                {
                    // The session keeps a shallow copy for further edits during
                    // an interrupted pass. Release the last old tree reference
                    // here, after the host swaps in the new one and disconnects.
                    let _ = port.grants.recv();
                }
            }
        });
        Self {
            grants: send,
            replies: receive,
            running: false,
        }
    }
    fn step(&mut self, budget: StepBudget) -> Option<Reply> {
        if !self.running {
            self.grants.send(budget).expect("syntax worker stopped");
            self.running = true;
        }
        // A native scan or predicate can run between callbacks. Never make the
        // host wait for that opaque operation or issue a second grant over it.
        let reply = if budget == StepBudget::UNLIMITED {
            self.replies.recv().expect("syntax worker stopped")
        } else {
            match self
                .replies
                .recv_timeout(std::time::Duration::from_millis(1))
            {
                Ok(reply) => reply,
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("syntax worker stopped"),
            }
        };
        self.running = false;
        Some(reply)
    }
}

/// One parser and incremental concrete syntax tree for a single document.
pub struct TreeSitterSession {
    config: Arc<TreeSitterLanguageConfig>,
    parser: Option<Parser>,
    tree: Option<Tree>,
    snapshot: Option<RopeId>,
    publication: Option<Publication>,
    retired: Option<Publication>,
    worker: Option<Worker>,
    progress: Progress,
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
            retired: None,
            worker: None,
            progress: Progress::default(),
        }
    }
    /// The parsed tree for this exact snapshot. Edited and interrupted trees stay private.
    pub fn tree(&self, rope: &Rope) -> Option<&Tree> {
        self.tree
            .as_ref()
            .filter(|_| self.publication.is_some() && self.snapshot == Some(rope.id()))
    }
    fn cancel(&mut self, rope: &Rope) {
        self.worker = None;
        if let Some(publication) = self.publication.take() {
            // The next pass owns destruction of the old index and token chunks.
            self.retired = Some(publication);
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
        } else if let Some(tree) = &mut self.tree {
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
        self.cancel(new);
    }
    fn step(&mut self, rope: &Rope, budget: StepBudget) -> StepResult<SyntaxPassResult> {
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
                match worker.step(budget) {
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
                    None => {}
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
                self.retired = None;
                break job
                    .run(
                        &RefCell::new(Meter::new(None)),
                        self.tree.as_ref().filter(|_| reuse),
                    )
                    .expect("uninterrupted syntax pass");
            }
            let old = if reuse {
                self.tree.clone()
            } else {
                self.tree.take()
            };
            self.worker = Some(Worker::start(job, old, self.retired.take(), reuse));
        };
        self.tree = Some(done.tree);
        self.worker = None;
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
        assert!(s.tree.is_none() && s.publication.is_none() && s.retired.is_none());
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
            let mut full = TreeSitterSession::new(config);
            let expected = full.step(&rope, StepBudget::UNLIMITED);
            let budget = StepBudget::new(8, 127, 29);
            let (mut total, mut publications) = (0, 0);
            let mut ticks = 0;
            loop {
                ticks += 1;
                assert!(ticks < 20000);
                let result = s.step(&rope, budget);
                if s.worker.as_ref().is_some_and(|w| w.running) {
                    continue;
                }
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
}
