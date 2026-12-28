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
pub struct FoldOutput(pub(super) BTreeMap<usize, StructuralFold>);
impl FoldOutput {
    /// Records a completed range, ignoring empty and inverted spans.
    pub fn push(&mut self, fold: StructuralFold) {
        let r = fold.range;
        if r.start_line < r.end_line {
            let entry = self.0.entry(r.start_line).or_insert(fold);
            // Prefer a specific semantic kind over a generic block on equal ranges.
            let priority = |kind| match kind {
                FoldKind::Function => 0,
                FoldKind::Imports => 1,
                FoldKind::Comment => 2,
                FoldKind::Array => 3,
                FoldKind::Block => 4,
            };
            if r.end_line > entry.range.end_line
                || (r.end_line == entry.range.end_line
                    && priority(fold.kind) < priority(entry.kind))
            {
                *entry = fold;
            }
        }
    }
}
#[derive(Debug)]
struct Opener {
    line: usize,
    kind: FoldKind,
    previous: [Option<usize>; 2],
}
/// Persistent lexical and structural state across logical lines of a syntax pass.
#[derive(Debug, Default)]
pub struct LineGrammar {
    state: u64,
    folds: FoldOutput,
    stack: Vec<Opener>,
    tops: [Option<usize>; 2],
    header: FoldKind,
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
                });
                self.tops[slot] = Some(self.stack.len() - 1);
            }
            '}' | ']' => {
                if let Some(i) = self.tops[slot] {
                    // Restore both top links, discarding crossing inner structures in O(1).
                    let opener = &self.stack[i];
                    self.tops = opener.previous;
                    self.folds
                        .push(StructuralFold::new(opener.line, line, opener.kind));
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
